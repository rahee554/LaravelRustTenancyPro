//! The demo's mark on everything it makes. The mark, not the name, decides what the demo may write
//! to, restore over or drop: something with the right name and no mark belongs to someone else.
//!
//! - A folder has a file [`MARKER`] with the tenant's id.
//! - A MySQL database has a table [`OWNER_TABLE`] with the tenant's id, and a PostgreSQL database
//!   and login a comment (`mysql`, `postgres`).

use std::path::Path;

use laravel::db::{self, AssertSqlSafe};

use super::open::DemoState;
use super::roster::{CONNECTION, Member, member};
use crate::central_console::directory::ConsoleEngine;

/// The mark in a tenant's folder.
pub(super) const MARKER: &str = ".tenancy-pro-demo";

/// The mark in a MySQL database.
pub(super) const OWNER_TABLE: &str = "tenancy_pro_demo_owner";

/// The mark on a PostgreSQL database and login.
pub(super) fn comment(id: &str) -> String {
    format!("tenancy-pro-demo:{id}")
}

/// Whether the demo made this folder for the tenant.
fn is_marked(folder: &Path, id: &str) -> bool {
    std::fs::read_to_string(folder.join(MARKER)).is_ok_and(|text| text.trim() == id)
}

/// A folder without a mark may only be taken when nothing is in it. An empty `probe` folder counts
/// as nothing: an earlier version of the demo left one behind.
fn is_empty(folder: &Path) -> std::io::Result<bool> {
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let leftover = entry.file_name() == "probe" && entry.file_type()?.is_dir();
        if !leftover || std::fs::read_dir(entry.path())?.next().is_some() {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Makes the tenant's folder and marks it, or refuses one that someone else made.
pub(super) fn claim_folder(folder: &Path, id: &str) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("its folder could not be made: {}", e.kind());
    match folder.symlink_metadata() {
        Ok(found) if !found.is_dir() => return Err("its folder is not a folder".to_owned()),
        Ok(_) if is_marked(folder, id) => return Ok(()),
        Ok(_) if is_empty(folder).map_err(failed)? => {}
        Ok(_) => {
            return Err(format!(
                "storage/tenants/{id} already has files the demo did not make; it was left alone"
            ));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir_all(folder).map_err(failed)?;
        }
        Err(e) => return Err(failed(e)),
    }
    // Test data never belongs in the application's repository.
    std::fs::write(folder.join(".gitignore"), "*\n").map_err(failed)?;
    std::fs::write(folder.join(MARKER), format!("{id}\n")).map_err(failed)
}

/// Whether the member's folder carries the mark.
pub(super) fn folder_is_ours(state: &DemoState, member: &Member) -> bool {
    is_marked(&state.folders.folder(&member.id), member.id.as_str())
}

/// Whether the demo made this tenant: its registry has the tenant, and both the folder and, on a
/// server, the database carry the mark. Any error is a no.
pub(super) async fn made_by_demo(state: &DemoState, id: &str) -> bool {
    let Some(member) = member(id) else {
        return false;
    };
    let Ok(central) = db::connection(CONNECTION) else {
        return false;
    };
    let row = db::query!(central, "SELECT database FROM tenants WHERE id = {id}")
        .scalar::<String>()
        .await;
    let registered = matches!(row, Ok(Some(name)) if name == member.database.as_str());
    registered
        && folder_is_ours(state, &member)
        && (member.engine == ConsoleEngine::Sqlite || server_mark(state, &member).await)
}

/// Reads the mark as the tenant's own login.
async fn server_mark(state: &DemoState, member: &Member) -> bool {
    let (sql, mark) = match member.engine {
        ConsoleEngine::Postgres => (
            "SELECT shobj_description(oid, 'pg_database') FROM pg_database WHERE datname = current_database()".to_owned(),
            comment(member.id.as_str()),
        ),
        _ => (
            format!("SELECT tenant_id FROM {OWNER_TABLE}"),
            member.id.as_str().to_owned(),
        ),
    };
    let Ok(conn) = state.open(member) else {
        return false;
    };
    let found = conn.query(AssertSqlSafe(sql)).scalar::<String>().await;
    conn.close().await;
    matches!(found, Ok(Some(text)) if text == mark)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dir(std::path::PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            let name = format!("tenancy-pro-own-{}-{name}", std::process::id());
            let path = std::env::temp_dir().join(name);
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("a folder");
            Self(path)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_new_folder_is_made_and_marked_and_claimed_again() {
        let dir = Dir::new("new");
        let folder = dir.0.join("tenant1");
        claim_folder(&folder, "tenant1").expect("claimed");
        assert!(is_marked(&folder, "tenant1") && !is_marked(&folder, "tenant2"));
        std::fs::write(folder.join("data"), "x").expect("a file");
        claim_folder(&folder, "tenant1").expect("its own folder");
    }

    #[test]
    fn a_folder_with_someone_elses_files_is_left_alone() {
        let dir = Dir::new("foreign");
        for (id, inside) in [("tenant1", "notes.txt"), ("tenant2", "probe/kept.txt")] {
            let folder = dir.0.join(id);
            let file = folder.join(inside);
            std::fs::create_dir_all(file.parent().expect("a parent")).expect("a folder");
            std::fs::write(&file, "mine").expect("a file");
            assert!(claim_folder(&folder, id).is_err(), "{inside}");
            assert!(!folder.join(MARKER).exists(), "{inside}");
            assert_eq!(std::fs::read_to_string(&file).expect("still there"), "mine");
        }
    }

    #[test]
    fn a_folder_marked_for_another_tenant_is_refused() {
        let dir = Dir::new("other");
        let folder = dir.0.join("tenant1");
        claim_folder(&folder, "tenant2").expect("claimed");
        assert!(claim_folder(&folder, "tenant1").is_err());
    }

    #[test]
    fn the_empty_leftover_of_an_earlier_demo_is_taken_over() {
        let dir = Dir::new("leftover");
        let folder = dir.0.join("tenant1");
        std::fs::create_dir_all(folder.join("probe")).expect("a folder");
        claim_folder(&folder, "tenant1").expect("claimed");
    }
}
