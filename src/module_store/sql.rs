//! [`TenantModuleStore`] over `tenant_modules` with the query builder: MySQL, MariaDB,
//! PostgreSQL and SQLite. The rules for tenants are in `rules.rs`.

use std::collections::BTreeMap;
use std::sync::Arc;

use laravel::db::{self, Connection, Values, col};

use super::{rules, types};
use crate::backend::{BackendError, BackendResult, BoxFuture};
use crate::commands::TenantModuleStore;
use crate::module_rules::{Change, Diff, Refusal, Rules, decide};
use crate::module_types::{TenantProfile, TypeChange, TypeOrder};
use crate::modules::ModuleCatalog;
use crate::tenant::TenantId;

const MODULES: &str = "tenant_modules";

/// The store for a central database of any engine. Each change runs in one transaction that
/// first locks the tenant's row, so two changes to one tenant cannot both pass the check.
#[derive(Debug, Clone)]
pub struct SqlTenantModuleStore {
    catalog: Arc<ModuleCatalog>,
    connection: Option<String>,
}

impl SqlTenantModuleStore {
    /// A store on `connection`; `None` is the application's default.
    pub fn new(catalog: ModuleCatalog, connection: Option<String>) -> Self {
        Self {
            catalog: Arc::new(catalog),
            connection,
        }
    }

    fn name(&self) -> String {
        name(self.connection.as_deref())
    }
}

/// The central connection's name.
pub(super) fn name(connection: Option<&str>) -> String {
    connection.map_or_else(|| laravel::config().database.default.clone(), str::to_owned)
}

pub(crate) fn open(name: &str) -> BackendResult<Connection> {
    db::connection(name).map_err(|error| failed("opening the central database", &error))
}

pub(crate) fn failed(doing: &str, error: &laravel::Error) -> BackendError {
    BackendError::new(format!("{doing} failed: {error}"))
}

/// The tenant's module keys; `None` when there is no such tenant.
pub(crate) async fn stored(name: &str, tenant: &str) -> BackendResult<Option<Vec<String>>> {
    let conn = open(name)?;
    let read = async {
        if !exists(&conn, tenant).await? {
            return Ok(None);
        }
        keys(&conn, tenant).await.map(Some)
    };
    read.await
        .map_err(|error: laravel::Error| failed("reading the tenant's modules", &error))
}

pub(super) async fn exists(conn: &Connection, tenant: &str) -> laravel::Result<bool> {
    let row = conn
        .table("tenants")
        .select(["id"])
        .filter(col("id").eq(tenant))
        .use_write_connection()
        .first::<(String,)>()
        .await?;
    // A collation may match another spelling.
    Ok(row.is_some_and(|(id,)| id == tenant))
}

pub(super) async fn keys(conn: &Connection, tenant: &str) -> laravel::Result<Vec<String>> {
    let rows = conn
        .table(MODULES)
        .select(["module_key"])
        .filter(col("tenant_id").eq(tenant))
        .order_by(col("module_key").asc())
        .use_write_connection()
        .get::<(String,)>()
        .await?;
    Ok(rows.into_iter().map(|(key,)| key).collect())
}

pub(super) async fn add(
    conn: &Connection,
    tenant: &str,
    module: &str,
    by: &str,
) -> laravel::Result<()> {
    let row = Values::new()
        .set("tenant_id", tenant)
        .set("module_key", module)
        .set("enabled_at", laravel::now())
        .set("enabled_by", by);
    conn.table(MODULES).insert_or_ignore(row).await?;
    Ok(())
}

async fn delete(conn: &Connection, tenant: &str, module: &str) -> laravel::Result<()> {
    conn.table(MODULES)
        .filter(col("tenant_id").eq(tenant))
        .filter(col("module_key").eq(module))
        .delete()
        .await?;
    Ok(())
}

/// A write that changes nothing: the row (SQLite: the database) is now locked, and what is read
/// next cannot change before the transaction ends. Not `id`: a collation may match another
/// spelling, which this would then overwrite.
pub(super) async fn lock(conn: &Connection, tenant: &str) -> laravel::Result<()> {
    conn.table("tenants")
        .filter(col("id").eq(tenant))
        .update(Values::new().set("status", col("status")))
        .await?;
    Ok(())
}

/// Checks and writes one change as one step. `None` when there is no such tenant.
pub(crate) async fn change(
    name: &str,
    catalog: &ModuleCatalog,
    tenant: &TenantId,
    change: &Change,
    by: &str,
) -> BackendResult<Option<Result<Diff, Refusal>>> {
    let conn = open(name)?;
    let id = tenant.as_str();
    let done = conn
        .transaction(async |_| {
            lock(&conn, id).await?;
            if !exists(&conn, id).await? {
                return Ok(None);
            }
            let stored = keys(&conn, id).await?;
            // Read after the lock: a rule saved while this waited counts.
            let rules = rules::read(catalog)
                .await
                .map_err(|error| laravel::Error::msg(error.to_string()))?;
            let diff = match decide(catalog, &stored, &rules, change) {
                Ok(diff) => diff,
                Err(refusal) => return Ok(Some(Err(refusal))),
            };
            for module in &diff.added {
                add(&conn, id, module, by).await?;
            }
            for module in &diff.removed {
                delete(&conn, id, module).await?;
            }
            types::follow(&conn, catalog, id, change, by).await?;
            Ok::<_, laravel::Error>(Some(Ok(diff)))
        })
        .await;
    done.map_err(|error| failed("changing the tenant's modules", &error))
}

/// Every stored (tenant, module) pair.
pub(crate) async fn everyone(name: &str) -> BackendResult<Vec<(String, String)>> {
    open(name)?
        .table(MODULES)
        .select(["tenant_id", "module_key"])
        .get::<(String, String)>()
        .await
        .map_err(|error| failed("reading the tenants' modules", &error))
}

impl TenantModuleStore for SqlTenantModuleStore {
    fn catalog(&self) -> &ModuleCatalog {
        &self.catalog
    }

    fn stored<'a>(
        &'a self,
        tenant: &'a TenantId,
    ) -> BoxFuture<'a, BackendResult<Option<Vec<String>>>> {
        Box::pin(async move { stored(&self.name(), tenant.as_str()).await })
    }

    fn insert<'a>(
        &'a self,
        tenant: &'a TenantId,
        modules: &'a [String],
        enabled_by: &'a str,
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            let conn = open(&self.name())?;
            for module in modules {
                add(&conn, tenant.as_str(), module, enabled_by)
                    .await
                    .map_err(|error| failed("enabling the module", &error))?;
            }
            Ok(())
        })
    }

    fn remove<'a>(
        &'a self,
        tenant: &'a TenantId,
        module: &'a str,
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            delete(&open(&self.name())?, tenant.as_str(), module)
                .await
                .map_err(|error| failed("disabling the module", &error))
        })
    }

    fn change<'a>(
        &'a self,
        tenant: &'a TenantId,
        wanted: &'a Change,
        by: &'a str,
    ) -> BoxFuture<'a, BackendResult<Option<Result<Diff, Refusal>>>> {
        Box::pin(async move { change(&self.name(), &self.catalog, tenant, wanted, by).await })
    }

    fn rules(&self) -> BoxFuture<'_, BackendResult<Rules>> {
        Box::pin(rules::read(&self.catalog))
    }

    fn rules_revision(&self) -> BoxFuture<'_, BackendResult<u64>> {
        Box::pin(rules::revision())
    }

    fn save_rules<'a>(
        &'a self,
        wanted: &'a Rules,
        by: &'a str,
        revision: u64,
    ) -> BoxFuture<'a, BackendResult<bool>> {
        Box::pin(rules::save(&self.catalog, wanted, by, revision))
    }

    fn everyone(&self) -> BoxFuture<'_, BackendResult<Option<Vec<(String, String)>>>> {
        Box::pin(async move { everyone(&self.name()).await.map(Some) })
    }

    fn profile<'a>(&'a self, tenant: &'a TenantId) -> BoxFuture<'a, BackendResult<TenantProfile>> {
        Box::pin(async move { types::profile(&self.name(), tenant.as_str()).await })
    }

    fn profiles(&self) -> BoxFuture<'_, BackendResult<BTreeMap<String, TenantProfile>>> {
        Box::pin(async move { types::profiles(&self.name()).await })
    }

    fn set_type<'a>(
        &'a self,
        tenant: &'a TenantId,
        order: &'a TypeOrder,
        by: &'a str,
    ) -> BoxFuture<'a, BackendResult<Option<Result<TypeChange, Refusal>>>> {
        Box::pin(
            async move { types::set_type(&self.name(), &self.catalog, tenant, order, by).await },
        )
    }
}
