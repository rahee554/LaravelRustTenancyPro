//! Offline sync tests on SQLite: one central file and one file per tenant.

use laravel::Application;
use laravel::db;

use super::*;
use crate::run_each::fixtures::Fixture;
use crate::run_each::{RunEach, RunReport, SqlTenantSource, TaskFailure, TenantResult};
use crate::tenant::{TenantId, TenantStatus};

mod command;
mod keys;
mod types;

const ADD: SyncOptions = SyncOptions {
    delete: false,
    dry_run: false,
};
const DELETE: SyncOptions = SyncOptions {
    delete: true,
    dry_run: false,
};
const DRY: SyncOptions = SyncOptions {
    delete: false,
    dry_run: true,
};

fn id(text: &str) -> TenantId {
    TenantId::new(text).expect("valid id")
}

fn plans() -> SyncResource {
    SyncResource::new("plans", "plans", "code", ColumnType::Text)
        .column("name", ColumnType::Text)
        .only_where("published", true)
}

fn application(fixture: &Fixture, resource: SyncResource) -> Application {
    let runtime = fixture.runtime.clone();
    let mut resources = SyncResources::new();
    resources.register(resource).expect("valid resource");
    fixture.application(move |app| {
        app.instance(runtime);
        app.instance(resources);
        crate::commands::tenant_sync::register(app);
    })
}

async fn execute_sql(sql: &'static str) {
    let conn = db::connection("central").unwrap();
    conn.query(sql).statement().await.unwrap();
}

/// Runs `sql` in the tenant's database and returns the `v` column of the rows, joined.
async fn in_tenant(fixture: &Fixture, tenant: &str, sql: &'static str) -> String {
    let run = RunEach::new(
        fixture.runtime.clone(),
        std::sync::Arc::new(SqlTenantSource::new("central")),
    )
    .only([id(tenant)]);
    let report = run
        .run(move |run| async move {
            let conn = db::default_connection()?;
            if !sql.starts_with("SELECT") {
                conn.query(sql).statement().await?;
                return Ok::<(), TaskFailure>(());
            }
            let rows = conn.query(sql).select().await?;
            let values: Vec<String> = rows
                .iter()
                .map(|row| row.try_get::<String>("v").unwrap_or_default())
                .collect();
            run.line(values.join(";"));
            Ok::<(), TaskFailure>(())
        })
        .await
        .unwrap();
    assert_eq!(report.failed(), 0, "{report:?}");
    report.outcomes[0].output.join("")
}

const COPY: &str = "SELECT code || ':' || COALESCE(name, '-') || ':' || \
                    COALESCE(secret, '-') AS v FROM plans ORDER BY code";

/// The central table and, in each tenant, an empty copy of it.
async fn tables(fixture: &Fixture, tenants: &[&str]) {
    execute_sql(
        "CREATE TABLE plans (code TEXT PRIMARY KEY, name TEXT, secret TEXT, \
         published INTEGER, team TEXT)",
    )
    .await;
    execute_sql(
        "INSERT INTO plans VALUES ('basic', 'Basic', 's1', 1, 'a'), \
         ('draft', 'Draft', 's2', 0, 'a'), ('pro', 'Pro', 's3', 1, 'b')",
    )
    .await;
    for tenant in tenants {
        in_tenant(
            fixture,
            tenant,
            "CREATE TABLE plans (code TEXT PRIMARY KEY, name TEXT, secret TEXT)",
        )
        .await;
    }
}

fn line(report: &RunReport, tenant: &str) -> String {
    let outcome = report
        .outcomes
        .iter()
        .find(|o| o.tenant.as_str() == tenant)
        .expect("an outcome");
    match &outcome.result {
        TenantResult::Ok => outcome.output.join(""),
        other => format!("{other:?}"),
    }
}

fn counts(inserted: u64, updated: u64, unchanged: u64, deleted: u64, stale: u64) -> String {
    SyncCounts {
        inserted,
        updated,
        unchanged,
        deleted,
        stale,
        conflicts: 0,
    }
    .to_string()
}

#[laravel::test]
async fn only_registered_columns_are_copied_and_a_second_run_changes_nothing() {
    let fixture = Fixture::new(&["a", "b"], 4);
    application(&fixture, plans())
        .scope(async || {
            tables(&fixture, &["a", "b"]).await;
            let first = sync("plans", &[], ADD).await.unwrap();
            assert_eq!(line(&first, "a"), counts(2, 0, 0, 0, 0));
            for tenant in ["a", "b"] {
                assert_eq!(
                    in_tenant(&fixture, tenant, COPY).await,
                    "basic:Basic:-;pro:Pro:-"
                );
            }
            let again = sync("plans", &[], ADD).await.unwrap();
            assert_eq!(line(&again, "b"), counts(0, 0, 2, 0, 0));
        })
        .await;
}

#[laravel::test]
async fn a_tenant_edit_is_overwritten_and_never_reaches_the_central_row() {
    let fixture = Fixture::new(&["a"], 4);
    application(&fixture, plans())
        .scope(async || {
            tables(&fixture, &["a"]).await;
            sync("plans", &[], ADD).await.unwrap();
            in_tenant(&fixture, "a", "UPDATE plans SET name = 'mine'").await;
            let report = sync("plans", &[], ADD).await.unwrap();
            assert_eq!(line(&report, "a"), counts(0, 2, 0, 0, 0));
            assert_eq!(
                in_tenant(&fixture, "a", COPY).await,
                "basic:Basic:-;pro:Pro:-"
            );
            let conn = db::connection("central").unwrap();
            let rows = conn
                .query("SELECT name FROM plans WHERE name = 'mine'")
                .select()
                .await
                .unwrap();
            assert!(rows.is_empty());

            let run = RunEach::new(
                fixture.runtime.clone(),
                std::sync::Arc::new(SqlTenantSource::new("central")),
            );
            run.run(|_| async {
                let refused = sync("plans", &[], ADD).await;
                match refused {
                    Err(_) => Ok(()),
                    Ok(_) => Err(TaskFailure::new("a sync started inside a tenant")),
                }
            })
            .await
            .map(|report| assert_eq!(report.failed(), 0, "{report:?}"))
            .unwrap();
        })
        .await;
}

#[laravel::test]
async fn deletes_only_when_asked_and_only_the_rows_the_sync_inserted() {
    let fixture = Fixture::new(&["a"], 4);
    application(&fixture, plans())
        .scope(async || {
            tables(&fixture, &["a"]).await;
            in_tenant(
                &fixture,
                "a",
                "INSERT INTO plans VALUES ('own', 'Own', 'x')",
            )
            .await;
            sync("plans", &[], ADD).await.unwrap();
            execute_sql("DELETE FROM plans WHERE code = 'pro'").await;

            let kept = sync("plans", &[], ADD).await.unwrap();
            assert_eq!(line(&kept, "a"), counts(0, 0, 1, 0, 1));
            let removed = sync("plans", &[], DELETE).await.unwrap();
            assert_eq!(line(&removed, "a"), counts(0, 0, 1, 1, 0));
            assert_eq!(
                in_tenant(&fixture, "a", COPY).await,
                "basic:Basic:-;own:Own:x"
            );
        })
        .await;
}

#[laravel::test]
async fn a_row_the_tenant_made_is_a_conflict_and_is_left_alone() {
    let fixture = Fixture::new(&["a", "b"], 4);
    application(&fixture, plans())
        .scope(async || {
            tables(&fixture, &["a", "b"]).await;
            in_tenant(
                &fixture,
                "a",
                "INSERT INTO plans VALUES ('pro', 'Own', 'x')",
            )
            .await;
            let report = sync("plans", &[], DELETE).await.unwrap();
            assert_eq!(report.failed(), 1);
            assert!(line(&report, "a").contains("in the way"));
            assert_eq!(line(&report, "b"), counts(2, 0, 0, 0, 0));
            // The other row of the conflicting tenant was still copied.
            assert_eq!(
                in_tenant(&fixture, "a", COPY).await,
                "basic:Basic:-;pro:Own:x"
            );
        })
        .await;
}

#[laravel::test]
async fn an_adopted_row_is_updated_but_never_deleted() {
    let fixture = Fixture::new(&["a"], 4);
    application(&fixture, plans().adopt_existing())
        .scope(async || {
            tables(&fixture, &["a"]).await;
            in_tenant(
                &fixture,
                "a",
                "INSERT INTO plans VALUES ('pro', 'Own', 'x')",
            )
            .await;
            let report = sync("plans", &[], ADD).await.unwrap();
            assert_eq!(line(&report, "a"), counts(1, 1, 0, 0, 0));
            execute_sql("DELETE FROM plans").await;
            sync("plans", &[], DELETE).await.unwrap();
            assert_eq!(in_tenant(&fixture, "a", COPY).await, "pro:Pro:x");
        })
        .await;
}

#[laravel::test]
async fn a_dry_run_writes_nothing() {
    let fixture = Fixture::new(&["a"], 4);
    application(&fixture, plans())
        .scope(async || {
            tables(&fixture, &["a"]).await;
            let report = sync("plans", &[], DRY).await.unwrap();
            assert_eq!(
                line(&report, "a"),
                format!("would be: {}", counts(2, 0, 0, 0, 0))
            );
            assert_eq!(in_tenant(&fixture, "a", COPY).await, "");
            let ledger = "SELECT name AS v FROM sqlite_master WHERE name LIKE 'tenancy_sync%'";
            assert_eq!(in_tenant(&fixture, "a", ledger).await, "");
        })
        .await;
}

#[laravel::test]
async fn a_failing_tenant_is_rolled_back_whole_and_does_not_stop_the_rest() {
    let fixture = Fixture::new(&["a", "b"], 4);
    application(&fixture, plans())
        .scope(async || {
            tables(&fixture, &["b"]).await;
            // The second row is refused after the first was written.
            in_tenant(
                &fixture,
                "a",
                "CREATE TABLE plans (code TEXT PRIMARY KEY, name TEXT CHECK (name <> 'Pro'), \
                 secret TEXT)",
            )
            .await;
            let report = sync("plans", &[], ADD).await.unwrap();
            assert_eq!(report.failed(), 1);
            assert_eq!(line(&report, "b"), counts(2, 0, 0, 0, 0));
            assert_eq!(in_tenant(&fixture, "a", COPY).await, "");
            let ledger = "SELECT row_key AS v FROM tenancy_sync_rows";
            assert_eq!(in_tenant(&fixture, "a", ledger).await, "");
        })
        .await;
}

#[laravel::test]
async fn rows_and_tenants_are_chosen_by_the_resource() {
    let fixture = Fixture::with_status(
        &[
            ("a", TenantStatus::Active),
            ("b", TenantStatus::Active),
            ("c", TenantStatus::Active),
            ("d", TenantStatus::Suspended),
        ],
        4,
    );
    let resource = plans()
        .per_tenant("team")
        .only_tenants([id("a"), id("b"), id("d")]);
    application(&fixture, resource)
        .scope(async || {
            tables(&fixture, &["a", "b", "c"]).await;
            let report = sync("plans", &[], ADD).await.unwrap();
            assert_eq!(report.outcomes.len(), 3);
            assert_eq!((report.succeeded(), report.skipped()), (2, 1));
            assert_eq!(in_tenant(&fixture, "a", COPY).await, "basic:Basic:-");
            assert_eq!(in_tenant(&fixture, "b", COPY).await, "pro:Pro:-");
            assert_eq!(in_tenant(&fixture, "c", COPY).await, "");
            assert!(sync("plans", &[id("c")], ADD).await.is_err());
            assert!(sync("other", &[], ADD).await.is_err());
        })
        .await;
}
