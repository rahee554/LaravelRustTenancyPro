//! SQLite tenant files on a real temporary directory: no Docker, no server.
//!
//! Run with `cargo test --features sqlite`.
#![cfg(feature = "sqlite")]

use std::fs;
use std::path::PathBuf;

use laravel_rust_tenancy_pro::sqlite::{SqliteDirectory, SqliteError, TenantFile};
use laravel_rust_tenancy_pro::tenant::DatabaseName;

/// A fresh directory under the system temp dir, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!("tp_sqlite_{label}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create scratch dir");
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn name(value: &str) -> DatabaseName {
    DatabaseName::new(value).expect("valid database name")
}

#[test]
fn each_tenant_gets_its_own_file_inside_the_directory() {
    let scratch = Scratch::new("own");
    let dir = SqliteDirectory::new(&scratch.0).unwrap();
    let a = TenantFile::new(&dir, &name("tenant_a")).unwrap();
    let b = TenantFile::new(&dir, &name("tenant_b")).unwrap();
    assert_ne!(a.path(), b.path());
    assert_eq!(a.path().parent(), Some(dir.path()));
    assert_eq!(a.path().file_name().unwrap(), "tenant_a.sqlite");
}

#[test]
fn traversal_names_are_refused_before_any_path_is_built() {
    for hostile in [
        "../escape",
        "..",
        "a/../b",
        "a/b",
        r"a\b",
        "C:evil",
        "x.sqlite",
        "",
        "a\0b",
    ] {
        assert!(DatabaseName::new(hostile).is_err(), "accepted {hostile:?}");
    }
}

#[test]
fn missing_directory_and_file_directory_are_refused() {
    let scratch = Scratch::new("dirs");
    let missing = scratch.0.join("nope");
    assert!(matches!(
        SqliteDirectory::new(&missing),
        Err(SqliteError::DirectoryUnavailable(_))
    ));
    let file = scratch.0.join("plain");
    fs::write(&file, b"x").unwrap();
    assert!(SqliteDirectory::new(&file).is_err());
}

#[test]
fn a_directory_at_the_file_path_is_refused() {
    let scratch = Scratch::new("isdir");
    let dir = SqliteDirectory::new(&scratch.0).unwrap();
    fs::create_dir(dir.path().join("tenant_a.sqlite")).unwrap();
    assert_eq!(
        TenantFile::new(&dir, &name("tenant_a")).unwrap_err(),
        SqliteError::OutsideDirectory
    );
}

#[test]
fn an_existing_plain_file_is_accepted() {
    let scratch = Scratch::new("plain");
    let dir = SqliteDirectory::new(&scratch.0).unwrap();
    fs::write(dir.path().join("tenant_a.sqlite"), b"").unwrap();
    assert!(TenantFile::new(&dir, &name("tenant_a")).is_ok());
}

#[test]
fn a_symlink_to_a_file_outside_is_refused() {
    let scratch = Scratch::new("link");
    let outside = Scratch::new("link_outside");
    let target = outside.0.join("secret.sqlite");
    fs::write(&target, b"secret").unwrap();
    let dir = SqliteDirectory::new(&scratch.0).unwrap();
    let link = dir.path().join("tenant_a.sqlite");
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&target, &link).is_ok();
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_file(&target, &link).is_ok();
    if !made {
        // Creating a symlink needs a privilege some Windows hosts lack; nothing to assert then.
        return;
    }
    assert_eq!(
        TenantFile::new(&dir, &name("tenant_a")).unwrap_err(),
        SqliteError::OutsideDirectory
    );
}

#[test]
fn debug_output_shows_no_path() {
    let scratch = Scratch::new("debug");
    let dir = SqliteDirectory::new(&scratch.0).unwrap();
    let file = TenantFile::new(&dir, &name("tenant_a")).unwrap();
    let shown = format!("{dir:?} {file:?}");
    assert!(!shown.contains("tp_sqlite_") && !shown.contains("tenant_a"));
}

#[test]
fn windows_device_names_are_refused_on_every_os() {
    let scratch = Scratch::new("device");
    let dir = SqliteDirectory::new(&scratch.0).unwrap();
    for device in ["CON", "nul", "Aux", "prn", "COM1", "lpt9"] {
        // The identifier allow-list may already refuse the name; if it lets it through, the file
        // check must, because `CON.sqlite` opens the console device on Windows.
        if let Ok(database) = DatabaseName::new(device) {
            assert_eq!(
                TenantFile::new(&dir, &database).unwrap_err(),
                SqliteError::OutsideDirectory,
                "accepted {device:?}"
            );
        }
    }
    assert!(TenantFile::new(&dir, &name("console")).is_ok());
}
