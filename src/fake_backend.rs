//! In-process test double for [`TenancyBackend`]: a fake migration store that counts rows.
//! It stands in for MySQL, which cannot run in this environment.

use std::collections::BTreeMap;
use std::sync::Mutex;

use crate::backend::{BackendError, BackendResult, BoxFuture, TenancyBackend};
use crate::domain::Domain;
use crate::plan::Target;

#[derive(Default)]
struct State {
    domains: BTreeMap<String, String>,
    expected: BTreeMap<Target, Vec<String>>,
    rows: BTreeMap<Target, Vec<String>>,
    seeders: BTreeMap<Target, Vec<String>>,
    writes: usize,
    fail_apply_after: Option<usize>,
    fail_recorded: bool,
}

/// A fake store: `rows` are the contents of each database's `migrations` table.
#[derive(Default)]
pub struct FakeBackend {
    state: Mutex<State>,
}

impl FakeBackend {
    /// Adds a tenant that owns `domain`, expecting `expected` migrations and holding `recorded`.
    pub fn tenant(self, id: &str, domain: &str, expected: &[&str], recorded: &[&str]) -> Self {
        let target = Target::Tenant(id.to_owned());
        {
            let mut s = self.state.lock().unwrap();
            s.domains.insert(domain.to_owned(), id.to_owned());
            s.expected.insert(target.clone(), owned(expected));
            s.rows.insert(target, owned(recorded));
        }
        self
    }

    /// Sets the central database's expected and recorded migrations.
    pub fn central(self, expected: &[&str], recorded: &[&str]) -> Self {
        {
            let mut s = self.state.lock().unwrap();
            s.expected.insert(Target::Central, owned(expected));
            s.rows.insert(Target::Central, owned(recorded));
        }
        self
    }

    /// Sets the pending seeders of a target.
    pub fn seeders(self, target: Target, names: &[&str]) -> Self {
        self.state
            .lock()
            .unwrap()
            .seeders
            .insert(target, owned(names));
        self
    }

    /// Makes `apply_migrations` fail after it has applied and recorded `n` names in one call.
    pub fn fail_apply_after(self, n: usize) -> Self {
        self.state.lock().unwrap().fail_apply_after = Some(n);
        self
    }

    /// Makes `recorded_migrations` fail.
    pub fn fail_recorded(self) -> Self {
        self.state.lock().unwrap().fail_recorded = true;
        self
    }

    /// Stops injecting an `apply_migrations` failure, as if the fault was fixed.
    pub fn heal_apply(&self) {
        self.state.lock().unwrap().fail_apply_after = None;
    }

    /// The recorded names of one target.
    pub fn recorded(&self, target: &Target) -> Vec<String> {
        self.state
            .lock()
            .unwrap()
            .rows
            .get(target)
            .cloned()
            .unwrap_or_default()
    }

    /// Rows in one target's `migrations` table.
    pub fn row_count(&self, target: &Target) -> usize {
        self.state
            .lock()
            .unwrap()
            .rows
            .get(target)
            .map_or(0, Vec::len)
    }

    /// Rows across every database.
    pub fn total_rows(&self) -> usize {
        self.state.lock().unwrap().rows.values().map(Vec::len).sum()
    }

    /// How many times `apply_migrations` was called.
    pub fn writes(&self) -> usize {
        self.state.lock().unwrap().writes
    }
}

fn owned(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| (*n).to_owned()).collect()
}

impl TenancyBackend for FakeBackend {
    fn tenant_for_domain<'a>(
        &'a self,
        domain: &'a Domain,
    ) -> BoxFuture<'a, BackendResult<Option<String>>> {
        Box::pin(async move {
            Ok(self
                .state
                .lock()
                .unwrap()
                .domains
                .get(domain.as_str())
                .cloned())
        })
    }

    fn tenant_ids(&self) -> BoxFuture<'_, BackendResult<Vec<String>>> {
        Box::pin(async move {
            let state = self.state.lock().unwrap();
            let mut ids: Vec<String> = Vec::new();
            for id in state.domains.values() {
                if !ids.contains(id) {
                    ids.push(id.clone());
                }
            }
            Ok(ids)
        })
    }

    fn expected_migrations<'a>(
        &'a self,
        target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async move {
            Ok(self
                .state
                .lock()
                .unwrap()
                .expected
                .get(target)
                .cloned()
                .unwrap_or_default())
        })
    }

    fn recorded_migrations<'a>(
        &'a self,
        target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async move {
            let state = self.state.lock().unwrap();
            if state.fail_recorded {
                return Err(BackendError::new("injected: recorded_migrations failed"));
            }
            Ok(state.rows.get(target).cloned().unwrap_or_default())
        })
    }

    fn pending_seeders<'a>(
        &'a self,
        target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async move {
            Ok(self
                .state
                .lock()
                .unwrap()
                .seeders
                .get(target)
                .cloned()
                .unwrap_or_default())
        })
    }

    fn apply_migrations<'a>(
        &'a self,
        target: &'a Target,
        pending: &'a [String],
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            let mut s = self.state.lock().unwrap();
            s.writes += 1;
            let limit = s.fail_apply_after;
            let mut applied = 0;
            for name in pending {
                // Re-read under the lock: a name already recorded is skipped, never re-run.
                if s.rows.get(target).is_some_and(|r| r.contains(name)) {
                    continue;
                }
                if limit == Some(applied) {
                    return Err(BackendError::new("injected: apply_migrations failed"));
                }
                s.rows.entry(target.clone()).or_default().push(name.clone());
                applied += 1;
            }
            Ok(())
        })
    }
}

/// Minimal executor: the crate has no async runtime dependency.
pub fn block_on<T>(fut: impl std::future::Future<Output = T>) -> T {
    use std::sync::Arc;
    use std::task::{Context, Poll, Wake, Waker};
    use std::thread;

    struct ThreadWaker(thread::Thread);
    impl Wake for ThreadWaker {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let mut fut = std::pin::pin!(fut);
    let waker = Waker::from(Arc::new(ThreadWaker(thread::current())));
    let mut cx = Context::from_waker(&waker);
    loop {
        if let Poll::Ready(v) = fut.as_mut().poll(&mut cx) {
            return v;
        }
        thread::park();
    }
}
