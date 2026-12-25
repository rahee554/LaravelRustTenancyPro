//! Fakes for the `tenant:restore` live-tenant guard: a `TenantAdmin` with scripted records, and
//! request and run helpers.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

use laravel_rust_tenancy_pro::backend::{BackendError, BackendResult, BoxFuture};
use laravel_rust_tenancy_pro::ops::admin::{TenantAdmin, TenantSummary};
use laravel_rust_tenancy_pro::ops::backup::{BackupError, BackupSettings};
use laravel_rust_tenancy_pro::ops::restore::{
    PreRestoreBackup, RestoreReport, RestoreRequest, restore_tenant,
};
use laravel_rust_tenancy_pro::{DatabaseName, TenantId, TenantStatus};

use super::{Backend, DUMP_A, FakeRunner, block_on, connections, dir};

pub const CENTRAL: &str = "central_db";

/// A `TenantAdmin` that knows the tenant records `restore_tenant` reads.
pub struct Admin {
    pub tenants: Mutex<BTreeMap<String, TenantSummary>>,
    /// After the first `find`, every tenant gets this status (a change while the restore runs).
    pub then: Mutex<Option<TenantStatus>>,
    /// `find` fails with a backend error.
    pub broken: bool,
    pub finds: Mutex<usize>,
}

pub fn summary(id: &str, database: &str, status: TenantStatus) -> TenantSummary {
    TenantSummary {
        id: TenantId::new(id).unwrap(),
        status,
        domains: vec![],
        host: "db.internal".into(),
        database: DatabaseName::new(database).unwrap(),
    }
}

impl Admin {
    pub fn with(records: &[(&str, &str, TenantStatus)]) -> Self {
        Self {
            tenants: Mutex::new(
                records
                    .iter()
                    .map(|(id, db, status)| ((*id).to_owned(), summary(id, db, *status)))
                    .collect(),
            ),
            then: Mutex::new(None),
            broken: false,
            finds: Mutex::new(0),
        }
    }
    pub fn then_status(self, status: TenantStatus) -> Self {
        *self.then.lock().unwrap() = Some(status);
        self
    }
    pub fn broken(mut self) -> Self {
        self.broken = true;
        self
    }
    pub fn finds(&self) -> usize {
        *self.finds.lock().unwrap()
    }
}

/// Tenants `a` (`tenant_a`) and `b` (`tenant_b`) with `status`.
pub fn admin(status: TenantStatus) -> Admin {
    Admin::with(&[("a", "tenant_a", status), ("b", "tenant_b", status)])
}

/// Both test tenants suspended: a restore needs no `--live`.
pub fn suspended() -> Admin {
    admin(TenantStatus::Suspended)
}

/// A confirmed request without the pre-restore backup, as the tests before the guard ran.
pub fn request<'a>(id: &'a str, file: &'a str) -> RestoreRequest<'a> {
    RestoreRequest::new(id, file).confirmed(id).backup(None)
}

impl TenantAdmin for Admin {
    fn central_database(&self) -> &str {
        CENTRAL
    }
    fn list(&self) -> BoxFuture<'_, BackendResult<Vec<TenantSummary>>> {
        Box::pin(async move { Ok(self.tenants.lock().unwrap().values().cloned().collect()) })
    }
    fn find<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, BackendResult<Option<TenantSummary>>> {
        Box::pin(async move {
            *self.finds.lock().unwrap() += 1;
            if self.broken {
                return Err(BackendError::new("central database unavailable"));
            }
            let mut tenants = self.tenants.lock().unwrap();
            let found = tenants.get(id.as_str()).cloned();
            if let Some(status) = *self.then.lock().unwrap() {
                for record in tenants.values_mut() {
                    record.status = status;
                }
            }
            Ok(found)
        })
    }
    fn drop_tenant<'a>(
        &'a self,
        _: &'a TenantId,
        _: &'a DatabaseName,
    ) -> BoxFuture<'a, BackendResult<bool>> {
        Box::pin(async { Err(BackendError::new("not used")) })
    }
}

/// `restore_tenant` for the test tenants `a` and `b`.
pub fn run(
    admin: &Admin,
    runner: &FakeRunner,
    settings: &BackupSettings,
    request: &RestoreRequest<'_>,
) -> Result<RestoreReport, BackupError> {
    block_on(restore_tenant(
        &Backend(vec!["a", "b"]),
        &connections(),
        admin,
        runner,
        settings,
        request,
    ))
}

/// A pre-restore backup named `<id>-<secs>.sql`, without routines.
pub fn backup_at(secs: u64) -> Option<PreRestoreBackup> {
    Some(PreRestoreBackup {
        routines: false,
        unix_secs: secs,
    })
}

/// A backup directory holding the valid dump `a.sql` for tenant `a`.
pub fn with_dump(name: &str) -> (PathBuf, BackupSettings) {
    let d = dir(name);
    std::fs::write(d.join("a.sql"), DUMP_A).unwrap();
    let settings = BackupSettings::new(&d);
    (d, settings)
}
