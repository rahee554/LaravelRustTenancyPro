use laravel::db::col;

use crate::admin_console::store::deletions::{self, Reason};

use super::{DAY, Owner, assert_changed, connection, owner, sqlite_tenants};

const PAGE: &str = "/deletions/purge";

/// `acme` and `beta` are due, `gamma` tomorrow, `delta` was activated again.
async fn ready() -> Owner {
    let owner = owner().await;
    for id in ["acme", "beta", "gamma", "delta"] {
        owner.add_tenant(id).await;
        owner
            .due_in(id, if id == "gamma" { DAY } else { -60 })
            .await;
    }
    owner.set_status("delta", "active").await;
    owner
}

impl Owner {
    async fn give_reason(&self, id: &str) {
        let reason = Reason {
            reason: "The contract ended".to_owned(),
            actor: "alice".to_owned(),
            purge_after: 1,
            created_at: 1,
        };
        let saved = async || deletions::save(&connection(), id, &reason).await;
        self.site.app.scope(saved).await.expect("saves");
    }
}

/// How a job's item for this tenant was recorded in the audit log.
async fn recorded(owner: &Owner, id: &str) -> Vec<String> {
    owner
        .site
        .app
        .scope(async || {
            let rows = connection()
                .table("tenancy_admin_audit")
                .select(["outcome"])
                .filter(col("action").eq("tenant.purge"))
                .filter(col("target").eq(id))
                .order_by(col("id").asc())
                .get::<(String,)>()
                .await
                .expect("reads");
            rows.into_iter().map(|(outcome,)| outcome).collect()
        })
        .await
}

#[laravel::test]
async fn the_dry_run_lists_exactly_what_is_deleted_after_a_backup() {
    let owner = ready().await;
    let page = owner.page(PAGE).await;
    assert!(page.contains("Tenants to be deleted: 2."), "{page}");
    // The tests set no `TENANCY_PRO_BACKUP_ROUTINES`.
    assert!(page.contains("triggers, stored routines"), "{page}");
    for id in ["acme", "beta"] {
        assert!(page.contains(&format!("/tenants/{id}\"")), "{page}");
    }
    assert!(!page.contains("gamma"), "{page}");
    assert!(page.contains("delta is active again."), "{page}");
    for id in ["acme", "gamma"] {
        owner.give_reason(id).await;
    }
    // Looking deletes nothing.
    assert!(owner.exists("acme").await && owner.backups("acme").is_empty());

    let started = owner.send(&page, PAGE, "purge").await;
    let ended = owner.finished(&started).await;
    assert!(ended.contains("Finished 2 of 2."), "{ended}");
    assert!(!ended.contains("tp_admin_console_"), "{ended}");
    for id in ["acme", "beta"] {
        assert!(!owner.exists(id).await, "{id}");
        assert!(!owner.file(id).exists(), "{id}");
        let backups = owner.backups(id);
        assert_eq!(backups.len(), 1, "{id}: {ended}");
        let saved = owner.folder(id).join(&backups[0]);
        let saved = rusqlite::Connection::open(saved).expect("opens");
        let customers: i64 = saved
            .query_row("SELECT COUNT(*) FROM customers", [], |row| row.get(0))
            .expect("counts");
        assert_eq!(customers, 3, "{id}");
        assert_eq!(recorded(&owner, id).await, ["started", "done"], "{id}");
    }
    // The reason went with the tenant; that of another one stays.
    assert_eq!(owner.site.count("tenancy_admin_deletions").await, 1);
    for id in ["gamma", "delta"] {
        assert!(owner.exists(id).await && owner.file(id).is_file(), "{id}");
    }
    assert!(owner.page(PAGE).await.contains("No tenant is due"));
}

#[laravel::test]
async fn another_set_of_due_tenants_is_shown_again() {
    let owner = ready().await;
    // Cancelled, reactivated, or one more: each is another set.
    let page = owner.page(PAGE).await;
    let cancel = "/tenants/beta/deletion/cancel";
    let done = owner.post(cancel, &[("confirm", "beta")]).await;
    assert_eq!(done.status().as_u16(), 303, "{}", done.text());
    let answer = owner.send(&page, PAGE, "purge").await;
    let page = assert_changed(&owner, &answer).await;
    assert!(page.contains("Tenants to be deleted: 1."), "{page}");

    owner.due_in("beta", -60).await;
    let answer = owner.send(&page, PAGE, "purge").await;
    let page = assert_changed(&owner, &answer).await;
    assert!(page.contains("Tenants to be deleted: 2."), "{page}");

    owner.set_status("acme", "active").await;
    let answer = owner.send(&page, PAGE, "purge").await;
    assert_changed(&owner, &answer).await;
    owner.nothing_started("purge").await;
    for id in ["acme", "beta"] {
        assert!(owner.exists(id).await && owner.file(id).is_file(), "{id}");
    }
}

#[laravel::test]
async fn a_tenant_whose_backup_fails_is_not_deleted() {
    let owner = ready().await;
    // A file in the place of the folder: no backup can be written there.
    let folder = owner.folder("acme");
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::write(&folder, b"in the way").expect("writes");
    let started = owner.confirm(PAGE, PAGE, "purge").await;
    let ended = owner.finished(&started).await;
    assert!(ended.contains("Not deleted, the backup failed"), "{ended}");
    assert!(owner.exists("acme").await && owner.file("acme").is_file());
    assert_eq!(owner.customers("acme"), 3);
    assert_eq!(recorded(&owner, "acme").await, ["started", "failed"]);
    // It stays due, and the other one was deleted.
    assert!(owner.page(PAGE).await.contains("/tenants/acme\""));
    assert!(!owner.exists("beta").await);
}

/// Between the POST and the item's turn a deletion may be cancelled, moved or ended.
#[laravel::test]
async fn the_job_looks_again_before_each_tenant() {
    use crate::admin_console::jobs::{ItemContext, JobKind, Options};
    use crate::admin_console::now;
    use crate::ops::backup::StopFlag;

    let owner = ready().await;
    let run = async |id: &str, at: i64, database: &str| {
        let database = crate::admin_console::danger::purge::short(database);
        let ctx = ItemContext {
            job_id: "x".to_owned(),
            position: 0,
            target: id.to_owned(),
            actor: "alice".to_owned(),
            options: Options::default().with("due", &format!("{id}:{at}:{database}")),
            stop: StopFlag::default(),
        };
        owner
            .site
            .app
            .scope(async || JobKind::Purge.run(&ctx).await)
            .await
    };
    // Due, but at another time than the one confirmed; and one that is active again.
    for (id, at) in [("acme", now() - 5 * DAY), ("gamma", now() - 60)] {
        let database = sqlite_tenants::wanted(id).database;
        let why = run(id, at, database.as_str()).await;
        let why = why.expect_err("it was moved");
        assert!(why.contains("cancelled or moved"), "{why}");
    }
    // Due as confirmed, but the page showed another database.
    let at = owner.purge_after("acme").await.expect("scheduled");
    let why = run("acme", at, "another").await.expect_err("it is another");
    assert!(why.contains("another one than was confirmed"), "{why}");
    for id in ["acme", "gamma", "delta"] {
        assert!(owner.exists(id).await && owner.file(id).is_file(), "{id}");
        assert!(owner.backups(id).is_empty(), "{id}");
    }
}
