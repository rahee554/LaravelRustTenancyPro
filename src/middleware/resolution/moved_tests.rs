//! A tenant moved to another database while the record from before the move is still cached for one
//! of its hosts. Over HTTP, through the real middlewares, on real SQLite files: once this process
//! has read the new record, no write reaches the old file any more.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use laravel::Application;
use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::db;
use laravel::testing::MakesHttpRequests;
use laravel::time::ExactDuration;

use super::cache_tests::{CountingBackend, CountingLoader, tenant};
use super::*;
use crate::middleware::{ConnectionSettings, TenantConnection};
use crate::pool::{ConnectionEngine, ConnectionSink, PoolBudget, PoolLimits};
use crate::resolver::{ResolverKind, build};
use crate::sqlite::SqliteDirectory;
use crate::tenant::{DatabaseName, Tenant, TenantId, TenantStatus};

/// What happened to the tenant's pool between the new record and the old host's next request.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Then {
    /// The new pool is open and idle.
    Idle,
    /// The new pool was evicted.
    Evicted,
    /// A request on the old pool still ran when the new record came, so the new pool never opened.
    OldInUse,
}

static POOLS: LazyLock<PoolBudget> =
    LazyLock::new(|| PoolBudget::new(PoolLimits::new(4, 300, 100).unwrap()));
static BACKEND: LazyLock<Arc<CountingBackend>> = LazyLock::new(Arc::default);
static LOADER: LazyLock<Arc<CountingLoader>> = LazyLock::new(Arc::default);

/// The folder of the tenant files, unique to this test process.
static FILES: LazyLock<Files> = LazyLock::new(|| {
    let path = std::env::temp_dir().join(format!("tp_moved_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).expect("create scratch dir");
    Files(path)
});

struct Files(PathBuf);

impl Files {
    /// Works on a file through a connection of its own.
    async fn on<T>(&self, file: &str, work: impl AsyncFnOnce(db::Connection) -> T) -> T {
        let path = self.0.join(format!("{file}.sqlite"));
        let options = SqliteOptions::new().filename(&path).create_if_missing(true);
        let name = format!("moved-check:{file}");
        db::manager().add_connection(name.clone(), ConnectionConfig::sqlite(options));
        let done = work(db::connection(&name).unwrap()).await;
        db::manager().remove_connection(&name);
        done
    }

    async fn create(&self, file: &str) {
        self.on(file, async |conn| {
            db::query!(conn, "CREATE TABLE notes (value TEXT NOT NULL)")
                .statement()
                .await
                .unwrap();
        })
        .await;
    }

    async fn rows(&self, file: &str) -> usize {
        self.on(file, async |conn| {
            let rows = db::query!(conn, "SELECT value FROM notes").select().await;
            rows.unwrap().len()
        })
        .await
    }
}

/// Leases or evicts a pool that the middleware opened; it never opens one.
struct OpenAlready(SqliteDirectory);

impl ConnectionSink for OpenAlready {
    fn register(&self, name: &str, _tenant: &Tenant, _max: u32) {
        panic!("{name} was not open");
    }
    fn unregister(&self, name: &str) {
        db::manager().remove_connection(name);
    }
    fn engine(&self) -> ConnectionEngine {
        ConnectionEngine::Sqlite
    }
    fn directory(&self) -> Option<&Path> {
        Some(self.0.path())
    }
}

fn record(id: &str, file: &str) -> Tenant {
    let mut record = tenant(id, TenantStatus::Active);
    record.database.name = DatabaseName::new(file).unwrap();
    record
}

/// Writes one row on the request's own connection.
async fn write() -> &'static str {
    let conn = db::default_connection().unwrap();
    db::query!(conn, "INSERT INTO notes (value) VALUES ('w')")
        .statement()
        .await
        .unwrap();
    "written"
}

fn create() -> Application {
    let settings = ConnectionSettings {
        acquire_timeout: ExactDuration::from(Duration::from_secs(10)),
        idle_timeout: ExactDuration::from(Duration::from_secs(60)),
    };
    let connection = TenantConnection::new(POOLS.clone(), settings)
        .with_sqlite_directory(SqliteDirectory::flat(&FILES.0).unwrap());
    // Not a connection of this application, so a shared tenant that is let in gets a 500.
    #[cfg(feature = "postgres")]
    let connection = connection.with_shared_database(crate::shared_database::SharedDatabase::new(
        crate::database_mode::DefaultConnection::new("not_there").unwrap(),
    ));
    Application::configure()
        .with_middleware(|middleware, _| {
            middleware.trust_hosts(["*"]);
        })
        .with_routing(move |routing, _| {
            routing.routes(move |route| {
                route
                    .get("/write", write)
                    .middleware(InitializeTenancy::new(
                        build(ResolverKind::Domain, ""),
                        BACKEND.clone(),
                        LOADER.clone(),
                        "X-Org",
                    ))
                    .middleware(connection);
                #[cfg(feature = "postgres")]
                route
                    .get("/pg", async || "served")
                    .middleware(InitializeTenancy::new(
                        build(ResolverKind::Domain, ""),
                        BACKEND.clone(),
                        LOADER.clone(),
                        "X-Org",
                    ))
                    .middleware(crate::postgres::PostgresTenantConnection::new(
                        POOLS.clone(),
                        crate::postgres::PostgresConnectionSettings::new(settings),
                    ));
            });
        })
        .create()
}

// Holding the std lock across awaits is the point: it keeps the whole test serial.
#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create)]
async fn a_write_after_a_move_never_reaches_the_old_database_through_a_cached_host(
    app: Application,
) {
    let _serial = crate::middleware::test_support::serial();
    let (files, pools, loader) = (&*FILES, &*POOLS, &*LOADER);
    for (then, id) in [
        (Then::Idle, "mva"),
        (Then::Evicted, "mvb"),
        (Then::OldInUse, "mvc"),
    ] {
        let (old, new) = (format!("{id}_old"), format!("{id}_new"));
        files.create(&old).await;
        files.create(&new).await;
        let (cached, fresh) = (
            format!("{id}.example.test"),
            format!("www.{id}.example.test"),
        );
        BACKEND.add(&cached, id);
        BACKEND.add(&fresh, id);
        loader.put(record(id, &old));
        let write = async |host: &str| app.get("/write").header("host", host).await;

        write(&cached).await.assert_status(200);
        assert_eq!(files.rows(&old).await, 1, "{then:?}: before the move");

        let tenant_id = TenantId::new(id).unwrap();
        let sink = OpenAlready(SqliteDirectory::flat(&files.0).unwrap());
        let running =
            (then == Then::OldInUse).then(|| pools.acquire(&record(id, &old), &sink).unwrap());
        loader.put(record(id, &new));
        let learned = write(&fresh).await;
        if then == Then::OldInUse {
            learned.assert_status(503);
        } else {
            learned.assert_status(200);
        }
        if then == Then::Evicted {
            assert!(pools.evict(&tenant_id, &sink));
        }

        let before = files.rows(&new).await;
        let refused = write(&cached).await;
        assert_eq!(
            files.rows(&old).await,
            1,
            "{then:?}: written to the old file"
        );
        refused.assert_status(503);
        assert!(!refused.text().contains(id), "{}", refused.text());
        drop(running);

        // The old record is gone from the cache: the same host is served on the new database.
        write(&cached).await.assert_status(200);
        assert_eq!(files.rows(&old).await, 1, "{then:?}: afterwards");
        assert_eq!(files.rows(&new).await, before + 1, "{then:?}: afterwards");
        db::manager().remove_connection(&format!("tenant:{id}"));
    }
    for id in ["mva", "mvb", "mvc"] {
        for file in ["old", "new"] {
            let _ = std::fs::remove_file(files.0.join(format!("{id}_{file}.sqlite")));
        }
    }
}

/// The old file is removed already, so the old record is refused before the pools are asked. It is
/// dropped as well, and only once a newer place is known.
#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create)]
async fn a_cached_host_recovers_when_the_old_file_is_gone(app: Application) {
    let _serial = crate::middleware::test_support::serial();
    let (cached, fresh) = ("mvd.example.test", "www.mvd.example.test");
    BACKEND.add(cached, "mvd");
    BACKEND.add(fresh, "mvd");
    LOADER.put(record("mvd", "mvd_gone"));
    let write = async |host: &str| app.get("/write").header("host", host).await;
    write(cached).await.assert_status(500);

    FILES.create("mvd_new").await;
    LOADER.put(record("mvd", "mvd_new"));
    write(cached).await.assert_status(500);
    write(fresh).await.assert_status(200);
    write(cached).await.assert_status(500);
    write(cached).await.assert_status(200);
    assert_eq!(FILES.rows("mvd_new").await, 2);
    db::manager().remove_connection("tenant:mvd");
    let _ = std::fs::remove_file(FILES.0.join("mvd_new.sqlite"));
}

/// `PostgresTenantConnection` refuses and recovers the same way. The handler makes no query, so
/// nothing connects to a server.
#[cfg(feature = "postgres")]
#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create)]
async fn a_cached_host_recovers_on_postgres_too(app: Application) {
    let _serial = crate::middleware::test_support::serial();
    let (cached, fresh) = ("mve.example.test", "www.mve.example.test");
    BACKEND.add(cached, "mve");
    BACKEND.add(fresh, "mve");
    LOADER.put(record("mve", "mve_old"));
    let get = async |host: &str| app.get("/pg").header("host", host).await;
    get(cached).await.assert_status(200);
    LOADER.put(record("mve", "mve_new"));
    get(fresh).await.assert_status(200);
    get(cached).await.assert_status(503);
    get(cached).await.assert_status(200);
    db::manager().remove_connection("tenant:mve");
}

/// Between the shared database and a file of the tenant's own, both ways. A 500 means that the
/// tenant was let into the shared database, which this application does not have.
#[cfg(feature = "postgres")]
#[allow(clippy::await_holding_lock)]
async fn follows_a_change_of_mode(app: Application, id: &str, to_own: bool) {
    let _serial = crate::middleware::test_support::serial();
    let write = async |host: &str| app.get("/write").header("host", host).await;
    let file = format!("{id}_own");
    FILES.create(&file).await;
    let shared = Tenant::shared(TenantId::new(id).unwrap(), TenantStatus::Active);
    let own = record(id, &file);
    let (old, new, before, after) = if to_own {
        (shared, own, 500, 200)
    } else {
        (own, shared, 200, 500)
    };
    let (cached, fresh) = (
        format!("{id}.example.test"),
        format!("www.{id}.example.test"),
    );
    BACKEND.add(&cached, id);
    BACKEND.add(&fresh, id);
    LOADER.put(old);
    write(&cached).await.assert_status(before);
    LOADER.put(new);
    write(&fresh).await.assert_status(after);
    let rows = FILES.rows(&file).await;
    write(&cached).await.assert_status(503);
    assert_eq!(FILES.rows(&file).await, rows, "to its own file: {to_own}");
    write(&cached).await.assert_status(after);
    db::manager().remove_connection(&format!("tenant:{id}"));
    let _ = std::fs::remove_file(FILES.0.join(format!("{file}.sqlite")));
}

#[cfg(feature = "postgres")]
#[laravel::test(app = create)]
async fn a_cached_host_follows_from_the_shared_database_to_its_own(app: Application) {
    follows_a_change_of_mode(app, "mvf", true).await;
}

#[cfg(feature = "postgres")]
#[laravel::test(app = create)]
async fn a_cached_host_follows_from_its_own_database_to_the_shared_one(app: Application) {
    follows_a_change_of_mode(app, "mvg", false).await;
}
