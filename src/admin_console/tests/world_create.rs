//! What the made-up application does for tenants created in the console: its "migrations" write
//! the shop's tables into the new, empty file. A file named `broken` beside the tenant folders
//! makes them fail with an error that holds a made-up password.

use std::path::{Path, PathBuf};

use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::db;

use super::world::SHOP;
use crate::backend::{BackendError, BoxFuture};
use crate::pending::default_database_name;
use crate::plan::Target;
use crate::tenant::TenantId;

/// In the error of a failed migration; the console may show it nowhere.
pub(super) const PASSWORD: &str = "made-up-hunter2";

/// The file `tenant:create` names for this tenant.
pub(super) fn file(base: &Path, id: &TenantId) -> PathBuf {
    let name = format!("{}.sqlite", default_database_name(id));
    base.join(id.as_str()).join("database").join(name)
}

/// The database name of a tenant that has that file.
pub(super) fn database(base: &Path, id: &TenantId) -> Option<String> {
    file(base, id).is_file().then(|| default_database_name(id))
}

fn target_file(base: &Path, target: &Target) -> Option<PathBuf> {
    match target {
        Target::Tenant(id) => TenantId::new(id).ok().map(|id| file(base, &id)),
        Target::Central => None,
    }
}

/// Whether nothing has been written to the created file yet.
pub(super) fn is_empty(base: &Path, target: &Target) -> bool {
    target_file(base, target).is_some_and(|file| {
        // What was written may still be in the file beside it.
        let log = file.with_extension("sqlite-wal");
        file.metadata().is_ok_and(|m| m.is_file() && m.len() == 0) && !log.is_file()
    })
}

pub(super) fn migrate<'a>(
    base: &'a Path,
    target: &'a Target,
) -> BoxFuture<'a, Result<(), BackendError>> {
    Box::pin(async move {
        if base.join("broken").exists() {
            let text = format!("mysql://root:{PASSWORD}@db.internal refused the login");
            return Err(BackendError::new(text));
        }
        let file = target_file(base, target).ok_or_else(|| BackendError::new("a tenant"))?;
        let options = SqliteOptions::new().filename(&file);
        let connection = db::manager()
            .connect(ConnectionConfig::sqlite(options))
            .map_err(|_| BackendError::new("connecting"))?;
        for statement in SHOP {
            connection
                .query(statement)
                .statement()
                .await
                .map_err(|_| BackendError::new("a statement"))?;
        }
        connection.disconnect();
        Ok(())
    })
}
