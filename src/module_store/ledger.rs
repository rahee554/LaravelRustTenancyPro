//! [`SeedLedger`] over `tenant_seed_ledger` with the query builder.

use std::collections::BTreeSet;

use laravel::db::{Values, col};
use laravel::time::civil::DateTime;

use super::sql::{failed, name, open};
use crate::backend::{BackendResult, BoxFuture};
use crate::module_rules::SeedRecord;
use crate::seeding::SeedLedger;

const TABLE: &str = "tenant_seed_ledger";

/// The seed ledger for a central database of any engine.
#[derive(Debug, Clone)]
pub struct SqlSeedLedger {
    connection: Option<String>,
}

impl SqlSeedLedger {
    /// A ledger on `connection`; `None` is the application's default.
    pub fn new(connection: Option<String>) -> Self {
        Self { connection }
    }
}

/// The rows of one tenant, or of all.
pub(crate) async fn records(
    connection: &str,
    tenant: Option<&str>,
) -> BackendResult<Vec<SeedRecord>> {
    let rows = open(connection)?
        .table(TABLE)
        .select(["tenant_id", "module_key", "seeded_at"])
        .when_some(tenant.map(str::to_owned), |query, id| {
            query.filter(col("tenant_id").eq(id))
        })
        .use_write_connection()
        .get::<(String, String, Option<DateTime>)>()
        .await
        .map_err(|error| failed("reading the seed ledger", &error))?;
    Ok(rows
        .into_iter()
        .map(|(tenant, module, at)| SeedRecord {
            tenant,
            module,
            at: at.map(|at| at.to_string()),
        })
        .collect())
}

impl SeedLedger for SqlSeedLedger {
    fn seeded<'a>(&'a self, tenant: &'a str) -> BoxFuture<'a, BackendResult<BTreeSet<String>>> {
        Box::pin(async move {
            let rows = open(&name(self.connection.as_deref()))?
                .table(TABLE)
                .select(["module_key"])
                .filter(col("tenant_id").eq(tenant))
                .use_write_connection()
                .get::<(String,)>()
                .await
                .map_err(|error| failed("reading the seed ledger", &error))?;
            Ok(rows.into_iter().map(|(module,)| module).collect())
        })
    }

    fn record<'a>(&'a self, tenant: &'a str, module: &'a str) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            let row = Values::new()
                .set("tenant_id", tenant)
                .set("module_key", module)
                .set("seeded_at", laravel::now());
            open(&name(self.connection.as_deref()))?
                .table(TABLE)
                .insert_or_ignore(row)
                .await
                .map(drop)
                .map_err(|error| failed("recording the seed ledger", &error))
        })
    }

    fn records<'a>(
        &'a self,
        tenant: Option<&'a str>,
    ) -> BoxFuture<'a, BackendResult<Option<Vec<SeedRecord>>>> {
        Box::pin(async move {
            records(&name(self.connection.as_deref()), tenant)
                .await
                .map(Some)
        })
    }
}
