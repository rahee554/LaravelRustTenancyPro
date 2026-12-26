//! A purge that was cut off with the tenant's file moved aside: every action of the console finds
//! the data again.

use super::{Owner, assert_changed, owner};
use crate::admin_console::tests::sqlite_tenants;
use crate::middleware::{ConnectionSettings, TenantEngine};
use crate::sqlite::SqliteDirectory;
use crate::tenant::{Tenant, TenantDatabase, TenantStatus};

const PURGE: &str = "/deletions/purge";

impl Owner {
    /// Where a drop leaves the files when it is cut off right before its commit.
    fn cut_off(&self, id: &str) {
        let file = self.file(id);
        for (from, to) in crate::sqlite::dropping::moves(&file) {
            let _ = std::fs::rename(from, to);
        }
        assert!(!file.exists());
    }
}

#[laravel::test]
async fn a_backup_a_restore_and_a_purge_find_the_data_again() {
    let owner = owner().await;
    owner.add_tenant("acme").await;
    owner.cut_off("acme");
    let backup = owner.back_up("acme").await;
    assert_eq!(owner.customers("acme"), 3);

    owner.cut_off("acme");
    let page = format!("/tenants/acme/restore?file={backup}");
    let started = owner.confirm(&page, "/tenants/acme/restore", "acme").await;
    let ended = owner.finished(&started).await;
    assert!(ended.contains("Restored from"), "{ended}");
    assert_eq!(owner.customers("acme"), 3);
    // The data that was aside is what was backed up first.
    assert_eq!(owner.backups("acme").len(), 2);
    laravel::task::sleep(std::time::Duration::from_millis(1_100)).await;

    owner.due_in("acme", -60).await;
    owner.cut_off("acme");
    let started = owner.confirm(PURGE, PURGE, "purge").await;
    let ended = owner.finished(&started).await;
    assert!(ended.contains("Deleted."), "{ended}");
    assert_eq!(owner.backups("acme").len(), 3);
    assert!(!owner.exists("acme").await);
    let folder = owner.file("acme");
    let folder = folder.parent().expect("a folder");
    // The whole folder goes when the backup before it holds the files too.
    let left = std::fs::read_dir(folder).map_or(0, Iterator::count);
    assert_eq!(left, 0);
}

/// The process ended after the commit and before the file was removed.
#[laravel::test]
async fn a_purge_removes_the_file_of_a_tenant_that_is_gone_and_no_other() {
    use laravel::db::col;

    let owner = owner().await;
    for id in ["acme", "beta", "gamma"] {
        owner.add_tenant(id).await;
    }
    owner.cut_off("acme");
    owner.cut_off("gamma");
    owner
        .site
        .app
        .scope(async || {
            for (table, key) in [("domains", "tenant_id"), ("tenants", "id")] {
                let rows = super::connection().table(table);
                let gone = rows.filter(col(key).eq("acme")).delete().await;
                assert_eq!(gone.expect("deletes"), 1, "{table}");
            }
        })
        .await;
    let aside = |id: &str| {
        let folder = owner.file(id);
        let folder = folder.parent().expect("a folder").to_path_buf();
        std::fs::read_dir(folder).expect("reads").count()
    };
    assert!(aside("acme") > 0);
    owner.due_in("beta", -60).await;
    let started = owner.confirm(PURGE, PURGE, "purge").await;
    let ended = owner.finished(&started).await;
    assert!(ended.contains("Deleted."), "{ended}");
    assert_eq!(aside("acme"), 0);
    // Its row was only borrowed for that.
    assert!(!owner.exists("acme").await);
    // The drop of this one was never committed: its data is still there.
    assert!(aside("gamma") > 0 && owner.exists("gamma").await);
    owner.back_up("gamma").await;
    assert_eq!(owner.customers("gamma"), 3);
}

#[laravel::test]
async fn a_tenant_that_is_opened_has_its_data_again() {
    let owner = owner().await;
    owner.add_tenant("acme").await;
    owner.cut_off("acme");
    let new = sqlite_tenants::wanted("acme");
    let directory = SqliteDirectory::new(&owner.world.base).expect("a directory");
    let engine = TenantEngine::sqlite(directory);
    let tenant = Tenant {
        id: new.id,
        status: TenantStatus::Active,
        database: TenantDatabase::new("", new.database, "", new.password),
    };
    let settings = ConnectionSettings::from_config(&crate::config::TenancyConfig::default());
    let open = || engine.connection_config(&settings, &tenant, 1).is_ok();
    assert!(!open());
    owner
        .site
        .app
        .scope(async || engine.ready(&tenant.id, &tenant.database.name).await)
        .await;
    assert!(open());
    assert_eq!(owner.customers("acme"), 3);
}

#[laravel::test]
async fn an_unfinished_tenant_is_given_up_not_scheduled() {
    use laravel::db::{Values, col};

    let owner = owner().await;
    owner.add_tenant("acme").await;
    let page = owner.page("/tenants/acme/deletion").await;
    owner
        .site
        .app
        .scope(async || {
            let table = super::connection().table("tenants");
            let own = table.filter(col("id").eq("acme"));
            let changed = own.update(Values::new().set("provisioning", true)).await;
            assert_eq!(changed.expect("updates"), 1);
        })
        .await;
    let to = "/tenants/acme/deletion";
    let answer = owner.send(&page, to, "acme").await;
    let page = assert_changed(&owner, &answer).await;
    assert!(page.contains("give it up"), "{page}");
    assert!(!page.contains("name=\"confirm\""), "{page}");
    assert_eq!(owner.site.count("tenant_deletions").await, 0);
}
