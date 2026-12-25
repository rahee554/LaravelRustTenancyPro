//! The example of docs/GUIDE.md, "Test your application with throw-away tenants".
//!
//! Run with `cargo test --features testing --test testing_example`.
#![cfg(feature = "testing")]

use laravel::db;
use laravel::testing::MakesHttpRequests;
use laravel_rust_tenancy_pro::testing::TestTenants;

/// A tenant page of the application under test.
async fn notes() -> laravel::Result<String> {
    let connection = db::default_connection()?;
    let rows = connection.query("SELECT body FROM notes").select().await?;
    let bodies: Vec<String> = rows
        .iter()
        .map(|row| row.try_get::<String>("body").unwrap_or_default())
        .collect();
    Ok(bodies.join(","))
}

#[laravel::test]
async fn a_tenant_sees_its_own_notes() {
    let tenants = TestTenants::new(&["acme"]);
    tenants.sql(
        "acme",
        "CREATE TABLE notes (body TEXT); INSERT INTO notes VALUES ('hello')",
    );
    let app = tenants.app(|app| {
        app.with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/notes", notes);
            });
        })
    });
    app.get(tenants.url("acme", "/notes"))
        .await
        .assert_ok()
        .assert_see("hello");
}
