//! Databases and database files that belong to no tenant. They are only named, never touched.

use laravel::db::Driver;

use super::central;
use super::report::Report;
use super::tenants::Row;
use super::wiring::Wiring;

/// How many names one finding lists.
const SHOWN: usize = 20;

/// `names` without the tenants' and central databases and the server's own.
pub(super) fn unowned(names: Vec<String>, tenants: &[String], central: &str) -> Vec<String> {
    const SYSTEM: [&str; 5] = [
        "information_schema",
        "mysql",
        "performance_schema",
        "sys",
        "postgres",
    ];
    names
        .into_iter()
        .filter(|name| {
            !SYSTEM
                .iter()
                .copied()
                .chain([central])
                .chain(tenants.iter().map(String::as_str))
                .any(|own| own.eq_ignore_ascii_case(name))
        })
        .collect()
}

/// Databases on the central server, as far as its account can see them.
pub(super) async fn databases(report: &mut Report, wiring: &Wiring, tenants: &[String]) {
    let (Some(admin), Some(conn)) = (&wiring.admin, central::connection()) else {
        return;
    };
    let list = match conn.driver() {
        Driver::MySql | Driver::MariaDb => {
            "SELECT CAST(SCHEMA_NAME AS CHAR) AS name FROM information_schema.SCHEMATA"
        }
        Driver::Postgres => {
            "SELECT CAST(datname AS TEXT) AS name FROM pg_database WHERE NOT datistemplate"
        }
        _ => return,
    };
    let Ok(rows) = conn.query(list).select().await else {
        report.skip("server", "the server's databases cannot be listed");
        return;
    };
    let names = rows
        .iter()
        .filter_map(|r| r.try_get::<String>("name").ok())
        .collect();
    let extra = unowned(names, tenants, admin.central_database());
    if !extra.is_empty() {
        report.warn(
            "server",
            format!("databases that belong to no tenant: {}", shown(&extra)),
            "they may be another application's; remove only those you know are left over",
        );
    }
}

fn shown(names: &[String]) -> String {
    let first: Vec<String> = names
        .iter()
        .take(SHOWN)
        .map(|n| n.escape_debug().to_string())
        .collect();
    match names.len().saturating_sub(SHOWN) {
        0 => first.join(", "),
        rest => format!("{} (and {rest} more)", first.join(", ")),
    }
}

/// Whether the folder holds anything but the lock files the migrations leave behind.
#[cfg(feature = "sqlite")]
pub(super) fn holds_data(folder: &std::path::Path) -> bool {
    std::fs::read_dir(folder).is_ok_and(|mut files| {
        files.any(|file| {
            !file.is_ok_and(|f| f.file_name().to_string_lossy().ends_with(".migrate-lock"))
        })
    })
}

/// SQLite files in the tenant folder of an id no tenant has (the default folder layout only).
pub(super) async fn folders(report: &mut Report, wiring: &Wiring, rows: &[Row]) {
    #[cfg(feature = "sqlite")]
    if wiring
        .engines()
        .is_some_and(|engines| engines.get(crate::pool::ConnectionEngine::Sqlite).is_some())
        && let Ok(folders) = laravel::resolve::<crate::tenant_folder::TenantFolders>().await
        && let Ok(entries) = std::fs::read_dir(folders.base())
    {
        let extra: Vec<String> = entries
            .flatten()
            .filter(|entry| holds_data(&entry.path().join("database")))
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| !rows.iter().any(|row| row.id == *name))
            .collect();
        if !extra.is_empty() {
            report.warn(
                "folders",
                format!("database files of no tenant: {}", shown(&extra)),
                "keep a copy, then remove those you know are left over",
            );
        }
    }
    #[cfg(not(feature = "sqlite"))]
    let _ = (report, wiring, rows);
}
