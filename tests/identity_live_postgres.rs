//! Live PostgreSQL: the mark of `TENANCY_PRO_DATABASE_IDENTITY`, written by the administrator and
//! read by the tenant's own role.
//!
//! `TENANCY_PG_URL=postgres://user:password@host:port/postgres?sslmode=disable` (a superuser of a
//! throw-away server) and
//! `cargo test --features postgres --test identity_live_postgres -- --ignored --test-threads=1`.
//! It makes and drops the databases `tp_ident_central`, `tp_ident_t_acme`, `tp_ident_t_beta` and
//! their roles.

#![cfg(feature = "postgres")]

use std::time::Duration;

use laravel::config::database::ConnectionConfig;
use laravel::container::Registrar;
use laravel::db::Migrations;
use laravel::testing::{MakesConsoleRequests, MakesHttpRequests};
use laravel_database::db::migrations::Migrator;
use laravel_rust_tenancy_pro::middleware::{
    ConnectionSettings, InitializeTenancy, TenantConnection, TenantEngine,
};
use laravel_rust_tenancy_pro::migrations::central_migrations;
use laravel_rust_tenancy_pro::pool::{PoolBudget, PoolLimits};
use laravel_rust_tenancy_pro::postgres::{
    PostgresAdminSettings, PostgresConnectionSettings, PostgresTenancy,
};
use laravel_rust_tenancy_pro::resolver::DomainResolver;
use laravel_rust_tenancy_pro::tenant_folder::TenantFolders;
use laravel_rust_tenancy_pro::{ModuleCatalog, ModuleMigrations, TenancyServiceProvider};

#[allow(dead_code)]
#[path = "postgres_admin/app.rs"]
mod app;
#[allow(dead_code)]
#[path = "postgres_canary/support.rs"]
mod support;

use support::{Server, connection, run, skip, text, url};

const CENTRAL: &str = "tp_ident_central";
const PREFIX: &str = "tp_ident_t_";
const SETUP: &str = "setup";

async fn database() -> laravel::Result<String> {
    let name = laravel::db::default_connection()?
        .query("SELECT current_database()::text")
        .scalar::<String>()
        .await?;
    Ok(name.unwrap_or_default())
}

fn build(server: &Server, identity: &'static str) -> laravel::Application {
    let options = app::typed(server, false).expect("an endpoint");
    let (setup, central) = (server.url_for(&server.database), server.url_for(CENTRAL));
    let timeouts = ConnectionSettings {
        acquire_timeout: Duration::from_secs(10).into(),
        idle_timeout: Duration::from_secs(30).into(),
    };
    let tenants = PostgresConnectionSettings::new(timeouts).with_ssl_mode(server.ssl_mode);
    let pools = PoolBudget::new(PoolLimits::new(2, 20, 10).expect("limits"));
    let http = TenantConnection::new(pools, timeouts).with_engine(TenantEngine::postgres(tenants));
    let engine = http.engine().clone();
    let settings = PostgresAdminSettings::new("central", CENTRAL, "admin", tenants)
        .with_database_prefix(PREFIX);
    let stack = PostgresTenancy::new(
        settings,
        ModuleCatalog::new([]).expect("core only"),
        ModuleMigrations::new().register("core", app::core_migrations),
    );
    let (backend, loader) = (stack.backend(), stack.loader());
    let tenant = InitializeTenancy::new(Box::new(DomainResolver), backend, loader, "x-tenant");
    let folders = std::env::temp_dir().join(format!("tp-ident-pg-{}", std::process::id()));
    laravel::Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("SESSION_DRIVER", "database")
        .with_env("TENANCY_PRO_DATABASE_IDENTITY", identity)
        .with_config(move |config, _| {
            let c = &mut config.database.connections;
            c.insert(SETUP.into(), ConnectionConfig::new(setup.clone()));
            c.insert("central".into(), ConnectionConfig::new(central.clone()));
            c.insert("admin".into(), ConnectionConfig::postgres(options.clone()));
            config.database.default = "central".into();
        })
        .with_providers(|providers| {
            providers.add(TenancyServiceProvider::new());
        })
        .with_services(move |app: &mut Registrar| {
            app.instance(engine);
            app.instance(TenantFolders::new(folders));
            stack.register(app).expect("one stack");
        })
        .with_routing(move |routing, _| {
            routing.routes(move |route| {
                route.get("/", database).middleware(tenant).middleware(http);
            });
        })
        .create()
}

async fn setup(app: &laravel::Application, sql: &str) {
    let done = app
        .scope(async || run(&connection(SETUP)?, sql).await)
        .await;
    done.unwrap_or_else(|error| panic!("{error}"));
}

/// Runs `sql` in the database `name`, as the URL's login.
async fn inside(app: &laravel::Application, server: &Server, name: &str, sql: &str) -> String {
    let url = server.url_for(&format!("{PREFIX}{name}"));
    let done = app.scope(async || {
        let conn = support::register("tp_ident_inside", url)?;
        let out = match sql.starts_with("SELECT") {
            true => text(&conn, sql).await,
            false => run(&conn, sql).await.map(|()| String::new()),
        };
        support::close(conn, "tp_ident_inside").await;
        out
    });
    done.await.unwrap_or_else(|error: String| panic!("{error}"))
}

async fn clean(app: &laravel::Application) {
    for name in ["tp_ident_t_acme", "tp_ident_t_beta", CENTRAL] {
        setup(app, &format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)")).await;
    }
    for name in ["acme", "beta"] {
        for role in ["tr", "tq"] {
            setup(app, &format!("DROP ROLE IF EXISTS {role}_{PREFIX}{name}")).await;
        }
    }
}

/// What the first step of a restore does, and then nothing more: the data and its mark are aside.
/// The tenant's own login owns it all, as where no owner login is configured.
async fn cut_off(app: &laravel::Application, server: &Server) {
    app.command("tenant:suspend acme").await.assert_successful();
    let kept = "tenancy_pro_before_restore";
    let aside = async |owner: &str| {
        for sql in [
            format!("UPDATE public.tenancy_identity SET tenant_id = '{owner}'"),
            "CREATE TABLE IF NOT EXISTS public.precious (x int)".to_owned(),
            format!("CREATE SCHEMA {kept}"),
            format!("COMMENT ON SCHEMA {kept} IS 'tenancy-pro-1-ab'"),
            format!(
                "DO $$ DECLARE t text; o text := 'tr_{PREFIX}acme'; BEGIN \
                 EXECUTE format('GRANT USAGE, CREATE ON SCHEMA public TO %I', o); \
                 EXECUTE format('ALTER SCHEMA {kept} OWNER TO %I', o); \
                 FOR t IN SELECT tablename FROM pg_tables WHERE schemaname = 'public' LOOP \
                 EXECUTE format('ALTER TABLE public.%I OWNER TO %I', t, o); \
                 EXECUTE format('ALTER TABLE public.%I SET SCHEMA {kept}', t); END LOOP; END $$"
            ),
        ] {
            inside(app, server, "acme", &sql).await;
        }
    };
    let tables = format!(
        "SELECT string_agg(DISTINCT schemaname::text, ',') FROM pg_tables \
         WHERE schemaname IN ('public', '{kept}')"
    );
    let put_back = "tenant:restore acme --put-back --confirm=acme";
    for owner in ["acme", "beta"] {
        aside(owner).await;
        let fresh = build(server, "true");
        for command in ["tenant:mark acme --apply", "tenant:doctor acme", MIGRATE] {
            fresh.command(command).await.assert_failed();
        }
        assert_eq!(inside(app, server, "acme", &tables).await, kept, "empty");
        let done = fresh.command(put_back).await;
        if owner == "acme" {
            done.assert_successful();
            assert_eq!(inside(app, server, "acme", &tables).await, "public");
            assert_eq!(inside(app, server, "acme", MARK).await, "acme");
            fresh.command(MIGRATE).await.assert_successful();
        } else {
            // It is another tenant's data that waits there.
            done.assert_failed();
            assert_eq!(inside(app, server, "acme", &tables).await, kept);
        }
    }
}

const MARK: &str = "SELECT tenant_id::text FROM public.tenancy_identity WHERE id = 1";
const MIGRATE: &str = "tenant:migrate --domain=acme.example.com";

#[laravel::test]
#[ignore = "needs a live PostgreSQL 13+ server: set TENANCY_PG_URL"]
async fn a_tenants_own_role_reads_the_mark_and_a_foreign_one_refuses() {
    let Some(url) = url() else {
        skip("a_tenants_own_role_reads_the_mark_and_a_foreign_one_refuses");
        return;
    };
    let server = Server::parse(&url).unwrap_or_else(|error| panic!("{error}"));
    let on = build(&server, "true");
    clean(&on).await;
    setup(&on, &format!("CREATE DATABASE {CENTRAL}")).await;
    setup(
        &on,
        &format!("REVOKE ALL ON DATABASE {CENTRAL} FROM PUBLIC"),
    )
    .await;
    on.scope(async || {
        let mut set = Migrations::default();
        set.add(central_migrations());
        Migrator {
            connection: connection("central").expect("central"),
            migrations: &set,
        }
        .migrate(|_| {})
        .await
        .expect("central migrations");
    })
    .await;
    for id in ["acme", "beta"] {
        on.command(&format!(
            "tenant:create {id} --domain={id}.example.com --database={PREFIX}{id}"
        ))
        .await
        .assert_successful();
        assert_eq!(inside(&on, &server, id, MARK).await, id);
    }
    on.command("tenant:activate acme").await.assert_successful();
    on.command(MIGRATE).await.assert_successful();
    // The tenant's own login may read the mark.
    let page = on.get("http://acme.example.com/").await;
    page.assert_status(200);
    assert_eq!(page.text(), "tp_ident_t_acme");

    let own = "UPDATE public.tenancy_identity SET tenant_id = 'acme'";
    for damage in [
        "UPDATE public.tenancy_identity SET tenant_id = 'beta'",
        "ALTER TABLE public.tenancy_identity RENAME TO hidden",
    ] {
        inside(&on, &server, "acme", damage).await;
        let fresh = build(&server, "true");
        fresh
            .get("http://acme.example.com/")
            .await
            .assert_status(500);
        fresh.command(MIGRATE).await.assert_failed();
        fresh.command("tenant:doctor acme").await.assert_failed();
        let foreign = damage.starts_with("UPDATE");
        let marked = fresh.command("tenant:mark acme --apply").await;
        if foreign {
            marked.assert_failed();
            inside(&on, &server, "acme", own).await;
        } else {
            marked.assert_successful();
            assert_eq!(inside(&on, &server, "acme", MARK).await, "acme");
        }
        // Also a mark that `tenant:mark` wrote is readable by the tenant's own login.
        fresh
            .get("http://acme.example.com/")
            .await
            .assert_status(200);
        fresh.command(MIGRATE).await.assert_successful();
    }
    cut_off(&on, &server).await;
    clean(&on).await;
}
