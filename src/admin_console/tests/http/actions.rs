//! The actions of a tenant's page, against the made-up SQLite tenants.

use std::time::Duration;

use laravel::db::{Values, col};

use super::{BASE, Scratch, Site, World};
use crate::admin_console::notices::ConsoleNotices;
use crate::admin_console::tests::central;
use crate::admin_console::tests::world::SHOP;
use crate::middleware::SuspensionNotice as _;

const ID: &str = "acme";

/// A signed-in owner and one active tenant with a database.
pub(super) struct Ready {
    pub(super) site: Site,
    cookie: String,
    token: String,
}

pub(super) async fn ready(behind: &[&str]) -> Ready {
    let (site, world) = Site::with_world(behind).await;
    signed_in(site, &world).await
}

async fn signed_in(site: Site, world: &World) -> Ready {
    seed(&site, world).await;
    let cookie = site.sign_in().await;
    let token = site.token(&cookie).await;
    Ready {
        site,
        cookie,
        token,
    }
}

async fn seed(site: &Site, world: &World) {
    site.app
        .scope(async || {
            let domains = ["acme.test"];
            world
                .tenant(ID, "Acme", "active", &domains, Some(&SHOP))
                .await;
        })
        .await;
}

impl Ready {
    /// Posts to a path below the prefix with the CSRF token: the status and `Location`.
    pub(super) async fn act(&self, path: &str, fields: &[(&str, &str)]) -> (u16, String) {
        let mut form = vec![("csrf", self.token.as_str())];
        form.extend_from_slice(fields);
        let url = format!("{BASE}{path}");
        let response = self.site.post(&url, &form, Some(&self.cookie)).await;
        let location = response.header("location").unwrap_or_default().to_owned();
        (response.status().as_u16(), location)
    }

    pub(super) async fn page(&self, path: &str) -> String {
        let url = format!("{BASE}{path}");
        let response = self.site.get(&url, Some(&self.cookie)).await;
        assert_eq!(response.status().as_u16(), 200, "{}", response.text());
        response.text()
    }

    /// The hidden key of a new rendering of the tenant's page.
    pub(super) async fn key(&self) -> String {
        let text = self.page("/tenants/acme").await;
        let (_, rest) = text
            .split_once("name=\"request\" value=\"")
            .expect("a request key");
        rest.split('"').next().expect("its value").to_owned()
    }

    pub(super) async fn status(&self) -> String {
        self.site
            .app
            .scope(async || {
                let row = central()
                    .table("tenants")
                    .select(["status"])
                    .filter(col("id").eq(ID))
                    .first::<(String,)>()
                    .await
                    .expect("reads");
                row.expect("the tenant").0
            })
            .await
    }

    /// Waits for the job at `location` to end: its page.
    pub(super) async fn finished(&self, location: &str) -> String {
        let (_, path) = location.split_once("/jobs/").expect("a job's address");
        let path = format!("/jobs/{}", path.split('?').next().unwrap_or(path));
        for _ in 0..200 {
            let state = self.page(&format!("{path}/state")).await;
            if state.contains("\"open\":false") {
                return self.page(&path).await;
            }
            laravel::task::sleep(Duration::from_millis(50)).await;
        }
        panic!("the job did not end");
    }

    pub(super) async fn notice(&self) -> Option<String> {
        self.site
            .app
            .scope(async || ConsoleNotices::default().message("acme.test").await)
            .await
    }
}

/// The entry is saved for the commands that skip such a tenant, but the page may not say that
/// visitors are stopped.
#[laravel::test]
async fn the_maintenance_button_names_the_line_an_application_lacks() {
    let scratch = Scratch::new();
    let world = World::new(&scratch.0, &[]).without_http();
    let ready = signed_in(Site::build(scratch, Some(&world)).await, &world).await;
    let form = [("csrf", ready.token.as_str()), ("state", "on")];
    let url = format!("{BASE}/tenants/acme/maintenance");
    let response = ready.site.post(&url, &form, Some(&ready.cookie)).await;
    assert_eq!(response.status().as_u16(), 409);
    let page = response.text();
    assert!(page.contains("visitors do not see it"), "{page}");
    assert!(page.contains("with_http(resolver, tenancy)"), "{page}");
    assert_eq!(ready.site.count("tenancy_maintenance").await, 1);

    // Nothing is left that visitors could see.
    let off = [("state", "off")];
    assert_eq!(ready.act("/tenants/acme/maintenance", &off).await.0, 303);
}

#[laravel::test]
async fn maintenance_goes_on_and_off_in_one_click() {
    let ready = ready(&[]).await;
    let fields = [("state", "on"), ("message", "<b>Back at noon</b>")];
    let (status, to) = ready.act("/tenants/acme/maintenance", &fields).await;
    assert_eq!(status, 303);
    assert!(to.ends_with("/tenants/acme"), "{to}");
    assert_eq!(ready.site.count("tenancy_maintenance").await, 1);
    let page = ready.page("/tenants/acme").await;
    assert!(page.contains("End maintenance") && !page.contains("Start maintenance"));
    assert!(!page.contains("<b>Back"), "{page}");

    let off = [("state", "off")];
    assert_eq!(ready.act("/tenants/acme/maintenance", &off).await.0, 303);
    assert_eq!(ready.site.count("tenancy_maintenance").await, 0);
    for action in ["tenant.maintenance_on", "tenant.maintenance_off"] {
        assert_eq!(ready.site.audited(action, "started").await, 1);
        assert_eq!(ready.site.audited(action, "done").await, 1);
    }
}

#[laravel::test]
async fn suspending_needs_a_reason_and_visitors_see_it_only_when_ticked() {
    let ready = ready(&[]).await;
    let long = "a".repeat(501);
    for reason in ["", "   ", long.as_str(), "two\nlines"] {
        let fields = [("to", "suspended"), ("reason", reason)];
        assert_eq!(ready.act("/tenants/acme/status", &fields).await.0, 422);
    }
    assert_eq!(ready.status().await, "active");

    let hostile = "<script>alert(1)</script>";
    let fields = [("to", "suspended"), ("reason", hostile)];
    assert_eq!(ready.act("/tenants/acme/status", &fields).await.0, 303);
    assert_eq!(ready.status().await, "suspended");
    let page = ready.page("/tenants/acme").await;
    assert!(!page.contains(hostile) && page.contains("&lt;script&gt;"));
    assert!(page.contains(">Activate<") && !page.contains(">Suspend<"));
    assert_eq!(ready.notice().await, None);

    let active = [("to", "active")];
    assert_eq!(ready.act("/tenants/acme/status", &active).await.0, 303);
    assert_eq!(ready.site.count("tenancy_admin_suspensions").await, 0);

    let shown = [("to", "suspended"), ("reason", "Unpaid"), ("visible", "1")];
    assert_eq!(ready.act("/tenants/acme/status", &shown).await.0, 303);
    assert_eq!(ready.notice().await.as_deref(), Some("Unpaid"));
    assert_eq!(ready.site.audited("tenant.suspend", "done").await, 2);
    assert_eq!(ready.site.audited("tenant.activate", "done").await, 1);
}

#[laravel::test]
async fn a_double_submit_is_one_job() {
    let ready = ready(&[]).await;
    let key = ready.key().await;
    let fields = [("request", key.as_str())];
    let first = ready.act("/tenants/acme/backup", &fields).await;
    let second = ready.act("/tenants/acme/backup", &fields).await;
    assert_eq!((first.0, second.0), (303, 303));
    assert_eq!(first.1, second.1);
    assert_eq!(ready.site.count("tenancy_admin_jobs").await, 1);
    let page = ready.finished(&first.1).await;
    assert!(page.contains("Finished 1 of 1"), "{page}");
    assert!(
        !page.contains("status bad") && !page.contains(">failed<"),
        "{page}"
    );
}

#[laravel::test]
async fn migrate_runs_after_a_backup_and_check_all_stores_facts() {
    let ready = ready(&[ID]).await;
    let key = ready.key().await;
    let fields = [("request", key.as_str()), ("backup", "1")];
    let (status, to) = ready.act("/tenants/acme/migrate", &fields).await;
    assert_eq!(status, 303);
    let page = ready.finished(&to).await;
    assert!(page.contains("Migrations run: 2."), "{page}");
    assert_eq!(ready.site.audited("tenant.migrate", "done").await, 1);

    let key = ready.key().await;
    let (status, to) = ready.act("/inspect", &[("request", key.as_str())]).await;
    assert_eq!(status, 303);
    let page = ready.finished(&to).await;
    assert!(page.contains("no pending migrations"), "{page}");
    assert_eq!(ready.site.count("tenancy_admin_facts").await, 1);
}

#[laravel::test]
async fn a_viewer_and_a_missing_or_made_up_key_change_nothing() {
    let ready = ready(&[]).await;
    for path in ["/tenants/acme/backup", "/tenants/acme/migrate", "/inspect"] {
        for fields in [&[][..], &[("request", "short")][..]] {
            assert_eq!(ready.act(path, fields).await.0, 422, "{path}");
        }
    }
    assert_eq!(ready.site.count("tenancy_admin_jobs").await, 0);

    // `sign_in_second` signs in a viewer; its cookie is not returned, so the role is changed
    // here instead.
    ready
        .site
        .app
        .scope(async || {
            let key = crate::secret::Secret::new(crate::admin_console::tests::TOKEN);
            let role = crate::admin_console::role::AdminRole::Viewer;
            let seal = crate::admin_console::store::operators::seal(&key, "alice", role, None);
            central()
                .table("tenancy_admin_operators")
                .filter(col("name").eq("alice"))
                .update(
                    Values::new()
                        .set("role", role.as_str())
                        .set("seal", seal.expose()),
                )
                .await
                .expect("updates");
        })
        .await;
    for path in [
        "/tenants/acme/maintenance",
        "/tenants/acme/status",
        "/tenants/acme/backup",
        "/tenants/acme/migrate",
        "/inspect",
    ] {
        let fields = [("state", "on"), ("to", "suspended"), ("reason", "x")];
        assert_eq!(ready.act(path, &fields).await.0, 403, "{path}");
    }
    assert_eq!(ready.status().await, "active");
    let page = ready.page("/tenants/acme").await;
    assert!(!page.contains(">Actions<"), "{page}");
}

#[laravel::test]
async fn without_an_audit_row_nothing_happens() {
    let ready = ready(&[]).await;
    let key = ready.key().await;
    ready
        .site
        .app
        .scope(async || {
            central()
                .query("DROP TABLE tenancy_admin_audit")
                .statement()
                .await
                .expect("drops");
        })
        .await;
    let on = [("state", "on")];
    assert_eq!(ready.act("/tenants/acme/maintenance", &on).await.0, 500);
    let suspend = [("to", "suspended"), ("reason", "x")];
    assert_eq!(ready.act("/tenants/acme/status", &suspend).await.0, 500);
    let backup = [("request", key.as_str())];
    assert_eq!(ready.act("/tenants/acme/backup", &backup).await.0, 500);
    assert_eq!(ready.status().await, "active");
    assert_eq!(ready.site.count("tenancy_maintenance").await, 0);
    assert_eq!(ready.site.count("tenancy_admin_jobs").await, 0);
}
