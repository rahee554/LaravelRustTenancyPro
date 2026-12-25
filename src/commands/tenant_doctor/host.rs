//! This machine: the folders the crate writes to and the programs backup needs. Nothing is written
//! or started.

use std::ffi::OsStr;
use std::path::Path;

use super::report::Report;
use super::wiring::Wiring;
use crate::pool::ConnectionEngine;
use crate::tenant_folder::TenantFolders;

pub(super) async fn check(report: &mut Report, wiring: &Wiring) {
    if let Ok(folders) = laravel::resolve::<TenantFolders>().await {
        folder(
            report,
            "the tenant folder (storage/tenants)",
            folders.base(),
            false,
        );
    }
    if let Some(dir) = std::env::var_os("TENANCY_PRO_BACKUP_DIR").filter(|dir| !dir.is_empty()) {
        folder(report, "TENANCY_PRO_BACKUP_DIR", Path::new(&dir), true);
    }
    tools(report, wiring).await;
}

/// Write access is read from the permission bits (Unix only); trying it would change the folder.
pub(super) fn folder(report: &mut Report, name: &str, path: &Path, required: bool) {
    const AREA: &str = "folders";
    let fix = "create the folder and let the application's user write to it";
    match path.metadata() {
        Ok(meta) if !meta.is_dir() => report.fail(AREA, format!("{name} is not a folder"), fix),
        Ok(meta) if cfg!(unix) && meta.permissions().readonly() => {
            report.fail(AREA, format!("{name} is read only"), fix);
        }
        Ok(_) => report.ok(AREA, format!("{name} exists (writing is not tried)")),
        Err(_) if required => report.fail(AREA, format!("{name} does not exist"), fix),
        Err(_) => report.warn(AREA, format!("{name} does not exist yet"), fix),
    }
}

/// Whether `program` is a file, given as a path or found in `path`.
pub(super) fn find_program(program: &str, path: Option<&OsStr>, suffix: &str) -> bool {
    let names = [program.to_owned(), format!("{program}{suffix}")];
    if Path::new(program).components().count() > 1 {
        return names.iter().any(|name| Path::new(name).is_file());
    }
    path.is_some_and(|path| {
        std::env::split_paths(path).any(|dir| names.iter().any(|name| dir.join(name).is_file()))
    })
}

/// The programs `tenant:backup` starts for the engines served. SQLite needs none.
async fn tools(report: &mut Report, wiring: &Wiring) {
    let kinds = wiring.engines().map(|engines| engines.kinds());
    let mut needed: Vec<(&str, &str)> = Vec::new();
    for kind in kinds.into_iter().flatten() {
        needed.extend(match kind {
            ConnectionEngine::MySql | ConnectionEngine::MariaDb => [
                ("TENANCY_PRO_MYSQLDUMP", "mysqldump"),
                ("TENANCY_PRO_MYSQL", "mysql"),
            ],
            ConnectionEngine::Postgres => [
                ("TENANCY_PRO_PG_DUMP", "pg_dump"),
                ("TENANCY_PRO_PG_RESTORE", "pg_restore"),
            ],
            ConnectionEngine::Sqlite => continue,
        });
    }
    needed.sort_unstable();
    needed.dedup();
    let path = std::env::var_os("PATH");
    for (variable, default) in needed {
        let program = std::env::var(variable).unwrap_or_else(|_| default.to_owned());
        if find_program(&program, path.as_deref(), std::env::consts::EXE_SUFFIX) {
            report.ok("tools", format!("`{default}` is found"));
        } else {
            report.warn(
                "tools",
                format!("`{default}` is not found: tenant backup and restore will fail"),
                format!("install the client tools or set {variable} to the program"),
            );
        }
    }
}
