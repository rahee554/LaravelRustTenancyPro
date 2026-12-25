//! Tenants `a` and `b`, their databases and the tools, all in memory.

use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::super::*;
use crate::backend::{BackendResult, BoxFuture, TenancyBackend};
use crate::domain::Domain;
use crate::ops::backup::{
    BackupError, ProcessRunner, TenantConnections, ToolCommand, ToolIo, ToolOutput,
};
use crate::secret::Secret;
use crate::tenant::{TenantDatabase, TenantStatus};

#[derive(Default, Clone, Copy, PartialEq)]
pub(super) enum Fault {
    #[default]
    None,
    Backup,
    ActivatedDuringBackup,
    Drop,
    NotEmptied,
    Migrate,
    Seed,
    NoMigrations,
    OpensCentral,
    OpensAnother,
    Unfinished,
}

pub(super) struct State {
    pub(super) status: TenantStatus,
    pub(super) database: &'static str,
    pub(super) other_database: &'static str,
    fault: Fault,
    recorded: Vec<String>,
    log: Vec<String>,
}

/// Tenants `a` and `b`, their databases and the tools, in one place.
pub(super) struct World(Mutex<State>);

impl World {
    pub(super) fn new(status: TenantStatus) -> Self {
        Self(Mutex::new(State {
            status,
            database: "tenant_a",
            other_database: "tenant_b",
            fault: Fault::None,
            recorded: vec!["m1".to_owned(), "m2".to_owned()],
            log: Vec::new(),
        }))
    }

    pub(super) fn failing(fault: Fault) -> Self {
        let world = Self::new(TenantStatus::Suspended);
        world.0.lock().unwrap().fault = fault;
        world
    }

    pub(super) fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    pub(super) fn log(&self) -> Vec<String> {
        self.state().log.clone()
    }

    fn summary(&self, id: &str) -> TenantSummary {
        let state = self.state();
        let (status, database) = match id {
            "a" => (state.status, state.database),
            _ => (TenantStatus::Suspended, state.other_database),
        };
        TenantSummary {
            id: TenantId::new(id).unwrap(),
            status,
            domains: vec![format!("{id}.example.com")],
            host: "db.local".to_owned(),
            database: DatabaseName::new(database).unwrap(),
        }
    }
}

impl TenancyBackend for World {
    fn tenant_for_domain<'a>(
        &'a self,
        _: &'a Domain,
    ) -> BoxFuture<'a, BackendResult<Option<String>>> {
        Box::pin(async { Ok(None) })
    }

    fn tenant_ids(&self) -> BoxFuture<'_, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(vec!["a".to_owned(), "b".to_owned()]) })
    }

    fn expected_migrations<'a>(
        &'a self,
        _: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async move {
            Ok(match self.state().fault {
                Fault::NoMigrations => Vec::new(),
                _ => vec!["m1".to_owned(), "m2".to_owned()],
            })
        })
    }

    fn recorded_migrations<'a>(
        &'a self,
        _: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async move { Ok(self.state().recorded.clone()) })
    }

    fn pending_seeders<'a>(&'a self, _: &'a Target) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn apply_migrations<'a>(
        &'a self,
        target: &'a Target,
        pending: &'a [String],
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            assert_eq!(*target, Target::Tenant("a".to_owned()));
            let mut state = self.state();
            state.log.push("migrate".to_owned());
            if state.fault == Fault::Migrate {
                state.recorded = pending[..1].to_vec();
                return Err(BackendError::new("m2 is broken"));
            }
            state.recorded = pending.to_vec();
            Ok(())
        })
    }
}

impl TenantConnections for World {
    fn connection<'a>(
        &'a self,
        id: &'a str,
    ) -> BoxFuture<'a, Result<Option<TenantDatabase>, BackendError>> {
        Box::pin(async move {
            let database = self.summary(id).database;
            Ok(Some(TenantDatabase::new(
                "db.local",
                database,
                "app",
                Secret::new("pw"),
            )))
        })
    }
}

impl TenantAdmin for World {
    fn central_database(&self) -> &str {
        "central_db"
    }

    fn provisioning<'a>(&'a self, _: &'a TenantId) -> BoxFuture<'a, Result<bool, BackendError>> {
        Box::pin(async move {
            if self.state().fault == Fault::Unfinished {
                return Ok(true);
            }
            Err(BackendError::new(NO_CREATE_STEPS))
        })
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<TenantSummary>, BackendError>> {
        Box::pin(async move { Ok(vec![self.summary("a"), self.summary("b")]) })
    }

    fn find<'a>(
        &'a self,
        id: &'a TenantId,
    ) -> BoxFuture<'a, Result<Option<TenantSummary>, BackendError>> {
        Box::pin(async move { Ok(Some(self.summary(id.as_str()))) })
    }

    fn drop_tenant<'a>(
        &'a self,
        _: &'a TenantId,
        _: &'a DatabaseName,
    ) -> BoxFuture<'a, Result<bool, BackendError>> {
        panic!("tenant:migrate-fresh must not drop the tenant");
    }
}

impl FreshDatabase for World {
    fn identify<'a>(
        &'a self,
        tenant: &'a Tenant,
    ) -> BoxFuture<'a, Result<(DatabaseIdentity, DatabaseIdentity), BackendError>> {
        Box::pin(async move {
            let server = |name: &str| DatabaseIdentity::Server {
                engine: "mysql",
                name: name.to_owned(),
            };
            let own = match self.state().fault {
                Fault::OpensCentral => "CENTRAL_DB",
                Fault::OpensAnother => "tenant_b",
                _ => tenant.database.name.as_str(),
            };
            Ok((server(own), server("central_db")))
        })
    }

    fn drop_all<'a>(&'a self, tenant: &'a Tenant) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async move {
            let mut state = self.state();
            state
                .log
                .push(format!("drop {}", tenant.database.name.as_str()));
            match state.fault {
                Fault::Drop => return Err(BackendError::new("no right to drop")),
                Fault::NotEmptied => {}
                _ => state.recorded.clear(),
            }
            Ok(())
        })
    }

    fn seed<'a>(&'a self, _: &'a Tenant) -> BoxFuture<'a, Result<Vec<String>, BackendError>> {
        Box::pin(async move {
            let mut state = self.state();
            state.log.push("seed".to_owned());
            match state.fault {
                Fault::Seed => Err(BackendError::new("seeder broke")),
                _ => Ok(vec!["core".to_owned()]),
            }
        })
    }
}

impl ProcessRunner for World {
    fn run<'a>(
        &'a self,
        _: &'a ToolCommand,
        io: ToolIo,
    ) -> BoxFuture<'a, Result<ToolOutput, BackupError>> {
        Box::pin(async move {
            let mut state = self.state();
            state.log.push("backup".to_owned());
            if state.fault == Fault::ActivatedDuringBackup {
                state.status = TenantStatus::Active;
            }
            let success = state.fault != Fault::Backup;
            io.stdout
                .expect("the dump goes to a file")
                .write_all(b"-- Dump completed\n")
                .unwrap();
            Ok(ToolOutput {
                success,
                status: "exit 0".to_owned(),
                stderr: String::new(),
            })
        })
    }
}

pub(super) struct Scratch(pub(super) PathBuf);

impl Scratch {
    pub(super) fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("tp-fresh-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
