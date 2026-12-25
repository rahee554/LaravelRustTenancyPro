//! What `tenancy:install --engine=postgres` writes, compiled and booted: the same file (a unit test
//! compares the two) with the printed steps. The run against a server is `#[ignore]`d:
//! `TENANCY_PG_URL=postgres://user:password@host:port/postgres cargo test --features postgres
//! --test setup_postgres -- --ignored`. It makes and drops the databases in [`DBS`].
#![cfg(feature = "postgres")]
#![allow(dead_code)]

#[path = "postgres_canary/support.rs"]
mod support;
#[path = "setup_postgres/tenancy.rs"]
mod tenancy;

use laravel::Application;
use laravel::config::Env;
use laravel::config::database::ConnectionConfig;
use laravel::db::AssertSqlSafe;
use laravel::testing::{MakesConsoleRequests, MakesHttpRequests};

const CENTRAL: &str = "tp_setup_central";
const DBS: [&str; 3] = [CENTRAL, "tp_setup_acme", "tp_setup_globex"];

const ENV: [(&str, &str); 7] = [
    ("CENTRAL_DB_NAME", CENTRAL),
    ("TENANT_DB_HOST", "127.0.0.1:1"),
    ("TENANT_DB_USERNAME", "tenant_admin"),
    ("TENANT_DB_PASSWORD", "not-a-real-password"),
    ("CENTRAL_DOMAIN", "central.test"),
    ("DB_CONNECTION", "postgres"),
    ("TENANCY_PRO_CACHE_TTL", "0"),
];

fn application(env: &Env, connections: Vec<(&'static str, String)>) -> Application {
    let wiring = tenancy::Wiring::from_env(env).expect("complete settings are accepted");
    let (http, services, admin) = (wiring.clone(), wiring.clone(), wiring.clone());
    let routes = wiring;
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("SESSION_DRIVER", "database")
        .with_config(move |config, _env| {
            for (name, url) in connections {
                let connection = ConnectionConfig::new(url);
                config.database.connections.insert(name.into(), connection);
            }
            config.database.default = "postgres".into();
            admin.configure(config);
        })
        .with_providers(move |providers| {
            providers.add(http.provider());
        })
        .with_services(move |app| services.register(app))
        .with_routing(move |routing, _config| {
            routing.web(routes.web_routes());
            routing.routes(routes.central_routes());
        })
        .create()
}

/// Nothing connects.
#[laravel::test]
async fn the_written_wiring_boots_without_a_database() {
    let app = application(&ENV.into_iter().collect(), Vec::new());
    app.boot().await.expect("the application boots");
}

#[test]
fn a_wrong_setting_is_named_and_its_value_is_not() {
    for (name, value) in [
        ("TENANT_DB_SSL_MODE", "made-up-mode"),
        ("TENANT_DB_HOST", "made-up host"),
        ("CENTRAL_DOMAIN", "made-up domain"),
    ] {
        let set = ENV.into_iter().filter(|(key, _)| *key != name);
        let env: Env = set.chain([(name, value)]).collect();
        let why = tenancy::Wiring::from_env(&env)
            .map(|_| ())
            .expect_err(name)
            .to_string();
        assert!(!why.contains("not-a-real-password"), "{name}: {why}");
    }
}

/// The password as the server knows it: the URL writes it percent-encoded.
fn decoded(raw: &str) -> String {
    let parts = raw.split('%').enumerate().map(|(at, part)| {
        let byte = part
            .get(..2)
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match byte {
            Some(byte) if at > 0 => [&[byte], &part.as_bytes()[2..]].concat(),
            _ => part.as_bytes().to_vec(),
        }
    });
    let bytes: Vec<u8> = parts.flatten().collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

async fn answers(app: &Application, host: &str, status: u16) {
    let response = app.get("/orders").header("host", host).await;
    response.assert_status(status);
}

async fn ok(app: &Application, command: &str) -> String {
    let result = app.command(command).await;
    result.assert_successful();
    result.output().to_owned()
}

/// Drops what this run makes, by exact name.
async fn clean(app: &Application) {
    app.scope(async || {
        let setup = laravel::db::connection("setup").expect("the setup connection");
        for db in DBS {
            let sql = format!("DROP DATABASE IF EXISTS \"{db}\" WITH (FORCE)");
            setup
                .query(AssertSqlSafe(sql))
                .statement()
                .await
                .expect("a scratch database is dropped");
        }
        for db in &DBS[1..] {
            for role in ["tr", "tq"] {
                let sql = format!("DROP ROLE IF EXISTS \"{role}_{db}\"");
                let _ = setup.query(AssertSqlSafe(sql)).statement().await;
            }
        }
    })
    .await;
}

#[laravel::test]
#[ignore = "needs live PostgreSQL: set TENANCY_PG_URL"]
async fn the_written_setup_runs_from_nothing_to_a_dropped_tenant() {
    let url = support::url().expect("set TENANCY_PG_URL to run this test");
    let server = support::Server::parse(&url).expect("a server");
    let (user, password) = (server.user(), decoded(&server.password));
    let live = [
        ("TENANT_DB_HOST", server.endpoint.as_str()),
        ("TENANT_DB_USERNAME", &user),
        ("TENANT_DB_PASSWORD", &password),
        ("TENANT_DB_ADMIN_DATABASE", &server.database),
        ("TENANT_DB_SSL_MODE", server.ssl_mode.as_str()),
        ("TENANT_DB_PREFIX", "tp_setup_"),
    ];
    let fixed = ENV
        .into_iter()
        .filter(|(key, _)| !live.iter().any(|(name, _)| name == key));
    let env: Env = fixed.chain(live).collect();
    let connections = vec![
        ("setup", server.url_for(&server.database)),
        ("postgres", server.url_for(CENTRAL)),
    ];
    let app = application(&env, connections);
    app.boot().await.expect("the application boots");
    clean(&app).await;
    app.scope(async || {
        let setup = laravel::db::connection("setup").expect("the setup connection");
        for sql in [
            format!("CREATE DATABASE {CENTRAL}"),
            // The step the installer prints.
            format!("REVOKE CONNECT, TEMPORARY ON DATABASE {CENTRAL} FROM PUBLIC"),
        ] {
            let query = setup.query(AssertSqlSafe(sql));
            query.statement().await.expect("the central database");
        }
    })
    .await;

    ok(&app, "migrate --database=postgres").await;
    for id in ["acme", "globex"] {
        let create = format!("tenant:create {id} --domain={id}.test --database=tp_setup_{id}");
        ok(&app, &create).await;
        ok(&app, &format!("tenant:activate {id}")).await;
    }
    let taken = "tenant:create evil --domain=central.test --database=tp_setup_evil";
    app.command(taken).await.assert_failed();
    ok(&app, "tenant:module:enable acme inventory").await;
    let all = ok(&app, "tenant:migrate --all").await;
    assert!(
        all.contains("acme: migrated 1") && all.contains("globex: up to date"),
        "{all}"
    );
    ok(&app, "tenant:doctor").await;
    answers(&app, "acme.test", 200).await;
    answers(&app, "globex.test", 200).await;
    answers(&app, "nobody.test", 404).await;

    ok(&app, "tenant:suspend globex").await;
    app.command("tenant:drop globex --confirm=globex")
        .await
        .assert_failed()
        .assert_error_output_contains("tenant:schedule-drop globex --confirm=globex");
    ok(
        &app,
        "tenant:drop globex --confirm=globex --now --no-backup",
    )
    .await;
    let list = ok(&app, "tenant:list").await;
    assert!(list.contains("acme") && !list.contains("globex"), "{list}");
    answers(&app, "globex.test", 404).await;
    clean(&app).await;
}
