//! Database sizes (ADMIN-CONSOLE-017): measuring, keeping and ageing out. Pages read what is
//! stored here; only the tenant's Database tab looks at a database while a request waits.

mod batch;
pub(crate) mod change;
#[cfg(all(test, feature = "postgres"))]
mod live_tests;
mod reach;
pub(crate) mod record;
pub(crate) mod settings;

use std::time::Duration;

use laravel::db::Connection;
use laravel::event::Event;

use super::audit_log;
use super::registry;
use super::store::sizes as store;
use crate::config::TenancyConfig;
use crate::lifecycle::TenantEvent;
use crate::ops::backup::StopFlag;
use crate::ops::usage::{Detail, SPLIT_LIMIT};
use crate::pool::PoolLimits;

use batch::Batch;
pub(crate) use reach::{Refused, reach};

/// The target of the job that measures every tenant. `*` cannot stand in a tenant id.
pub(crate) const ALL: &str = "*sizes";
/// How long one tenant may take.
pub(crate) const LIMIT: Duration = Duration::from_secs(10);
/// How long the list of tables and indexes may take.
pub(crate) const RELATIONS_LIMIT: Duration = Duration::from_secs(4);
/// Most tenants measured at once, whatever the pool budget allows.
const MOST_AT_ONCE: u32 = 8;

/// What a try to measure one tenant gave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Measured(Detail, Option<&'static str>),
    Shared,
    Failed(&'static str),
}

/// What a run did.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Summary {
    pub(crate) measured: u64,
    pub(crate) shared: u64,
    pub(crate) gone: u64,
    /// Tenants that keep their last size, with why.
    pub(crate) failed: Vec<(String, &'static str)>,
}

impl Summary {
    /// The sentence a job or the console shows.
    pub(crate) fn words(&self) -> String {
        let mut words = format!("Measured {}.", self.measured);
        if self.shared > 0 {
            words.push_str(&format!(
                " {} use the shared database, whose size cannot be split.",
                self.shared
            ));
        }
        if self.gone > 0 {
            words.push_str(&format!(" {} no longer exist.", self.gone));
        }
        if let Some((id, why)) = self.failed.first() {
            words.push_str(&format!(
                " {} could not be measured and keep their last size. First: {id}: {why}.",
                self.failed.len()
            ));
        }
        words
    }
}

/// Measures one tenant: the total within the time limit, then the parts within their own.
/// Writes nothing.
async fn measure(id: String) -> Outcome {
    let total = async {
        let found = match reach(&id).await {
            Ok(found) => found,
            Err(Refused::Shared) => return Err(Outcome::Shared),
            Err(Refused::Failed(why)) => return Err(Outcome::Failed(why)),
        };
        match found.meter.total(&found.id, &found.tenant.database).await {
            Ok(detail) => Ok((found, detail)),
            // The meter's text is not stored: a driver message can name hosts and paths.
            Err(_) => Err(Outcome::Failed("The database did not answer")),
        }
    };
    let (found, mut detail) = match laravel::task::timeout(LIMIT, total).await {
        Ok(Ok(reached)) => reached,
        Ok(Err(outcome)) => return outcome,
        Err(_) => return Outcome::Failed("The database did not answer in time"),
    };
    let database = &found.tenant.database;
    found
        .meter
        .split(&found.id, database, &mut detail, SPLIT_LIMIT)
        .await;
    Outcome::Measured(detail, found.engine)
}

/// The tenant a job's target names; `None` for the job over all of them.
pub(crate) fn tenant_of(target: &str) -> Option<&str> {
    // No tenant id has a star.
    Some(target).filter(|target| !target.starts_with('*'))
}

/// Stores one result. `false` when the tenant was dropped while it was measured: nothing of it
/// is kept.
async fn keep(conn: &Connection, id: &str, outcome: &Outcome) -> laravel::Result<bool> {
    if registry::find(conn, id).await?.is_none() {
        store::forget(conn, id).await?;
        return Ok(false);
    }
    record::record(conn, id, outcome, super::now()).await?;
    Ok(true)
}

/// The pools the budget has room for, up to [`MOST_AT_ONCE`].
fn parallel() -> usize {
    let config = laravel::config();
    let capacity = PoolLimits::from_config(config.section::<TenancyConfig>())
        .map_or(1, |limits| limits.pool_capacity());
    usize::try_from(capacity.clamp(1, MOST_AT_ONCE)).unwrap_or(1)
}

/// Measures `ids` and stores each result as it arrives, then ages out old measurements. With
/// `whole` set, `ids` is every tenant there is.
pub(crate) async fn run(
    conn: &Connection,
    ids: Vec<String>,
    whole: bool,
    stop: &StopFlag,
) -> laravel::Result<Summary> {
    let mut summary = Summary::default();
    let mut batch: Batch<Outcome> = Batch::new(ids, parallel(), |id| Box::pin(measure(id)));
    while let Some((id, outcome)) = batch.next(stop).await {
        // One tenant's write that fails must not end the run for the others.
        match keep(conn, &id, &outcome).await {
            Ok(false) => summary.gone += 1,
            Ok(true) => match outcome {
                Outcome::Measured(..) => summary.measured += 1,
                Outcome::Shared => summary.shared += 1,
                Outcome::Failed(why) => summary.failed.push((id, why)),
            },
            Err(error) => {
                audit_log::log_failure("store size", &error);
                summary.failed.push((id, "The size could not be stored"));
            }
        }
    }
    age_out(conn, whole).await?;
    Ok(summary)
}

async fn age_out(conn: &Connection, whole: bool) -> laravel::Result<()> {
    let keep = settings::current().keep_days.clamp(1, 3650);
    let oldest = change::day(super::now()).saturating_sub(change::stored(keep));
    store::prune(conn, oldest).await?;
    if whole {
        // Tenants removed without their event.
        for id in store::all(conn).await?.into_keys() {
            if registry::find(conn, &id).await?.is_none() {
                store::forget(conn, &id).await?;
            }
        }
    }
    Ok(())
}

/// Every tenant id in the registry.
pub(crate) async fn everyone(conn: &Connection) -> laravel::Result<Vec<String>> {
    let tenants = registry::matching(conn, None).await?;
    Ok(tenants.into_iter().map(|tenant| tenant.id).collect())
}

/// For `tenant:usage --store`: measures `ids`, or every tenant when it is empty. An unknown id
/// refuses the whole request.
pub(crate) async fn store_now(ids: &[String]) -> laravel::Result<(String, bool)> {
    let conn = super::central()?;
    let whole = ids.is_empty();
    let ids = if whole {
        everyone(&conn).await?
    } else {
        let mut known = Vec::new();
        for id in ids {
            if registry::find(&conn, id).await?.is_none() {
                return Err(laravel::Error::msg("there is no such tenant"));
            }
            if !known.contains(id) {
                known.push(id.clone());
            }
        }
        known
    };
    let summary = run(&conn, ids, whole, &StopFlag::default()).await?;
    Ok((summary.words(), !summary.failed.is_empty()))
}

/// Removes a dropped tenant's measurements, so a later tenant with its id starts empty.
pub(crate) async fn forget_dropped<E: TenantEvent>(event: Event<E>) -> laravel::Result<()> {
    store::forget(&super::central()?, event.tenant_key()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_job_over_all_names_no_tenant() {
        assert_eq!(tenant_of(ALL), None);
        assert_eq!(tenant_of("acme"), Some("acme"));
    }
}
