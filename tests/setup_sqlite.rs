//! What `tenancy:install --engine=sqlite` writes, compiled and run: the same file (a unit test
//! compares the two) with the printed steps, on real files.
#![cfg(all(feature = "sqlite", feature = "laravel"))]

#[path = "setup_sqlite/tenancy.rs"]
mod tenancy;

use std::path::PathBuf;

use laravel::Application;
use laravel::config::Env;
use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::testing::{MakesConsoleRequests, MakesHttpRequests};

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn application(scratch: &Scratch) -> Application {
    let base = scratch.0.to_str().expect("a UTF-8 path").to_owned();
    let env: Env = [
        ("APP_BASE_PATH", base.as_str()),
        ("DB_CONNECTION", "sqlite"),
        ("CENTRAL_DOMAIN", "central.test"),
        // The test asks for a tenant before and after activating it.
        ("TENANCY_PRO_CACHE_TTL", "0"),
    ]
    .into_iter()
    .collect();
    let wiring = tenancy::Wiring::from_env(&env).expect("complete settings are accepted");
    let (http, services, routes) = (wiring.clone(), wiring.clone(), wiring);
    let central = SqliteOptions::new()
        .filename(scratch.0.join("central.sqlite"))
        .create_if_missing(true);
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("SESSION_DRIVER", "database")
        .with_env("APP_BASE_PATH", base)
        .with_config(move |config, _| {
            let connections = &mut config.database.connections;
            connections.insert("sqlite".into(), ConnectionConfig::sqlite(central));
            config.database.default = "sqlite".into();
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

async fn answers(app: &Application, host: &str, status: u16) {
    let response = app.get("/orders").header("host", host).await;
    response.assert_status(status);
}

#[laravel::test]
async fn the_written_setup_runs_from_nothing_to_a_dropped_tenant() {
    let base = std::env::temp_dir().join(format!("tp-setup-sqlite-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).expect("a scratch folder");
    let scratch = Scratch(base.canonicalize().expect("a real path"));
    let app = application(&scratch);
    app.boot().await.expect("the application boots");

    for command in [
        "migrate --database=sqlite",
        "tenant:create acme --domain=acme.test",
        "tenant:create globex --domain=globex.test",
    ] {
        app.command(command).await.assert_successful();
    }
    // The central domain is no tenant's, and an inactive tenant is not served.
    app.command("tenant:create evil --domain=central.test")
        .await
        .assert_failed();
    answers(&app, "acme.test", 404).await;
    for command in [
        "tenant:activate acme",
        "tenant:activate globex",
        "tenant:module:enable acme inventory",
        "tenant:migrate --all",
        "tenant:doctor",
    ] {
        app.command(command).await.assert_successful();
    }
    answers(&app, "acme.test", 200).await;
    answers(&app, "nobody.test", 404).await;

    app.command("tenant:suspend globex")
        .await
        .assert_successful();
    app.command("tenant:drop globex --confirm=globex --now")
        .await
        .assert_successful()
        .assert_output_contains("(backup ");
    answers(&app, "globex.test", 404).await;
    answers(&app, "acme.test", 200).await;

    // Windows keeps the file of a tenant that this process served a moment ago.
    #[cfg(windows)]
    {
        app.command("tenant:suspend acme").await.assert_successful();
        app.command("tenant:drop acme --confirm=acme --now")
            .await
            .assert_failed()
            .assert_error_output_contains("file is in use");
        app.command("tenant:show acme").await.assert_successful();
    }
}

/// `tenant:maintenance on` reaches the requests, which it does only with the wiring's cache. Its own
/// application: the cache keeps the first answer for a while.
#[laravel::test]
async fn maintenance_reaches_the_requests() {
    let base = std::env::temp_dir().join(format!("tp-setup-maintenance-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).expect("a scratch folder");
    let scratch = Scratch(base.canonicalize().expect("a real path"));
    let app = application(&scratch);
    app.boot().await.expect("the application boots");
    for command in [
        "migrate --database=sqlite",
        "tenant:create acme --domain=acme.test",
        "tenant:activate acme",
        "tenant:maintenance on acme --confirm=acme --message=Soon",
    ] {
        app.command(command).await.assert_successful();
    }
    answers(&app, "acme.test", 302).await;
}
