//! The dangerous actions, on SQLite tenants made by the crate's own `TenantAdmin`: their files are
//! really backed up, replaced and removed.

mod central;
mod cut_off;
mod deletion;
mod gate;
mod purge;
mod restore;
mod root_login;
mod scopes;
mod step_up;

use std::path::PathBuf;
use std::time::Duration;

use laravel::db::{Values, col};
use laravel::testing::TestResponse;

use super::owner::{Owner, key_in};
use crate::admin_console::now;
use crate::admin_console::tests::{central as connection, sqlite_tenants, world_create};
use crate::backend::TenancyBackend as _;
use crate::ops::admin::create_tenant;
use crate::plan::Target;
use crate::secret::Secret;
use crate::tenant::TenantId;

const ON: [(&str, &str); 1] = [("TENANCY_PRO_ADMIN_DANGEROUS", "true")];
const DAY: i64 = 86_400;

/// `alice` with the dangerous actions switched on.
async fn owner() -> Owner {
    Owner::with(&ON, &[]).await
}

/// The value of a hidden field of a page.
fn hidden(page: &str, name: &str) -> String {
    let start = format!("name=\"{name}\" value=\"");
    let (_, rest) = page.split_once(&start).expect("the field");
    rest.split('"').next().expect("its value").to_owned()
}

impl Owner {
    /// A tenant with the shop's tables and three customers, not active.
    async fn add_tenant(&self, id: &str) {
        self.site
            .app
            .scope(async || {
                let new = sqlite_tenants::wanted(id);
                let port = sqlite_tenants::port().await;
                let (domain, name) = (new.domain.as_str(), new.database.as_str());
                create_tenant(port.admin(), id, domain, name, None, None, Secret::new(""))
                    .await
                    .expect("creates");
                let target = Target::Tenant(id.to_owned());
                self.world
                    .apply_migrations(&target, &[])
                    .await
                    .expect("migrates");
            })
            .await;
        assert_eq!(self.customers(id), 3);
    }

    fn file(&self, id: &str) -> PathBuf {
        world_create::file(&self.world.base, &TenantId::new(id).expect("an id"))
    }

    fn customers(&self, id: &str) -> i64 {
        let open = rusqlite::Connection::open(self.file(id)).expect("opens");
        open.query_row("SELECT COUNT(*) FROM customers", [], |row| row.get(0))
            .expect("counts")
    }

    fn empty(&self, id: &str) {
        let open = rusqlite::Connection::open(self.file(id)).expect("opens");
        open.execute_batch("DELETE FROM orders; DELETE FROM customers;")
            .expect("deletes");
    }

    fn folder(&self, id: &str) -> PathBuf {
        self.world.base.join(id).join("backups")
    }

    /// The names of the tenant's backup files.
    fn backups(&self, id: &str) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(self.folder(id)) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .map(|entry| entry.expect("an entry").file_name())
            .map(|name| name.into_string().expect("a name"))
            .filter(|name| name.ends_with(".sqlite"))
            .collect();
        names.sort();
        names
    }

    /// Backs the tenant up through the console: the file's name.
    async fn back_up(&self, id: &str) -> String {
        let key = key_in(&self.page(&format!("/tenants/{id}")).await);
        let path = format!("/tenants/{id}/backup");
        let started = self.post(&path, &[("request", &key)]).await;
        let page = self.finished(&started).await;
        let names = self.backups(id);
        assert_eq!(names.len(), 1, "{page}");
        // The next one, made in the same second, would have the same name.
        laravel::task::sleep(Duration::from_millis(1_100)).await;
        names[0].clone()
    }

    async fn set_status(&self, id: &str, status: &'static str) {
        self.site
            .app
            .scope(async || {
                let changed = connection()
                    .table("tenants")
                    .filter(col("id").eq(id))
                    .update(Values::new().set("status", status))
                    .await
                    .expect("updates");
                assert_eq!(changed, 1);
            })
            .await;
    }

    /// Schedules the deletion of the tenant for `by` seconds from now.
    async fn due_in(&self, id: &str, by: i64) {
        self.site
            .app
            .scope(async || {
                let row = Values::new()
                    .set("tenant_id", id)
                    .set("purge_after", now() + by);
                let table = connection().table("tenant_deletions");
                table.insert(row).await.expect("stores");
            })
            .await;
    }

    async fn exists(&self, id: &str) -> bool {
        self.stored(id).await.is_some()
    }

    /// Follows a started job to its end: its page.
    async fn finished(&self, started: &TestResponse) -> String {
        assert_eq!(started.status().as_u16(), 303, "{}", started.text());
        let to = started.header("location").expect("an address");
        let (_, job) = to.split_once("/jobs/").expect("a job's address");
        assert!(!job.contains("busy"), "{job}");
        for _ in 0..400 {
            let state = self.page(&format!("/jobs/{job}/state")).await;
            if state.contains("\"open\":false") {
                return self.page(&format!("/jobs/{job}")).await;
            }
            laravel::task::sleep(Duration::from_millis(25)).await;
        }
        panic!("the job did not end");
    }

    /// Posts what the page at `page` holds, with `word` typed.
    async fn confirm(&self, page: &str, to: &str, word: &str) -> TestResponse {
        let text = self.page(page).await;
        self.send(&text, to, word).await
    }

    /// Posts the hidden fields of `text`, a page shown earlier.
    async fn send(&self, text: &str, to: &str, word: &str) -> TestResponse {
        let (key, seen) = (key_in(text), hidden(text, "seen"));
        let mut fields = vec![
            ("request", key.as_str()),
            ("seen", seen.as_str()),
            ("confirm", word),
        ];
        let file;
        if text.contains("name=\"file\"") {
            file = hidden(text, "file");
            fields.push(("file", &file));
        }
        if text.contains("name=\"days\"") {
            fields.extend([("days", "30"), ("reason", "The contract ended")]);
        }
        self.post(to, &fields).await
    }

    async fn nothing_started(&self, kind: &str) {
        let jobs = self
            .site
            .app
            .scope(async || {
                let jobs = connection().table("tenancy_admin_jobs");
                let of_kind = jobs.filter(col("kind").eq(kind));
                of_kind.count().await.expect("counts")
            })
            .await;
        assert_eq!(jobs, 0, "{kind}");
    }
}

/// The answer to a POST for a state that is no longer there, and the page it leads to.
async fn assert_changed(owner: &Owner, response: &TestResponse) -> String {
    assert_eq!(response.status().as_u16(), 303, "{}", response.text());
    let to = response.header("location").expect("an address");
    assert!(to.ends_with("changed=1"), "{to}");
    let (_, path) = to
        .split_once(crate::admin_console::routes::PREFIX)
        .expect("below the prefix");
    let page = owner.page(path).await;
    assert!(page.contains("Nothing was done"), "{page}");
    page
}
