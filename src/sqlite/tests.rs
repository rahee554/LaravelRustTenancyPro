//! Pure checks that need no filesystem. Filesystem behaviour is verified at build time.

use std::path::Path;

use super::{SqliteDirectory, SqliteError, main_file_matches};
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
