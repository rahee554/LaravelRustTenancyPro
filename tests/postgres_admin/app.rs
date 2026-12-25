//! The application of `postgres_admin_live.rs`, its scratch objects and their cleanup.

use laravel::config::database::{ConnectionConfig, PostgresOptions};
use laravel::container::{Inject, Registrar};
use laravel::db::Migrations;
use laravel_database::db::migrations::Migrator;
use laravel_rust_tenancy_pro::middleware::{ConnectionSettings, TenantEngine};
use laravel_rust_tenancy_pro::migrations::central_migrations;
use laravel_rust_tenancy_pro::ops::admin::TenantAdmin;
use laravel_rust_tenancy_pro::postgres::{
    PostgresAdminSettings, PostgresConnectionSettings, PostgresTenancy, split_pg_endpoint,
};
use laravel_rust_tenancy_pro::{ModuleCatalog, ModuleMigrations};

use crate::support::{Server, check, connection, number, run, url};

pub const CENTRAL_DB: &str = "tp_pa_central";
pub const CENTRAL: &str = "central";
pub const ADMIN: &str = "tp_pa_admin";
/// The administrator of the limited run: `CREATEDB` and `CREATEROLE`, no superuser.
const DBA: &str = "tp_pa_dba";
pub const SETUP: &str = "tp_pa_setup";
pub const PREFIX: &str = "tp_pa_t_";
/// Every scratch tenant database ends in one of these.
pub const NAMES: [&str; 9] = [
    "a", "b", "r1", "r2", "r3", "crash", "taken", "seal", "other",
];

laravel::db::migrations!(pub fn core_migrations = "tests/fixtures/tenant_migrations");

/// The password as the server knows it: the URL writes it percent-encoded.
fn decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let pair = (bytes[at] == b'%')
            .then(|| raw.get(at + 1..at + 3))
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match pair {
            Some(byte) => {
                out.push(byte);
                at += 3;
            }
            None => {
                out.push(bytes[at]);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Functions that answer for the unqualified form of a call the administrator makes. Each raises,
/// so a run that reached one fails.
const PLANTED: [(&str, &str); 3] = [
    ("public.hashtextextended(text, integer)", "bigint"),
    ("public.shobj_description(oid, text)", "text"),
    ("public.acldefault(text, oid)", "aclitem[]"),
];

/// The admin connection with typed options, which the package's admin requires. The limited
/// administrator has the URL's password.
pub fn typed(server: &Server, limited: bool) -> Option<PostgresOptions> {
    let (host, port) = split_pg_endpoint(&server.endpoint).ok()?;
    Some(
        PostgresOptions::new()
            .host(host)
            .port(port)
            .username(if limited {
                DBA.to_owned()
            } else {
                decode(&server.user())
            })
            .password(decode(&server.password))
            .database(server.database.clone())
            .ssl_mode(server.ssl_mode),
    )
}

pub fn live_app() -> laravel::Application {
    build(false)
}

/// The same application with the limited administrator.
pub fn limited_app() -> laravel::Application {
    build(true)
}

fn build(limited: bool) -> laravel::Application {
    let server = url().and_then(|url| Server::parse(&url).ok());
    let live = server.is_some();
    let ssl = server.as_ref().map(|s| s.ssl_mode);
    laravel::Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(move |config, _| {
            let Some(server) = &server else { return };
            let Some(options) = typed(server, limited) else {
                return;
            };
            let c = &mut config.database.connections;
            c.insert(
                SETUP.into(),
                ConnectionConfig::new(server.url_for(&server.database)),
            );
            c.insert(
                CENTRAL.into(),
                ConnectionConfig::new(server.url_for(CENTRAL_DB)),
            );
            c.insert(ADMIN.into(), ConnectionConfig::postgres(options));
            config.database.default = CENTRAL.into();
        })
        .with_services(move |app: &mut Registrar| {
            if !live {
                return;
            }
            let timeouts = ConnectionSettings {
                acquire_timeout: std::time::Duration::from_secs(10).into(),
                idle_timeout: std::time::Duration::from_secs(30).into(),
            };
            let mut tenants = PostgresConnectionSettings::new(timeouts);
            if let Some(mode) = ssl {
                tenants = tenants.with_ssl_mode(mode);
            }
            app.instance(TenantEngine::postgres(tenants));
            let settings = PostgresAdminSettings::new(CENTRAL, CENTRAL_DB, ADMIN, tenants)
                .with_database_prefix(PREFIX);
            PostgresTenancy::new(
                settings,
                ModuleCatalog::new([]).expect("core only"),
                ModuleMigrations::new().register("core", core_migrations),
            )
            .register(app)
            .expect("one stack");
        })
        .create()
}

pub async fn admin() -> Result<Inject<dyn TenantAdmin>, String> {
    laravel::resolve::<dyn TenantAdmin>()
        .await
        .map_err(|e| format!("resolving the admin: {e}"))
}

/// Makes the limited administrator. The error is fixed: the statement holds the password.
async fn make_dba(server: &Server) -> Result<(), String> {
    let password = decode(&server.password).replace('\'', "''");
    let sql = format!("CREATE ROLE {DBA} LOGIN CREATEDB CREATEROLE PASSWORD '{password}'");
    run(&connection(SETUP)?, &sql)
        .await
        .map_err(|_| "creating the limited administrator failed".to_owned())
}

/// Plants the functions in the admin connection's database and proves the trap works.
async fn plant() -> Result<(), String> {
    let setup = connection(SETUP)?;
    run(&setup, "REVOKE CREATE ON SCHEMA public FROM PUBLIC").await?;
    for (signature, returns) in PLANTED {
        let sql = format!(
            "CREATE OR REPLACE FUNCTION {signature} RETURNS {returns} LANGUAGE plpgsql \
             AS $planted$ BEGIN RAISE EXCEPTION 'planted function ran'; END $planted$"
        );
        run(&setup, &sql).await?;
    }
    let trapped = run(&setup, "SELECT hashtextextended('x'::text, 0)").await;
    check(trapped.is_err(), "the planted function does not answer")
}

/// Whether the server is PostgreSQL 15 or later, which the limited administrator needs.
pub async fn limited_supported() -> Result<bool, String> {
    let sql = "SELECT current_setting('server_version_num')::bigint";
    Ok(number(&connection(SETUP)?, sql).await? >= 150_000)
}

/// The central database and its tables. It stays open to `PUBLIC`; the first scenario closes it.
pub async fn prepare(server: &Server, limited: bool) -> Result<(), String> {
    if limited {
        make_dba(server).await?;
    }
    plant().await?;
    run(
        &connection(SETUP)?,
        &format!("CREATE DATABASE {CENTRAL_DB}"),
    )
    .await?;
    let mut set = Migrations::default();
    set.add(central_migrations());
    Migrator {
        connection: connection(CENTRAL)?,
        migrations: &set,
    }
    .migrate(|_| {})
    .await
    .map_err(|e| format!("central migrations: {e}"))?;
    Ok(())
}

/// Drops every scratch database, then every scratch role, by exact name.
pub async fn reset() {
    let Ok(setup) = connection(SETUP) else { return };
    laravel::db::manager().purge(CENTRAL);
    let databases = NAMES.iter().map(|name| format!("{PREFIX}{name}"));
    for db in databases.chain([CENTRAL_DB.to_owned()]) {
        let sql = format!("DROP DATABASE IF EXISTS \"{db}\" WITH (FORCE)");
        let _ = run(&setup, &sql).await;
    }
    for name in NAMES {
        for role in ["tr", "tq"] {
            let sql = format!("DROP ROLE IF EXISTS \"{role}_{PREFIX}{name}\"");
            let _ = run(&setup, &sql).await;
        }
    }
    for (signature, _) in PLANTED {
        let _ = run(&setup, &format!("DROP FUNCTION IF EXISTS {signature}")).await;
    }
    let _ = run(&setup, &format!("DROP ROLE IF EXISTS {DBA}")).await;
}
