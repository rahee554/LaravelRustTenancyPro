//! The example of `docs/MODULES.md`, run with its commands: three types of tenant with different
//! tables and columns. The SQLite test inside the crate (`src/module_file/scenario_tests.rs`) and
//! the live tests (`tests/erp_live.rs`) run this same text; each names the crate `tp`.

mod later;
mod steps;

use std::sync::Arc;

use laravel::Application;
use laravel::db::{self, Connection, Migrations, Values, col};
use laravel::testing::MakesConsoleRequests;

use super::tp::backend::BoxFuture;
use super::tp::seeding::{ModuleSeeders, SeedFuture, SeedTarget};
use super::tp::{AppModules, BackendError};

pub const FILE: &str = include_str!("../fixtures/erp/modules.json");
/// Every tenant database starts with this.
pub const PREFIX: &str = "tp_erp_t_";
/// The tenants, by id. Their databases are `PREFIX` and the id.
pub const TENANTS: [&str; 5] = ["shop1", "pharm1", "work1", "first", "second"];

#[allow(missing_docs)]
mod generated {
    laravel::db::migrations!(pub fn all = "tests/fixtures/erp/migrations");
    laravel::db::migrations!(pub fn later = "tests/fixtures/erp/later");
}

/// Every tenant migration of the example.
pub fn migrations() -> Migrations {
    generated::all()
}

/// One engine: how the application looks on it and how a test opens a tenant's database.
pub trait Stage: Sync {
    /// The application with these modules, on the same databases each time.
    fn app(&self, modules: AppModules) -> Application;

    /// A connection to the tenant's database, for looking at what is there.
    fn tenant<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Connection>;
}

/// Three units, once for each tenant.
fn units(_: SeedTarget) -> SeedFuture {
    Box::pin(async {
        let failed = |_: laravel::Error| BackendError::new("adding the units");
        for name in ["piece", "box", "hour"] {
            let there = db::table("units").filter(col("name").eq(name)).count();
            if there.await.map_err(failed)? == 0 {
                let row = Values::new().set("name", name);
                db::table("units").insert(row).await.map_err(failed)?;
            }
        }
        Ok(())
    })
}

/// The application's modules from `file` and these migrations.
pub fn modules(file: &str, migrations: Migrations) -> AppModules {
    let seeders = ModuleSeeders::new().register("UnitsSeeder", Arc::new(units));
    AppModules::from_json(file, migrations, seeders).unwrap_or_else(|why| panic!("{why}"))
}

/// Runs a command that must succeed: what it printed.
async fn ok(app: &Application, command: &str) -> String {
    let done = app.command(command).await;
    done.assert_successful();
    done.output().to_owned()
}

/// Runs a command that must fail: everything it printed.
async fn fails(app: &Application, command: &str) -> String {
    let done = app.command(command).await;
    done.assert_failed();
    format!("{}{}", done.output(), done.error_output())
}

fn has(text: &str, words: &str) {
    assert!(text.contains(words), "{words:?} is not in:\n{text}");
}

/// What the example can make: tables, and columns as `table.column`.
const THINGS: [&str; 11] = [
    "sessions",
    "customers",
    "activity_log",
    "units",
    "products",
    "invoices",
    "invoice_lines",
    "loyalty_points",
    "repair_jobs",
    "products.expires_on",
    "invoice_lines.batch_no",
];

/// The tenant's real database holds exactly `wanted` of [`THINGS`].
async fn holds(stage: &dyn Stage, app: &Application, id: &str, wanted: &[&str]) {
    let found = app
        .scope(async || {
            let conn = stage.tenant(id).await;
            let mut found = Vec::new();
            for thing in THINGS {
                let (table, column) = thing.split_once('.').unwrap_or((thing, ""));
                let mut there = conn.schema().has_table(table).await.expect("looks");
                if there && !column.is_empty() {
                    there = conn
                        .schema()
                        .has_column(table, column)
                        .await
                        .expect("looks");
                }
                if there {
                    found.push(thing);
                }
            }
            conn.disconnect();
            found
        })
        .await;
    assert_eq!(found, wanted, "the database of {id}");
}

/// The rows of a tenant's table.
async fn count(stage: &dyn Stage, app: &Application, id: &str, table: &'static str) -> i64 {
    app.scope(async || {
        let conn = stage.tenant(id).await;
        let rows = conn.table(table).count().await.expect("counts");
        conn.disconnect();
        i64::try_from(rows).expect("a small number")
    })
    .await
}

fn domain(id: &str) -> String {
    format!("{id}.erp.test")
}

async fn create(app: &Application, id: &str, more: &str) -> String {
    // A live test drops the databases of these only.
    assert!(TENANTS.contains(&id), "{id} is not in the list");
    let domain = domain(id);
    ok(
        app,
        &format!("tenant:create {id} --domain={domain} --database={PREFIX}{id} {more}"),
    )
    .await
}

async fn migrate(app: &Application, id: &str) {
    ok(app, &format!("tenant:migrate --domain={}", domain(id))).await;
}

/// Everything, on empty databases.
pub async fn run(stage: &dyn Stage) {
    let app = stage.app(modules(FILE, migrations()));
    app.boot().await.expect("boots");
    ok(&app, "migrate --database=central").await;
    steps::a_tenant_of_each_type(stage, &app).await;
    steps::default_data_is_added_once(stage, &app).await;
    steps::both_orders_of_a_pair(stage, &app).await;
    steps::another_type_only_adds(stage, &app).await;
    steps::an_exception_stays(stage, &app).await;
    drop(app);
    later::a_changed_file(stage).await;
    later::a_module_is_removed(stage).await;
}
