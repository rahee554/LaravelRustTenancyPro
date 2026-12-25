//! Shared fixtures for the queue isolation tests: the tenant registry the workers load from, a job
//! dispatched the way a tenant request dispatches it, the `queue:work` workers and the reads that
//! check the result. Every backend uses these; only its storage and queue configuration differ.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use laravel::Application;
use laravel::db::{self, AssertSqlSafe};
use laravel::queue::Job;
use laravel::testing::{MakesConsoleRequests, TestCommand};
use laravel::time::ExactDuration;
use laravel_rust_tenancy_pro::backend::{BackendError, BoxFuture};
use laravel_rust_tenancy_pro::queue::{
    JobPolicy, TenantJobRuntime, TenantLoader, run_in_tenant, stamp_dispatch, tenant_queue_name,
};
use laravel_rust_tenancy_pro::scope::TenantScope;
use laravel_rust_tenancy_pro::tenant::{Tenant, TenantDatabase, TenantId, TenantStatus};
use laravel_rust_tenancy_pro::{ConnectionSettings, PoolBudget, PoolLimits, TenantEngine};

/// Connection name of the database queue (the `jobs` table in the central database).
pub const DATABASE_QUEUE: &str = "central_queue";
/// Connection name of the Redis queue, and of the Redis connection it uses.
#[cfg(feature = "redis")]
pub const REDIS_QUEUE: &str = "tp_qwi_redis";

/// A tag unique to this process (base 36 of its start time). Every database, table-owning name,
/// queue and tenant id a run creates carries it, so a run only ever drops what it created.
pub static RUN_TAG: LazyLock<String> = LazyLock::new(|| {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("the clock is after 1970")
        .as_nanos();
    base36(nanos)
});

fn base36(mut value: u128) -> String {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    loop {
        out.push(DIGITS[(value % 36) as usize]);
        value /= 36;
        if value == 0 {
            break;
        }
    }
    out.reverse();
    String::from_utf8(out).expect("ASCII digits")
}

/// The tenants every test of this process knows. A loader reads it, so the status a test sets
/// is the status the next job sees.
pub static REGISTRY: LazyLock<Arc<Registry>> = LazyLock::new(|| Arc::new(Registry::default()));

#[derive(Default)]
pub struct Registry(Mutex<HashMap<String, Tenant>>);

impl Registry {
    pub fn put(&self, tenant: Tenant) {
        let id = tenant.id.as_str().to_owned();
        self.0.lock().expect("registry").insert(id, tenant);
    }

    pub fn get(&self, id: &TenantId) -> Option<Tenant> {
        self.0.lock().expect("registry").get(id.as_str()).cloned()
    }

    pub fn set_status(&self, id: &str, status: TenantStatus) {
        if let Some(tenant) = self.0.lock().expect("registry").get_mut(id) {
            tenant.status = status;
        }
    }
}

impl TenantLoader for Registry {
    fn load<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, BackendError>> {
        Box::pin(async move { Ok(self.get(id)) })
    }
}

/// Which queue a fixture's jobs go through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The database queue in the central database.
    Database,
    /// The Redis queue.
    #[cfg(feature = "redis")]
    Redis,
}

/// One test's tenants and queue.
#[derive(Clone, Debug)]
pub struct Fixture {
    /// Written into every row and body entry, so a run never reads another run's rows.
    pub run: String,
    /// The active tenants, `<run>_a`, `<run>_b`, ...
    pub tenants: Vec<String>,
    /// The queue connection the jobs are dispatched on and workers read.
    pub connection: &'static str,
    pub kind: Kind,
}

impl Fixture {
    pub fn new(label: &str, count: usize, kind: Kind) -> Self {
        let run = format!("{label}{}", RUN_TAG.as_str());
        let tenants = (0..count)
            .map(|i| {
                format!(
                    "{run}_{}",
                    char::from(b'a' + u8::try_from(i).expect("few tenants"))
                )
            })
            .collect();
        let connection = match kind {
            Kind::Database => DATABASE_QUEUE,
            #[cfg(feature = "redis")]
            Kind::Redis => REDIS_QUEUE,
        };
        Self {
            run: run.to_owned(),
            tenants,
            connection,
            kind,
        }
    }

    /// The name of the queue an application's jobs for `tenant` join.
    pub async fn queue_of(&self, tenant: &str) -> String {
        queue_of(tenant).await
    }

    /// The central probe connection name, or the probe of one tenant.
    pub fn probe(tenant: &str) -> String {
        format!("probe:{tenant}")
    }
}

/// Registers `ids` as active tenants, each with the database `database` gives it.
pub fn register(ids: &[String], database: impl Fn(&str) -> TenantDatabase) {
    for id in ids {
        REGISTRY.put(Tenant {
            id: TenantId::new(id.as_str()).expect("a valid tenant id"),
            status: TenantStatus::Active,
            database: database(id),
        });
    }
}

/// The worker runtime: the registry as loader, a pool budget of its own and the engine.
pub fn runtime(engine: TenantEngine) -> TenantJobRuntime {
    let pools = PoolBudget::new(PoolLimits::new(4, 300, 100).expect("pool limits"));
    let settings = ConnectionSettings {
        acquire_timeout: ExactDuration::from(Duration::from_secs(10)),
        idle_timeout: ExactDuration::from(Duration::from_secs(60)),
    };
    let loader: Arc<dyn TenantLoader> = REGISTRY.clone();
    TenantJobRuntime::new(loader, pools, settings).with_engine(engine)
}

async fn load_tenant(id: TenantId) -> Result<Option<Tenant>, Infallible> {
    Ok(REGISTRY.get(&id))
}

/// The queue of `tenant`, as the framework's tenant queue naming gives it.
pub async fn queue_of(tenant: &str) -> String {
    run_in_tenant(Some(tenant), JobPolicy::default(), load_tenant, |context| async move {
        tenant_queue_name(&TenantScope::of(&context).expect("a tenant scope"))
    })
    .await
    .expect("a registered, active tenant")
}

/// Dispatches `job` the way a tenant request does: the tenant's context is restored and stamped,
/// and the job joins the tenant's queue, or `queue` when given (to aim it at another tenant's).
/// `Ok(false)` means the job was skipped by its unique lock.
pub async fn dispatch_as<J: Job>(
    app: &Application,
    fx: &Fixture,
    tenant: &str,
    job: J,
    queue: Option<String>,
) -> Result<bool, String> {
    let (connection, tenant) = (fx.connection, tenant.to_owned());
    app.scope(async move || {
        match run_in_tenant(
            Some(&tenant),
            JobPolicy::default(),
            load_tenant,
            |context| async move {
                stamp_dispatch(&context);
                let queue = queue.unwrap_or_else(|| {
                    tenant_queue_name(&TenantScope::of(&context).expect("a tenant scope"))
                });
                push(connection, job, queue).await
            },
        )
        .await
        {
            Ok(pushed) => pushed,
            Err(refused) => Err(refused.to_string()),
        }
    })
    .await
}

/// Dispatches `job` with no tenant stamp, onto `queue`: a job that cannot name its tenant.
pub async fn dispatch_unstamped<J: Job>(
    app: &Application,
    fx: &Fixture,
    job: J,
    queue: String,
) -> Result<bool, String> {
    let connection = fx.connection;
    app.scope(async move || push(connection, job, queue).await)
        .await
}

/// The unique id `tenant` gets for `key`, read inside its stamped dispatch context.
pub async fn unique_id_as(app: &Application, tenant: &str, key: &str) -> String {
    let (tenant, key) = (tenant.to_owned(), key.to_owned());
    app.scope(async move || {
        run_in_tenant(
            Some(&tenant),
            JobPolicy::default(),
            load_tenant,
            |context| async move {
                stamp_dispatch(&context);
                laravel_rust_tenancy_pro::queue::tenant_unique_id(&key)
            },
        )
        .await
        .expect("a registered, active tenant")
    })
    .await
}

async fn push<J: Job>(connection: &str, job: J, queue: String) -> Result<bool, String> {
    laravel::queue::dispatch(job)
        .on_connection(connection)
        .on_queue(queue)
        .await
        .map(|id| id.is_some())
        .map_err(|error| error.to_string())
}

/// Runs one `queue:work` worker over `queues` in priority order, until they are empty.
pub async fn work(app: &Application, fx: &Fixture, queues: &[String], concurrency: u16) {
    let line = format!(
        "queue:work {} --queue {} --concurrency {concurrency} --stop-when-empty",
        fx.connection,
        queues.join(",")
    );
    let result: TestCommand = app.command(&line);
    result.await.assert_successful();
}

/// The `(tenant_id, job_id)` rows of this run in the `notes` table behind `connection`.
pub async fn notes(app: &Application, fx: &Fixture, connection: &str) -> Vec<(String, String)> {
    let (run, connection) = (fx.run.clone(), connection.to_owned());
    app.scope(async move || {
        let conn = db::connection(&connection).expect("a probe connection");
        let rows = db::query!(
            conn,
            "SELECT tenant_id, job_id FROM notes WHERE run_id = {run} ORDER BY tenant_id, job_id"
        )
        .select()
        .await
        .expect("read notes");
        rows.iter()
            .map(|row| {
                (
                    row.try_get::<String>("tenant_id").expect("tenant_id"),
                    row.try_get::<String>("job_id").expect("job_id"),
                )
            })
            .collect()
    })
    .await
}

/// Runs SQL on the named connection (DDL, or a statement without rows). The SQL is test text built
/// from constants and the fixture's own names, never from job input.
pub async fn exec(app: &Application, connection: &str, sql: &str) {
    let (connection, sql) = (connection.to_owned(), sql.to_owned());
    app.scope(async move || {
        let conn = db::connection(&connection).expect("a connection");
        conn.query(AssertSqlSafe(sql))
            .statement()
            .await
            .expect("statement");
    })
    .await;
}

/// How many jobs wait on `queue`: not yet reserved, delayed and reserved.
pub async fn waiting(app: &Application, fx: &Fixture, queue: &str) -> i64 {
    match fx.kind {
        Kind::Database => {
            let (queue, connection) = (queue.to_owned(), "central".to_owned());
            app.scope(async move || {
                let conn = db::connection(&connection).expect("the central connection");
                db::query!(conn, "SELECT COUNT(*) FROM jobs WHERE queue = {queue}")
                    .scalar::<i64>()
                    .await
                    .expect("count jobs")
                    .unwrap_or(0)
            })
            .await
        }
        #[cfg(feature = "redis")]
        Kind::Redis => crate::redis_backend::waiting(app, fx.connection, queue).await,
    }
}
