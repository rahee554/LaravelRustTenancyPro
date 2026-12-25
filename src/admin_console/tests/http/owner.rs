//! An owner at work: what the tests of creating and editing tenants share.

use std::time::Duration;

use laravel::db::{Values, col};
use laravel::testing::TestResponse;

use super::{BASE, Site, World};
use crate::admin_console::now;
use crate::admin_console::role::AdminRole;
use crate::admin_console::store::operators::seal;
use crate::admin_console::store::sessions;
use crate::admin_console::tests::{Scratch, TOKEN, central};
use crate::secret::Secret;

pub(super) const ACME: [(&str, &str); 3] = [
    ("id", "acme"),
    ("name", "Acme Ltd"),
    ("domain", "Acme.Example"),
];

/// `alice`, signed in, on a site with the made-up SQLite application and no tenants. It registers no
/// `TenantAdmin`, so the console uses the crate's own.
pub(super) struct Owner {
    pub(super) site: Site,
    pub(super) world: World,
    pub(super) cookie: String,
    pub(super) token: String,
}

impl Owner {
    pub(super) async fn new() -> Self {
        Self::with(&[], &[]).await
    }

    /// With `more` settings; the databases in `behind` have migrations left to run.
    pub(super) async fn with(more: &[(&str, &str)], behind: &[&str]) -> Self {
        let scratch = Scratch::new();
        let world = World::new(&scratch.0, behind).without_admin();
        let site = Site::build_with(scratch, Some(&world), more).await;
        let cookie = site.sign_in().await;
        let token = site.token(&cookie).await;
        Self {
            site,
            world,
            cookie,
            token,
        }
    }

    /// Posts to a path below the prefix with the CSRF token.
    pub(super) async fn post(&self, path: &str, fields: &[(&str, &str)]) -> TestResponse {
        let mut form = vec![("csrf", self.token.as_str())];
        form.extend_from_slice(fields);
        let url = format!("{BASE}{path}");
        self.site.post(&url, &form, Some(&self.cookie)).await
    }

    pub(super) async fn get(&self, path: &str) -> TestResponse {
        let url = format!("{BASE}{path}");
        self.site.get(&url, Some(&self.cookie)).await
    }

    pub(super) async fn page(&self, path: &str) -> String {
        let response = self.get(path).await;
        assert_eq!(response.status().as_u16(), 200, "{}", response.text());
        response.text()
    }

    /// The hidden key of a newly shown form.
    pub(super) async fn key(&self) -> String {
        key_in(&self.page("/tenants/new").await)
    }

    /// Sends the form with a new key.
    pub(super) async fn create(&self, fields: &[(&str, &str)]) -> TestResponse {
        let key = self.key().await;
        let mut form = vec![("request", key.as_str())];
        form.extend_from_slice(fields);
        self.post("/tenants/new", &form).await
    }

    /// Follows a started create to its end: the status and the page or `Location`.
    pub(super) async fn ended(&self, started: &TestResponse) -> (u16, String) {
        assert_eq!(started.status().as_u16(), 303, "{}", started.text());
        let to = started.header("location").expect("an address");
        let (_, job) = to.split_once("/tenants/new/").expect("the run's page");
        let path = format!("/tenants/new/{job}?poll=1");
        for _ in 0..400 {
            let response = self.get(&path).await;
            let text = response.text();
            if !text.contains("data-job-state") {
                let to = response.header("location").map(str::to_owned);
                return (response.status().as_u16(), to.unwrap_or(text));
            }
            laravel::task::sleep(Duration::from_millis(25)).await;
        }
        panic!("the create did not end");
    }

    pub(super) async fn become_role(&self, role: AdminRole) {
        self.site
            .app
            .scope(async || {
                let seal = seal(&Secret::new(TOKEN), "alice", role, None);
                let values = Values::new()
                    .set("role", role.as_str())
                    .set("seal", seal.expose());
                central()
                    .table("tenancy_admin_operators")
                    .filter(col("name").eq("alice"))
                    .update(values)
                    .await
                    .expect("updates");
            })
            .await;
    }

    /// The stored name, status and whether the create is unfinished.
    pub(super) async fn stored(&self, id: &str) -> Option<(Option<String>, String, bool)> {
        self.site
            .app
            .scope(async || {
                central()
                    .table("tenants")
                    .select(["name", "status", "provisioning"])
                    .filter(col("id").eq(id))
                    .first::<(Option<String>, String, bool)>()
                    .await
                    .expect("reads")
            })
            .await
    }

    /// The code was entered ten minutes ago. The CSRF token depends on that time.
    pub(super) async fn age_the_code(&mut self) {
        let (key, id) = (Secret::new(TOKEN), self.cookie.as_str());
        self.site
            .app
            .scope(async || {
                let found = sessions::find(&central(), &key, id, now(), 900).await;
                let session = found.expect("reads").expect("the session");
                sessions::set_code_at(&central(), &key, id, &session, now() - 600)
                    .await
                    .expect("updates");
            })
            .await;
        self.token = self.site.token(&self.cookie).await;
    }
}

pub(super) fn key_in(page: &str) -> String {
    let (_, rest) = page
        .split_once("name=\"request\" value=\"")
        .expect("a request key");
    rest.split('"').next().expect("its value").to_owned()
}
