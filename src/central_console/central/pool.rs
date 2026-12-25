//! Connection limits. In process: a small budget of two pools shows that a third tenant is refused
//! while both are in use, that an idle pool makes room, and that a tenant shares its own pool.
//! Then one live request, and the application's own budget after it.

use std::sync::Mutex;
use std::time::Instant;

use super::ops::{Ctx, Outcome};
use crate::central_console::state::lock;
use crate::central_console::stats::Checks;
use crate::pool::{ConnectionSink, PoolBudget, PoolError, PoolLimits};
use crate::queue::TenantLoader;
use crate::tenant::{Tenant, TenantId};

/// Records what the budget would open and close, instead of touching a connection.
#[derive(Default)]
struct Recording(Mutex<Vec<String>>);

impl ConnectionSink for Recording {
    fn register(&self, name: &str, _tenant: &Tenant, _max_connections: u32) {
        lock(&self.0).push(format!("+{name}"));
    }
    fn unregister(&self, name: &str) {
        lock(&self.0).push(format!("-{name}"));
    }
}

/// This tenant and two others from the application's registry.
async fn three(ctx: &Ctx) -> Result<[Tenant; 3], &'static str> {
    let loader = laravel::resolve::<dyn TenantLoader>()
        .await
        .map_err(|_| "the application registered no tenant loader")?;
    let others = ctx.everyone.iter().filter(|t| t.id != ctx.tenant.id);
    let ids = std::iter::once(&ctx.tenant).chain(others.filter(|t| super::tenants::servable(t)));
    let mut found = Vec::new();
    for row in ids.take(3) {
        if let Ok(id) = TenantId::new(row.id.clone())
            && let Ok(Some(mut tenant)) = loader.load(&id).await
        {
            // `Recording` opens nothing, so it stands for whatever engine the tenant is on.
            tenant.database.engine = None;
            found.push(tenant);
        }
    }
    found.try_into().map_err(|_| "needs three active tenants")
}

pub(super) async fn op(ctx: &Ctx) -> Outcome {
    let [own, a, b] = match three(ctx).await {
        Ok(tenants) => tenants,
        Err(reason) => return Outcome::skipped(reason),
    };
    let mut checks = Checks::default();
    let started = Instant::now();
    let Ok(limits) = PoolLimits::new(1, 2, 2) else {
        return Outcome::skipped("the test limits were refused");
    };
    let (budget, sink) = (PoolBudget::new(limits), Recording::default());
    let lease_own = budget.acquire(&own, &sink);
    let lease_a = budget.acquire(&a, &sink);
    checks.add(
        "two_pools_in_use",
        lease_own.is_ok() && lease_a.is_ok(),
        format!("{} and {}", own.id, a.id),
    );
    let third = budget.acquire(&b, &sink);
    checks.add(
        "third_refused_while_both_in_use",
        matches!(third, Err(PoolError::Exhausted { .. })),
        format!("{} was refused, not queued forever", b.id),
    );
    let again = budget.acquire(&own, &sink);
    checks.add(
        "own_pool_shared",
        again.is_ok() && budget.leases(&own.id) == 2,
        format!("{} uses of the pool of {}", budget.leases(&own.id), own.id),
    );
    drop((lease_a, again, third));
    let after = budget.acquire(&b, &sink);
    let closed = lock(&sink.0).contains(&format!("-tenant:{}", a.id));
    checks.add(
        "idle_pool_makes_room",
        after.is_ok() && closed && !budget.is_open(&a.id),
        format!("{} closed for {}", a.id, b.id),
    );
    checks.add(
        "pool_in_use_kept",
        budget.is_open(&own.id),
        format!("{} stayed open", own.id),
    );
    let stats = budget.stats();
    checks.add(
        "limits_kept",
        stats.open_pools <= 2 && stats.reserved_connections <= 2,
        format!(
            "{} pools, {} connections",
            stats.open_pools, stats.reserved_connections
        ),
    );
    drop((lease_own, after));
    let ms = started.elapsed().as_secs_f64() * 1000.0;

    let reply = ctx
        .target
        .get(&ctx.tenant.host, &ctx.probe("identity"), &[])
        .await;
    checks.add(
        "live_request_served",
        reply.status == 200,
        format!("HTTP {}", reply.status),
    );
    match laravel::resolve::<PoolBudget>().await {
        Ok(live) => {
            let (stats, max) = (live.stats(), live.limits().max_active_pools());
            checks.add(
                "live_limits_kept",
                stats.open_pools <= max,
                format!("{} of {max} pools open", stats.open_pools),
            );
        }
        Err(_) => checks.skip(
            "live_limits_kept",
            "the application's budget is not registered",
        ),
    }
    Outcome::of(ms + reply.ms, checks)
}
