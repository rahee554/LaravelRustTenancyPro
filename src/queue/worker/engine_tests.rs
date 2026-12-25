//! Which engine a job opens (security re-review M1). A runtime built without
//! `with_engine` takes the container's [`TenantEngine`]; with neither, the job fails closed
//! instead of assuming MySQL. A runtime engine that disagrees with the container's (another kind,
//! or another SQLite directory) refuses every job before any connection is registered.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use laravel::Application;
use laravel::context::add_hidden;
use laravel::queue::{IntoMiddleware, Queueable, job};
use laravel::time::ExactDuration;

use super::*;
use crate::backend::{BackendError, BoxFuture};
use crate::middleware::test_support::{every_configuration, every_stored, serial, tenant_on};
use crate::middleware::{ConnectionSettings, TenantEngine, TenantEngines};
use crate::pool::tests::tenant;
use crate::pool::{ConnectionEngine, PoolBudget, PoolLimits};
use crate::tenant::{Tenant, TenantId};

/// The default connection each job body saw.
static RAN: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn pools() -> PoolBudget {
    PoolBudget::new(PoolLimits::new(4, 300, 100).unwrap())
}

#[derive(Queueable)]
struct Probe {
    n: u32,
}

#[job]
impl Probe {
    fn middleware(&self) -> impl IntoMiddleware {
        TenantJob
    }

    async fn handle(self) -> laravel::Result<()> {
        RAN.lock()
            .unwrap()
            .push(laravel::db::manager().default_connection_name());
        let _ = self.n;
        Ok(())
    }
}

struct Loader(HashMap<String, Tenant>);

impl TenantLoader for Loader {
    fn load<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, BackendError>> {
        Box::pin(async move { Ok(self.0.get(id.as_str()).cloned()) })
    }
}

/// A runtime for tenant `eng-job` with `own` as its explicit engine, and an application whose
/// container holds `registered`.
fn app(own: Option<TenantEngine>, registered: Option<TenantEngine>) -> Application {
    let tenants = HashMap::from([("eng-job".to_owned(), tenant("eng-job"))]);
    let settings = ConnectionSettings {
        acquire_timeout: ExactDuration::default(),
        idle_timeout: ExactDuration::default(),
    };
    let mut runtime = TenantJobRuntime::new(Arc::new(Loader(tenants)), pools(), settings);
    if let Some(own) = own {
        runtime = runtime.with_engine(own);
    }
    Application::configure()
        .with_services(move |app| {
            app.instance(runtime);
            if let Some(engine) = registered {
                app.instance(engine);
            }
        })
        .create()
}

/// Whether the application's database manager holds the tenant's connection.
async fn registered(app: &Application) -> bool {
    app.scope(async || {
        laravel::db::manager()
            .connection_names()
            .contains(&"tenant:eng-job".to_owned())
    })
    .await
}

async fn run(app: &Application) -> Result<(), String> {
    app.scope(async || {
        add_hidden(TENANT_MARKER, "eng-job".to_owned());
        laravel::queue::dispatch_sync(Probe { n: 1 })
            .await
            .map_err(|e| e.to_string())
    })
    .await
}

fn create_engineless() -> Application {
    app(None, None)
}

fn create_inheriting_mysql() -> Application {
    app(None, Some(TenantEngine::MySql))
}

#[test]
fn a_new_runtime_has_no_engine_of_its_own() {
    let settings = ConnectionSettings {
        acquire_timeout: ExactDuration::default(),
        idle_timeout: ExactDuration::default(),
    };
    let runtime = TenantJobRuntime::new(Arc::new(Loader(HashMap::new())), pools(), settings);
    assert!(runtime.engine().is_none(), "no MySQL default");
}

#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create_engineless)]
async fn no_engine_anywhere_fails_the_job_closed(app: Application) {
    let _serial = serial();
    RAN.lock().unwrap().clear();
    let err = run(&app).await.unwrap_err();
    assert!(
        err.contains("the tenant database engine is not registered"),
        "{err}"
    );
    assert!(!err.contains("eng-job"), "{err}");
    assert!(RAN.lock().unwrap().is_empty(), "the job never ran");
    assert!(!registered(&app).await, "no connection was registered");
}

#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create_inheriting_mysql)]
async fn an_engineless_runtime_uses_the_container_engine(app: Application) {
    let _serial = serial();
    RAN.lock().unwrap().clear();
    run(&app).await.unwrap();
    assert_eq!(*RAN.lock().unwrap(), ["tenant:eng-job"]);
    assert!(registered(&app).await, "the inherited engine registered it");
}

/// The engine `engines` has for a tenant stored on `stored`, or none.
fn picked(engines: &TenantEngines, stored: Option<ConnectionEngine>) -> Option<ConnectionEngine> {
    let kinds = engines.kinds();
    let wanted = stored.unwrap_or(kinds[0]);
    kinds.contains(&wanted).then_some(wanted)
}

/// Every configuration of the runtime with every configuration of the container, and every engine a
/// tenant can be stored on: a job gets the stored engine, and only when both sides agree on it.
#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn a_job_opens_the_stored_engine_only_when_runtime_and_container_agree() {
    let _serial = serial();
    let all = || std::iter::once(None).chain(every_configuration().into_iter().map(Some));
    let settings = ConnectionSettings {
        acquire_timeout: ExactDuration::default(),
        idle_timeout: ExactDuration::default(),
    };
    let runtimes: Vec<TenantJobRuntime> = all()
        .map(|own| {
            let loader = Arc::new(Loader(HashMap::new()));
            let runtime = TenantJobRuntime::new(loader, pools(), settings);
            match own {
                Some(own) => runtime.with_engine(own),
                None => runtime,
            }
        })
        .collect();
    for container in all() {
        let held = container.clone();
        let app = Application::configure()
            .with_services(move |app| {
                if let Some(held) = held {
                    app.instance(held);
                }
            })
            .create();
        for runtime in &runtimes {
            for stored in every_stored() {
                let expected = match (runtime.engines(), container.as_ref()) {
                    (None, None) => None,
                    (Some(only), None) | (None, Some(only)) => picked(only, stored),
                    (Some(own), Some(other)) => {
                        picked(own, stored).filter(|kind| picked(other, stored) == Some(*kind))
                    }
                };
                let database = tenant("eng-job").database;
                let database = crate::tenant::TenantDatabase {
                    engine: stored,
                    ..database
                };
                let opened = app
                    .scope(async || runtime.job_engine(&database).await)
                    .await;
                assert_eq!(
                    opened.ok().map(|engine| engine.kind()),
                    expected,
                    "{stored:?} {runtime:?} {:?}",
                    container.as_ref().map(TenantEngines::kinds)
                );
            }
        }
    }
}

fn create_mysql_only_with_a_mariadb_tenant() -> Application {
    let stored = tenant_on("eng-job", Some(ConnectionEngine::MariaDb));
    let settings = ConnectionSettings {
        acquire_timeout: ExactDuration::default(),
        idle_timeout: ExactDuration::default(),
    };
    let loader = Loader(HashMap::from([("eng-job".to_owned(), stored)]));
    let runtime =
        TenantJobRuntime::new(Arc::new(loader), pools(), settings).with_engine(TenantEngine::MySql);
    Application::configure()
        .with_services(move |app| {
            app.instance(runtime);
        })
        .create()
}

#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create_mysql_only_with_a_mariadb_tenant)]
async fn a_job_of_a_tenant_on_an_engine_that_is_not_configured_fails(app: Application) {
    let _serial = serial();
    RAN.lock().unwrap().clear();
    let err = run(&app).await.unwrap_err();
    assert!(
        err.contains("the tenant's database engine is not configured"),
        "{err}"
    );
    assert!(!err.contains("eng-job"), "{err}");
    assert!(RAN.lock().unwrap().is_empty(), "the job never ran");
    assert!(!registered(&app).await, "no connection was registered");
}

#[cfg(feature = "sqlite")]
mod sqlite {
    use std::path::{Path, PathBuf};
    use std::sync::LazyLock;

    use super::*;
    use crate::sqlite::SqliteDirectory;

    /// Two tenant directories of this test process, created once.
    static DIRS: LazyLock<(PathBuf, PathBuf)> = LazyLock::new(|| {
        let make = |label: &str| {
            let path =
                std::env::temp_dir().join(format!("tp_jobeng_{label}_{}", std::process::id()));
            std::fs::create_dir_all(&path).expect("create scratch dir");
            path
        };
        (make("a"), make("b"))
    });

    fn sqlite(dir: &Path) -> TenantEngine {
        TenantEngine::sqlite(SqliteDirectory::new(dir).expect("scratch dir"))
    }

    fn create_mysql_runtime_sqlite_container() -> Application {
        app(Some(TenantEngine::MySql), Some(sqlite(&DIRS.0)))
    }

    fn create_two_directories() -> Application {
        app(Some(sqlite(&DIRS.0)), Some(sqlite(&DIRS.1)))
    }

    async fn refused(app: &Application) {
        RAN.lock().unwrap().clear();
        let err = run(app).await.unwrap_err();
        assert!(
            err.contains("tenant connection belongs to another database engine"),
            "{err}"
        );
        assert!(
            !err.contains("tp_jobeng_") && !err.contains("eng-job"),
            "{err}"
        );
        assert!(RAN.lock().unwrap().is_empty(), "the job never ran");
        assert!(!registered(app).await, "no connection was registered");
    }

    #[allow(clippy::await_holding_lock)]
    #[laravel::test(app = create_mysql_runtime_sqlite_container)]
    async fn a_mysql_runtime_in_a_sqlite_application_is_refused(app: Application) {
        let _serial = serial();
        refused(&app).await;
    }

    #[allow(clippy::await_holding_lock)]
    #[laravel::test(app = create_two_directories)]
    async fn a_runtime_of_another_sqlite_directory_is_refused(app: Application) {
        let _serial = serial();
        refused(&app).await;
    }

    #[test]
    fn same_as_compares_kind_and_directory() {
        let (a, b) = (sqlite(&DIRS.0), sqlite(&DIRS.1));
        assert!(
            a.same_as(&sqlite(&DIRS.0)),
            "the same directory built twice"
        );
        assert!(!a.same_as(&b));
        assert!(!a.same_as(&TenantEngine::MySql));
        assert!(TenantEngine::MySql.same_as(&TenantEngine::MySql));
    }
}
