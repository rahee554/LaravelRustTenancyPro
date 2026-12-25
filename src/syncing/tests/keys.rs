//! A key the tenant table compares without case, and a unique value that moves between rows.

use super::super::*;
use super::{ADD, COPY, DELETE, application, counts, execute_sql, in_tenant, line, plans, tables};
use crate::run_each::fixtures::Fixture;

/// The central table as [`tables`] makes it, and the tenant's copy made by `create`.
async fn copy_of(fixture: &Fixture, create: &'static str) {
    tables(fixture, &[]).await;
    in_tenant(fixture, "a", create).await;
}

#[laravel::test]
async fn a_key_that_changes_only_in_case_keeps_its_row() {
    let fixture = Fixture::new(&["a"], 4);
    application(&fixture, plans())
        .scope(async || {
            copy_of(
                &fixture,
                "CREATE TABLE plans (code TEXT COLLATE NOCASE PRIMARY KEY, name TEXT, secret TEXT)",
            )
            .await;
            sync("plans", &[], ADD).await.unwrap();
            execute_sql("UPDATE plans SET code = 'PRO' WHERE code = 'pro'").await;

            let report = sync("plans", &[], DELETE).await.unwrap();
            assert_eq!(line(&report, "a"), counts(0, 0, 2, 0, 0));
            assert_eq!(
                in_tenant(&fixture, "a", COPY).await,
                "basic:Basic:-;pro:Pro:-"
            );
            let ledger = "SELECT row_key AS v FROM tenancy_sync_rows ORDER BY row_key";
            assert_eq!(in_tenant(&fixture, "a", ledger).await, "PRO;basic");
            // The row is still the sync's: a later change reaches it.
            execute_sql("UPDATE plans SET name = 'Plus' WHERE code = 'PRO'").await;
            let report = sync("plans", &[], DELETE).await.unwrap();
            assert_eq!(line(&report, "a"), counts(0, 1, 1, 0, 0));
        })
        .await;
}

#[laravel::test]
async fn a_replaced_row_frees_its_unique_value_before_the_new_one_is_inserted() {
    let fixture = Fixture::new(&["a"], 4);
    application(&fixture, plans())
        .scope(async || {
            copy_of(
                &fixture,
                "CREATE TABLE plans (code TEXT PRIMARY KEY, name TEXT UNIQUE, secret TEXT)",
            )
            .await;
            sync("plans", &[], ADD).await.unwrap();
            execute_sql("UPDATE plans SET code = 'new' WHERE code = 'pro'").await;

            let report = sync("plans", &[], DELETE).await.unwrap();
            assert_eq!(line(&report, "a"), counts(1, 0, 1, 1, 0));
            assert_eq!(
                in_tenant(&fixture, "a", COPY).await,
                "basic:Basic:-;new:Pro:-"
            );
        })
        .await;
}
