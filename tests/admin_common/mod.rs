//! A stateful fake `TenantAdmin`: create inserts the record, drop removes the database first and
//! the record second, and every step is logged.

#![allow(dead_code)]

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use laravel_rust_tenancy_pro::backend::{BackendError, BoxFuture};
use laravel_rust_tenancy_pro::ops::admin::{NewTenant, TenantAdmin, TenantSummary};
use laravel_rust_tenancy_pro::tenant::{DatabaseName, TenantId, TenantStatus};

pub const CENTRAL: &str = "central_db";

#[derive(Default)]
pub struct FakeAdmin {
    pub tenants: Mutex<Vec<TenantSummary>>,
    pub created: Mutex<Vec<String>>,
    pub dropped: Mutex<Vec<(String, String)>>,
    pub passwords: Mutex<Vec<String>>,
    /// Databases that currently exist.
    pub databases: Mutex<Vec<String>>,
    /// Ordered log of drop steps: `drop-db:<name>`, `drop-db-already-gone:<name>`,
    /// `drop-record:<id>`.
    pub steps: Mutex<Vec<String>>,
    /// The next create inserts its row and database, then fails (once).
    pub fail_create_after_row: AtomicBool,
    /// The next drop removes the database, then fails before the record step (once).
    pub fail_drop_between_steps: AtomicBool,
}

pub fn summary(id: &str, status: TenantStatus, domain: &str, db: &str) -> TenantSummary {
    TenantSummary {
        id: TenantId::new(id).unwrap(),
        status,
        domains: vec![domain.to_owned()],
        host: "db.internal".to_owned(),
        database: DatabaseName::new(db).unwrap(),
    }
}

impl FakeAdmin {
    /// Seeds a tenant and its database.
    pub fn with(self, t: TenantSummary) -> Self {
        self.databases
            .lock()
            .unwrap()
            .push(t.database.as_str().to_owned());
        self.tenants.lock().unwrap().push(t);
        self
    }

    /// The next create writes the row, then returns an error.
    pub fn failing_create_after_row(self) -> Self {
        self.fail_create_after_row.store(true, Ordering::SeqCst);
        self
    }

    /// The next drop removes the database, then fails with the record still present.
    pub fn failing_drop_between_steps(self) -> Self {
        self.fail_drop_between_steps.store(true, Ordering::SeqCst);
        self
    }

    pub fn writes(&self) -> usize {
        self.created.lock().unwrap().len() + self.dropped.lock().unwrap().len()
    }

    pub fn has_record(&self, id: &str) -> bool {
        self.tenants
            .lock()
            .unwrap()
            .iter()
            .any(|t| t.id.as_str() == id)
    }
}

impl TenantAdmin for FakeAdmin {
    fn central_database(&self) -> &str {
        CENTRAL
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<TenantSummary>, BackendError>> {
        Box::pin(async move { Ok(self.tenants.lock().unwrap().clone()) })
    }

    fn find<'a>(
        &'a self,
        id: &'a TenantId,
    ) -> BoxFuture<'a, Result<Option<TenantSummary>, BackendError>> {
        Box::pin(async move {
            Ok(self
                .tenants
                .lock()
                .unwrap()
                .iter()
                .find(|t| &t.id == id)
                .cloned())
        })
    }

    fn create<'a>(&'a self, tenant: &'a NewTenant) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async move {
            self.created.lock().unwrap().push(tenant.id.to_string());
            self.passwords
                .lock()
                .unwrap()
                .push(tenant.password.expose().to_owned());
            {
                let mut tenants = self.tenants.lock().unwrap();
                if tenants.iter().any(|t| t.id == tenant.id) {
                    return Err(BackendError::new("tenant id already exists"));
                }
                tenants.push(TenantSummary {
                    id: tenant.id.clone(),
                    status: TenantStatus::Inactive,
                    domains: vec![tenant.domain.as_str().to_owned()],
                    host: tenant
                        .host
                        .clone()
                        .unwrap_or_else(|| "db.internal".to_owned()),
                    database: tenant.database.clone(),
                });
            }
            self.databases
                .lock()
                .unwrap()
                .push(tenant.database.as_str().to_owned());
            if self.fail_create_after_row.swap(false, Ordering::SeqCst) {
                return Err(BackendError::new(
                    "provisioning failed after writing the row",
                ));
            }
            Ok(())
        })
    }

    fn drop_tenant<'a>(
        &'a self,
        id: &'a TenantId,
        database: &'a DatabaseName,
    ) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async move {
            self.dropped
                .lock()
                .unwrap()
                .push((id.to_string(), database.as_str().to_owned()));
            // Step 1: the database. Idempotent when it is already gone.
            let name = database.as_str();
            let existed = {
                let mut dbs = self.databases.lock().unwrap();
                let before = dbs.len();
                dbs.retain(|d| d != name);
                dbs.len() != before
            };
            let step = if existed {
                "drop-db"
            } else {
                "drop-db-already-gone"
            };
            self.steps.lock().unwrap().push(format!("{step}:{name}"));
            if self.fail_drop_between_steps.swap(false, Ordering::SeqCst) {
                return Err(BackendError::new(
                    "record removal failed after dropping the database",
                ));
            }
            // Step 2: the record, only after the database step.
            self.tenants.lock().unwrap().retain(|t| &t.id != id);
            self.steps.lock().unwrap().push(format!("drop-record:{id}"));
            Ok(())
        })
    }
}
