//! In-memory [`PendingStore`] and [`PendingEngine`] for the pool's tests. `list` gives way once, so
//! two callers joined on one thread interleave between reading and claiming.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use super::{PendingDatabase, PendingEngine, PendingPool, PendingState, PendingStore};
use crate::backend::{BackendError, BackendResult, BoxFuture};
use crate::tenant::{DatabaseName, TenantId};

#[derive(Default)]
pub(super) struct Fake {
    pub rows: Mutex<Vec<PendingDatabase>>,
    /// Database name of a `tenants` row, and whether its create is unfinished.
    pub tenants: Mutex<BTreeMap<String, bool>>,
    pub databases: Mutex<BTreeSet<String>>,
    pub schema: Mutex<Vec<String>>,
    /// `create`, `migrate` or `drop` (the database) fails while listed.
    pub failing: Mutex<Vec<&'static str>>,
    pub refusal: Mutex<Option<String>>,
    names: AtomicUsize,
    /// New tenants are on another engine than the pool's.
    pub other_engine: Mutex<bool>,
    /// How many claims succeeded.
    pub claims: Mutex<usize>,
}

pub(super) fn db(name: &str) -> DatabaseName {
    DatabaseName::new(name).unwrap()
}

impl Fake {
    pub fn new() -> Arc<Self> {
        let fake = Arc::new(Self::default());
        *fake.schema.lock().unwrap() = vec!["m1".to_owned()];
        fake
    }

    pub fn pool(self: &Arc<Self>) -> PendingPool {
        PendingPool::new(self.clone(), self.clone())
    }

    pub fn put(&self, name: &str, state: PendingState, migrations: &[&str], by: Option<&str>) {
        self.databases.lock().unwrap().insert(name.to_owned());
        self.rows.lock().unwrap().push(PendingDatabase {
            name: db(name),
            state,
            migrations: migrations.iter().map(|m| (*m).to_owned()).collect(),
            claimed_by: by.map(|id| TenantId::new(id).unwrap()),
        });
    }

    pub fn row(&self, name: &str) -> Option<PendingDatabase> {
        let rows = self.rows.lock().unwrap();
        rows.iter().find(|r| r.name.as_str() == name).cloned()
    }

    pub fn has_database(&self, name: &str) -> bool {
        self.databases.lock().unwrap().contains(name)
    }

    fn trip(&self, step: &'static str) -> BackendResult<()> {
        if self.failing.lock().unwrap().contains(&step) {
            return Err(BackendError::new(format!("{step} failed")));
        }
        Ok(())
    }

    fn change(
        &self,
        name: &DatabaseName,
        from: PendingState,
        apply: impl FnOnce(&mut PendingDatabase),
    ) -> bool {
        let mut rows = self.rows.lock().unwrap();
        match rows.iter_mut().find(|r| &r.name == name && r.state == from) {
            Some(row) => {
                apply(row);
                true
            }
            None => false,
        }
    }
}

struct YieldOnce(bool);

impl Future for YieldOnce {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.0 {
            return Poll::Ready(());
        }
        self.0 = true;
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

fn done<'a, T: Send + 'a>(value: T) -> BoxFuture<'a, BackendResult<T>> {
    Box::pin(async move { Ok(value) })
}

impl PendingStore for Fake {
    fn list(&self) -> BoxFuture<'_, BackendResult<Vec<PendingDatabase>>> {
        Box::pin(async move {
            let rows = self.rows.lock().unwrap().clone();
            YieldOnce(false).await;
            Ok(rows)
        })
    }

    fn insert<'a>(&'a self, name: &'a DatabaseName) -> BoxFuture<'a, BackendResult<()>> {
        self.rows.lock().unwrap().push(PendingDatabase {
            name: name.clone(),
            state: PendingState::Building,
            migrations: Vec::new(),
            claimed_by: None,
        });
        done(())
    }

    fn publish<'a>(
        &'a self,
        name: &'a DatabaseName,
        from: PendingState,
        migrations: &'a [String],
    ) -> BoxFuture<'a, BackendResult<bool>> {
        done(self.change(name, from, |r| {
            r.state = PendingState::Ready;
            r.migrations = migrations.to_vec();
        }))
    }

    fn claim<'a>(
        &'a self,
        name: &'a DatabaseName,
        id: &'a TenantId,
    ) -> BoxFuture<'a, BackendResult<bool>> {
        let holds_one = self
            .rows
            .lock()
            .unwrap()
            .iter()
            .any(|r| r.claimed_by.as_ref() == Some(id));
        let claimed = !holds_one
            && self.change(name, PendingState::Ready, |r| {
                r.state = PendingState::Claimed;
                r.claimed_by = Some(id.clone());
            });
        *self.claims.lock().unwrap() += usize::from(claimed);
        done(claimed)
    }

    fn release<'a>(
        &'a self,
        name: &'a DatabaseName,
        id: &'a TenantId,
    ) -> BoxFuture<'a, BackendResult<bool>> {
        let held = self
            .rows
            .lock()
            .unwrap()
            .iter()
            .any(|r| &r.name == name && r.claimed_by.as_ref() == Some(id));
        done(
            held && self.change(name, PendingState::Claimed, |r| {
                r.state = PendingState::Ready;
                r.claimed_by = None;
            }),
        )
    }

    fn set_state<'a>(
        &'a self,
        name: &'a DatabaseName,
        from: PendingState,
        to: PendingState,
    ) -> BoxFuture<'a, BackendResult<bool>> {
        done(self.change(name, from, |r| r.state = to))
    }

    fn delete<'a>(&'a self, name: &'a DatabaseName) -> BoxFuture<'a, BackendResult<()>> {
        self.rows.lock().unwrap().retain(|r| &r.name != name);
        done(())
    }

    fn tenant_naming<'a>(
        &'a self,
        name: &'a DatabaseName,
    ) -> BoxFuture<'a, BackendResult<Option<bool>>> {
        done(self.tenants.lock().unwrap().get(name.as_str()).copied())
    }
}

impl PendingEngine for Fake {
    fn refusal(&self) -> Option<String> {
        self.refusal.lock().unwrap().clone()
    }

    fn matches_new_tenant(&self) -> BoxFuture<'_, BackendResult<bool>> {
        done(!*self.other_engine.lock().unwrap())
    }

    fn new_name(&self) -> BackendResult<DatabaseName> {
        let n = self.names.fetch_add(1, Ordering::SeqCst);
        Ok(db(&format!("tenant_pool_{n}")))
    }

    fn migrations(&self) -> BoxFuture<'_, BackendResult<Vec<String>>> {
        done(self.schema.lock().unwrap().clone())
    }

    fn create<'a>(&'a self, name: &'a DatabaseName) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            self.trip("create")?;
            let new = self
                .databases
                .lock()
                .unwrap()
                .insert(name.as_str().to_owned());
            if new {
                Ok(())
            } else {
                Err(BackendError::new("database exists"))
            }
        })
    }

    fn exists<'a>(&'a self, name: &'a DatabaseName) -> BoxFuture<'a, BackendResult<bool>> {
        done(self.has_database(name.as_str()))
    }

    fn migrate<'a>(&'a self, _name: &'a DatabaseName) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move { self.trip("migrate") })
    }

    fn drop_database<'a>(&'a self, name: &'a DatabaseName) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            self.trip("drop")?;
            self.databases.lock().unwrap().remove(name.as_str());
            Ok(())
        })
    }
}
