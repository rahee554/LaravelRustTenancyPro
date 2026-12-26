//! `tenant:copy` in an application on SQLite only: the central tables are a SQLite file too, so the
//! journal, the switch and the copied files run here without a server, wired the way the guide
//! says.
//!
//! `cargo test --features sqlite,mysql --test copy_sqlite`

#![cfg(all(feature = "sqlite", feature = "mysql"))]

use std::path::{Path, PathBuf};

use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::container::Registrar;
use laravel::db::{self, AssertSqlSafe, Migrations};
use laravel::testing::MakesConsoleRequests;
use laravel_database::db::migrations::Migrator;
use laravel_rust_tenancy_pro::backend::TenancyBackend;
use laravel_rust_tenancy_pro::middleware::{InitializeTenancy, TenantConnection, TenantEngine};
use laravel_rust_tenancy_pro::migrations::central_migrations;
use laravel_rust_tenancy_pro::module_store::TenancyModules;
use laravel_rust_tenancy_pro::plan::Target;
use laravel_rust_tenancy_pro::resolver::{ResolverKind, build};
use laravel_rust_tenancy_pro::sqlite::{SqliteDirectory, TenantFile};
use laravel_rust_tenancy_pro::{
    DatabaseName, ModuleCatalog, ModuleMigrations, ModuleSeeders, TenancyServiceProvider,
    TenantFolders, TenantId,
};

laravel::db::migrations!(fn move_migrations = "tests/fixtures/move_migrations");

/// `http`: whether the provider runs in front of the routes, which wires maintenance.
fn application(base: &Path, http: bool) -> laravel::Application {
    let tenants = base.join("tenants");
    std::fs::create_dir_all(&tenants).expect("a scratch folder");
    let options = SqliteOptions::new()
        .filename(base.join("central.sqlite"))
        .create_if_missing(true);
    let engine = TenantEngine::sqlite(SqliteDirectory::new(&tenants).expect("a directory"));
    let modules = TenancyModules::new(
        ModuleCatalog::new([]).expect("core only"),
        ModuleMigrations::new().register("core", move_migrations),
        ModuleSeeders::new(),
    )
    .with_backend();
    let resolver = build(ResolverKind::Domain, "");
    let step = InitializeTenancy::new(resolver, modules.backend(), modules.loader(), "X-Org");
    let tenancy = TenantConnection::from_config(&Default::default())
        .expect("limits")
        .with_engine(engine.clone());
    laravel::Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("SESSION_DRIVER", "database")
        .with_config(move |config, _| {
            let central = ConnectionConfig::sqlite(options);
            config
                .database
                .connections
                .insert("central".into(), central);
            config.database.default = "central".into();
        })
        .with_providers(move |providers| {
            let provider = TenancyServiceProvider::new();
            providers.add(if http {
                provider.with_http(step, tenancy)
            } else {
                provider
            });
        })
        .with_services(move |app: &mut Registrar| {
            app.instance(TenantFolders::new(&tenants));
            if !http {
                app.instance(engine);
            }
            modules.register(app);
        })
        .create()
}

async fn central(sql: &str) {
    db::connection("central")
        .expect("the central connection")
        .query(AssertSqlSafe(sql.to_owned()))
        .statement()
        .await
        .expect("a central statement");
}

/// The tenant `acme` with a migrated file, some rows and a stored file.
async fn acme(base: &Path) {
    let mut set = Migrations::default();
    set.add(central_migrations());
    Migrator {
        connection: db::connection("central").expect("the central connection"),
        migrations: &set,
    }
    .migrate(|_| {})
    .await
    .expect("central migrations");
    central(
        "INSERT INTO tenants (id, name, \"database\", status, database_mode, db_engine, \
         provisioning) VALUES ('acme', 'Acme', 'tenant_acme', 'active', 'dedicated', 'sqlite', 0)",
    )
    .await;
    central("INSERT INTO domains (domain, tenant_id) VALUES ('acme.test', 'acme')").await;
    central("INSERT INTO tenant_types (tenant_id, type_key, set_by) VALUES ('acme', 'shop', 'me')")
        .await;
    central(
        "INSERT INTO tenant_module_exceptions (tenant_id, module_key, set_by) \
         VALUES ('acme', 'blog', 'me')",
    )
    .await;
    let directory = SqliteDirectory::new(&base.join("tenants")).expect("a directory");
    let id = TenantId::new("acme").expect("an id");
    directory.create_folder(&id).expect("a folder");
    let name = DatabaseName::new("tenant_acme").expect("a name");
    let file = TenantFile::for_tenant(&directory, &id, &name).expect("a file path");
    std::fs::write(file.path(), b"").expect("an empty file");
    let backend = laravel::resolve::<dyn TenancyBackend>()
        .await
        .expect("the backend");
    let target = Target::Tenant("acme".into());
    let names = backend.expected_migrations(&target).await.expect("names");
    backend
        .apply_migrations(&target, &names)
        .await
        .expect("migrated");
    let conn = rusqlite::Connection::open(file.path()).expect("the file");
    conn.execute_batch(
        "INSERT INTO people (id, name) VALUES (1, 'Ada'), (7, 'Žofie 🦀');
         INSERT INTO sessions VALUES ('s1', 'who');",
    )
    .expect("rows");
    let logo = base.join("tenants/acme/files/img");
    std::fs::create_dir_all(&logo).expect("a folder");
    std::fs::write(logo.join("logo.svg"), "<svg/>").expect("a file");
}

fn below(folder: &Path, end: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(below(&path, end));
        } else if path.extension().is_some_and(|found| found == end) {
            out.push(path);
        }
    }
    out
}

const COPY: &str = "tenant:copy acme beta --domain=beta.test --with-files";

#[laravel::test]
async fn a_tenant_is_copied_with_its_files_only_when_visitors_can_be_stopped() {
    let base = std::env::temp_dir().join(format!("tp-copy-sqlite-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let tenants = base.join("tenants");

    let without = application(&base, false);
    without.scope(async || acme(&base).await).await;
    for command in [COPY.to_owned(), format!("{COPY} --dry-run")] {
        without
            .command(&command)
            .await
            .assert_failed()
            .assert_error_output_contains("with_http(resolver, tenancy)");
        assert!(!tenants.join("beta").exists(), "something was made");
    }
    drop(without);

    let app = application(&base, true);
    // The record of `acme` names a database that says it is another tenant's.
    let original = &below(&tenants.join("acme"), "sqlite")[0];
    let mark = |sql: &str| {
        let conn = rusqlite::Connection::open(original).expect("the original");
        conn.execute_batch(sql).expect("a mark");
    };
    mark(
        "CREATE TABLE tenancy_identity (id BIGINT NOT NULL PRIMARY KEY, \
         tenant_id VARCHAR(64) NOT NULL); INSERT INTO tenancy_identity VALUES (1, 'other');",
    );
    app.command(COPY)
        .await
        .assert_failed()
        .assert_error_output_contains("another tenant's");
    assert!(!tenants.join("beta").exists(), "something was made");
    mark("UPDATE tenancy_identity SET tenant_id = 'acme'");

    app.command(&format!("{COPY} --dry-run"))
        .await
        .assert_successful()
        .assert_output_contains("1 stored files, 6 bytes");
    assert!(!tenants.join("beta").exists(), "a dry run made something");
    app.command(COPY).await.assert_successful();
    app.command("tenant:convert beta --status")
        .await
        .assert_successful()
        .assert_output_contains("Copy of tenant acme as beta");
    app.command(COPY).await.assert_failed();

    let logo = tenants.join("beta/files/img/logo.svg");
    assert_eq!(std::fs::read(logo).expect("the file"), b"<svg/>");
    let left: Vec<_> = std::fs::read_dir(tenants.join("beta"))
        .expect("the new folder")
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("copying-"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
    let files = below(&tenants.join("beta/database"), "sqlite");
    assert_eq!(files.len(), 1, "{files:?}");
    let conn = rusqlite::Connection::open(&files[0]).expect("the copy");
    let count = |table: &str| -> i64 {
        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .expect("a count")
    };
    assert_eq!((count("people"), count("sessions")), (2, 0));
    let marks: (i64, String) = conn
        .query_row(
            "SELECT COUNT(*), MAX(tenant_id) FROM tenancy_identity",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("the copy is marked");
    assert_eq!(marks, (1, "beta".to_owned()), "its own mark, not acme's");
    let central = rusqlite::Connection::open(base.join("central.sqlite")).expect("central");
    let one = |sql: &str| -> String {
        central
            .query_row(sql, [], |row| row.get(0))
            .expect("a copied central row")
    };
    assert_eq!(
        (
            one("SELECT type_key FROM tenant_types WHERE tenant_id = 'beta'"),
            one("SELECT module_key FROM tenant_module_exceptions WHERE tenant_id = 'beta'"),
        ),
        ("shop".to_owned(), "blog".to_owned())
    );
    let (status, name): (String, String) = central
        .query_row(
            "SELECT status, name FROM tenants WHERE id = 'beta'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("the new record");
    assert_eq!((status.as_str(), name.as_str()), ("inactive", "Acme"));
    drop((app, conn, central));
    let _ = std::fs::remove_dir_all(&base);
}
