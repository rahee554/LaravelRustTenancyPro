//! `tenancy:demo-link`: what a new application is told, and that the command does nothing where the
//! console is not the demo's own.

use laravel::Application;
use laravel::config::Env;
use laravel::db;
use laravel::testing::MakesConsoleRequests;

use super::demo::{TWO, application, names};
use super::site::{APP_KEY, CENTRAL, Folder, Site, central_file, variables};
use crate::central_console::TenancyConsoleProvider;
use crate::{CentralDomains, TenancyAdminProvider, TenancyServiceProvider};

/// The whole way of a new application: the provider line, the lines the command prints, the link.
#[laravel::test]
async fn a_fresh_application_needs_only_the_lines_the_command_prints() {
    let folder = Folder::new("demo-fresh");
    let base = folder.0.to_string_lossy().into_owned();
    // What a new application has.
    let fresh = [
        ("APP_ENV", "local"),
        ("APP_KEY", APP_KEY),
        ("APP_BASE_PATH", base.as_str()),
        ("CACHE_STORE", "memory"),
        ("SESSION_DRIVER", "database"),
        TWO,
    ];
    let with = |lines: &[(String, String)]| {
        let own = fresh.map(|(name, value)| (name.to_owned(), value.to_owned()));
        let vars = own.into_iter().chain(lines.iter().cloned());
        Application::configure()
            .replace_env(Env::from_iter(vars))
            .with_providers(|providers| {
                providers.add(TenancyConsoleProvider::demo());
            })
            .create()
    };
    let off = with(&[]);
    off.boot().await.expect("boots");
    let said = off.command("tenancy:demo-link").await;
    said.assert_successful();
    let lines: Vec<(String, String)> = said
        .output()
        .lines()
        .filter_map(|line| line.trim().split_once('='))
        .filter(|(name, _)| name.starts_with("APP_") || name.starts_with("TENANCY_PRO_"))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    assert_eq!(lines.len(), 5, "{}", said.output());
    assert!(!folder.0.join("storage").exists(), "it only says");

    let on = with(&lines);
    on.boot().await.expect("boots with those lines");
    let (_, token) = lines.last().expect("the token is the last line");
    let site = Site::of_demo(on, folder, token);
    let owner = site.open_link("tenancy:demo-link").await;
    owner.get(&site, "/tests").await.assert_status(200);
    assert_eq!(names(&site, &owner).await, ["tenant1", "tenant2"]);
    // The command can be used again: the operator is already there.
    site.open_link("tenancy:demo-link").await;
}

/// With the page off, the demo's provider boots beside an application's own console. Its operator
/// `demo` must not become an owner there.
#[laravel::test]
async fn beside_an_applications_own_console_the_command_makes_no_operator() {
    let folder = Folder::new("link-own");
    let file = folder.0.join("central.sqlite");
    let app = Application::configure()
        .replace_env(variables(&folder.0, &[("TENANCY_PRO_CONSOLE", "false")]))
        .with_config(move |config, _| central_file(config, &file))
        .with_providers(|providers| {
            let central = CentralDomains::parse(["localhost"]).expect("a domain");
            providers.add(TenancyServiceProvider::new());
            providers.add(TenancyAdminProvider::new().with_central_domains(central));
            providers.add(TenancyConsoleProvider::demo());
        })
        .create();
    app.boot().await.expect("boots");
    app.command("migrate --database=central")
        .await
        .assert_successful();
    // The console is on: its own command makes an operator.
    app.command("tenancy:admin-operator olivia --role owner")
        .await
        .assert_successful();
    let refused = app.command("tenancy:demo-link").await;
    refused.assert_failed();
    assert!(!refused.output().contains("/sign-in/"));
    assert!(!refused.output().contains("TENANCY_PRO_"));
    let operators = app
        .scope(async || {
            let conn = db::connection(CENTRAL).expect("the central connection");
            conn.table("tenancy_admin_operators").count().await
        })
        .await;
    assert_eq!(operators.expect("counts"), 1, "only olivia");
}

/// Outside `local` and `testing` it only refuses, and says nothing about how to get around that.
#[laravel::test]
async fn in_production_the_command_only_refuses() {
    for env in ["production", "staging"] {
        let folder = Folder::new(&format!("link-{env}"));
        let vars = [("APP_ENV", env), ("TENANCY_PRO_CONSOLE", "false")];
        let app = application(&folder, &vars);
        app.boot().await.expect("boots");
        let refused = app.command("tenancy:demo-link").await;
        refused
            .assert_failed()
            .assert_error_output_contains("development only");
        let said = format!("{}{}", refused.output(), refused.error_output());
        for advice in ["APP_ENV", "SECOND_FACTOR", "TENANCY_PRO_"] {
            assert!(!said.contains(advice), "{env}: {said}");
        }
        assert!(!folder.0.join("storage").exists());
    }
}
