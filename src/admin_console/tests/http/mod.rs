//! Requests against a mounted console on `https://admin.test`, from an allowed address.

mod abandon;
mod actions;
mod commands;
mod csrf;
mod danger;
mod errors;
mod fresh_code;
mod guards;
mod homepage;
mod list;
mod list_notices;
mod modules;
mod new_tenant;
mod new_tenant_refused;
mod owner;
mod pages;
mod request;
mod secrets;
mod session;
mod sign_in;
mod sizes;
mod tabs;
mod tenant_details;
mod tenant_types;
mod walk;

use laravel::Application;
use laravel::db::col;
use laravel::testing::{MakesHttpRequests, TestRequest, TestResponse};

use super::world::World;
use super::{Scratch, TOKEN, central};
use crate::admin_console::auth::totp;
use crate::admin_console::role::AdminRole;
use crate::admin_console::routes::PREFIX;
use crate::admin_console::store::{factors, operators};
use crate::admin_console::{now, sign_in_link};
use crate::secret::Secret;

const ORIGIN: &str = "https://admin.test";
/// The console's address: the origin and the prefix, wherever the prefix is.
struct Base;

impl std::fmt::Display for Base {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{ORIGIN}{PREFIX}")
    }
}

const BASE: Base = Base;
/// The listed proxy every request comes through.
const PEER: [u8; 4] = [10, 0, 0, 5];
/// The address the proxy reports.
const CLIENT: &str = "10.0.0.9";
const COOKIE: &str = "__Host-tenancy_admin";
const ON: [(&str, &str); 5] = [
    ("TENANCY_PRO_ADMIN_PROXIES", "10.0.0.5"),
    ("TENANCY_PRO_ADMIN_TOKEN", TOKEN),
    ("TENANCY_PRO_ADMIN", "true"),
    ("TENANCY_PRO_ADMIN_HOST", "admin.test"),
    // 10.0.0.6 to 10.0.0.15: the clients, not the proxy.
    ("TENANCY_PRO_ADMIN_ALLOW_IPS", "10.0.0.6/31,10.0.0.8/29"),
];

/// A request as the listed proxy passes it on.
trait ViaProxy: Sized {
    fn via_proxy(self) -> Self;
}

impl ViaProxy for TestRequest {
    fn via_proxy(self) -> Self {
        self.with_ip(PEER)
            .header("x-forwarded-for", CLIENT)
            .header("x-forwarded-proto", "https")
    }
}

/// A mounted console with one owner, `alice`, who has a one-time code.
struct Site {
    app: Application,
    secret: Secret,
    /// Removed last.
    scratch: Scratch,
}

impl Site {
    async fn new() -> Self {
        Self::build(Scratch::new(), None).await
    }

    /// With the made-up SQLite application, so that actions really run.
    async fn with_world(behind: &[&str]) -> (Self, World) {
        let scratch = Scratch::new();
        let world = World::new(&scratch.0, behind);
        let site = Self::build(scratch, Some(&world)).await;
        (site, world)
    }

    async fn build(scratch: Scratch, world: Option<&World>) -> Self {
        Self::build_with(scratch, world, &[]).await
    }

    /// `more` settings beside the usual ones.
    async fn build_with(scratch: Scratch, world: Option<&World>, more: &[(&str, &str)]) -> Self {
        let env = [&ON[..], more].concat();
        let secret = totp::new_secret().expect("a secret");
        let setup = scratch.migrated().await;
        setup
            .scope(async || {
                add_operator("alice", AdminRole::Owner, &secret).await;
            })
            .await;
        let app = match world {
            Some(world) => scratch.app_with_world(&env, world),
            None => scratch.app(&env),
        };
        app.boot().await.expect("boots");
        Self {
            app,
            secret,
            scratch,
        }
    }

    /// The selector and the key of a new link for `alice`.
    async fn link(&self) -> (String, String) {
        let link = self
            .app
            .scope(async || sign_in_link("alice").await)
            .await
            .expect("a link");
        let (address, key) = link.split_once('#').expect("the key is in the fragment");
        let selector = address
            .strip_prefix(&format!("{BASE}/sign-in/"))
            .expect("the console's address");
        (selector.to_owned(), key.to_owned())
    }

    fn code(&self) -> String {
        totp::code_at(&self.secret, "alice", now())
    }

    /// A code that is not the current one, nor one step either side.
    fn wrong_code(&self) -> &'static str {
        let near = [-30, 0, 30, 60].map(|by| totp::code_at(&self.secret, "alice", now() + by));
        ["000000", "111111", "222222", "333333", "444444"]
            .into_iter()
            .find(|code| !near.iter().any(|near| near == code))
            .expect("one of five is not among four")
    }

    async fn get(&self, url: &str, cookie: Option<&str>) -> TestResponse {
        let request = self.app.get(url).via_proxy();
        match cookie {
            Some(cookie) => request.cookie(COOKIE, cookie).await,
            None => request.await,
        }
    }

    /// A same-origin form post.
    async fn post(&self, url: &str, form: &[(&str, &str)], cookie: Option<&str>) -> TestResponse {
        let request = self
            .app
            .post(url)
            .via_proxy()
            .header("origin", ORIGIN)
            .form(form);
        match cookie {
            Some(cookie) => request.cookie(COOKIE, cookie).await,
            None => request.await,
        }
    }

    async fn submit(&self, selector: &str, key: &str, code: &str) -> TestResponse {
        self.submit_with(selector, key, code, TOKEN).await
    }

    async fn submit_with(
        &self,
        selector: &str,
        key: &str,
        code: &str,
        token: &str,
    ) -> TestResponse {
        let url = format!("{BASE}/sign-in/{selector}");
        let form = [("key", key), ("code", code), ("token", token)];
        self.post(&url, &form, None).await
    }

    /// Signs `alice` in: the session cookie's value.
    async fn sign_in(&self) -> String {
        let (selector, key) = self.link().await;
        let response = self.submit(&selector, &key, &self.code()).await;
        assert_eq!(response.status().as_u16(), 303, "{}", response.text());
        response.cookie(COOKIE).expect("a session cookie")
    }

    /// The CSRF token in the form of a signed-in page.
    async fn token(&self, cookie: &str) -> String {
        let page = self.get(&format!("{BASE}/tenants"), Some(cookie)).await;
        assert_eq!(page.status().as_u16(), 200, "{}", page.text());
        let text = page.text();
        let (_, rest) = text
            .split_once("name=\"csrf\" value=\"")
            .expect("a token field");
        rest.split('"').next().expect("its value").to_owned()
    }

    async fn count(&self, table: &str) -> u64 {
        self.app
            .scope(async || central().table(table).count().await.expect("counts"))
            .await
    }

    async fn audited(&self, action: &str, outcome: &str) -> u64 {
        self.app
            .scope(async || {
                central()
                    .table("tenancy_admin_audit")
                    .filter(col("action").eq(action))
                    .filter(col("outcome").eq(outcome))
                    .count()
                    .await
                    .expect("counts")
            })
            .await
    }
}

/// Stores an operator with a factor whose last step is long past.
async fn add_operator(name: &str, role: AdminRole, secret: &Secret) {
    let conn = central();
    operators::save(&conn, &Secret::new(TOKEN), name, role, now())
        .await
        .expect("saves");
    factors::save(&conn, name, secret, 0, now())
        .await
        .expect("saves the factor");
}

/// Status, headers and body, without what differs between any two requests.
fn shape(response: &TestResponse) -> (u16, Vec<(String, String)>, String) {
    let mut headers: Vec<(String, String)> = response
        .headers()
        .iter()
        .filter(|(name, _)| !["x-request-id", "date"].contains(&name.as_str()))
        .map(|(name, value)| {
            let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
            let value = match value.split_once('=') {
                // A cookie's value is random: only its name is compared.
                Some((cookie, _)) if name.as_str() == "set-cookie" => cookie.to_owned(),
                _ => value,
            };
            (name.as_str().to_owned(), value)
        })
        .collect();
    headers.sort();
    (response.status().as_u16(), headers, response.text())
}
