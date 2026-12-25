//! Module seeding (`seed_modules`): with an empty ledger the seeder runs once, on the tenant's own
//! connection; a second call skips it. The ledger is in memory, so the application's own ledger is
//! never touched.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use laravel::db;
use laravel::http::{Json, Request};
use serde_json::{Value, json};

use super::Probe;
use crate::backend::{BackendError, BackendResult, BoxFuture};
use crate::central_console::fixtures::{SEEDED, trim};
use crate::central_console::state::{lock, scoped_connection_name, state};
use crate::central_console::stats::{Checks, brief};
use crate::scope::TenantScope;
use crate::seeding::{ModuleSeeders, SeedFuture, SeedLedger, SeedTarget, seed_modules};

const MODULE: &str = "console";

#[derive(Default)]
struct MemoryLedger(Mutex<BTreeSet<(String, String)>>);

impl SeedLedger for MemoryLedger {
    fn seeded<'a>(&'a self, tenant: &'a str) -> BoxFuture<'a, BackendResult<BTreeSet<String>>> {
        let rows = lock(&self.0);
        let own = rows.iter().filter(|(owner, _)| owner == tenant);
        let own = own.map(|(_, module)| module.clone()).collect();
        Box::pin(async move { Ok(own) })
    }

    fn record<'a>(&'a self, tenant: &'a str, module: &'a str) -> BoxFuture<'a, BackendResult<()>> {
        lock(&self.0).insert((tenant.to_owned(), module.to_owned()));
        Box::pin(async { Ok(()) })
    }
}

/// One row that names the tenant and the connection the seeder ran on.
fn seeders() -> ModuleSeeders {
    ModuleSeeders::new().register(
        MODULE,
        Arc::new(|target: SeedTarget| -> SeedFuture {
            Box::pin(async move {
                let id = target.tenant_id().as_str().to_owned();
                let on = scoped_connection_name();
                db::query!("INSERT INTO tenancy_pro_console_seeded (tenant_id, module, connection_name) VALUES ({id}, 'console', {on})")
                    .statement()
                    .await
                    .map(drop)
                    .map_err(|e| BackendError::new(e.to_string()))
            })
        }),
    )
}

/// `POST /probe/seed`.
pub(super) async fn show(request: Request) -> laravel::Result<Json<Value>> {
    let probe = match Probe::with_tables(&request).await? {
        Ok(probe) => probe,
        Err(skipped) => return Ok(skipped),
    };
    let id = probe.id.as_str();
    // Two probes of one tenant at once would read each other's last row.
    let serial = state().await?.tenant_lock(id);
    let _serial = serial.lock().await;
    let mut checks = Checks::default();
    let (ledger, seeders) = (MemoryLedger::default(), seeders());
    let scope = TenantScope::of(probe.context).map_err(|e| laravel::Error::msg(e.to_string()))?;
    let target = SeedTarget::new(scope);
    let modules = vec![MODULE.to_owned()];
    let first = seed_modules(&ledger, &seeders, &target, &modules).await;
    let second = seed_modules(&ledger, &seeders, &target, &modules).await;
    checks.add(
        "first_call_seeds",
        first
            .as_ref()
            .is_ok_and(|r| r.seeded == modules && r.skipped.is_empty()),
        brief(format!("{first:?}")),
    );
    checks.add(
        "second_call_skips",
        second
            .as_ref()
            .is_ok_and(|r| r.seeded.is_empty() && r.skipped == modules),
        brief(format!("{second:?}")),
    );
    let last = db::query!(
        "SELECT tenant_id, connection_name FROM tenancy_pro_console_seeded ORDER BY id DESC LIMIT 1"
    )
    .select_one()
    .await?;
    let field = |name: &str| {
        let row = last.as_ref();
        row.and_then(|r| r.try_get::<String>(name).ok())
            .unwrap_or_default()
    };
    let (owner, on) = (field("tenant_id"), field("connection_name"));
    checks.add(
        "seeder_ran_on_own_connection",
        owner == id && on == format!("tenant:{id}") && target.connection() == on,
        format!("last row: tenant {owner}, connection {on}"),
    );
    let foreign =
        db::query!("SELECT COUNT(*) FROM tenancy_pro_console_seeded WHERE tenant_id <> {id}")
            .scalar::<i64>()
            .await?
            .unwrap_or(0);
    checks.add(
        "no_foreign_rows",
        foreign == 0,
        format!("{foreign} row(s) of another tenant"),
    );
    trim(SEEDED).await?;
    Ok(probe.answer(checks, json!({})))
}
