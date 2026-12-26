//! What a backup with files must do on every server: tenant `a` with a database and files.

use std::path::{Path, PathBuf};

use laravel_rust_tenancy_pro::ops::backup::{BackupError, BackupScope};
use laravel_rust_tenancy_pro::ops::restore::{PreRestoreBackup, RestoreRequest};
use laravel_rust_tenancy_pro::ops::tenant_backup::TenantBackups;
use laravel_rust_tenancy_pro::ops::tenant_backup::scoped::{FileLimits, ScopedBackups};
use laravel_rust_tenancy_pro::{TenantFolders, TenantId, TenantStatus};
use sha2::{Digest as _, Sha256};

use crate::backup_common::Admin;

/// The tenant's database, as the test sees it.
pub trait Data {
    async fn write(&self, value: &str);
    async fn read(&self) -> String;
    /// Makes a table and a view that no earlier backup holds, as a later migration does.
    async fn migrate(&self);
    /// Removes what `migrate` made.
    async fn unmigrate(&self);
    /// Whether either is there.
    async fn migrated(&self) -> bool;
}

pub struct Files(TenantFolders);

impl Files {
    pub fn new(base: &Path) -> Self {
        Self(TenantFolders::new(base))
    }
    fn dir(&self) -> PathBuf {
        self.0.files(&TenantId::new("a").unwrap())
    }
    fn write(&self, value: &str) {
        std::fs::create_dir_all(self.dir().join("docs")).unwrap();
        std::fs::write(self.dir().join("docs/note.txt"), value).unwrap();
    }
    fn read(&self) -> String {
        std::fs::read_to_string(self.dir().join("docs/note.txt")).unwrap()
    }
    fn around(&self) -> Vec<String> {
        let mut names = crate::backup_common::listing(self.dir().parent().unwrap());
        names.sort();
        names
    }
}

fn name(path: &Path) -> String {
    path.file_name().unwrap().to_str().unwrap().to_owned()
}

/// `database` is the name of the tenant's database. `spoil` turns a good backup of it into one that
/// passes the checks and fails while it is loaded; `None` when there is no such thing.
pub async fn run(
    backups: TenantBackups<'_>,
    dir: &Path,
    base: &Path,
    database: &str,
    data: &impl Data,
    spoil: Option<fn(&str) -> String>,
) {
    let files = Files::new(base);
    let scoped = ScopedBackups {
        database: backups,
        folders: Some(files.0.clone()),
        limits: FileLimits::default(),
    };
    let admin = Admin::with(&[("a", database, TenantStatus::Suspended)]);
    let restore = async |file: &str, before: u64| {
        let request =
            RestoreRequest::new("a", file)
                .confirmed("a")
                .backup(Some(PreRestoreBackup {
                    routines: false,
                    unix_secs: before,
                }));
        scoped.restore(&admin, &request).await
    };
    let mut at = 100;
    for scope in BackupScope::ALL {
        at += 100;
        // The round before ended with the later migration in place.
        data.unmigrate().await;
        data.write("old").await;
        files.write("old");
        let report = scoped.backup("a", scope, at).await.expect("backs up");
        assert_eq!(BackupScope::of_file(&name(&report.file)), scope);
        data.write("new").await;
        data.migrate().await;
        files.write("new");
        let done = restore(&name(&report.file), at + 1)
            .await
            .expect("restores");
        let is = |held| if held { "old" } else { "new" };
        assert_eq!(data.read().await, is(scope.has_database()), "{scope}");
        assert_eq!(files.read(), is(scope.has_files()), "{scope}");
        assert_eq!(files.around(), ["files"], "{scope}");
        let later = data.migrated().await;
        assert_eq!(
            later,
            !scope.has_database(),
            "{scope}: exactly what the backup held"
        );
        let before = name(&done.pre_restore_backup.expect("a backup first"));
        assert_eq!(BackupScope::of_file(&before), scope);
        restore(&before, at + 2).await.expect("goes back");
        assert!(
            data.migrated().await,
            "{scope}: what was there before the restore"
        );
        if scope.has_database() {
            // As `tenant:migrate` does after a restore to before that migration.
            restore(&name(&report.file), at + 3)
                .await
                .expect("restores");
            data.migrate().await;
            restore(&before, at + 4).await.expect("goes back");
        }
        assert_eq!(
            (data.read().await.as_str(), files.read().as_str()),
            ("new", "new")
        );
    }

    // One changed byte in the database backup of a set: nothing changes, nothing is backed up.
    let set = scoped.backup("a", BackupScope::Both, 900).await.unwrap();
    let dump = set.database_file.unwrap();
    let good = std::fs::read(&dump).unwrap();
    let mut bad = good.clone();
    let middle = bad.len() / 2;
    bad[middle] ^= 1;
    std::fs::write(&dump, bad).unwrap();
    let stored = std::fs::read_dir(dir).unwrap().count();
    restore("a-900.both", 901).await.expect_err("it is damaged");
    assert_eq!(std::fs::read_dir(dir).unwrap().count(), stored);
    assert_eq!(
        (data.read().await.as_str(), files.read().as_str()),
        ("new", "new")
    );

    let Some(spoil) = spoil else { return };
    // The database's own tool fails when the new files are already in place: they go out again.
    let bad = spoil(std::str::from_utf8(&good).unwrap());
    std::fs::write(&dump, &bad).unwrap();
    let text = std::fs::read_to_string(&set.file).unwrap();
    let text = text.replace(&digest(&good), &digest(bad.as_bytes()));
    let length = |bytes: usize| format!("database-bytes: {bytes}\n");
    let text = text.replace(&length(good.len()), &length(bad.len()));
    std::fs::write(&set.file, text).unwrap();
    let err = restore("a-900.both", 902)
        .await
        .expect_err("it cannot be loaded");
    assert!(
        matches!(&err, BackupError::WithFiles { undo: None, .. }),
        "{err}"
    );
    assert_eq!((files.read().as_str(), files.around().len()), ("new", 1));
    let before = name(err.pre_restore_backup().expect("a backup first"));
    assert!(before.starts_with("a-902."), "{before}");
    // As the message tells the operator: the backup that was made first brings the database back.
    restore(&before, 903).await.expect("goes back");
    assert_eq!(
        (data.read().await.as_str(), files.read().as_str()),
        ("new", "new")
    );
}

fn digest(bytes: &[u8]) -> String {
    let hash = Sha256::digest(bytes);
    hash.iter().map(|b| format!("{b:02x}")).collect()
}
