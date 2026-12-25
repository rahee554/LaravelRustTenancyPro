//! Follows a status another process wrote. The registry cache keeps a tenant's record for
//! `TENANCY_PRO_CACHE_TTL` (300 seconds by default); without this, a tenant suspended by a command
//! or another server would be served that long.
//!
//! At most once in [`EVERY`], one request asks the central database for the statuses of the
//! tenants in this process's cache, before its own lookup, and drops the records that differ. That
//! is one read by primary key for every [`CHUNK`] cached tenants, and none when nothing is cached. The
//! request that asks waits for the answer, at most [`LIMIT`]; the others go on.
//!
//! A read that fails changes nothing: the records then live as long as the cache keeps them.

use std::collections::{BTreeSet, HashMap};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use laravel::db::{self, col};

use crate::optional::optional;
use crate::registry::TenantRegistry;
use crate::request_path::{RequestPath, central_name};

/// The longest a cached status goes unchecked while requests arrive.
const EVERY: Duration = Duration::from_secs(30);
/// The longest one request waits for the answer.
const LIMIT: Duration = Duration::from_secs(3);
/// The most tenants in one statement.
const CHUNK: usize = 500;

pub(in crate::middleware) struct StatusWatch {
    every: Duration,
    last: Mutex<Option<Instant>>,
    told: AtomicBool,
}

impl Default for StatusWatch {
    fn default() -> Self {
        Self::every(EVERY)
    }
}

impl StatusWatch {
    pub(super) fn every(every: Duration) -> Self {
        Self {
            every,
            last: Mutex::new(None),
            told: AtomicBool::new(false),
        }
    }

    /// Whether it is time, for one caller only.
    fn due(&self) -> bool {
        let mut last = self
            .last
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if last.is_some_and(|at| at.elapsed() < self.every) {
            return false;
        }
        *last = Some(Instant::now());
        true
    }

    pub(in crate::middleware) async fn follow(&self, registry: &TenantRegistry) {
        if !self.due() {
            return;
        }
        let ids = registry.cached_tenants();
        if ids.is_empty() {
            return;
        }
        match laravel::task::timeout(LIMIT, stored(&ids)).await {
            Ok(Ok(Some(statuses))) => registry.drop_changed(&ids, &statuses),
            Ok(Ok(None)) => {}
            // Once: an application may keep its tenants somewhere else. The error's text may hold
            // connection details.
            Ok(Err(_)) | Err(_) => {
                if !self.told.swap(true, Ordering::Relaxed) {
                    tracing::warn!(
                        target: "tenancy_pro::resolution",
                        "the statuses of cached tenants could not be read; a status changed in \
                         another process is seen when TENANCY_PRO_CACHE_TTL ends"
                    );
                }
            }
        }
    }
}

/// The stored statuses of `ids`; `None` without `TenancyServiceProvider`, which says where the
/// central tables are.
async fn stored(ids: &BTreeSet<String>) -> laravel::Result<Option<HashMap<String, String>>> {
    if optional::<RequestPath>().await?.is_none() {
        return Ok(None);
    }
    let conn = db::connection(&central_name().await?)?;
    let ids: Vec<String> = ids.iter().cloned().collect();
    let mut statuses = HashMap::new();
    for ids in ids.chunks(CHUNK) {
        let rows = conn
            .table("tenants")
            .select(["id", "status"])
            .filter(col("id").is_in(ids.to_vec()))
            .use_write_connection()
            .get::<(String, String)>()
            .await?;
        statuses.extend(rows);
    }
    Ok(Some(statuses))
}
