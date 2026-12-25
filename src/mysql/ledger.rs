//! The central seed ledger (`tenant_seed_ledger`) and the pending-seeder report.

use std::collections::BTreeSet;
use std::sync::Arc;

use crate::backend::{BackendResult, BoxFuture};
use crate::plan::{Target, modules_to_seed};
use crate::seeding::SeedLedger;

use super::backend::MysqlBackend;
use super::central::{connection, fail};
use super::settings::MysqlSettings;

/// Reads and writes the seed ledger on the central connection.
#[derive(Debug, Clone)]
pub struct MysqlSeedLedger {
    settings: Arc<MysqlSettings>,
}

impl MysqlSeedLedger {
    /// A ledger for `settings`.
    pub fn new(settings: Arc<MysqlSettings>) -> Self {
        Self { settings }
    }
}

async fn seeded(settings: &MysqlSettings, tenant: &str) -> BackendResult<BTreeSet<String>> {
    let conn = connection(&settings.central_connection)?;
    let rows = conn
        .query("SELECT module_key FROM tenant_seed_ledger WHERE tenant_id = ?")
        .bind(tenant)
        .use_write_connection()
        .select()
        .await
        .map_err(|e| fail("reading the seed ledger failed", e))?;
    rows.iter()
        .map(|r| r.try_get::<String>("module_key"))
        .collect::<laravel::Result<BTreeSet<_>>>()
        .map_err(|e| fail("reading the seed ledger failed", e))
}

impl SeedLedger for MysqlSeedLedger {
    fn seeded<'a>(&'a self, tenant: &'a str) -> BoxFuture<'a, BackendResult<BTreeSet<String>>> {
        Box::pin(seeded(&self.settings, tenant))
    }

    fn record<'a>(&'a self, tenant: &'a str, module: &'a str) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            let conn = connection(&self.settings.central_connection)?;
            conn.query(
                "INSERT INTO tenant_seed_ledger (tenant_id, module_key, seeded_at) \
                 VALUES (?, ?, NOW()) ON DUPLICATE KEY UPDATE seeded_at = seeded_at",
            )
            .bind(tenant)
            .bind(module)
            .insert()
            .await
            .map(|_| ())
            .map_err(|e| fail("recording the seed ledger failed", e))
        })
    }

    fn records<'a>(
        &'a self,
        tenant: Option<&'a str>,
    ) -> BoxFuture<'a, BackendResult<Option<Vec<crate::module_rules::SeedRecord>>>> {
        Box::pin(async move {
            crate::module_store::ledger::records(&self.settings.central_connection, tenant)
                .await
                .map(Some)
        })
    }
}

impl MysqlBackend {
    /// Enabled modules that have a seeder and are not in the ledger. The central target has no
    /// seeders in the registry yet, so it reports none.
    pub(super) async fn pending_seeders_for(&self, target: &Target) -> BackendResult<Vec<String>> {
        let Target::Tenant(id) = target else {
            return Ok(Vec::new());
        };
        let modules = self.tenant_modules(id).await?;
        let with_seeder: Vec<String> = modules
            .keys()
            .filter(|key| self.seeders.has(key))
            .map(str::to_owned)
            .collect();
        let done = seeded(&self.settings, id).await?;
        Ok(modules_to_seed(&with_seeder, &done))
    }
}
