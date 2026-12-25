//! An application with the console and the test page on `http://localhost`, and people signed in to
//! it through the console's own commands and sign-in form.

use std::path::{Path, PathBuf};

use laravel::Application;
use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::config::{Config, Env};
use laravel::container::Registrar;
use laravel::db::{self, col};
use laravel::foundation::ServiceProvider;
use laravel::testing::{MakesConsoleRequests, MakesHttpRequests, TestRequest, TestResponse};
use serde_json::Value;

use crate::central_console::state::state;
use crate::central_console::{ConsoleOptions, PREFIX, TenancyConsoleProvider};
use crate::{CentralDomains, TenancyAdminProvider, TenancyServiceProvider};

/// Nothing listens on this port: a run asks the tenants there, and must meet no other server.
pub(super) const HOST: &str = "http://localhost:1";
pub(super) const COOKIE: &str = "__Host-tenancy_admin";
/// A made-up token of the right form.
pub(super) const TOKEN: &str = "3b1c0b7a4e2d8c6035a1be74d90f2c8e6b3a517d0c9e4f28a7b6d5c30e1f4a92";
pub(super) const APP_KEY: &str = "base64:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
pub(super) const CENTRAL: &str = "central";

/// A temporary folder, removed at the end.
pub(super) struct Folder(pub(super) PathBuf);

impl Folder {
    pub(super) fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("tenancy-pro-tests-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("a folder");
        Self(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Routes of the application's own below the console's prefix.
struct OwnRoutes;

impl ServiceProvider for OwnRoutes {
    fn register(&self, app: &mut Registrar) {
        app.routing().routes(|route| {
            let page = format!("{PREFIX}/tests");
            route.get(&page, || async { "the application's own page" });
            route.fallback(|| async { "the application's own fallback" });
        });
    }
}

pub(super) struct Site {
    pub(super) app: Application,
    /// The value of `TENANCY_PRO_ADMIN_TOKEN`.
    token: String,
    /// Where the audit table is.
    central: &'static str,
    /// Removed last.
    pub(super) folder: Folder,
}

/// The variables of an application in `folder` with both switches on, with these values in place
/// of its own.
pub(super) fn variables(folder: &Path, with: &[(&str, &str)]) -> Env {
    let mut vars: Vec<(String, String)> = [
        ("APP_ENV", "local"),
        ("APP_KEY", APP_KEY),
        ("CACHE_STORE", "memory"),
        ("QUEUE_CONNECTION", "sync"),
        ("SESSION_DRIVER", "database"),
        ("TENANCY_PRO_STRICT_MODE", "false"),
        ("TENANCY_PRO_CONSOLE", "true"),
        ("TENANCY_PRO_ADMIN", "true"),
        ("TENANCY_PRO_ADMIN_SECOND_FACTOR", "false"),
        ("TENANCY_PRO_ADMIN_TOKEN", TOKEN),
        ("APP_BASE_PATH", &*folder.to_string_lossy()),
    ]
    .iter()
    .chain(with)
    .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
    .collect();
    // The last value of a name counts.
    vars.reverse();
    let mut seen = std::collections::BTreeSet::new();
    vars.retain(|(name, _)| seen.insert(name.clone()));
    Env::from_iter(vars)
}

/// Makes the file at `path` the application's central database.
pub(super) fn central_file(config: &mut Config, path: &Path) {
    let options = SqliteOptions::new().filename(path).create_if_missing(true);
    let central = ConnectionConfig::sqlite(options);
    config.database.connections.insert(CENTRAL.into(), central);
    config.database.default = CENTRAL.into();
}

impl Site {
    /// The page is on.
    pub(super) async fn new(name: &str) -> Self {
        Self::build(name, &[], false).await
    }

    pub(super) async fn with(name: &str, vars: &[(&str, &str)]) -> Self {
        Self::build(name, vars, false).await
    }

    /// `own` adds the application's own routes below the console's prefix.
    pub(super) async fn build(name: &str, vars: &[(&str, &str)], own: bool) -> Self {
        let folder = Folder::new(name);
        let file = folder.0.join("central.sqlite");
        let app = Application::configure()
            .replace_env(variables(&folder.0, vars))
            .with_config(move |config, _| {
                central_file(config, &file);
            })
            .with_providers(move |providers| {
                let central = CentralDomains::parse(["localhost"]).expect("a domain");
                providers.add(TenancyServiceProvider::new());
                providers.add(TenancyAdminProvider::new().with_central_domains(central));
                providers.add(TenancyConsoleProvider::new(ConsoleOptions::new()));
                if own {
                    providers.add(OwnRoutes);
                }
            })
            .create();
        app.boot().await.expect("boots");
        app.command("migrate --database=central")
            .await
            .assert_successful();
        Self {
            app,
            token: TOKEN.to_owned(),
            central: CENTRAL,
            folder,
        }
    }

    /// An application of `TenancyConsoleProvider::demo()`, booted, with this admin token.
    pub(super) fn of_demo(app: Application, folder: Folder, token: &str) -> Self {
        Self {
            app,
            token: token.to_owned(),
            central: crate::central_console::demo::CONNECTION,
            folder,
        }
    }

    /// Makes the operator and signs them in with the link the command prints.
    pub(super) async fn sign_in(&self, name: &str, role: &str) -> Visitor {
        self.app
            .command(&format!("tenancy:admin-operator {name} --role {role}"))
            .await
            .assert_successful();
        self.open_link(&format!("tenancy:admin-link {name}")).await
    }

    /// Signs in with the link that `command` prints.
    pub(super) async fn open_link(&self, command: &str) -> Visitor {
        let printed = self.app.command(command).await;
        printed.assert_successful();
        let line = printed.output().lines().find(|l| l.contains("/sign-in/"));
        let link = line.expect("a link").trim();
        let (address, key) = link.split_once('#').expect("the key is in the fragment");
        let path = &address[address.find(PREFIX).expect("the console's address")..];
        let reply = self
            .app
            .post(format!("{HOST}{path}"))
            .header("origin", HOST)
            .form([("key", key), ("token", self.token.as_str())])
            .await;
        assert_eq!(reply.status().as_u16(), 303, "{}", reply.text());
        let cookie = reply.cookie(COOKIE).expect("a session cookie");
        let page = self
            .app
            .get(format!("{HOST}{PREFIX}/tenants"))
            .cookie(COOKIE, &cookie)
            .await;
        page.assert_status(200);
        let text = page.text();
        let (_, rest) = text
            .split_once("name=\"csrf\" value=\"")
            .expect("a token field");
        let csrf = rest.split('"').next().expect("its value").to_owned();
        Visitor { cookie, csrf }
    }

    /// How many runs were ever started.
    pub(super) async fn runs(&self) -> u64 {
        // Without the page there is no state, and so no run.
        self.app
            .scope(async || state().await.map_or(0, |state| state.jobs.started()))
            .await
    }

    /// The audit log's rows about tests, oldest first: action, target and outcome.
    pub(super) async fn audited(&self) -> Vec<(String, String, String)> {
        self.app
            .scope(async || {
                db::connection(self.central)
                    .expect("the central connection")
                    .table("tenancy_admin_audit")
                    .select(["action", "target", "outcome"])
                    .filter(col("action").like("tests.%"))
                    .order_by(col("id").asc())
                    .get::<(String, String, String)>()
                    .await
                    .expect("reads")
            })
            .await
    }

    /// Runs one statement on the central database.
    pub(super) async fn central(&self, sql: &'static str) {
        self.app
            .scope(async || {
                let conn = db::connection(self.central).expect("the central connection");
                conn.query(sql).statement().await.expect("runs");
            })
            .await;
    }
}

/// Somebody signed in.
pub(super) struct Visitor {
    pub(super) cookie: String,
    pub(super) csrf: String,
}

impl Visitor {
    /// A request of the page: with the cookie, the console's `Origin` and, for a change, the token.
    pub(super) fn request(&self, site: &Site, method: &str, path: &str) -> TestRequest {
        let url = format!("{HOST}{PREFIX}{path}");
        let request = if method == "POST" {
            site.app
                .post(url)
                .header("origin", HOST)
                .form([("csrf", self.csrf.as_str())])
        } else {
            site.app.get(url)
        };
        request.cookie(COOKIE, &self.cookie)
    }

    pub(super) async fn get(&self, site: &Site, path: &str) -> TestResponse {
        self.request(site, "GET", path).await
    }

    pub(super) async fn post(&self, site: &Site, path: &str) -> TestResponse {
        self.request(site, "POST", path).await
    }

    /// The JSON of a read of the page's API.
    pub(super) async fn read(&self, site: &Site, path: &str) -> Value {
        let reply = self.get(site, &format!("/tests/api/{path}")).await;
        assert_eq!(reply.status().as_u16(), 200, "{path}: {}", reply.text());
        serde_json::from_str(&reply.text()).expect("JSON")
    }

    /// Starts a run and returns its number.
    pub(super) async fn start(&self, site: &Site, path: &str) -> u64 {
        let reply = self.post(site, &format!("/tests/api/{path}")).await;
        assert_eq!(reply.status().as_u16(), 200, "{path}: {}", reply.text());
        let started: Value = serde_json::from_str(&reply.text()).expect("JSON");
        started["job"].as_u64().expect("a job number")
    }
}

/// What a person can tell two answers apart by: status, headers and body, without what differs
/// between any two requests.
pub(super) fn shape(response: &TestResponse) -> (u16, Vec<(String, String)>, String) {
    let mut headers: Vec<(String, String)> = response
        .headers()
        .iter()
        .filter(|(name, _)| !["x-request-id", "date"].contains(&name.as_str()))
        .map(|(name, value)| {
            let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
            let value = match value.split_once('=') {
                Some((cookie, _)) if name.as_str() == "set-cookie" => cookie.to_owned(),
                _ => value,
            };
            (name.as_str().to_owned(), value)
        })
        .collect();
    headers.sort();
    (response.status().as_u16(), headers, response.text())
}
