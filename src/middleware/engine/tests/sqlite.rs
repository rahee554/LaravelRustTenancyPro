//! SQLite engine behaviour of [`TenantEngine`](super::TenantEngine).

use std::fs;
use std::path::PathBuf;

use laravel::config::database::{SqliteJournalMode, SqliteOptions, SqliteSynchronous};

use super::*;

/// A fresh directory under the system temp dir, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!("tp_engine_{label}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create scratch dir");
        Self(path)
    }

    fn engine(&self) -> TenantEngine {
        TenantEngine::sqlite(SqliteDirectory::flat(&self.0).expect("scratch dir"))
    }

    fn touch(&self, database: &str) {
        fs::write(self.0.join(format!("{database}.sqlite")), b"").expect("create file");
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn sqlite_builds_the_tenant_file_and_never_mysql() {
    let scratch = Scratch::new("build");
    scratch.touch("tenant_eng_s");
    let engine = scratch.engine();
    assert_eq!(engine.kind(), ConnectionEngine::Sqlite);
    let config = engine
        .connection_config(&settings(), &tenant("eng-s"), 3)
        .unwrap();
    let Source::Sqlite(options) = &config.source else {
        panic!("a SQLite engine never builds a MySQL source");
    };
    assert!(!options.create_if_missing);
    assert_eq!(config.max_connections, 3);
    assert!(engine.serves(&config, &tenant("eng-s")));
    let debug = format!("{engine:?}");
    assert!(!debug.contains("tp_engine_"), "{debug}");
}

#[test]
fn a_missing_file_is_the_fixed_error_without_a_path() {
    let scratch = Scratch::new("missing");
    let err = scratch
        .engine()
        .connection_config(&settings(), &tenant("eng-gone"), 3)
        .unwrap_err();
    let text = err.to_string();
    assert_eq!(text, "tenant database settings are invalid");
    assert!(!text.contains("tp_engine_") && !text.contains("eng-gone"));
}

#[test]
fn engines_never_accept_each_others_registration() {
    let scratch = Scratch::new("cross");
    scratch.touch("tenant_eng_x");
    scratch.touch("tenant_eng_y");
    let sqlite = scratch.engine();
    let mysql = TenantEngine::MySql;
    let x = tenant("eng-x");

    let mysql_config = mysql.connection_config(&settings(), &x, 3).unwrap();
    let sqlite_config = sqlite.connection_config(&settings(), &x, 3).unwrap();
    assert!(!sqlite.serves(&mysql_config, &x), "MySQL served as SQLite");
    assert!(!mysql.serves(&sqlite_config, &x), "SQLite served as MySQL");

    // Another tenant's file, an in-memory database or a file outside the directory is not
    // this tenant's connection either.
    let y = sqlite
        .connection_config(&settings(), &tenant("eng-y"), 3)
        .unwrap();
    assert!(!sqlite.serves(&y, &x));
    let memory = ConnectionConfig::sqlite(SqliteOptions::new().filename(":memory:"));
    assert!(!sqlite.serves(&memory, &x));
    let elsewhere = std::env::temp_dir().join("tenant_eng_x.sqlite");
    let other = ConnectionConfig::sqlite(SqliteOptions::new().filename(elsewhere));
    assert!(!sqlite.serves(&other, &x));
}

/// Applies `change` to the SQLite options of `config`.
fn with_sqlite(
    mut config: ConnectionConfig,
    change: impl FnOnce(&mut SqliteOptions),
) -> ConnectionConfig {
    if let Source::Sqlite(options) = &mut config.source {
        change(options);
    }
    config
}

#[test]
fn sqlite_serves_only_the_exact_file_connection_it_builds() {
    let scratch = Scratch::new("full");
    scratch.touch("tenant_eng_f");
    scratch.touch("tenant_eng_g");
    let engine = scratch.engine();
    let f = tenant("eng-f");
    let exact = engine.connection_config(&settings(), &f, 3).unwrap();
    assert!(engine.serves(&exact, &f));
    let mut redirected = exact.clone();
    // The tenant's own file as the source, but writes go to another tenant's database.
    let g_file = scratch.0.join("tenant_eng_g.sqlite");
    redirected.write = Some(Endpoint::new(format!("sqlite://{}", g_file.display())));
    let mut reader = exact.clone();
    reader.read = Some(Endpoint::new("sqlite::memory:"));
    let rejected = [
        ("write endpoint", redirected),
        ("read endpoint", reader),
        ("init_sql", exact.clone().initialize("ATTACH 'x' AS y")),
        (
            "create_if_missing",
            with_sqlite(exact.clone(), |o| o.create_if_missing = true),
        ),
        (
            "read_only",
            with_sqlite(exact.clone(), |o| o.read_only = true),
        ),
        (
            "in_memory",
            with_sqlite(exact.clone(), |o| o.in_memory = true),
        ),
        (
            "shared_cache",
            with_sqlite(exact.clone(), |o| o.shared_cache = !o.shared_cache),
        ),
        (
            "journal_mode",
            with_sqlite(exact.clone(), |o| {
                o.journal_mode = Some(if o.journal_mode == Some(SqliteJournalMode::Off) {
                    SqliteJournalMode::Delete
                } else {
                    SqliteJournalMode::Off
                });
            }),
        ),
        (
            "synchronous",
            with_sqlite(exact.clone(), |o| {
                o.synchronous = Some(if o.synchronous == Some(SqliteSynchronous::Off) {
                    SqliteSynchronous::Full
                } else {
                    SqliteSynchronous::Off
                });
            }),
        ),
        (
            "foreign_keys",
            with_sqlite(exact.clone(), |o| o.foreign_keys = !o.foreign_keys),
        ),
        (
            "busy_timeout",
            with_sqlite(exact.clone(), |o| {
                o.busy_timeout = ExactDuration::from(std::time::Duration::from_millis(1));
            }),
        ),
        (
            "statement_cache_capacity",
            with_sqlite(exact.clone(), |o| o.statement_cache_capacity += 1),
        ),
        ("time_precision", {
            let mut c = exact.clone();
            c.time_precision = 2;
            c
        }),
        ("sticky", {
            let mut c = exact.clone();
            c.sticky = !c.sticky;
            c
        }),
        ("max_lifetime", {
            let mut c = exact.clone();
            c.max_lifetime = Some(ExactDuration::from(std::time::Duration::from_secs(1)));
            c
        }),
    ];
    for (what, config) in rejected {
        assert!(!engine.serves(&config, &f), "{what} must not be served");
    }
    // Another directory's engine does not serve this directory's file.
    let elsewhere = Scratch::new("full_other");
    elsewhere.touch("tenant_eng_f");
    assert!(!elsewhere.engine().serves(&exact, &f));
    assert!(!engine.same_as(&elsewhere.engine()));
    assert_eq!(
        engine.directory(),
        Some(scratch.0.canonicalize().unwrap().as_path())
    );
}
