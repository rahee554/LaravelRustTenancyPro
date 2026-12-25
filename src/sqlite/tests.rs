//! Pure checks, and the letter-case collision. Other filesystem behaviour is tested in
//! `tests/sqlite_isolation.rs`.

use std::path::Path;

use super::{SqliteDirectory, SqliteError, TenantFile, main_file_matches};
use crate::tenant::DatabaseName;

#[test]
fn relative_directory_is_refused() {
    let error = SqliteDirectory::new(Path::new("relative/dir")).unwrap_err();
    assert_eq!(error, SqliteError::DirectoryNotAbsolute);
}

#[test]
fn hostile_database_names_never_reach_a_file_name() {
    for name in ["../escape", "a/b", "a\\b", "a.b", "", "mysql"] {
        assert!(DatabaseName::new(name).is_err(), "accepted {name:?}");
    }
}

/// On a case-insensitive filesystem (Windows, macOS) `Tenant_A` and `tenant_a` are one file. The
/// second name must be refused, never served the first tenant's data.
#[test]
fn a_name_differing_only_in_letter_case_never_opens_another_tenants_file() {
    let scratch = std::env::temp_dir().join(format!("tp_sqlite_case_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();
    let dir = SqliteDirectory::flat(&scratch).unwrap();
    std::fs::write(dir.path().join("tenant_a.sqlite"), b"").unwrap();

    let exact = TenantFile::new(&dir, &DatabaseName::new("tenant_a").unwrap()).is_ok();
    let other = TenantFile::new(&dir, &DatabaseName::new("Tenant_A").unwrap());
    // Accepted only where it is a different file, which does not exist yet.
    let safe = match &other {
        Ok(file) => !file.path().exists(),
        Err(error) => *error == SqliteError::OutsideDirectory,
    };
    let _ = std::fs::remove_dir_all(&scratch);
    assert!(exact);
    assert!(safe, "{other:?}");
}

#[test]
fn main_file_must_match_exactly() {
    let expected = Path::new("/var/tenants/tenant_acme.sqlite");
    assert!(main_file_matches(
        "/var/tenants/tenant_acme.sqlite",
        expected
    ));
    assert!(!main_file_matches("", expected));
    assert!(!main_file_matches(
        "/var/tenants/tenant_other.sqlite",
        expected
    ));
    assert!(!main_file_matches(
        "/var/tenants/tenant_acme.sqlite-x",
        expected
    ));
}

#[test]
fn errors_carry_no_path_text() {
    let text = SqliteError::OutsideDirectory.to_string();
    assert!(!text.contains('/') && !text.contains('\\'));
}
