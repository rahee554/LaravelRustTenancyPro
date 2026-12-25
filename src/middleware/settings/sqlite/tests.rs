//! The SQLite `tenant:<id>` config points at that tenant's own file, or is refused.

use std::fs;
use std::path::PathBuf;

use laravel::config::database::Source;
use laravel::time::ExactDuration;

use super::*;
use crate::pool::tests::tenant;
use crate::tenant::DatabaseName;

fn settings() -> ConnectionSettings {
    ConnectionSettings {
        acquire_timeout: ExactDuration::default(),
        idle_timeout: ExactDuration::default(),
    }
}

/// A fresh directory under the system temp dir, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!("tp_sqlcfg_{label}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create scratch dir");
        Self(path)
    }

    fn directory(&self) -> SqliteDirectory {
        SqliteDirectory::flat(&self.0).expect("scratch dir is a directory")
    }

    /// Creates the (empty) file of each named tenant database.
    fn with_files(self, databases: &[&str]) -> Self {
        for database in databases {
            fs::write(self.0.join(format!("{database}.sqlite")), b"").expect("create tenant file");
        }
        self
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sqlite_file(config: &ConnectionConfig) -> PathBuf {
    let Source::Sqlite(options) = &config.source else {
        panic!("expected typed SQLite options");
    };
    assert!(
        !options.in_memory,
        "a tenant is never an in-memory database"
    );
    assert!(!options.create_if_missing, "a missing file is not created");
    options.filename.clone()
}

#[test]
fn each_tenant_gets_a_connection_to_its_own_file() {
    let scratch = Scratch::new("own").with_files(&["tenant_a", "tenant_b"]);
    let dir = scratch.directory();
    let a = settings()
        .sqlite_connection_config(&dir, &tenant("a"), 4)
        .unwrap();
    let b = settings()
        .sqlite_connection_config(&dir, &tenant("b"), 4)
        .unwrap();
    assert_eq!(a.max_connections, 4);
    let (file_a, file_b) = (sqlite_file(&a), sqlite_file(&b));
    assert_eq!(file_a, dir.path().join("tenant_a.sqlite"));
    assert_eq!(file_b, dir.path().join("tenant_b.sqlite"));
    assert_ne!(file_a, file_b);
    assert!(file_a.is_absolute());
}

#[test]
fn debug_output_holds_no_path_and_no_password() {
    let scratch = Scratch::new("debug").with_files(&["tenant_a"]);
    let config = settings()
        .sqlite_connection_config(&scratch.directory(), &tenant("a"), 2)
        .unwrap();
    let debug = format!("{config:?}");
    assert!(!debug.contains("tp_sqlcfg_"), "{debug}");
    assert!(!debug.contains("tenant_a"), "{debug}");
    assert!(!debug.contains("pool-test-password"), "{debug}");
}

#[test]
fn a_path_that_is_not_a_plain_file_in_the_directory_is_refused() {
    let scratch = Scratch::new("isdir").with_files(&["tenant_b"]);
    let dir = scratch.directory();
    fs::create_dir(dir.path().join("tenant_a.sqlite")).unwrap();
    let err = settings()
        .sqlite_connection_config(&dir, &tenant("a"), 2)
        .unwrap_err();
    assert_eq!(err, SqliteError::OutsideDirectory);
    assert!(!err.to_string().contains("tenant_a"));
    // The neighbour is unaffected.
    assert!(
        settings()
            .sqlite_connection_config(&dir, &tenant("b"), 2)
            .is_ok()
    );
}

#[test]
fn a_missing_file_is_refused_and_not_created() {
    let scratch = Scratch::new("missing");
    let dir = scratch.directory();
    let err = settings()
        .sqlite_connection_config(&dir, &tenant("a"), 2)
        .unwrap_err();
    assert_eq!(
        err,
        SqliteError::Io {
            operation: "open tenant file",
            kind: std::io::ErrorKind::NotFound,
        }
    );
    assert!(!dir.path().join("tenant_a.sqlite").exists());
}

#[test]
fn a_device_name_is_refused() {
    let scratch = Scratch::new("device");
    let dir = scratch.directory();
    for device in ["CON", "nul", "COM1"] {
        let Ok(name) = DatabaseName::new(device) else {
            continue;
        };
        let mut t = tenant("a");
        t.database.name = name;
        assert_eq!(
            settings()
                .sqlite_connection_config(&dir, &t, 2)
                .unwrap_err(),
            SqliteError::OutsideDirectory,
            "{device}"
        );
    }
}

#[test]
fn a_directory_that_vanished_is_refused() {
    let scratch = Scratch::new("gone");
    let dir = scratch.directory();
    fs::remove_dir_all(&scratch.0).unwrap();
    assert!(matches!(
        settings().sqlite_connection_config(&dir, &tenant("a"), 2),
        Err(SqliteError::DirectoryUnavailable(_))
    ));
}

#[test]
fn the_mysql_config_is_unchanged_by_the_sqlite_feature() {
    let config = settings().connection_config(&tenant("a"), 3).unwrap();
    let Source::MySql(options) = &config.source else {
        panic!("expected typed MySQL options");
    };
    assert_eq!(options.host, "127.0.0.1");
    assert_eq!(options.port, 3306);
    assert_eq!(options.database.as_deref(), Some("tenant_a"));
}
