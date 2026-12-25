//! The public testing helpers (feature `testing`): pages, jobs, commands, row checks and cleanup.
//!
//! Run with `cargo test --features testing --test testing_helpers`.
#![cfg(feature = "testing")]

use std::panic::{AssertUnwindSafe, catch_unwind};

use futures_util::FutureExt;
use laravel::Application;
use laravel::db;
use laravel::queue::{IntoMiddleware, Queueable, job};
use laravel::testing::{MakesConsoleRequests, MakesHttpRequests};
use laravel_rust_tenancy_pro::backend::BoxFuture;
use laravel_rust_tenancy_pro::queue::TenantJob;
use laravel_rust_tenancy_pro::run_each::{TaskFailure, TenantCommand, TenantCommands, TenantRun};
use laravel_rust_tenancy_pro::testing::TestTenants;

async fn read() -> laravel::Result<String> {
    let connection = db::default_connection()?;
    let rows = connection.query("SELECT body FROM notes").select().await?;
    let mut bodies: Vec<String> = rows
        .iter()
        .map(|row| row.try_get::<String>("body").unwrap_or_default())
        .collect();
    bodies.sort();
    Ok(bodies.join(","))
}

#[derive(Queueable)]
struct AddNote {
    body: String,
}

#[job]
impl AddNote {
    fn middleware(&self) -> impl IntoMiddleware {
        TenantJob
    }

    async fn handle(self) -> laravel::Result<()> {
        let connection = db::default_connection()?;
        let body = self.body;
        db::query!(connection, "INSERT INTO notes (body) VALUES ({body})")
            .statement()
            .await?;
        Ok(())
    }
}

struct ShowNotes;

impl TenantCommand for ShowNotes {
    fn handle<'a>(
        &'a self,
        run: TenantRun,
        _args: &'a [String],
    ) -> BoxFuture<'a, Result<(), TaskFailure>> {
        Box::pin(async move {
            run.line(read().await?);
            Ok(())
        })
    }
}

/// Two tenants, each with one note of its own. `a_b` is an id no host name could hold.
fn tenants() -> TestTenants {
    let tenants = TestTenants::new(&["acme", "a_b"]);
    for (id, body) in [("acme", "of-acme"), ("a_b", "of-ab")] {
        tenants.sql(
            id,
            &format!("CREATE TABLE notes (body TEXT); INSERT INTO notes VALUES ('{body}')"),
        );
    }
    tenants
}

fn app(tenants: &TestTenants) -> Application {
    tenants.app(|app| {
        let mut commands = TenantCommands::new();
        commands
            .register("notes:show", ShowNotes)
            .expect("a plain name");
        app.with_services(move |app| {
            app.instance(commands);
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/notes", read);
            });
        })
    })
}

#[laravel::test]
async fn a_request_reads_only_the_tenant_its_host_names() {
    let tenants = tenants();
    let app = app(&tenants);
    for (id, body) in [("acme", "of-acme"), ("a_b", "of-ab"), ("acme", "of-acme")] {
        let response = app.get(tenants.url(id, "/notes")).await;
        response.assert_status(200);
        assert_eq!(response.text(), body);
    }
    app.get("http://nobody.tenants.test/notes")
        .await
        .assert_status(404);
}

#[laravel::test]
async fn a_job_dispatched_as_a_tenant_writes_only_there() {
    let tenants = tenants();
    let app = app(&tenants);
    let seen = tenants
        .as_tenant(&app, "acme", async || -> laravel::Result<String> {
            laravel::queue::dispatch_sync(AddNote {
                body: "from-job".to_owned(),
            })
            .await?;
            read().await
        })
        .await
        .expect("the job ran");
    assert_eq!(seen, "from-job,of-acme");
    tenants.assert_only_rows("acme", "notes", "body", &["of-acme", "from-job"]);
    tenants.assert_only_rows("a_b", "notes", "body", &["of-ab"]);
}

#[laravel::test]
async fn a_command_runs_as_a_tenant_through_tenant_run() {
    let tenants = tenants();
    let app = app(&tenants);
    app.command("tenant:run notes:show --tenant=a_b")
        .await
        .assert_successful()
        .assert_output_contains("of-ab")
        .assert_output_missing("of-acme");
}

#[laravel::test]
async fn a_panic_inside_as_tenant_leaves_the_application_usable() {
    let tenants = tenants();
    let app = app(&tenants);
    let failed =
        AssertUnwindSafe(tenants.as_tenant::<()>(&app, "acme", async || panic!("on purpose")))
            .catch_unwind()
            .await;
    assert!(failed.is_err());
    let seen = tenants.as_tenant(&app, "a_b", read).await;
    assert_eq!(seen.expect("readable"), "of-ab");
}

#[test]
fn the_row_check_fails_on_a_row_that_should_not_be_there() {
    let tenants = tenants();
    tenants.sql("acme", "INSERT INTO notes VALUES ('of-ab')");
    for (column, expected) in [("body", "of-acme"), ("missing", "missing")] {
        let checked = catch_unwind(AssertUnwindSafe(|| {
            tenants.assert_only_rows("acme", "notes", column, &[expected]);
        }));
        assert!(checked.is_err(), "column {column} passed");
    }
}

#[test]
fn the_files_are_removed_after_a_panic() {
    let mut directory = None;
    let failed = catch_unwind(AssertUnwindSafe(|| {
        let tenants = tenants();
        directory = Some(tenants.directory().to_path_buf());
        panic!("on purpose");
    }));
    assert!(failed.is_err());
    assert!(!directory.expect("the tenants were made").exists());
}

#[laravel::test]
#[should_panic(expected = "only with APP_ENV=testing")]
async fn an_application_that_is_not_in_testing_is_refused() {
    tenants().app(|app| app.with_env("APP_ENV", "production"));
}
