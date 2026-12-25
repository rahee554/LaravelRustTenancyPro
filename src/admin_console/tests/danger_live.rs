//! Restore, scheduled deletion and purge as console jobs on a live server, with the real client
//! tools. The rules around them are tested on SQLite (`http/danger`); this shows that the crate's
//! own MySQL stack and the console's table do the same work there.
//!
//! Use a throw-away server and a login that may create databases, with `mysqldump` and `mysql` on
//! `PATH` or in `TENANCY_PRO_MYSQLDUMP` and `TENANCY_PRO_MYSQL`:
//! `TENANCY_PRO_TEST_MYSQL_URL=mysql://user:password@host:port/database` (`mariadb://` for
//! MariaDB) and `TENANCY_PG_URL=postgres://user:password@host:port/database`. They make and drop
//! the databases `tp_danger_central`, `tp_danger_acme` and `tp_danger_pg_central`.

use std::path::Path;

use laravel::Application;
use laravel::config::database::ConnectionConfig;
use laravel::db::{self, AssertSqlSafe, Connection};
use laravel::testing::MakesConsoleRequests;

use super::{APP_KEY, CENTRAL, admin, central};
use crate::TenancyServiceProvider;
use crate::admin_console::store::deletions::{self, Reason};
use crate::admin_console::{danger, now};

const SETUP: &str = "setup";

async fn run(conn: &Connection, sql: &str) {
    // Unprepared: PostgreSQL refuses `CREATE DATABASE` in a transaction block.
    let query = conn.query(AssertSqlSafe(sql.to_owned())).unprepared();
    query.await.expect("the statement runs");
}

/// An application whose central database is `database` on the server of `url`.
fn configured(url: &str, database: &str) -> laravel::foundation::ApplicationBuilder {
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let (server, _) = path.rsplit_once('/').expect("a URL that names a database");
    let mark = if query.is_empty() { "" } else { "?" };
    let own = format!("{server}/{database}{mark}{query}");
    let setup = url.to_owned();
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("SESSION_DRIVER", "database")
        .with_env("APP_KEY", APP_KEY)
        .with_config(move |config, _| {
            let connections = &mut config.database.connections;
            connections.insert(SETUP.into(), ConnectionConfig::new(setup.as_str()));
            connections.insert(CENTRAL.into(), ConnectionConfig::new(own.as_str()));
            config.database.default = CENTRAL.into();
        })
        .with_providers(|providers| {
            providers.add(TenancyServiceProvider::new());
            providers.add(admin());
        })
}

/// The console's own table, on any engine: saved over, read only for its own time, cleared.
async fn reasons() {
    let conn = central();
    let row = |text: &str, purge_after| Reason {
        reason: text.to_owned(),
        actor: "alice".to_owned(),
        purge_after,
        created_at: now(),
    };
    for (text, at) in [("first", 100), ("Zweite: \u{fc}\u{1f600}", 200)] {
        let saved = deletions::save(&conn, "acme", &row(text, at)).await;
        saved.expect("saves");
    }
    let find = async |at| deletions::find(&conn, "acme", at).await.expect("reads");
    assert_eq!(find(100).await, None);
    let found = find(200).await.expect("the reason");
    assert_eq!(found.reason, "Zweite: \u{fc}\u{1f600}");
    deletions::clear(&conn, "acme").await.expect("clears");
    assert_eq!(find(200).await, None);
}

#[cfg(feature = "postgres")]
async fn row(id: &str, database: &str) {
    let row = db::Values::new()
        .set("id", id)
        .set("database", database)
        .set("status", "suspended");
    let table = central().table("tenants");
    table.insert(row).await.expect("a tenant");
}

#[cfg(feature = "postgres")]
#[laravel::test]
#[ignore = "needs live PostgreSQL: set TENANCY_PG_URL"]
async fn deletions_are_scheduled_and_listed_on_postgres() {
    use crate::tenant::TenantId;

    const DATABASE: &str = "tp_danger_pg_central";
    let url = std::env::var("TENANCY_PG_URL").expect("set TENANCY_PG_URL to run this test");
    let drop = format!("DROP DATABASE IF EXISTS {DATABASE} WITH (FORCE)");
    let app = configured(&url, DATABASE).create();
    app.scope(async || {
        let setup = db::connection(SETUP).expect("the setup connection");
        run(&setup, &drop).await;
        run(&setup, &format!("CREATE DATABASE {DATABASE}")).await;
    })
    .await;
    app.boot().await.expect("boots");
    app.command("migrate --database=central")
        .await
        .assert_successful();
    app.scope(async || {
        reasons().await;
        row("acme", "tenant_acme").await;
        let schedule = danger::deletion::schedule().await.expect("a schedule");
        let id = TenantId::new("acme").expect("an id");
        schedule.schedule(&id, 100).await.expect("schedules");
        let all = danger::deletion::scheduled().await.expect("reads");
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].purge_after, 100);
        let only = danger::purge::Only {
            inner: &*schedule,
            id: &id,
            purge_after: 99,
        };
        use crate::ops::delete::DeletionSchedule as _;
        assert!(only.due(1_000).await.expect("reads").is_empty());
        schedule.cancel(&id).await.expect("cancels");
        assert!(
            danger::deletion::scheduled()
                .await
                .expect("reads")
                .is_empty()
        );
        let setup = db::connection(SETUP).expect("the setup connection");
        central().close().await;
        run(&setup, &drop).await;
    })
    .await;
}

#[cfg(feature = "mysql")]
mod mysql {
    use super::*;
    use crate::admin_console::jobs::{ItemContext, JobKind, Options};
    use crate::admin_console::registry;
    use crate::admin_console::tests::Scratch;
    use crate::backend::TenancyBackend;
    use crate::config::TenancyConfig;
    use crate::middleware::{ConnectionSettings, TenantEngine};
    use crate::mysql::{MysqlSettings, MysqlTenancy, ServerDefaults};
    use crate::ops::admin::{TenantAdmin, create_tenant};
    use crate::ops::backup::StopFlag;
    use crate::plan::Target;
    use crate::secret::Secret;
    use crate::seeding::ModuleSeeders;
    use crate::tenant_folder::TenantFolders;
    use crate::{CORE, ModuleCatalog, ModuleMigrations};

    laravel::db::migrations!(fn core_migrations = "tests/fixtures/setup_core_migrations");

    const URL: &str = "TENANCY_PRO_TEST_MYSQL_URL";
    const DATABASE: &str = "tp_danger_central";
    const ACME: &str = "tp_danger_acme";

    fn application(url: &str, folder: &Path) -> Application {
        let (scheme, rest) = url.split_once("://").expect("a URL with a scheme");
        let (login, target) = rest.rsplit_once('@').expect("a URL with a login");
        let (username, password) = login.split_once(':').expect("a user and a password");
        let (host, _) = target.split_once('/').expect("host/database");
        let server = ServerDefaults {
            host: host.to_owned(),
            username: username.to_owned(),
            password: Secret::new(password),
        };
        let timeouts = ConnectionSettings::from_config(&TenancyConfig::default());
        let settings =
            MysqlSettings::new(CENTRAL, DATABASE, server, timeouts).expect("the settings");
        let stack = MysqlTenancy::new(
            settings,
            ModuleCatalog::new([]).expect("core only"),
            ModuleMigrations::new().register(CORE, core_migrations),
            ModuleSeeders::new(),
        );
        let mariadb = scheme == "mariadb";
        let folders = TenantFolders::new(folder.to_path_buf());
        configured(url, DATABASE)
            .with_services(move |app| {
                stack.register(app);
                app.instance(folders);
                app.instance(if mariadb {
                    TenantEngine::MariaDb
                } else {
                    TenantEngine::MySql
                });
            })
            .create()
    }

    async fn job(kind: JobKind, options: Options) -> Result<String, String> {
        let ctx = ItemContext {
            job_id: "live".to_owned(),
            position: 0,
            target: "acme".to_owned(),
            actor: "alice".to_owned(),
            options,
            stop: StopFlag::default(),
        };
        kind.run(&ctx).await
    }

    async fn count(conn: &Connection, sql: &str) -> i64 {
        let query = conn.query(AssertSqlSafe(sql.to_owned()));
        query
            .scalar::<i64>()
            .await
            .expect("counts")
            .expect("a number")
    }

    #[laravel::test]
    #[ignore = "needs live MySQL or MariaDB: set TENANCY_PRO_TEST_MYSQL_URL"]
    async fn a_tenant_is_restored_and_then_deleted_after_a_backup() {
        let url = std::env::var(URL).unwrap_or_else(|_| panic!("set {URL} to run this test"));
        let scratch = Scratch::new();
        let app = application(&url, &scratch.0);
        let clean = async || {
            let setup = db::connection(SETUP).expect("the setup connection");
            for name in [DATABASE, ACME] {
                run(&setup, &format!("DROP DATABASE IF EXISTS {name}")).await;
            }
            setup
        };
        app.scope(async || {
            let setup = clean().await;
            run(&setup, &format!("CREATE DATABASE {DATABASE}")).await;
        })
        .await;
        app.boot().await.expect("boots");
        app.command("migrate --database=central")
            .await
            .assert_successful();
        app.scope(async || {
            reasons().await;
            let setup = db::connection(SETUP).expect("the setup connection");
            let port = laravel::resolve::<dyn TenantAdmin>().await.expect("a port");
            let empty = Secret::new("");
            create_tenant(&*port, "acme", "acme.example", ACME, None, None, empty)
                .await
                .expect("creates");
            let backend = laravel::resolve::<dyn TenancyBackend>()
                .await
                .expect("a backend");
            let target = Target::Tenant("acme".to_owned());
            let names = backend.expected_migrations(&target).await.expect("reads");
            let applied = backend.apply_migrations(&target, &names).await;
            applied.expect("migrates");

            run(
                &setup,
                &format!("CREATE TABLE {ACME}.notes (id INT PRIMARY KEY)"),
            )
            .await;
            run(&setup, &format!("INSERT INTO {ACME}.notes VALUES (1), (2)")).await;
            let backup = crate::backups::backup("acme", StopFlag::default()).await;
            let file = backup.expect("backs up").file;
            let file = file.file_name().expect("a name").to_string_lossy();
            run(&setup, &format!("DELETE FROM {ACME}.notes")).await;
            // The backup before the restore is named after the second it is made in.
            laravel::task::sleep(std::time::Duration::from_millis(1_100)).await;

            let row = registry::find(&central(), "acme").await.expect("reads");
            let plan = danger::restore::plan(row.expect("the tenant"), &file)
                .await
                .expect("reads")
                .expect("a listed backup");
            assert_eq!(plan.blocked, None);
            let options = Options::default().with("file", &file);
            let options = options.with("seen", &plan.seen);
            let words = job(JobKind::Restore, options).await.expect("restores");
            assert!(words.contains("Restored from"), "{words}");
            let notes = format!("SELECT COUNT(*) FROM {ACME}.notes");
            assert_eq!(count(&setup, &notes).await, 2);
            laravel::task::sleep(std::time::Duration::from_millis(1_100)).await;

            let at = now() - 60;
            let schedule = danger::deletion::schedule().await.expect("a schedule");
            let id = crate::tenant::TenantId::new("acme").expect("an id");
            let due = u64::try_from(at).expect("after 1970");
            schedule.schedule(&id, due).await.expect("schedules");
            let clock = u64::try_from(now()).expect("after 1970");
            let plan = danger::purge::plan(&central(), &*port, clock).await;
            assert_eq!(plan.expect("reads").due.len(), 1);
            let options = Options::default()
                .with("due", &format!("acme:{at}:{}", danger::purge::short(ACME)));
            let words = job(JobKind::Purge, options).await.expect("deletes");
            assert!(words.starts_with("Deleted."), "{words}");
            let left = format!(
                "SELECT COUNT(*) FROM information_schema.SCHEMATA WHERE SCHEMA_NAME = '{ACME}'"
            );
            assert_eq!(count(&setup, &left).await, 0);
            let row = registry::find(&central(), "acme").await.expect("reads");
            assert!(row.is_none());
            let kept = crate::backups::list::list(&id).await.expect("reads");
            // The first, the one before the restore and the one before the drop.
            assert_eq!(kept.len(), 3, "{kept:?}");
            clean().await;
        })
        .await;
    }
}
