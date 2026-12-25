//! The SQLite tenants: one file each, in the crate's default folders.

use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::db;

use super::open::DemoState;
use super::roster::Member;
use super::{ownership, schema};
use crate::middleware::TenantEngine;
use crate::sqlite::TenantFile;

/// Makes the member's folder and file with its first tables, or says why not.
pub(super) async fn make(state: &DemoState, member: &Member) -> Result<(), String> {
    let TenantEngine::Sqlite(directory) = &state.sqlite else {
        return Err("the demo has no folder for SQLite files".to_owned());
    };
    ownership::claim_folder(&state.folders.folder(&member.id), member.id.as_str())?;
    directory
        .create_folder(&member.id)
        .map_err(|e| e.to_string())?;
    let file = TenantFile::for_tenant(directory, &member.id, &member.database)
        .map_err(|e| e.to_string())?;
    let options = SqliteOptions::new()
        .filename(file.path())
        .create_if_missing(true);
    let config = ConnectionConfig::sqlite(options).max_connections(1);
    let conn = db::manager().connect(config).map_err(|e| e.to_string())?;
    let made = schema::run(&conn, &schema::first()).await;
    conn.close().await;
    made.map(drop).map_err(|e| e.to_string())
}
