//! Backups of one tenant from the page, through [`TenantBackups`]: the same code, guards and folder
//! as `tenant:backup` and `tenant:restore`. The demo has tenants on several engines in one
//! application, so its engine is chosen per tenant; an application's own is what it registered.

use std::path::PathBuf;

use serde::Serialize;

use crate::backend::TenancyBackend;
use crate::backups::Setup;
use crate::central_console::demo;
use crate::ops::admin::TenantAdmin;
use crate::ops::backup::{
    BackupError, BackupLocation, BackupReport, ProcessRunner, StopFlag, TenantConnections,
};
use crate::ops::restore::{RestoreReport, RestoreRequest};
use crate::ops::tenant_backup::TenantBackups;
use crate::tenant::TenantId;

/// Backups the page lists for one tenant, newest first.
const SHOWN: usize = 20;

/// One backup file. No folder: the page never says where the server keeps it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct Stored {
    pub file: String,
    /// Seconds since 1970, from its name.
    pub made_at: u64,
    pub bytes: u64,
}

async fn setup(id: &str) -> Result<Setup, BackupError> {
    let refused = |e: laravel::Error| BackupError::Refused(e.to_string());
    let demo = demo::state().await;
    // Stored code in a backup is never accepted from the page; the command has a flag for it.
    match demo.and_then(|demo| demo.backup_engine(id)) {
        Some(Ok(engine)) => Setup::with_engine(engine, false).await,
        Some(Err(why)) => return Err(BackupError::Refused(why.to_owned())),
        None => Setup::for_restore(false).await,
    }
    .map_err(refused)
}

fn missing(error: laravel::Error) -> BackupError {
    BackupError::Refused(error.to_string())
}

/// Backs the tenant up now.
pub(super) async fn back_up(id: &str, unix_secs: u64) -> Result<BackupReport, BackupError> {
    let backend = laravel::resolve::<dyn TenancyBackend>()
        .await
        .map_err(missing)?;
    let connections = laravel::resolve::<dyn TenantConnections>()
        .await
        .map_err(missing)?;
    let runner = laravel::resolve::<dyn ProcessRunner>()
        .await
        .map_err(missing)?;
    let setup = setup(id).await?;
    let backups = TenantBackups {
        backend: &*backend,
        connections: &*connections,
        runner: &*runner,
        engine: &setup.engine,
        location: &setup.location,
        settings: &setup.settings,
        stop: StopFlag::default(),
    };
    backups.backup(id, unix_secs).await
}

/// Restores one of the tenant's backups. The caller has checked that the demo made the tenant.
pub(super) async fn restore(request: &RestoreRequest<'_>) -> Result<RestoreReport, BackupError> {
    let backend = laravel::resolve::<dyn TenancyBackend>()
        .await
        .map_err(missing)?;
    let connections = laravel::resolve::<dyn TenantConnections>()
        .await
        .map_err(missing)?;
    let runner = laravel::resolve::<dyn ProcessRunner>()
        .await
        .map_err(missing)?;
    let admin = laravel::resolve::<dyn TenantAdmin>()
        .await
        .map_err(missing)?;
    let setup = setup(request.id).await?;
    let backups = TenantBackups {
        backend: &*backend,
        connections: &*connections,
        runner: &*runner,
        engine: &setup.engine,
        location: &setup.location,
        settings: &setup.settings,
        stop: StopFlag::default(),
    };
    backups.restore(&*admin, request).await
}

/// The tenant's folder of backups, without making it.
async fn folder(id: &TenantId) -> Result<PathBuf, BackupError> {
    Ok(match setup(id.as_str()).await?.location {
        BackupLocation::Directory(dir) => dir,
        BackupLocation::TenantFolders(folders) => folders.backups(id),
    })
}

/// When a file named `<id>-<seconds>.<extension>` was made. `None` for any other name.
fn made_at(id: &str, name: &str) -> Option<u64> {
    let rest = name.strip_prefix(id)?.strip_prefix('-')?;
    let (seconds, extension) = rest.split_once('.')?;
    let known = ["sql", "sqlite", "dump"].contains(&extension);
    let digits = seconds.bytes().all(|b| b.is_ascii_digit());
    (known && digits).then(|| seconds.parse().ok()).flatten()
}

/// The tenant's newest backups. A tenant without a folder has none.
pub(super) async fn stored(id: &TenantId) -> Result<Vec<Stored>, String> {
    let folder = folder(id).await.map_err(|e| e.to_string())?;
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("the backups could not be read: {}", e.kind())),
    };
    let mut out: Vec<Stored> = entries
        .flatten()
        .filter_map(|entry| {
            let file = entry.file_name().into_string().ok()?;
            let bytes = entry
                .metadata()
                .ok()
                .filter(std::fs::Metadata::is_file)?
                .len();
            let made_at = made_at(id.as_str(), &file)?;
            Some(Stored {
                file,
                made_at,
                bytes,
            })
        })
        .collect();
    out.sort_by_key(|stored| std::cmp::Reverse(stored.made_at));
    out.truncate(SHOWN);
    Ok(out)
}

/// Removes the backups the console's own test made, each with its manifest, and nothing else.
pub(super) fn forget(made: &[PathBuf]) -> Result<(), String> {
    for file in made {
        let mut manifest = file.clone().into_os_string();
        manifest.push(".manifest");
        for path in [file.clone(), PathBuf::from(manifest)] {
            match std::fs::remove_file(path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(format!("a test backup could not be removed: {}", e.kind()));
                }
                _ => {}
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{forget, made_at};

    #[test]
    fn only_the_tenants_own_backup_names_count() {
        assert_eq!(
            made_at("tenant1", "tenant1-1790000000.sqlite"),
            Some(1_790_000_000)
        );
        assert_eq!(made_at("tenant1", "tenant1-17.dump"), Some(17));
        for other in [
            "tenant10-17.sqlite",
            "tenant1-17.sqlite.manifest",
            "tenant1-17.sql.partial",
            "tenant1-x.sql",
            "notes.txt",
        ] {
            assert_eq!(made_at("tenant1", other), None, "{other}");
        }
        // `a-1` is another tenant than `a`.
        assert_eq!(made_at("a", "a-1-17.sql"), None);
    }

    #[test]
    fn only_the_files_the_test_made_are_removed() {
        let dir = std::env::temp_dir().join(format!("tp-forget-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // An operator's backup of the same second, on another engine, and a later one.
        let names = [
            "a-17.sqlite",
            "a-17.sqlite.manifest",
            "a-17.dump",
            "a-18.sqlite",
        ];
        for name in names {
            std::fs::write(dir.join(name), "x").unwrap();
        }
        forget(&[dir.join("a-17.sqlite")]).unwrap();
        forget(&[dir.join("a-17.sqlite")]).expect("already gone");
        let left = names.map(|name| dir.join(name).exists());
        assert_eq!(left, [false, false, true, true]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
