//! Two tenants in real SQLite files, and the ports the command reads from the container.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use laravel::db;

use crate::backend::{BackendError, BackendResult, BoxFuture, TenancyBackend};
use crate::commands::TenantModuleStore;
use crate::domain::Domain;
use crate::modules::{CORE, ModuleCatalog};
use crate::ops::admin::{TenantAdmin, TenantSummary};
use crate::ops::backup::TenantConnections;
use crate::plan::Target;
use crate::secret::Secret;
use crate::seeding::{SeedLedger, SeederFn};
use crate::tenant::{DatabaseName, TenantDatabase, TenantId, TenantStatus};

const BEFORE: &str = "CREATE TABLE notes (owner TEXT); INSERT INTO notes VALUES ('old');
    CREATE TABLE extra (id INTEGER); CREATE VIEW seen AS SELECT owner FROM notes;
    CREATE TABLE migrations (migration TEXT); INSERT INTO migrations VALUES ('m1');";

#[derive(Clone)]
pub(super) struct Files(pub(super) PathBuf);

impl Files {
    pub(super) fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("tp_fresh_{}_{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        let files = Self(dir);
        for id in ["a", "b"] {
            files.open(id).execute_batch(BEFORE).expect("test tables");
        }
        files
    }

    pub(super) fn path(&self, id: &str) -> PathBuf {
        self.0.join(format!("tenant_{id}.sqlite"))
    }

    fn open(&self, id: &str) -> rusqlite::Connection {
        rusqlite::Connection::open(self.path(id)).expect("open test database")
    }

    pub(super) fn text(&self, id: &str, sql: &str) -> String {
        self.open(id)
            .query_row(sql, [], |row| row.get::<_, Option<String>>(0))
            .expect("query")
            .unwrap_or_default()
    }

    pub(super) fn tables(&self, id: &str) -> String {
        self.text(
            id,
            "SELECT group_concat(name) FROM (SELECT name FROM sqlite_master ORDER BY name)",
        )
    }
}

fn summary(id: &str) -> TenantSummary {
    TenantSummary {
        id: TenantId::new(id).unwrap(),
        status: TenantStatus::Suspended,
        domains: vec![format!("{id}.example.com")],
        host: "unused".to_owned(),
        database: DatabaseName::new(format!("tenant_{id}")).unwrap(),
    }
}

impl TenancyBackend for Files {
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
        Box::pin(async { Ok(vec!["m1".to_owned()]) })
    }

    fn recorded_migrations<'a>(
        &'a self,
        target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async move {
            let Target::Tenant(id) = target else {
                return Err(BackendError::new("central"));
            };
            if self.0.join("no-backend").exists() {
                return Err(BackendError::new("another engine"));
            }
            let found = self.tables(id).split(',').any(|name| name == "migrations");
            Ok(if found {
                vec!["m1".to_owned()]
            } else {
                Vec::new()
            })
        })
    }

    fn pending_seeders<'a>(&'a self, _: &'a Target) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn apply_migrations<'a>(
        &'a self,
        target: &'a Target,
        _: &'a [String],
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            let Target::Tenant(id) = target else {
                return Err(BackendError::new("central"));
            };
            self.open(id)
                .execute_batch(
                    "CREATE TABLE notes (owner TEXT); CREATE TABLE migrations (migration TEXT);
                     INSERT INTO migrations VALUES ('m1');",
                )
                .map_err(|e| BackendError::new(e.to_string()))
        })
    }
}

impl TenantConnections for Files {
    fn connection<'a>(
        &'a self,
        id: &'a str,
    ) -> BoxFuture<'a, Result<Option<TenantDatabase>, BackendError>> {
        Box::pin(async move {
            let mut db =
                TenantDatabase::new("unused", summary(id).database, "unused", Secret::new(""));
            // The engine stored with the tenant, when a test wrote one.
            let stored = std::fs::read_to_string(self.0.join(format!("{id}.engine")));
            db.engine = stored.ok().map(|name| name.parse().expect("an engine"));
            Ok(Some(db))
        })
    }
}

impl TenantAdmin for Files {
    fn central_database(&self) -> &str {
        "central"
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<TenantSummary>, BackendError>> {
        Box::pin(async { Ok(vec![summary("a"), summary("b")]) })
    }

    fn find<'a>(
        &'a self,
        id: &'a TenantId,
    ) -> BoxFuture<'a, Result<Option<TenantSummary>, BackendError>> {
        Box::pin(async move { Ok(Some(summary(id.as_str()))) })
    }

    fn drop_tenant<'a>(
        &'a self,
        _: &'a TenantId,
        _: &'a DatabaseName,
    ) -> BoxFuture<'a, Result<bool, BackendError>> {
        panic!("tenant:migrate-fresh must not drop the tenant");
    }
}

/// The ledger already lists the core module: the rebuild seeds it all the same.
#[derive(Default)]
pub(super) struct Ledger(Mutex<Vec<String>>);

impl SeedLedger for Ledger {
    fn seeded<'a>(&'a self, _: &'a str) -> BoxFuture<'a, BackendResult<BTreeSet<String>>> {
        Box::pin(async { Ok(BTreeSet::from([CORE.to_owned()])) })
    }

    fn record<'a>(&'a self, tenant: &'a str, module: &'a str) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            self.0.lock().unwrap().push(format!("{tenant}:{module}"));
            Ok(())
        })
    }
}

pub(super) struct Modules(pub(super) ModuleCatalog);

impl TenantModuleStore for Modules {
    fn catalog(&self) -> &ModuleCatalog {
        &self.0
    }

    fn stored<'a>(&'a self, _: &'a TenantId) -> BoxFuture<'a, BackendResult<Option<Vec<String>>>> {
        Box::pin(async { Ok(Some(Vec::new())) })
    }

    fn insert<'a>(
        &'a self,
        _: &'a TenantId,
        _: &'a [String],
        _: &'a str,
    ) -> BoxFuture<'a, BackendResult<()>> {
        panic!("a rebuild changes no module");
    }

    fn remove<'a>(&'a self, _: &'a TenantId, _: &'a str) -> BoxFuture<'a, BackendResult<()>> {
        panic!("a rebuild changes no module");
    }
}

/// Writes a row through the DEFAULT connection, which must be the tenant's.
pub(super) fn seeder() -> SeederFn {
    Arc::new(|_| {
        Box::pin(async {
            db::default_connection()
                .map_err(|e| BackendError::new(e.to_string()))?
                .query("INSERT INTO notes VALUES ('seeded')")
                .statement()
                .await
                .map(drop)
                .map_err(|e| BackendError::new(e.to_string()))
        })
    })
}
