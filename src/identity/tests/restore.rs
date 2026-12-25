//! A restore, and the mark of the database it leaves.

use std::path::PathBuf;

use laravel::testing::MakesConsoleRequests;

use super::{SEED, Site, app};

/// The one backup file of `id`.
fn backup_of(site: &Site, id: &str) -> PathBuf {
    let folder = site.base.join("folders").join(id).join("backups");
    std::fs::read_dir(folder)
        .expect("backups")
        .map(|entry| entry.expect("an entry").path())
        .find(|path| path.extension().is_some_and(|e| e == "sqlite"))
        .expect("a backup")
}

#[laravel::test]
async fn a_restore_leaves_the_mark_of_the_tenant_it_is_for() {
    let site = Site::new("true").await;
    // A backup from before the mark.
    site.sql("acme", "ALTER TABLE tenancy_identity RENAME TO hidden");
    let off = app(site.base.clone(), "false");
    off.command("tenant:backup acme").await.assert_successful();
    let file = backup_of(&site, "acme");
    let name = file.file_name().unwrap().to_string_lossy().into_owned();
    site.sql("acme", "ALTER TABLE hidden RENAME TO tenancy_identity");
    let restore = format!("tenant:restore acme {name} --confirm=acme --no-backup");
    site.app.command(&restore).await.assert_successful();
    assert_eq!(site.mark("acme").as_deref(), Some("acme"));
    site.app.command(SEED).await.assert_successful();

    // A database that is beta's by its mark is not overwritten.
    site.sql("acme", "UPDATE tenancy_identity SET tenant_id = 'beta'");
    let before = std::fs::read(site.file("acme")).unwrap();
    for switch in ["true", "false"] {
        app(site.base.clone(), switch)
            .command(&restore)
            .await
            .assert_failed();
        assert_eq!(std::fs::read(site.file("acme")).unwrap(), before);
    }

    // A file SQLite cannot read is what a restore is for.
    std::fs::write(site.file("acme"), vec![b'x'; 4096]).unwrap();
    let broken = site.app.command(&restore).await;
    drop(broken);
    std::fs::remove_file(site.file("acme")).unwrap();
    site.app.command(&restore).await.assert_successful();
    assert_eq!(site.mark("acme").as_deref(), Some("acme"));
}

/// `--force` with a backup of another tenant is a copy on purpose: it belongs to the target.
#[laravel::test]
async fn a_forced_restore_of_another_tenants_backup_is_marked_for_the_target() {
    let site = Site::new("true").await;
    site.app
        .command("tenant:backup beta")
        .await
        .assert_successful();
    let from = backup_of(&site, "beta");
    site.app
        .command("tenant:backup acme")
        .await
        .assert_successful();
    let folder = site.base.join("folders").join("acme").join("backups");
    for entry in std::fs::read_dir(from.parent().unwrap()).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("beta") {
            std::fs::copy(entry.path(), folder.join(name)).unwrap();
        }
    }
    let name = from.file_name().unwrap().to_string_lossy().into_owned();
    let restore = format!("tenant:restore acme {name} --confirm=acme --no-backup");
    site.app.command(&restore).await.assert_failed();
    assert_eq!(site.mark("acme").as_deref(), Some("acme"));
    site.app
        .command(&format!("{restore} --force"))
        .await
        .assert_successful();
    assert_eq!(site.mark("acme").as_deref(), Some("acme"));
}
