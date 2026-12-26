//! `TENANCY_PRO_DATABASE_IDENTITY` for requests, jobs and `tenant:run`, on real SQLite files.
//!
//! Run with `cargo test --features testing --test database_identity`.
#![cfg(feature = "testing")]

use std::sync::{Arc, Mutex};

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
    let row = connection
        .query("SELECT body FROM notes")
        .select_one()
        .await?;
    row.map_or(Ok(String::new()), |row| row.try_get("body"))
}

#[derive(Queueable)]
struct AddNote;

#[job]
impl AddNote {
    fn middleware(&self) -> impl IntoMiddleware {
        TenantJob
    }

    async fn handle(self) -> laravel::Result<()> {
        db::default_connection()?
            .query("INSERT INTO notes (body) VALUES ('from-job')")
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

async fn dispatch() -> laravel::Result<&'static str> {
    laravel::queue::dispatch_sync(AddNote).await?;
    Ok("done")
}

/// Every statement sent on a tenant's connection.
type Sent = Arc<Mutex<Vec<String>>>;

async fn app(tenants: &TestTenants, switch: Option<&'static str>) -> (Application, Sent) {
    let sent = Sent::default();
    let listener = sent.clone();
    let app = tenants.app(move |app| {
        let app = match switch {
            Some(value) => app.with_env("TENANCY_PRO_DATABASE_IDENTITY", value),
            None => app,
        };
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
                route.get("/dispatch", dispatch);
            });
        })
    });
    app.scope(async move || {
        db::listen(move |query| {
            if query.connection.starts_with("tenant:") {
                listener.lock().unwrap().push(query.sql.to_string());
            }
        });
    })
    .await;
    (app, sent)
}

fn tenants() -> TestTenants {
    let tenants = TestTenants::new(&["acme", "beta"]);
    for id in ["acme", "beta"] {
        let sql = format!("CREATE TABLE notes (body TEXT); INSERT INTO notes VALUES ('of-{id}')");
        tenants.sql(id, &sql);
    }
    tenants
}

const FOREIGN: &str = "UPDATE tenancy_identity SET tenant_id = 'beta'";
const NONE: &str = "DROP TABLE tenancy_identity";

fn about_the_mark(sent: &Sent) -> usize {
    let sent = sent.lock().unwrap();
    sent.iter()
        .filter(|sql| sql.contains("tenancy_identity"))
        .count()
}

/// The question is asked once for the pool, first, however many requests use it.
#[laravel::test]
async fn one_question_for_a_pool_and_before_everything_else() {
    let tenants = tenants();
    let (app, sent) = app(&tenants, Some("true")).await;
    for _ in 0..5 {
        let response = app.get(tenants.url("acme", "/notes")).await;
        response.assert_status(200);
        assert_eq!(response.text(), "of-acme");
    }
    assert_eq!(about_the_mark(&sent), 1);
    let first = sent.lock().unwrap().first().cloned();
    assert!(first.is_some_and(|sql| sql.contains("tenancy_identity")));
}

#[laravel::test]
async fn a_foreign_or_missing_mark_refuses_requests_jobs_and_commands() {
    for damage in [FOREIGN, NONE] {
        let tenants = tenants();
        tenants.sql("acme", damage);
        let (app, sent) = app(&tenants, Some("true")).await;
        for path in ["/notes", "/dispatch"] {
            let response = app.get(tenants.url("acme", path)).await;
            response.assert_status(500);
            let text = response.text();
            assert!(
                !text.contains("of-beta")
                    && !text.contains("tenant_beta")
                    && !text.contains("of-acme"),
                "{text}"
            );
        }
        app.command("tenant:run notes:show --tenant=acme")
            .await
            .assert_failed()
            .assert_output_missing("of-acme");
        let only_asked = sent
            .lock()
            .unwrap()
            .iter()
            .all(|sql| sql.contains("tenancy_identity"));
        assert!(only_asked, "a query of the application ran");
        tenants.assert_only_rows("acme", "notes", "body", &["of-acme"]);
        // The other tenant is served.
        app.get(tenants.url("beta", "/dispatch"))
            .await
            .assert_status(200);
        // Correcting the database is enough; the refused pool is asked again.
        let repair = if damage == NONE {
            "CREATE TABLE tenancy_identity (id BIGINT PRIMARY KEY, tenant_id VARCHAR(64));
             INSERT INTO tenancy_identity VALUES (1, 'acme')"
        } else {
            "UPDATE tenancy_identity SET tenant_id = 'acme'"
        };
        tenants.sql("acme", repair);
        app.get(tenants.url("acme", "/notes"))
            .await
            .assert_status(200);
    }
}

#[laravel::test]
async fn nothing_is_asked_while_the_setting_is_off() {
    for switch in [None, Some("false")] {
        let tenants = tenants();
        tenants.sql("acme", NONE);
        let (app, sent) = app(&tenants, switch).await;
        app.get(tenants.url("acme", "/notes"))
            .await
            .assert_status(200);
        assert_eq!(about_the_mark(&sent), 0);
    }
}
