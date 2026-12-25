use super::{Owner, assert_changed, hidden, key_in, owner};
use crate::admin_console::jobs::{ItemContext, JobKind, Options};
use crate::ops::backup::StopFlag;

const TO: &str = "/tenants/acme/restore";

fn page_of(file: &str) -> String {
    format!("{TO}?file={file}")
}

async fn ready() -> (Owner, String) {
    let owner = owner().await;
    owner.add_tenant("acme").await;
    let file = owner.back_up("acme").await;
    (owner, file)
}

#[laravel::test]
async fn a_listed_backup_is_shown_confirmed_and_restored() {
    let (owner, file) = ready().await;
    owner.empty("acme");
    let list = owner.page("/tenants/acme/backups").await;
    assert!(list.contains(&format!("{TO}?file={file}")), "{list}");
    let page = owner.page(&page_of(&file)).await;
    for words in [file.as_str(), "is lost", "just now", "acme"] {
        assert!(page.contains(words), "{words}: {page}");
    }

    // Only `mysqldump` leaves something out.
    assert!(!page.contains("triggers, stored routines"), "{page}");
    let dump = "acme-1700000000.sql";
    std::fs::write(owner.folder("acme").join(dump), b"-- a dump").expect("writes");
    let shown = owner.page(&page_of(dump)).await;
    assert!(shown.contains("triggers, stored routines"), "{shown}");

    let started = owner.send(&page, TO, "acme").await;
    let ended = owner.finished(&started).await;
    assert!(ended.contains(&format!("Restored from {file}.")), "{ended}");
    assert_eq!(owner.customers("acme"), 3);
    // The empty data was saved first, and the page names no folder of the server.
    assert_eq!(owner.backups("acme").len(), 2, "{ended}");
    assert!(!ended.contains("tp_admin_console_"), "{ended}");
    for outcome in ["started", "done"] {
        assert_eq!(owner.site.audited("tenant.restore", outcome).await, 1);
    }

    // The same form again is the same job.
    let again = owner.send(&page, TO, "acme").await;
    assert_eq!(again.header("location"), started.header("location"));
}

#[laravel::test]
async fn a_name_that_is_not_in_the_tenants_list_is_refused() {
    let (owner, file) = ready().await;
    owner.add_tenant("other").await;
    let other = owner.back_up("other").await;
    let page = owner.page(&page_of(&file)).await;
    let (key, seen) = (key_in(&page), hidden(&page, "seen"));
    let real = owner.folder("acme").join(&file);
    let outside = format!("../backups/{file}");
    let forged = [
        "",
        "acme-1.sqlite",
        other.as_str(),
        outside.as_str(),
        real.to_str().expect("a path"),
    ];
    for name in forged {
        let fields = [
            ("request", key.as_str()),
            ("seen", seen.as_str()),
            ("confirm", "acme"),
            ("file", name),
        ];
        let refused = owner.post(TO, &fields).await;
        assert_eq!(refused.status().as_u16(), 422, "{name}");
        let words = refused.text();
        assert!(words.contains("not in the tenant"), "{name}: {words}");
        if !name.is_empty() {
            let name = crate::admin_console::params::encode(name);
            let shown = owner.get(&page_of(&name)).await;
            assert_eq!(shown.status().as_u16(), 422, "{name}");
        }
    }
    owner.nothing_started("restore").await;
}

#[laravel::test]
async fn another_backup_or_another_tenant_state_is_shown_again() {
    let (owner, file) = ready().await;
    let page = owner.page(&page_of(&file)).await;
    owner.empty("acme");
    // The file is another one under the same name.
    let path = owner.folder("acme").join(&file);
    let mut bytes = std::fs::read(&path).expect("reads");
    bytes.push(0);
    std::fs::write(&path, bytes).expect("writes");
    let answer = owner.send(&page, TO, "acme").await;
    let page = assert_changed(&owner, &answer).await;

    // Activated meanwhile: nothing to confirm any more.
    owner.set_status("acme", "active").await;
    let answer = owner.send(&page, TO, "acme").await;
    let page = assert_changed(&owner, &answer).await;
    assert!(page.contains("Suspend it first"), "{page}");
    assert!(!page.contains("name=\"confirm\""), "{page}");
    owner.nothing_started("restore").await;
    assert_eq!(owner.customers("acme"), 0);
}

/// Between the POST and the job's turn the state may still change.
#[laravel::test]
async fn the_job_looks_again_before_it_restores() {
    let (owner, file) = ready().await;
    let page = owner.page(&page_of(&file)).await;
    owner.empty("acme");
    let options = Options::default()
        .with("file", &file)
        .with("seen", &hidden(&page, "seen"));
    let ctx = ItemContext {
        job_id: "x".to_owned(),
        position: 0,
        target: "acme".to_owned(),
        actor: "alice".to_owned(),
        options,
        stop: StopFlag::default(),
    };
    owner.set_status("acme", "active").await;
    let run = || {
        owner
            .site
            .app
            .scope(async || JobKind::Restore.run(&ctx).await)
    };
    let refused = run().await.expect_err("it is active");
    assert!(refused.contains("Nothing was restored"), "{refused}");
    assert_eq!(owner.customers("acme"), 0);
    // As it was confirmed, it runs.
    owner.set_status("acme", "inactive").await;
    run().await.expect("restores");
    assert_eq!(owner.customers("acme"), 3);
}

/// Without the backup of the present data nothing is restored.
#[laravel::test]
async fn a_failed_backup_first_stops_the_restore() {
    let (owner, file) = ready().await;
    owner.empty("acme");
    let page = owner.page(&page_of(&file)).await;
    let data = owner.file("acme");
    let kept = data.with_extension("kept");
    std::fs::rename(&data, &kept).expect("moves");
    std::fs::write(
        &data,
        b"this is no database, and no backup of it can be made",
    )
    .expect("writes");
    let started = owner.send(&page, TO, "acme").await;
    let ended = owner.finished(&started).await;
    assert!(ended.contains("failed"), "{ended}");
    let now = std::fs::read(&data).expect("reads");
    assert!(now.starts_with(b"this is no database"));
    assert_eq!(owner.site.audited("tenant.restore", "failed").await, 1);
}
