//! An in-memory pool for the console tests: the current schema is the one migration `m1`.

use std::sync::Mutex;

use laravel_rust_tenancy_pro::backend::{BackendResult, BoxFuture};
use laravel_rust_tenancy_pro::pending::{
    PendingDatabase, PendingEngine, PendingState, PendingStore,
};
use laravel_rust_tenancy_pro::tenant::{DatabaseName, TenantId};

#[derive(Default)]
pub struct Pool {
    rows: Mutex<Vec<PendingDatabase>>,
}

fn done<'a, T: Send + 'a>(value: T) -> BoxFuture<'a, BackendResult<T>> {
    Box::pin(async move { Ok(value) })
}

impl Pool {
    pub fn put(&self, name: &str, state: PendingState, schema: &str) {
        self.rows.lock().unwrap().push(PendingDatabase {
            name: DatabaseName::new(name).unwrap(),
            state,
            migrations: vec![schema.to_owned()],
            claimed_by: None,
        });
    }

    pub fn claim_for(&self, name: &str, id: &str) {
        for row in self.rows.lock().unwrap().iter_mut() {
            if row.name.as_str() == name {
                row.state = PendingState::Claimed;
                row.claimed_by = Some(TenantId::new(id).unwrap());
            }
        }
    }

    pub fn rows(&self) -> Vec<(String, PendingState)> {
        let rows = self.rows.lock().unwrap();
        rows.iter()
            .map(|r| (r.name.as_str().to_owned(), r.state))
            .collect()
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

impl PendingStore for Pool {
    fn list(&self) -> BoxFuture<'_, BackendResult<Vec<PendingDatabase>>> {
        done(self.rows.lock().unwrap().clone())
    }

    fn insert<'a>(&'a self, name: &'a DatabaseName) -> BoxFuture<'a, BackendResult<()>> {
        self.put(name.as_str(), PendingState::Building, "");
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
        done(self.change(name, PendingState::Ready, |r| {
            r.state = PendingState::Claimed;
            r.claimed_by = Some(id.clone());
        }))
    }

    fn release<'a>(
        &'a self,
        name: &'a DatabaseName,
        _: &'a TenantId,
    ) -> BoxFuture<'a, BackendResult<bool>> {
        done(self.change(name, PendingState::Claimed, |r| {
            r.state = PendingState::Ready;
            r.claimed_by = None;
        }))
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
        _: &'a DatabaseName,
    ) -> BoxFuture<'a, BackendResult<Option<bool>>> {
        done(None)
    }
}

impl PendingEngine for Pool {
    fn refusal(&self) -> Option<String> {
        None
    }

    fn new_name(&self) -> BackendResult<DatabaseName> {
        let n = self.rows.lock().unwrap().len();
        Ok(DatabaseName::new(format!("tenant_pool_{n}")).unwrap())
    }

    fn migrations(&self) -> BoxFuture<'_, BackendResult<Vec<String>>> {
        done(vec!["m1".to_owned()])
    }

    fn create<'a>(&'a self, _: &'a DatabaseName) -> BoxFuture<'a, BackendResult<()>> {
        done(())
    }

    fn exists<'a>(&'a self, _: &'a DatabaseName) -> BoxFuture<'a, BackendResult<bool>> {
        done(true)
    }

    fn migrate<'a>(&'a self, _: &'a DatabaseName) -> BoxFuture<'a, BackendResult<()>> {
        done(())
    }

    fn drop_database<'a>(&'a self, _: &'a DatabaseName) -> BoxFuture<'a, BackendResult<()>> {
        done(())
    }
}
