//! Backup and restore. A tenant's dump names only its own database, a restore refuses a dump of
//! another tenant's database, file names cannot escape the backup directory, and the dump command
//! never carries a password in its arguments.

use std::fs;
use std::path::{Path, PathBuf};

use laravel_rust_tenancy_pro::TenantStatus;
use laravel_rust_tenancy_pro::ops::backup::{
    BackupError, BackupSettings, backup_file_name, dump_command, path_in_dir,
};
use laravel_rust_tenancy_pro::ops::restore::{check_dump_names, resolve_inside, scan_text};

use super::support::{
    ACME, ACME_DB, DB_PASSWORD_ACME, DB_PASSWORD_GLOBEX, GLOBEX, GLOBEX_DB, database, tenant,
};

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("af-iso-backup-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn backup_file_names_are_per_tenant() {
    let acme = laravel_rust_tenancy_pro::TenantId::new(ACME).unwrap();
    let globex = laravel_rust_tenancy_pro::TenantId::new(GLOBEX).unwrap();
    assert_eq!(
        backup_file_name(&acme, 1_700_000_000),
        "acme-1700000000.sql"
    );
    assert_ne!(backup_file_name(&acme, 1), backup_file_name(&globex, 1));
}

#[test]
fn file_names_cannot_leave_the_backup_directory() {
    let dir = scratch("names");
    for escape in [
        "../globex-1.sql",
        "acme/../../globex-1.sql",
        "/etc/globex-1.sql",
        "C:globex-1.sql",
        "..\\globex-1.sql",
        "",
    ] {
        assert!(
            matches!(path_in_dir(&dir, escape), Err(BackupError::UnsafePath(_))),
            "leak: {escape:?} resolved outside the backup directory"
        );
    }
    let ok = path_in_dir(&dir, "acme-1.sql").expect("positive: plain name");
    assert_eq!(ok.parent(), Some(dir.as_path()));
}

#[test]
fn dump_names_only_the_tenants_own_database_and_keeps_the_password_out_of_argv() {
    let settings = BackupSettings::new(scratch("dump"));
    let db = database(GLOBEX_DB, DB_PASSWORD_GLOBEX);
    let cmd = dump_command(&settings, &db).expect("positive: dump command builds");

    assert_eq!(
        cmd.args.last().map(String::as_str),
        Some(GLOBEX_DB),
        "positive: globex's db"
    );
    assert!(
        !cmd.args.iter().any(|a| a.contains(ACME_DB)),
        "leak: acme's database in globex's dump"
    );
    assert!(
        !cmd.args.iter().any(|a| a.contains(DB_PASSWORD_GLOBEX)),
        "leak: password in argv (visible to other processes)"
    );
    assert!(
        !cmd.env.iter().any(|(k, _)| k == "MYSQL_PWD"),
        "leak: password in the environment (readable by other local processes)"
    );
    let password = cmd
        .client_password
        .as_ref()
        .expect("password for the private option file");
    assert_eq!(password.expose(), DB_PASSWORD_GLOBEX);
    assert!(
        !format!("{cmd:?}").contains(DB_PASSWORD_GLOBEX),
        "leak: the password is printed by Debug"
    );
}

#[test]
fn restore_refuses_a_dump_of_another_tenants_database() {
    let found = vec![ACME_DB.to_owned()];
    assert!(
        matches!(
            check_dump_names(GLOBEX_DB, &found, false),
            Err(BackupError::DatabaseMismatch { .. })
        ),
        "leak: acme's dump would restore into globex"
    );
    assert!(
        check_dump_names(GLOBEX_DB, &[], false).is_err(),
        "a dump with no database is refused"
    );
    assert!(
        check_dump_names(
            GLOBEX_DB,
            &[GLOBEX_DB.to_owned(), ACME_DB.to_owned()],
            false
        )
        .is_err(),
        "a dump naming two databases is refused"
    );
    assert!(
        check_dump_names(GLOBEX_DB, &[GLOBEX_DB.to_owned()], false).is_ok(),
        "positive: globex's own dump restores"
    );
}

#[test]
fn scanned_dump_of_acme_is_refused_for_globex_and_accepted_for_acme() {
    let dump = "-- MySQL dump\nCREATE DATABASE `tenant_acme`;\nUSE `tenant_acme`;\n\
                INSERT INTO `orders` VALUES (1);\n-- Dump completed on 2026-12-20 10:00:00\n";
    let scan = scan_text(dump).expect("dump scans");
    assert!(scan.complete, "the completion line is present");
    assert_eq!(scan.names, vec![ACME_DB.to_owned()]);
    assert!(
        check_dump_names(GLOBEX_DB, &scan.names, false).is_err(),
        "leak: acme dump accepted"
    );
    assert!(
        check_dump_names(ACME_DB, &scan.names, false).is_ok(),
        "positive: acme dump accepted"
    );
}

#[test]
fn a_file_that_resolves_outside_the_backup_directory_is_refused() {
    let base = scratch("resolve");
    let acme_dir = base.join("acme");
    let globex_dir = base.join("globex");
    fs::create_dir_all(&acme_dir).unwrap();
    fs::create_dir_all(&globex_dir).unwrap();
    let acme_file = acme_dir.join("acme.sql");
    let globex_file = globex_dir.join("globex.sql");
    fs::write(&acme_file, b"-- acme").unwrap();
    fs::write(&globex_file, b"-- globex").unwrap();

    assert!(
        resolve_inside(&acme_file, &acme_dir).is_ok(),
        "positive: own file"
    );
    assert!(
        matches!(
            resolve_inside(&globex_file, &acme_dir),
            Err(BackupError::UnsafePath(_))
        ),
        "leak: globex's backup opened through acme's directory"
    );
    let via_dotdot: &Path = &acme_dir.join("..").join("globex").join("globex.sql");
    assert!(
        matches!(
            resolve_inside(via_dotdot, &acme_dir),
            Err(BackupError::UnsafePath(_))
        ),
        "leak: .. escapes acme's directory"
    );
}

#[test]
fn tenant_database_name_is_fixed_per_tenant_record() {
    let acme = tenant(ACME, TenantStatus::Active);
    let globex = tenant(GLOBEX, TenantStatus::Active);
    assert_eq!(acme.database.name.as_str(), ACME_DB);
    assert_ne!(acme.database.name.as_str(), globex.database.name.as_str());
    assert!(!format!("{:?}", acme.database).contains(DB_PASSWORD_ACME));
}
