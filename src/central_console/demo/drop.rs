//! Removes one tenant the demo made, for the crate's scheduled deletion (`tenant:purge-due`).

use super::open::DemoState;
use super::roster::Member;
use crate::central_console::directory::ConsoleEngine;
use crate::middleware::TenantEngine;
use crate::sqlite::TenantFile;

/// Drops the member's database. Its files and backups stay. Gone already counts as done.
pub(super) async fn database(state: &DemoState, member: &Member) -> Result<(), String> {
    if !super::ownership::folder_is_ours(state, member) {
        return Err("the demo did not make this tenant".to_owned());
    }
    let missing = || "its database server is not configured".to_owned();
    match member.engine {
        ConsoleEngine::Sqlite => file(state, member),
        ConsoleEngine::MySql => {
            let server = state.settings.mysql.as_ref().ok_or_else(missing)?;
            super::mysql::drop(server, member).await
        }
        #[cfg(feature = "postgres")]
        ConsoleEngine::Postgres => {
            let server = state.settings.pgsql.as_ref().ok_or_else(missing)?;
            super::postgres::drop(server, member).await
        }
        #[cfg(not(feature = "postgres"))]
        ConsoleEngine::Postgres => Err(super::setup::NO_POSTGRES.to_owned()),
    }
}

fn file(state: &DemoState, member: &Member) -> Result<(), String> {
    let TenantEngine::Sqlite(directory) = &state.sqlite else {
        return Err("the demo has no folder for SQLite files".to_owned());
    };
    let file = TenantFile::for_tenant(directory, &member.id, &member.database)
        .map_err(|e| e.to_string())?;
    for side in ["", "-wal", "-shm", "-journal"] {
        let mut path = file.path().as_os_str().to_owned();
        path.push(side);
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(format!(
                    "its database file could not be removed: {}",
                    e.kind()
                ));
            }
        }
    }
    Ok(())
}
