//! `tenant:sync`, the queued job and the registration checks.

use laravel::testing::MakesConsoleRequests;

use super::super::*;
use super::{COPY, application, execute_sql, id, in_tenant, plans, tables};
use crate::run_each::fixtures::Fixture;

#[laravel::test]
async fn the_command_and_the_job_sync_and_refuse_an_unconfirmed_delete() {
    let fixture = Fixture::new(&["a", "b"], 4);
    let app = application(&fixture, plans());
    app.scope(async || tables(&fixture, &["a", "b"]).await)
        .await;
    app.command("tenant:sync plans --tenant=a")
        .await
        .assert_successful()
        .assert_output_contains("a: ok");
    // No APP_ENV is set, which means production.
    for refused in [
        "tenant:sync plans --delete --force",
        "tenant:sync plans --delete --confirm=other --force",
        "tenant:sync plans --delete --confirm=plans",
        "tenant:sync plans --dry-run --queue",
        "tenant:sync other",
    ] {
        app.command(refused).await.assert_failed();
    }
    app.command("tenant:sync plans --delete --confirm=plans --force")
        .await
        .assert_successful();
    app.scope(async || {
        execute_sql("UPDATE plans SET name = 'New' WHERE code = 'pro'").await;
        laravel::queue::dispatch_sync(SyncJob::all("plans").only([id("b")]))
            .await
            .unwrap();
        assert_eq!(
            in_tenant(&fixture, "b", COPY).await,
            "basic:Basic:-;pro:New:-"
        );
        assert_eq!(
            in_tenant(&fixture, "a", COPY).await,
            "basic:Basic:-;pro:Pro:-"
        );
    })
    .await;
}

#[test]
fn unusable_registrations_are_refused() {
    let text = ColumnType::Text;
    let good = || SyncResource::new("r", "t", "k", text);
    let mut resources = SyncResources::new();
    resources.register(good()).unwrap();
    for (bad, error) in [
        (good(), SyncError::DuplicateResource("r".into())),
        (
            SyncResource::new("x", "tenancy_sync_rows", "k", text),
            SyncError::InvalidName("tenancy_sync_rows".into()),
        ),
        (
            SyncResource::new("x", "t; DROP", "k", text),
            SyncError::InvalidName("t; DROP".into()),
        ),
        (
            SyncResource::new("x", "t", "k", ColumnType::Float),
            SyncError::KeyType,
        ),
        (
            SyncResource::new("x", "t", "k", text).column("k", text),
            SyncError::DuplicateColumn("k".into()),
        ),
        (
            SyncResource::new("x", "t", "k", text).per_tenant("Team"),
            SyncError::InvalidName("Team".into()),
        ),
    ] {
        assert_eq!(resources.register(bad).unwrap_err(), error);
    }
}
