//! Empties a MySQL or MariaDB database right before a dump is loaded into it.
//!
//! A dump replaces the tables it holds and says nothing about others. A table that a later migration
//! made would stay, while the `migrations` table goes back to not knowing it, and the next
//! `tenant:migrate` would fail with "table already exists". So every table, view and MariaDB sequence
//! is dropped first, and the database then holds what the dump holds.
//!
//! This runs only after the whole dump was accepted and the present data was backed up. When the load
//! then fails, that backup brings everything back, these tables included; with `--no-backup` nothing
//! does. Stored procedures, functions and events stay: neither backup holds them unless routines are
//! switched on, so dropping them could not be undone.
//!
//! The mark that says whose the database is ([`crate::identity`]) stays too, as "a restore is not
//! finished" until the whole dump is loaded.

use std::fs::File;
use std::path::Path;

use super::{check_dump_names, check_references, check_switches, restore_command, scan_dump_with};
use crate::identity::{MARK_TABLE, restoring};
use crate::ops::backup::{BackupError, BackupSettings, ToolCommand};
use crate::tenant::{TenantDatabase, TenantId};

/// One round for each kind. The server reads the names from its own catalogue, for the database the
/// client is connected to, and quotes them; nothing of the dump or the request is in here.
fn script(tenant: &TenantId) -> String {
    let mut sql = format!(
        "{} SET SESSION group_concat_max_len = 4294967295; SET SESSION foreign_key_checks = 0;",
        restoring::begin(tenant)
    );
    for (drop, kinds) in [
        ("VIEW", "= 'VIEW'"),
        ("TABLE", "NOT IN ('VIEW', 'SYSTEM VIEW', 'SEQUENCE')"),
        ("SEQUENCE", "= 'SEQUENCE'"),
    ] {
        sql.push_str(&format!(
            " SET @tp_names = (SELECT GROUP_CONCAT('`', REPLACE(TABLE_NAME, '`', '``'), '`') \
             FROM information_schema.TABLES WHERE TABLE_SCHEMA = DATABASE() \
             AND TABLE_TYPE {kinds} AND TABLE_NAME <> '{MARK_TABLE}'); \
             SET @tp_drop = IF(@tp_names IS NULL, 'DO 0', \
             CONCAT('DROP {drop} IF EXISTS ', @tp_names)); \
             PREPARE tp_drop FROM @tp_drop; EXECUTE tp_drop; DEALLOCATE PREPARE tp_drop;"
        ));
    }
    sql
}

/// Fails when `tenant:restore` would not accept the backup that was just made: it is the only way back
/// from here, and the checks refuse a few things that a real dump can hold, such as a table name with
/// a backtick in it. Nothing was changed yet.
pub(super) fn check_way_back(
    saved: &Path,
    db: &TenantDatabase,
    routines: bool,
) -> Result<(), BackupError> {
    let name = db.name.as_str();
    let accepted = File::open(saved)
        .map_err(|e| BackupError::Io(e.kind().to_string()))
        .and_then(|mut dump| scan_dump_with(&mut dump, routines))
        .and_then(|scan| {
            if !scan.complete {
                return Err(BackupError::Incomplete);
            }
            check_dump_names(name, &scan.names, false)?;
            check_switches(name, &scan.switches)?;
            check_references(name, &scan.references)
        });
    accepted.map_err(|why| {
        BackupError::PreRestoreBackupFailed(format!(
            "it was written, but it could not be restored itself ({why})"
        ))
    })
}

/// The client call that says a restore has begun and empties the tenant's database. It has no input.
pub(super) fn clear_command(
    settings: &BackupSettings,
    db: &TenantDatabase,
    tenant: &TenantId,
) -> Result<ToolCommand, BackupError> {
    execute(settings, db, &script(tenant))
}

/// The client call after the load: the database is complete, and the tenant's.
pub(super) fn end_command(
    settings: &BackupSettings,
    db: &TenantDatabase,
) -> Result<ToolCommand, BackupError> {
    execute(settings, db, &restoring::end())
}

fn execute(
    settings: &BackupSettings,
    db: &TenantDatabase,
    sql: &str,
) -> Result<ToolCommand, BackupError> {
    let mut command = restore_command(settings, db)?;
    command.args.push(format!("--execute={sql}"));
    Ok(command)
}
