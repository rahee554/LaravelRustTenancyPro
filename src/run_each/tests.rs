//! Offline tests of a run, on SQLite tenants.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use super::fixtures::{Fixture, Paged, owners};
use super::*;

mod failures;
mod isolation;
mod moved;
mod paging;
mod stopping;

fn id(text: &str) -> TenantId {
    TenantId::new(text).expect("valid id")
}

fn source() -> Arc<dyn TenantSource> {
    Arc::new(SqlTenantSource::new("central"))
}

fn every(fixture: &Fixture) -> RunEach {
    RunEach::new(fixture.runtime.clone(), source())
}

/// How many tasks run now, and the most that ran at once.
#[derive(Default)]
struct Gauge {
    /// How many must run at once before the first goes on (for at most ten seconds).
    want: usize,
    now: AtomicUsize,
    most: AtomicUsize,
}

impl Gauge {
    async fn hold(&self) {
        let now = self.now.fetch_add(1, Ordering::SeqCst) + 1;
        self.most.fetch_max(now, Ordering::SeqCst);
        laravel::task::sleep(Duration::from_millis(200)).await;
        for _ in 0..200 {
            if self.most.load(Ordering::SeqCst) >= self.want {
                break;
            }
            laravel::task::sleep(Duration::from_millis(50)).await;
        }
        self.now.fetch_sub(1, Ordering::SeqCst);
    }
}

const SIX: [&str; 6] = ["a", "b", "c", "d", "e", "f"];

/// Reads its own row, waits with others running, reads again.
async fn read_twice(run: TenantRun, gauge: Arc<Gauge>) -> Result<(), TaskFailure> {
    run.line(owners().await?);
    gauge.hold().await;
    run.line(owners().await?);
    Ok(())
}
