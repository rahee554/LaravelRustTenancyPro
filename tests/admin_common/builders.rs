//! Builders and helpers of the fake `TenantAdmin`.

use std::sync::atomic::Ordering;

use laravel_rust_tenancy_pro::backend::BackendError;
use laravel_rust_tenancy_pro::ops::admin::TenantSummary;
use laravel_rust_tenancy_pro::tenant::{DatabaseName, TenantId, TenantStatus};

use super::FakeAdmin;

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

    /// `domain` is a central domain.
    pub fn with_central_domain(self, domain: &str) -> Self {
        self.central_domains.lock().unwrap().push(domain.to_owned());
        self
    }

    /// The named create step fails once.
    pub fn failing_at(self, step: &str) -> Self {
        self.fail_at.lock().unwrap().push(step.to_owned());
        self
    }

    /// Someone else creates `db` right after the next existence check, so the create that follows
    /// fails with "database exists" (MySQL 1007).
    pub fn with_database_created_after_check(self, db: &str) -> Self {
        self.appear_after_check.lock().unwrap().push(db.to_owned());
        self
    }

    pub(super) fn trip(&self, step: &str) -> Result<(), BackendError> {
        let mut f = self.fail_at.lock().unwrap();
        if let Some(i) = f.iter().position(|s| s == step) {
            f.remove(i);
            return Err(BackendError::new(format!("injected failure at {step}")));
        }
        Ok(())
    }

    pub(super) fn note(&self, line: String) {
        self.log.lock().unwrap().push(line);
    }

    /// The row of `id` is gone, and with it the record of the database its create made.
    pub(super) fn forget_owned(&self, id: &TenantId) {
        let prefix = format!("{id}:");
        self.owned
            .lock()
            .unwrap()
            .retain(|o| !o.starts_with(&prefix));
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
