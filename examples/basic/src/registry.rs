//! The central registry: the tenancy backend (host to tenant id) and the tenant loader (id to
//! record), both read from the central sqlite database.

use std::fmt::Display;

use laravel::db::{self, Connection};
use laravel_rust_tenancy_pro::backend::{BackendError, BackendResult, BoxFuture};
use laravel_rust_tenancy_pro::domain::Domain;
use laravel_rust_tenancy_pro::plan::Target;
use laravel_rust_tenancy_pro::queue::TenantLoader;
use laravel_rust_tenancy_pro::{DatabaseName, Secret, TenancyBackend, Tenant, TenantDatabase, TenantId, TenantStatus};

/// Reads tenants and domains from the central database.
#[derive(Clone, Copy, Debug, Default)]
pub struct Registry;

fn be(error: impl Display) -> BackendError {
    BackendError::new(error.to_string())
}

/// The central connection, named explicitly: the default connection is a fail-closed sentinel
/// outside a tenant scope.
pub fn central() -> laravel::Result<Connection> {
    db::connection(&laravel::config().database.default)
}

impl TenancyBackend for Registry {
    fn tenant_for_domain<'a>(&'a self, domain: &'a Domain) -> BoxFuture<'a, BackendResult<Option<String>>> {
        Box::pin(async move {
            let conn = central().map_err(be)?;
            let host = domain.as_str().to_owned();
            let row = db::query!(conn, "SELECT tenant_id FROM domains WHERE domain = {host}")
                .select_one()
                .await
                .map_err(be)?;
            row.map(|r| r.try_get::<String>("tenant_id").map_err(be)).transpose()
        })
    }

    fn tenant_ids(&self) -> BoxFuture<'_, BackendResult<Vec<String>>> {
        Box::pin(async move {
            let conn = central().map_err(be)?;
            let rows = db::query!(conn, "SELECT id FROM tenants ORDER BY id").select().await.map_err(be)?;
            rows.iter().map(|r| r.try_get::<String>("id").map_err(be)).collect()
        })
    }

    fn expected_migrations<'a>(&'a self, _target: &'a Target) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn recorded_migrations<'a>(&'a self, _target: &'a Target) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn pending_seeders<'a>(&'a self, _target: &'a Target) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn apply_migrations<'a>(&'a self, _target: &'a Target, _pending: &'a [String]) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async { Err(BackendError::new("this example migrates through src/migrations.rs")) })
    }
}

impl TenantLoader for Registry {
    fn load<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, BackendError>> {
        Box::pin(async move {
            let conn = central().map_err(be)?;
            let key = id.as_str().to_owned();
            let row = db::query!(conn, "SELECT status, db_name FROM tenants WHERE id = {key}")
                .select_one()
                .await
                .map_err(be)?;
            let Some(row) = row else { return Ok(None) };
            let status: String = row.try_get("status").map_err(be)?;
            let db_name: String = row.try_get("db_name").map_err(be)?;
            // `with_sqlite_directory` turns the database name into the tenant's sqlite file; the
            // host, user and password are unused for SQLite.
            let database = TenantDatabase::new("127.0.0.1", DatabaseName::new(db_name).map_err(be)?, "sqlite", Secret::new(""));
            Ok(Some(Tenant {
                id: id.clone(),
                status: status.parse::<TenantStatus>().map_err(be)?,
                database,
            }))
        })
    }
}
