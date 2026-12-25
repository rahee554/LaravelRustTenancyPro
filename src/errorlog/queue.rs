//! The bounded queue in memory and the background work that writes it.
//!
//! A full queue drops and counts. A write has a time limit. A write that fails loses its own
//! entry; a timeout or three failures in a row (the central database is down, or the table is not
//! migrated) empty the queue. So does a shutdown that refuses or cancels the writer. Everything
//! lost is counted (one exception: see `kick_with`),
//! and warnings carry no error text and come at most once a minute.

use std::collections::VecDeque;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use super::entry::{self, Event};
use super::settings::ErrorLogSettings;
use super::store;

/// Different errors waiting to be written.
pub(crate) const CAPACITY: usize = 256;
/// Of those, at most this many of one tenant.
pub(crate) const PER_TENANT: usize = 32;
/// Longer in this crate's own tests: a loaded machine must not lose the entries they look for.
const WRITE_LIMIT: Duration = Duration::from_secs(if cfg!(test) { 30 } else { 2 });
const WARN_EVERY: i64 = 60;
const EXPIRE_EVERY: i64 = 3_600;
/// Failed writes in a row after which the queue is emptied.
const FAILURES: u32 = 3;

#[derive(Debug)]
pub(crate) struct Pending {
    pub(crate) event: Event,
    pub(crate) fingerprint: String,
    pub(crate) hits: i64,
}

#[derive(Debug, Default)]
struct Inner {
    waiting: Mutex<VecDeque<Pending>>,
    /// Held by the one writer.
    writer: tokio::sync::Mutex<()>,
    scheduled: AtomicBool,
    dropped: AtomicU64,
    warned_at: AtomicI64,
    expired_at: AtomicI64,
}

impl Drop for Inner {
    /// The process ends with entries no writer took.
    fn drop(&mut self) {
        let left = self
            .waiting
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .len();
        if left > 0 {
            tracing::warn!(lost = left, "tenancy error log: entries were not written");
        }
    }
}

/// The entry a writer holds. Dropped while holding it, the writer was cancelled.
struct InHand<'a> {
    log: &'a ErrorLog,
    holding: bool,
}

impl Drop for InHand<'_> {
    fn drop(&mut self) {
        if self.holding {
            self.log.lose(1);
            self.log.clear();
            self.log.warn("the writer was cancelled");
        }
    }
}

/// The process's queue, registered in the container.
#[derive(Clone, Debug, Default)]
pub(crate) struct ErrorLog(Arc<Inner>);

impl ErrorLog {
    fn waiting(&self) -> MutexGuard<'_, VecDeque<Pending>> {
        self.0
            .waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Never waits for a database. Equal errors become one entry with a count.
    pub(crate) fn push(&self, event: Event) {
        let fingerprint = event.fingerprint();
        let mut waiting = self.waiting();
        if let Some(same) = waiting.iter_mut().find(|p| p.fingerprint == fingerprint) {
            same.hits = same.hits.saturating_add(1);
            same.event.at = event.at;
            return;
        }
        let own = waiting
            .iter()
            .filter(|p| p.event.tenant == event.tenant)
            .count();
        if waiting.len() >= CAPACITY || own >= PER_TENANT {
            self.0.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        waiting.push_back(Pending {
            event,
            fingerprint,
            hits: 1,
        });
    }

    pub(crate) fn dropped(&self) -> u64 {
        self.0.dropped.load(Ordering::Relaxed)
    }

    fn lose(&self, entries: u64) {
        self.0.dropped.fetch_add(entries, Ordering::Relaxed);
    }

    /// Empties the queue and counts what was in it.
    fn clear(&self) {
        let lost = {
            let mut waiting = self.waiting();
            let lost = waiting.len() as u64;
            waiting.clear();
            lost
        };
        self.lose(lost);
    }

    fn warn(&self, why: &'static str) {
        let now = entry::now();
        let last = self.0.warned_at.load(Ordering::Relaxed);
        if now.saturating_sub(last) >= WARN_EVERY {
            self.0.warned_at.store(now, Ordering::Relaxed);
            tracing::warn!(
                dropped = self.dropped(),
                why,
                "tenancy error log: entries were dropped (is tenancy_error_log migrated?)"
            );
        }
    }

    /// Starts the writer unless one is about to look. Must run inside the application.
    pub(crate) fn kick(&self) {
        self.kick_with(|log| {
            laravel::task::background(async move {
                log.drain().await;
                Ok(())
            })
            .is_ok()
        });
    }

    /// `start` says whether the framework took the writer; it refuses one during shutdown.
    ///
    /// Not counted, at the shutdown cut-off: entries left to a writer that had just found the queue
    /// empty, or to one cancelled before it took an entry. Only the warning when the queue is
    /// dropped reports them, if it is dropped.
    fn kick_with(&self, start: impl FnOnce(Self) -> bool) {
        if self.0.scheduled.swap(true, Ordering::AcqRel) {
            return;
        }
        if !start(self.clone()) {
            self.0.scheduled.store(false, Ordering::Release);
            // A writer that is at work takes what is queued.
            if self.0.writer.try_lock().is_ok() && !self.waiting().is_empty() {
                self.clear();
                self.warn("no writer could be started");
            }
        }
    }

    /// Writes everything queued, then removes old entries when that is due.
    pub(crate) async fn drain(&self) {
        let settings = laravel::config().section::<ErrorLogSettings>().clone();
        let (per_tenant, max_rows) = (settings.per_tenant(), settings.max_rows());
        self.drain_with(WRITE_LIMIT, |next| async move {
            let conn = store::central()?;
            store::write(&conn, &next, per_tenant, max_rows).await
        })
        .await;
        let (now, days) = (entry::now(), settings.days());
        self.expire_with(now, async move {
            let conn = store::central()?;
            store::expire(&conn, now, days).await
        })
        .await;
    }

    async fn drain_with<W, F>(&self, limit: Duration, mut write: W)
    where
        W: FnMut(Pending) -> F,
        F: Future<Output = laravel::Result<()>>,
    {
        let _one = self.0.writer.lock().await;
        // Once, not for every entry: later kicks start at most one writer to wait for this one.
        self.0.scheduled.store(false, Ordering::Release);
        let mut hand = InHand {
            log: self,
            holding: false,
        };
        let mut failures = 0;
        loop {
            let next = self.waiting().pop_front();
            let Some(next) = next else { break };
            hand.holding = true;
            let wrote = laravel::task::timeout(limit, write(next)).await;
            hand.holding = false;
            match wrote {
                Ok(Ok(())) => failures = 0,
                Ok(Err(_)) => {
                    failures += 1;
                    self.lose(1);
                    if failures >= FAILURES {
                        self.clear();
                    }
                    self.warn("a write failed");
                }
                Err(_) => {
                    self.lose(1);
                    self.clear();
                    self.warn("a write timed out");
                }
            }
        }
    }

    /// Runs `expire` at most once an hour; one that fails is tried again.
    async fn expire_with(&self, now: i64, expire: impl Future<Output = laravel::Result<()>>) {
        let last = self.0.expired_at.load(Ordering::Relaxed);
        if now.saturating_sub(last) < EXPIRE_EVERY {
            return;
        }
        if matches!(
            laravel::task::timeout(WRITE_LIMIT, expire).await,
            Ok(Ok(()))
        ) {
            self.0.expired_at.store(now, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests;
