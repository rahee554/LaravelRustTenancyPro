//! Test-only: the stand-in resolver and user of the limit tests, every configuration of tenant
//! engines, and the lock that serialises the lib tests that boot a `laravel::Application`.
//!
//! The framework's database manager and the tests' shared `PoolBudget` are process-global, so a
//! test that reads the default connection or the pool counts would see another test's changes
//! when they run in parallel. Each such test takes this lock first and holds it until it ends.

use std::sync::{Arc, Mutex, MutexGuard};

use laravel::auth::Authenticatable;
use laravel::config::database::{ConnectionConfig, Source};
use laravel::hash::PasswordHash;
use laravel::http::{Middleware, Next, Request, Response};

use super::{TenantContext, TenantEngine, TenantEngines};
use crate::pool::ConnectionEngine;
use crate::tenant::Tenant;

static SERIAL: Mutex<()> = Mutex::new(());

/// Takes the shared lock, recovering it if an earlier test panicked while holding it.
pub(crate) fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

/// Stand-in for the resolver: puts the tenant named in `x-test-tenant` into the request.
#[derive(Clone)]
pub(crate) struct TenantFromHeader;

impl Middleware for TenantFromHeader {
    async fn handle(&self, mut request: Request, next: Next) -> laravel::Result<Response> {
        if let Some(id) = request.header("x-test-tenant").map(str::to_owned) {
            let context = TenantContext::new(Arc::new(crate::pool::tests::tenant(&id)));
            request.extensions_mut().insert(context);
        }
        Ok(next.run(request).await)
    }
}

/// A user with an id and, for sign-in tests, a password.
#[derive(Clone)]
pub(crate) struct TestUser {
    pub(crate) id: u64,
    pub(crate) password: Option<PasswordHash>,
}

impl Authenticatable for TestUser {
    type Id = u64;

    fn auth_id(&self) -> u64 {
        self.id
    }

    fn auth_password(&self) -> Option<&PasswordHash> {
        self.password.as_ref()
    }

    fn remember_token(&self) -> Option<&str> {
        None
    }
}

/// The folder of the SQLite tenants of [`engine_of`], unique to this test process.
#[cfg(feature = "sqlite")]
fn sqlite_folder() -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("tp_engines_{}", std::process::id()));
    std::fs::create_dir_all(&path).expect("create the scratch folder");
    path
}

/// The engine of this kind, the same one each time; `None` when this build has no driver for it.
pub(crate) fn engine_of(kind: ConnectionEngine) -> Option<TenantEngine> {
    match kind {
        ConnectionEngine::MySql => Some(TenantEngine::MySql),
        ConnectionEngine::MariaDb => Some(TenantEngine::MariaDb),
        #[cfg(feature = "postgres")]
        ConnectionEngine::Postgres => {
            let timeouts =
                super::ConnectionSettings::from_config(&crate::config::TenancyConfig::default());
            let settings = crate::postgres::PostgresConnectionSettings::new(timeouts);
            Some(TenantEngine::postgres(settings))
        }
        #[cfg(feature = "sqlite")]
        ConnectionEngine::Sqlite => {
            let folder = crate::sqlite::SqliteDirectory::flat(&sqlite_folder());
            Some(TenantEngine::sqlite(folder.expect("scratch folder")))
        }
        #[cfg(not(all(feature = "postgres", feature = "sqlite")))]
        _ => None,
    }
}

/// Every way to configure engines: each default this build has, with each set of the others.
pub(crate) fn every_configuration() -> Vec<TenantEngines> {
    let built: Vec<TenantEngine> = ConnectionEngine::ALL
        .iter()
        .filter_map(|kind| engine_of(*kind))
        .collect();
    let mut all = Vec::new();
    for (own, default) in built.iter().enumerate() {
        for set in (0..1_usize << built.len()).filter(|set| set & (1 << own) == 0) {
            let mut engines = TenantEngines::new(default.clone());
            for (n, other) in built.iter().enumerate() {
                if set & (1 << n) != 0 {
                    engines = engines.with(other.clone()).expect("one of each kind");
                }
            }
            all.push(engines);
        }
    }
    all
}

/// Every engine a tenant's record can name, and none.
pub(crate) fn every_stored() -> Vec<Option<ConnectionEngine>> {
    let named = ConnectionEngine::ALL.iter().copied().map(Some);
    std::iter::once(None).chain(named).collect()
}

/// The tenant `id` whose record names `stored`, with a SQLite file for the engine of [`engine_of`].
pub(crate) fn tenant_on(id: &str, stored: Option<ConnectionEngine>) -> Tenant {
    let mut tenant = crate::pool::tests::tenant(id);
    tenant.database.engine = stored;
    #[cfg(feature = "sqlite")]
    {
        let file = format!("{}.sqlite", tenant.database.name.as_str());
        std::fs::write(sqlite_folder().join(file), b"").expect("create the tenant's file");
    }
    tenant
}

/// The engine whose driver opens `config`.
pub(crate) fn kind_of(config: &ConnectionConfig) -> Option<ConnectionEngine> {
    match &config.source {
        Source::MySql(_) => Some(ConnectionEngine::MySql),
        Source::MariaDb(_) => Some(ConnectionEngine::MariaDb),
        #[cfg(feature = "postgres")]
        Source::Postgres(_) => Some(ConnectionEngine::Postgres),
        #[cfg(feature = "sqlite")]
        Source::Sqlite(_) => Some(ConnectionEngine::Sqlite),
        _ => None,
    }
}
