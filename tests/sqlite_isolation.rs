//! SQLite tenant files on a real temporary directory: no Docker, no server.
//!
//! Run with `cargo test --features sqlite`.
#![cfg(feature = "sqlite")]

use std::fs;
use std::path::PathBuf;

use laravel_rust_tenancy_pro::sqlite::{SqliteDirectory, SqliteError, TenantFile};
use laravel_rust_tenancy_pro::tenant::{DatabaseName, TenantId};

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
    let dir = SqliteDirectory::flat(&scratch.0).unwrap();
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
    let dir = SqliteDirectory::flat(&scratch.0).unwrap();
    fs::create_dir(dir.path().join("tenant_a.sqlite")).unwrap();
    assert_eq!(
        TenantFile::new(&dir, &name("tenant_a")).unwrap_err(),
        SqliteError::OutsideDirectory
    );
}

#[test]
fn an_existing_plain_file_is_accepted() {
    let scratch = Scratch::new("plain");
    let dir = SqliteDirectory::flat(&scratch.0).unwrap();
    fs::write(dir.path().join("tenant_a.sqlite"), b"").unwrap();
    assert!(TenantFile::new(&dir, &name("tenant_a")).is_ok());
}

#[test]
fn a_symlink_to_a_file_outside_is_refused() {
    let scratch = Scratch::new("link");
    let outside = Scratch::new("link_outside");
    let target = outside.0.join("secret.sqlite");
    fs::write(&target, b"secret").unwrap();
    let dir = SqliteDirectory::flat(&scratch.0).unwrap();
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
    let dir = SqliteDirectory::flat(&scratch.0).unwrap();
    let file = TenantFile::new(&dir, &name("tenant_a")).unwrap();
    let shown = format!("{dir:?} {file:?}");
    assert!(!shown.contains("tp_sqlite_") && !shown.contains("tenant_a"));
}

#[test]
fn windows_device_names_are_refused_on_every_os() {
    let scratch = Scratch::new("device");
    let dir = SqliteDirectory::flat(&scratch.0).unwrap();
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

fn id(value: &str) -> TenantId {
    TenantId::new(value).expect("valid tenant id")
}

#[test]
fn by_default_the_file_is_in_the_tenants_own_folder() {
    let scratch = Scratch::new("folders");
    let dir = SqliteDirectory::new(&scratch.0).unwrap();
    // Two tenants whose records name the same database still have two files.
    let a = TenantFile::for_tenant(&dir, &id("a"), &name("shop")).unwrap();
    let b = TenantFile::for_tenant(&dir, &id("b"), &name("shop")).unwrap();
    assert_ne!(a.path(), b.path());
    assert_eq!(a.path(), dir.path().join("a/database/shop.sqlite"));
    dir.create_folder(&id("a")).unwrap();
    dir.create_folder(&id("a")).unwrap();
    assert!(a.path().parent().unwrap().is_dir());
    assert!(!b.path().parent().unwrap().exists(), "only a's folder");
    fs::write(a.path(), b"").unwrap();
    assert!(TenantFile::for_tenant(&dir, &id("a"), &name("shop")).is_ok());
}

#[test]
fn a_file_by_name_alone_is_refused_in_the_folder_layout() {
    let scratch = Scratch::new("byname");
    let dir = SqliteDirectory::new(&scratch.0).unwrap();
    let error = TenantFile::new(&dir, &name("tenant_a")).unwrap_err();
    assert_eq!(error, SqliteError::NeedsTenant);
    // The flat layout has no folder per tenant, whatever the id.
    let flat = SqliteDirectory::flat(&scratch.0).unwrap();
    let file = TenantFile::for_tenant(&flat, &id("a"), &name("tenant_a")).unwrap();
    assert_eq!(file.path(), flat.path().join("tenant_a.sqlite"));
    assert_ne!(dir.identity(), flat.identity());
}

#[test]
fn device_names_and_non_directories_are_refused_in_the_folder_layout() {
    let scratch = Scratch::new("folderkind");
    let dir = SqliteDirectory::new(&scratch.0).unwrap();
    if let Ok(device) = DatabaseName::new("CON") {
        assert_eq!(
            TenantFile::for_tenant(&dir, &id("a"), &device).unwrap_err(),
            SqliteError::OutsideDirectory
        );
    }
    fs::write(dir.path().join("a"), b"a file where the folder should be").unwrap();
    fs::create_dir_all(dir.path().join("b")).unwrap();
    fs::write(dir.path().join("b/database"), b"the same one level down").unwrap();
    for tenant in ["a", "b"] {
        assert_eq!(
            TenantFile::for_tenant(&dir, &id(tenant), &name("x")).unwrap_err(),
            SqliteError::OutsideDirectory
        );
        assert!(dir.create_folder(&id(tenant)).is_err());
    }
}

/// `a` is a link to `b`: tenant a would open, or create, its file in b's folder.
#[test]
fn a_tenant_folder_that_is_a_link_to_another_tenants_is_refused() {
    let scratch = Scratch::new("folderlink");
    let dir = SqliteDirectory::new(&scratch.0).unwrap();
    dir.create_folder(&id("b")).unwrap();
    let (target, link) = (dir.path().join("b"), dir.path().join("a"));
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&target, &link).is_ok();
    // A junction needs no privilege on Windows, so this case always runs there.
    #[cfg(windows)]
    let made = {
        let plain = |p: &std::path::Path| p.to_string_lossy().replace(r"\\?\", "");
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J", &plain(&link), &plain(&target)])
            .output()
            .is_ok_and(|out| out.status.success())
    };
    assert!(made, "the link was made");
    for exists in [false, true] {
        if exists {
            fs::write(target.join("database/shop.sqlite"), b"b's data").unwrap();
        }
        assert_eq!(
            TenantFile::for_tenant(&dir, &id("a"), &name("shop")).unwrap_err(),
            SqliteError::OutsideDirectory,
            "file exists: {exists}"
        );
    }
    assert_eq!(
        dir.create_folder(&id("a")),
        Err(SqliteError::OutsideDirectory)
    );
}
