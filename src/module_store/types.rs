//! The tenants' types and exceptions: `tenant_types` and `tenant_module_exceptions`, on the
//! central connection, for every engine.

use std::collections::BTreeMap;

use laravel::db::{Connection, Values, col};

use super::rules;
use super::sql::{add, exists, failed, keys, lock, open};
use crate::backend::BackendResult;
use crate::module_rules::{Change, Refusal};
use crate::module_types::{TenantProfile, TypeChange, TypeOrder, decide_type};
use crate::modules::ModuleCatalog;
use crate::tenant::TenantId;

const TYPES: &str = "tenant_types";
const EXCEPTIONS: &str = "tenant_module_exceptions";

async fn pairs(
    conn: &Connection,
    table: &'static str,
    column: &'static str,
    tenant: Option<&str>,
) -> laravel::Result<Vec<(String, String)>> {
    conn.table(table)
        .select(["tenant_id", column])
        .when_some(tenant.map(str::to_owned), |query, id| {
            query.filter(col("tenant_id").eq(id))
        })
        .use_write_connection()
        .get::<(String, String)>()
        .await
}

/// The profiles of one tenant or of all. A tenant without a type or an exception is not in it.
async fn load(
    conn: &Connection,
    tenant: Option<&str>,
) -> laravel::Result<BTreeMap<String, TenantProfile>> {
    let mut all: BTreeMap<String, TenantProfile> = BTreeMap::new();
    for (id, key) in pairs(conn, TYPES, "type_key", tenant).await? {
        all.entry(id).or_default().type_key = Some(key);
    }
    for (id, module) in pairs(conn, EXCEPTIONS, "module_key", tenant).await? {
        all.entry(id).or_default().off.insert(module);
    }
    Ok(all)
}

pub(crate) async fn profiles(name: &str) -> BackendResult<BTreeMap<String, TenantProfile>> {
    load(&open(name)?, None)
        .await
        .map_err(|error| failed("reading the tenants' types", &error))
}

pub(crate) async fn profile(name: &str, tenant: &str) -> BackendResult<TenantProfile> {
    let found = load(&open(name)?, Some(tenant)).await;
    // By the exact id: a collation may match another spelling.
    found
        .map(|mut all| all.remove(tenant).unwrap_or_default())
        .map_err(|error| failed("reading the tenant's type", &error))
}

async fn except(conn: &Connection, tenant: &str, module: &str, by: &str) -> laravel::Result<()> {
    let row = Values::new()
        .set("tenant_id", tenant)
        .set("module_key", module)
        .set("set_at", laravel::now())
        .set("set_by", by);
    conn.table(EXCEPTIONS).insert_or_ignore(row).await?;
    Ok(())
}

async fn lift(conn: &Connection, tenant: &str, modules: Vec<String>) -> laravel::Result<()> {
    if !modules.is_empty() {
        conn.table(EXCEPTIONS)
            .filter(col("tenant_id").eq(tenant))
            .filter(col("module_key").is_in(modules))
            .delete()
            .await?;
    }
    Ok(())
}

/// Keeps the exceptions in step with an allowed change, inside its transaction: a module turned off
/// stays off when the type is applied again, and one turned on is no exception any more.
pub(super) async fn follow(
    conn: &Connection,
    catalog: &ModuleCatalog,
    tenant: &str,
    change: &Change,
    by: &str,
) -> laravel::Result<()> {
    match change {
        Change::On(module) => {
            let on = catalog.resolve([module.as_str()]).unwrap_or_default();
            lift(conn, tenant, on).await
        }
        // A module the code lost needs no exception: nothing can turn it on.
        Change::Off(module) if catalog.contains(module) => except(conn, tenant, module, by).await,
        Change::Off(module) => lift(conn, tenant, vec![module.clone()]).await,
    }
}

/// Checks and writes a tenant's type, its modules and exceptions as one step. `None` when there is
/// no such tenant.
pub(crate) async fn set_type(
    name: &str,
    catalog: &ModuleCatalog,
    tenant: &TenantId,
    order: &TypeOrder,
    by: &str,
) -> BackendResult<Option<Result<TypeChange, Refusal>>> {
    let conn = open(name)?;
    let id = tenant.as_str();
    let done = conn
        .transaction(async |_| {
            lock(&conn, id).await?;
            if !exists(&conn, id).await? {
                return Ok(None);
            }
            let stored = keys(&conn, id).await?;
            let profile = load(&conn, Some(id)).await?.remove(id).unwrap_or_default();
            // Read after the lock, as for turning one module on.
            let rules = rules::read(catalog)
                .await
                .map_err(|error| laravel::Error::msg(error.to_string()))?;
            let change = match decide_type(catalog, &rules, &profile, &stored, order) {
                Ok(change) => change,
                Err(refusal) => return Ok(Some(Err(refusal))),
            };
            for module in &change.added {
                add(&conn, id, module, by).await?;
            }
            for module in &change.turned_off {
                except(&conn, id, module, by).await?;
            }
            lift(&conn, id, change.lifted.clone()).await?;
            if profile.type_key.as_ref() != Some(&order.type_key) {
                conn.table(TYPES)
                    .filter(col("tenant_id").eq(id))
                    .delete()
                    .await?;
                let row = Values::new()
                    .set("tenant_id", id)
                    .set("type_key", order.type_key.as_str())
                    .set("set_at", laravel::now())
                    .set("set_by", by);
                conn.table(TYPES).insert(row).await?;
            }
            Ok::<_, laravel::Error>(Some(Ok(change)))
        })
        .await;
    done.map_err(|error| failed("setting the tenant's type", &error))
}
