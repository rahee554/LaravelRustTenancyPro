//! A restore, and the mark of the database it leaves.

use std::path::PathBuf;

use laravel::testing::MakesConsoleRequests;

use super::{DROP, DROP_ONLY, SEED, Site, app};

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
    site.run(SEED).await.assert_successful();

    // A database that is beta's by its mark is not overwritten.
    // Into the file itself: the seeder's connection may move the log there when it is closed.
    let foreign =
        "UPDATE tenancy_identity SET tenant_id = 'beta'; PRAGMA wal_checkpoint(TRUNCATE);";
    site.sql("acme", foreign);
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

/// The files of the tenant's database, with their bytes, without the lock file of its migrations.
fn files_of(site: &Site, id: &str) -> Vec<(String, Vec<u8>)> {
    let entries = std::fs::read_dir(site.file(id).parent().unwrap()).unwrap();
    let mut files: Vec<_> = entries
        .map(|entry| {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            (name, std::fs::read(path).unwrap())
        })
        .collect();
    files.retain(|(name, _)| !name.ends_with(".migrate-lock"));
    files.sort();
    files
}

/// Nothing says whose such a file is, so with the setting on it is neither dropped nor saved.
#[laravel::test]
async fn a_file_that_does_not_answer_is_not_dropped_with_the_setting_on() {
    let site = Site::new("true").await;
    let commands = [DROP_ONLY, DROP, "tenant:backup acme"];
    let holder = rusqlite::Connection::open(site.file("acme")).unwrap();
    holder
        .execute_batch("PRAGMA journal_mode = DELETE; BEGIN EXCLUSIVE")
        .unwrap();
    for command in commands {
        site.run(command).await.assert_failed();
        assert!(site.file("acme").exists(), "{command}");
    }
    drop(holder);
    assert_eq!(site.mark("acme").as_deref(), Some("acme"));

    std::fs::write(site.file("acme"), vec![b'x'; 4096]).unwrap();
    let before = files_of(&site, "acme");
    for command in commands {
        site.run(command).await.assert_failed();
        assert_eq!(files_of(&site, "acme"), before, "{command}");
    }
    app(site.base.clone(), "false")
        .command(commands[0])
        .await
        .assert_successful();
    assert!(!site.file("acme").exists());
}

/// A drop, a doctor and a dry run only look: also a log that is still there stays as it is.
#[laravel::test]
async fn looking_at_the_mark_changes_no_file_of_the_tenant() {
    let site = Site::new("true").await;
    site.sql("acme", "UPDATE tenancy_identity SET tenant_id = 'beta'");
    let writer = rusqlite::Connection::open(site.file("acme")).unwrap();
    writer
        .execute_batch("PRAGMA wal_autocheckpoint = 0; CREATE TABLE late (x);")
        .unwrap();
    let mut kept = files_of_open(&site);
    drop(writer);
    let folder = site.file("acme").parent().unwrap().to_path_buf();
    for (name, bytes) in &kept {
        std::fs::write(folder.join(name), bytes).unwrap();
    }
    let index = "tenant_acme.sqlite-shm".to_owned();
    std::fs::write(folder.join(&index), b"stale").unwrap();
    kept.push((index, b"stale".to_vec()));
    kept.sort();
    assert_eq!(files_of(&site, "acme"), kept);
    site.run(DROP_ONLY).await.assert_failed();
    assert_eq!(files_of(&site, "acme"), kept);
    // These may be used while the tenant is: its index can be made again, its data never changes.
    for command in ["tenant:mark acme", "tenant:backup acme", DROP] {
        site.run(command).await.assert_failed();
        let now = files_of(&site, "acme");
        let data = |files: &[(String, Vec<u8>)]| {
            let mut files = files.to_vec();
            files.retain(|(name, _)| !name.ends_with("-shm"));
            files
        };
        assert_eq!(data(&now), data(&kept), "{command}");
    }
}

/// The database and its log, as they are while a connection is open.
fn files_of_open(site: &Site) -> Vec<(String, Vec<u8>)> {
    ["tenant_acme.sqlite", "tenant_acme.sqlite-wal"]
        .map(|name| {
            let path = site.file("acme").with_file_name(name);
            (name.to_owned(), std::fs::read(path).unwrap())
        })
        .to_vec()
}
