//! The central database: reachable, its tables, its migrations, and the kind of server.

use laravel::db::{self, Connection, Driver};

use super::report::Report;
use super::wiring::Wiring;
use crate::middleware::{TenantEngine, TenantEngines};
use crate::ops::check_target;
use crate::plan::Target;

const AREA: &str = "central";

/// Each central table with a read that fails when it is missing or may not be read.
const TABLES: [(&str, &str); 8] = [
    ("tenants", "SELECT 1 FROM tenants LIMIT 1"),
    ("domains", "SELECT 1 FROM domains LIMIT 1"),
    ("tenant_modules", "SELECT 1 FROM tenant_modules LIMIT 1"),
    (
        "tenant_seed_ledger",
        "SELECT 1 FROM tenant_seed_ledger LIMIT 1",
    ),
    ("tenant_deletions", "SELECT 1 FROM tenant_deletions LIMIT 1"),
    (
        "tenancy_maintenance",
        "SELECT 1 FROM tenancy_maintenance LIMIT 1",
    ),
    ("tenant_types", "SELECT 1 FROM tenant_types LIMIT 1"),
    (
        "tenant_module_exceptions",
        "SELECT 1 FROM tenant_module_exceptions LIMIT 1",
    ),
];

/// The central connection by name: outside a tenant the default connection refuses everything.
pub(super) fn connection() -> Option<Connection> {
    db::connection(&laravel::config().database.default).ok()
}

pub(super) async fn check(report: &mut Report, wiring: &Wiring) {
    let Some(conn) = connection() else {
        report.fail(
            AREA,
            "the central connection cannot be opened",
            "set DB_CONNECTION and DATABASE_URL to the central database",
        );
        return;
    };
    if conn.query("SELECT 1").select().await.is_err() {
        report.fail(
            AREA,
            "the central database does not answer",
            "check that the server runs, the database exists and the account may log in",
        );
        return;
    }
    report.ok(AREA, "the central database answers");
    tables(report, &conn).await;
    migrations(report, wiring).await;
    server_kind(report, &conn, wiring).await;
}

async fn tables(report: &mut Report, conn: &Connection) {
    let fix = format!(
        "run `migrate --database={}`",
        laravel::config().database.default
    );
    let mut all = true;
    for (table, read) in TABLES {
        if conn.query(read).select().await.is_err() {
            all = false;
            report.fail(
                AREA,
                format!("the table `{table}` is missing or cannot be read"),
                fix.clone(),
            );
        }
    }
    if all {
        report.ok(AREA, "the central tables exist");
    }
}

async fn migrations(report: &mut Report, wiring: &Wiring) {
    let Some(backend) = &wiring.backend else {
        report.skip(AREA, "migrations not checked: no TenancyBackend");
        return;
    };
    let fix = format!(
        "run `migrate --database={}`",
        laravel::config().database.default
    );
    match check_target(&**backend, Target::Central).await {
        Err(_) => report.fail(
            AREA,
            "the central migrations cannot be read",
            "run `tenancy:check`, which shows the driver's message",
        ),
        Ok(entry) if !entry.migrations.pending.is_empty() => report.fail(
            AREA,
            format!(
                "pending migrations: {}",
                entry.migrations.pending.join(", ")
            ),
            fix,
        ),
        Ok(_) => report.ok(AREA, "the central migrations are up to date"),
    }
}

/// A MariaDB server used with MySQL's SQL answers 500 on every tenant page. Looks at the central
/// server, which in the documented setup is the one of the tenants on the default engine. A tenant
/// that names its engine may be on another server, so only the default engine is compared.
async fn server_kind(report: &mut Report, conn: &Connection, wiring: &Wiring) {
    if !matches!(conn.driver(), Driver::MySql | Driver::MariaDb) {
        return;
    }
    let default = wiring.engines().map(TenantEngines::default_engine);
    if !matches!(default, Some(TenantEngine::MySql)) {
        return;
    }
    let rows = conn
        .query("SELECT CAST(VERSION() AS CHAR) AS version")
        .select()
        .await;
    let version = rows.ok().and_then(|rows| {
        rows.first()
            .and_then(|r| r.try_get::<String>("version").ok())
    });
    if version.is_some_and(|v| v.contains("MariaDB")) {
        report.fail(
            AREA,
            "the server is MariaDB but tenants on the default engine are opened with MySQL's SQL",
            "use DATABASE_URL=mariadb://.. and TenantConnection::with_mariadb(), or \
             TenantEngine::MariaDb as the default of TenantEngines",
        );
    }
}
