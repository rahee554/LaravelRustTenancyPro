//! The log against a SQLite central database: what reaches the table, and what does not.

mod worker;

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use laravel::Application;
use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::config::queue::{ConnectionConfig as QueueConnection, FailedJobs};
use laravel::container::Registrar;
use laravel::foundation::ServiceProvider;
use laravel::testing::{MakesConsoleRequests, MakesHttpRequests};
use laravel::time::ExactDuration;

use super::queue::Pending;
use super::scrub::tests::LEAKS;
use super::store::{self, Entry, Filter};
use super::{ErrorKind, Event, flush, for_tenant, record};
use crate::TenancyServiceProvider;
use crate::backend::{BackendError, BoxFuture};
use crate::memory_queue::Memory;
use crate::middleware::ConnectionSettings;
use crate::pool::{PoolBudget, PoolLimits};
use crate::queue::{TenantJobRuntime, TenantLoader};
use crate::tenant::{Tenant, TenantId};

/// A registry that cannot be read.
struct Down;

impl TenantLoader for Down {
    fn load<'a>(&'a self, _: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, BackendError>> {
        Box::pin(async { Err(BackendError::new("connection refused")) })
    }
}

struct Boom;

impl ServiceProvider for Boom {
    fn register(&self, app: &mut Registrar) {
        app.queue()
            .extend("memory", |_, _| async { Ok::<_, laravel::Error>(Memory) });
        let settings = ConnectionSettings {
            acquire_timeout: ExactDuration::default(),
            idle_timeout: ExactDuration::default(),
        };
        let pools = PoolBudget::new(PoolLimits::new(1, 1, 1).expect("limits"));
        app.instance(TenantJobRuntime::new(
            std::sync::Arc::new(Down),
            pools,
            settings,
        ));
        app.routing().routes(|route| {
            route.get("/boom/{token}", || async {
                Err::<&'static str, _>(laravel::Error::msg("password: Sw0rdfish was refused"))
            });
        });
    }
}

pub(crate) struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let scratch = std::env::temp_dir().join(format!("tp_errorlog_{}_{n}", std::process::id()));
        std::fs::create_dir_all(&scratch).expect("a folder");
        Self(scratch)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(crate) async fn app(env: &[(&str, &str)]) -> (Application, Scratch) {
    let scratch = Scratch::new();
    let app = build(env, &scratch.0.join("central.sqlite"));
    app.boot().await.expect("boots");
    app.command("migrate --database=central")
        .await
        .assert_successful();
    (app, scratch)
}

fn build(env: &[(&str, &str)], file: &std::path::Path) -> Application {
    let file = file.to_owned();
    let mut builder = Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("SESSION_DRIVER", "database");
    for (key, value) in env {
        builder = builder.with_env(*key, *value);
    }
    builder
        .with_config(move |config, _| {
            let options = SqliteOptions::new().filename(&file).create_if_missing(true);
            config
                .database
                .connections
                .insert("central".into(), ConnectionConfig::sqlite(options));
            config.database.default = "central".into();
            config
                .queue
                .add_connection("memory", QueueConnection::custom("memory"));
            config.queue.failed = FailedJobs::Discard;
        })
        .with_providers(|providers| {
            providers.add(TenancyServiceProvider::new());
            providers.add(Boom);
        })
        .create()
}

pub(crate) async fn all() -> Vec<Entry> {
    let conn = store::central().expect("central");
    store::page(&conn, &Filter::default(), 1)
        .await
        .expect("reads")
        .0
}

fn assert_no_leak(entries: &[Entry]) {
    // The text columns only: a timestamp can hold any run of digits.
    let stored: String = entries
        .iter()
        .map(|e| {
            let texts = [&e.tenant, &e.kind, &e.error_type, &e.message, &e.place];
            format!("{texts:?} {:?}", e.solved_by)
        })
        .collect();
    for (message, secret) in LEAKS {
        assert!(!stored.contains(secret), "{message:?}: {stored}");
    }
}

#[laravel::test]
async fn no_column_holds_a_secret() {
    let (app, _scratch) = app(&[]).await;
    app.scope(async || {
        // Type and place are fixed names at every call; only the message is untrusted.
        for (message, _) in LEAKS {
            record(ErrorKind::Backup, None, "tenant.backup", "E", message).await;
            laravel::report(laravel::Error::msg(message));
            flush().await;
        }
        let entries = all().await;
        assert!(!entries.is_empty());
        assert_no_leak(&entries);
    })
    .await;
}

#[laravel::test]
async fn a_failed_request_is_recorded_by_route_pattern() {
    let (app, _scratch) = app(&[]).await;
    app.get("/boom/Zm9vYmFy?code=918273")
        .await
        .assert_status(500);
    app.scope(async || {
        flush().await;
        let entries = all().await;
        assert_eq!(entries.len(), 1, "{entries:?}");
        assert_eq!(entries[0].kind, "request");
        assert_eq!(entries[0].place, "GET /boom/{token}");
        assert_no_leak(&entries);
    })
    .await;
}

#[laravel::test]
async fn equal_errors_group_per_tenant_and_a_solved_one_opens_again() {
    let (app, _scratch) = app(&[]).await;
    app.scope(async || {
        let fail = |tenant: &str| {
            for_tenant(tenant, || {
                laravel::report(laravel::Error::msg("connection refused"));
            });
        };
        fail("acme");
        fail("acme");
        fail("globex");
        flush().await;
        let entries = all().await;
        assert_eq!(entries.len(), 2, "{entries:?}");
        let acme = entries.iter().find(|e| e.tenant == "acme").expect("acme");
        assert_eq!(acme.hits, 2);
        let conn = store::central().expect("central");
        store::solve(&conn, acme.id, Some(("alice", 5)))
            .await
            .expect("solves");
        fail("acme");
        flush().await;
        let again = store::find(&conn, acme.id).await.expect("reads");
        let again = again.expect("still there");
        assert_eq!(
            (again.hits, again.solved_at, again.solved_by),
            (3, None, None)
        );
    })
    .await;
}

#[laravel::test]
async fn limits_take_from_the_noisy_tenant_and_old_entries_leave() {
    let (app, _scratch) = app(&[]).await;
    app.scope(async || {
        let conn = store::central().expect("central");
        let add = async |tenant: &str, n: i64, max: u64| {
            let event = Event::new(
                ErrorKind::Request,
                Some(tenant),
                &format!("r{n}"),
                "E",
                "failed",
                1_000 + n,
            );
            let pending = Pending {
                fingerprint: event.fingerprint(),
                event,
                hits: 1,
            };
            store::write(&conn, &pending, 3, max).await.expect("writes");
        };
        add("quiet", 0, 5).await;
        for n in 1..=10 {
            add("noisy", n, 5).await;
        }
        let of =
            |entries: &[Entry], tenant: &str| entries.iter().filter(|e| e.tenant == tenant).count();
        let entries = all().await;
        assert_eq!((of(&entries, "noisy"), of(&entries, "quiet")), (3, 1));
        // The total limit takes from the tenant with the most, not the oldest row.
        add("other", 11, 4).await;
        let entries = all().await;
        assert_eq!(
            (
                of(&entries, "noisy"),
                of(&entries, "quiet"),
                of(&entries, "other")
            ),
            (2, 1, 1)
        );
        store::expire(&conn, 1_000 + 86_400 + 5, 1)
            .await
            .expect("expires");
        assert!(all().await.iter().all(|e| e.last_at >= 1_005));
        assert_eq!(of(&all().await, "quiet"), 0);
    })
    .await;
}

#[laravel::test]
async fn a_central_database_without_the_table_only_drops() {
    let (app, _scratch) = app(&[]).await;
    app.scope(async || {
        let conn = store::central().expect("central");
        conn.query("DROP TABLE tenancy_error_log")
            .statement()
            .await
            .expect("drops");
        laravel::report(laravel::Error::msg("failed"));
        flush().await;
        assert!(super::dropped().await >= 1);
    })
    .await;
}

#[laravel::test]
async fn switched_off_records_nothing() {
    let (app, _scratch) = app(&[("TENANCY_PRO_ERROR_LOG", "false")]).await;
    app.scope(async || {
        laravel::report(laravel::Error::msg("failed"));
        record(ErrorKind::Backup, None, "tenant.backup", "E", "failed").await;
        flush().await;
        assert!(all().await.is_empty());
    })
    .await;
}
