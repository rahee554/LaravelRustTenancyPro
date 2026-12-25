//! A stateful fake `TenantAdmin`: create inserts the record, drop removes the database first and
//! the record second, and every step is logged.

#![allow(dead_code)]

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use laravel_rust_tenancy_pro::backend::{BackendError, BoxFuture};
use laravel_rust_tenancy_pro::domain::Domain;
use laravel_rust_tenancy_pro::ops::admin::{NewTenant, TenantAdmin, TenantSummary};
use laravel_rust_tenancy_pro::tenant::{DatabaseName, TenantId, TenantStatus};

mod builders;

// Not every test binary uses every helper; the re-export is still the shared API.
#[allow(unused_imports)]
pub use builders::summary;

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
    /// Create steps in order, plus rollback steps: `reserve:<id>`, `create-db:<name>`,
    /// `migrate:<name>`, `finish:<id>`, `rollback-drop-db:<name>`, `rollback-release:<id>`.
    pub log: Mutex<Vec<String>>,
    /// Ids whose row still carries the provisioning marker.
    pub provisioning_ids: Mutex<Vec<String>>,
    /// The named step fails (once), after doing its side effect where it has one. Names:
    /// `reserve`, `database_exists`, `create_database`, `migrate`, `finish`, `drop_database`,
    /// `release`, `provisioning`; `create_database_early` fails the create before it makes
    /// anything, and `finish_reply` fails after the marker is cleared.
    pub fail_at: Mutex<Vec<String>>,
    /// The next drop removes the database, then fails before the record step (once).
    pub fail_drop_between_steps: AtomicBool,
    /// Databases a create of this fake made, as `<id>:<database>` (the L8 ownership record).
    pub owned: Mutex<Vec<String>>,
    /// Central domains, refused as tenant domains.
    pub central_domains: Mutex<Vec<String>>,
    /// Databases someone else creates right after the next existence check (the 1007 race).
    pub appear_after_check: Mutex<Vec<String>>,
}

impl TenantAdmin for FakeAdmin {
    fn central_database(&self) -> &str {
        CENTRAL
    }

    fn is_central_domain(&self, domain: &Domain) -> bool {
        let central = self.central_domains.lock().unwrap();
        central
            .iter()
            .any(|d| d.eq_ignore_ascii_case(domain.as_str()))
    }

    fn owns_database<'a>(
        &'a self,
        id: &'a TenantId,
        database: &'a DatabaseName,
    ) -> BoxFuture<'a, Result<bool, BackendError>> {
        let key = format!("{id}:{}", database.as_str());
        Box::pin(async move { Ok(self.owned.lock().unwrap().contains(&key)) })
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

    fn reserve<'a>(&'a self, tenant: &'a NewTenant) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async move {
            self.trip("reserve")?;
            self.created.lock().unwrap().push(tenant.id.to_string());
            self.passwords
                .lock()
                .unwrap()
                .push(tenant.password.expose().to_owned());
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
            self.provisioning_ids
                .lock()
                .unwrap()
                .push(tenant.id.to_string());
            self.note(format!("reserve:{}", tenant.id));
            Ok(())
        })
    }

    fn provisioning<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<bool, BackendError>> {
        Box::pin(async move {
            self.trip("provisioning")?;
            Ok(self
                .provisioning_ids
                .lock()
                .unwrap()
                .iter()
                .any(|p| p == id.as_str()))
        })
    }

    fn database_exists<'a>(
        &'a self,
        database: &'a DatabaseName,
    ) -> BoxFuture<'a, Result<bool, BackendError>> {
        Box::pin(async move {
            self.trip("database_exists")?;
            let mut dbs = self.databases.lock().unwrap();
            let found = dbs.iter().any(|d| d == database.as_str());
            dbs.extend(self.appear_after_check.lock().unwrap().drain(..));
            Ok(found)
        })
    }

    fn create_database<'a>(
        &'a self,
        tenant: &'a NewTenant,
    ) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async move {
            self.trip("create_database_early")?;
            let name = tenant.database.as_str().to_owned();
            if self.databases.lock().unwrap().contains(&name) {
                // Like MySQL errno 1007: nothing is made, the existing database is not ours.
                return Err(BackendError::new("database exists"));
            }
            self.databases.lock().unwrap().push(name);
            let made = format!("{}:{}", tenant.id, tenant.database.as_str());
            self.owned.lock().unwrap().push(made);
            self.note(format!("create-db:{}", tenant.database.as_str()));
            // Fails after the side effect, like a half-created database.
            self.trip("create_database")
        })
    }

    fn adopt_database<'a>(
        &'a self,
        tenant: &'a NewTenant,
    ) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async move {
            self.trip("adopt_database")?;
            let made = format!("{}:{}", tenant.id, tenant.database.as_str());
            self.owned.lock().unwrap().push(made);
            self.note(format!("adopt-db:{}", tenant.database.as_str()));
            Ok(())
        })
    }

    fn migrate_database<'a>(
        &'a self,
        tenant: &'a NewTenant,
    ) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async move {
            self.note(format!("migrate:{}", tenant.database.as_str()));
            // The failure text carries the password, to prove it is redacted.
            if self.trip("migrate").is_err() {
                return Err(BackendError::new(format!(
                    "migration failed using password {}",
                    tenant.password.expose()
                )));
            }
            Ok(())
        })
    }

    fn finish_create<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async move {
            self.trip("finish")?;
            self.provisioning_ids
                .lock()
                .unwrap()
                .retain(|p| p != id.as_str());
            self.note(format!("finish:{id}"));
            self.trip("finish_reply")
        })
    }

    fn drop_database<'a>(
        &'a self,
        database: &'a DatabaseName,
    ) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async move {
            self.trip("drop_database")?;
            self.databases
                .lock()
                .unwrap()
                .retain(|d| d != database.as_str());
            let suffix = format!(":{}", database.as_str());
            self.owned.lock().unwrap().retain(|o| !o.ends_with(&suffix));
            self.note(format!("rollback-drop-db:{}", database.as_str()));
            Ok(())
        })
    }

    fn release<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async move {
            self.trip("release")?;
            self.tenants.lock().unwrap().retain(|t| &t.id != id);
            self.provisioning_ids
                .lock()
                .unwrap()
                .retain(|p| p != id.as_str());
            self.forget_owned(id);
            self.note(format!("rollback-release:{id}"));
            Ok(())
        })
    }

    fn drop_tenant<'a>(
        &'a self,
        id: &'a TenantId,
        database: &'a DatabaseName,
    ) -> BoxFuture<'a, Result<bool, BackendError>> {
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
            let removed = {
                let mut tenants = self.tenants.lock().unwrap();
                let before = tenants.len();
                tenants.retain(|t| &t.id != id);
                tenants.len() != before
            };
            self.provisioning_ids
                .lock()
                .unwrap()
                .retain(|p| p != id.as_str());
            self.forget_owned(id);
            self.steps.lock().unwrap().push(format!("drop-record:{id}"));
            Ok(removed)
        })
    }
}
