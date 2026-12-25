//! Tests for the tenant status change: parsing, event choice and every refusal.

use super::super::status_name;
use super::*;

const CENTRAL: &str = "central_db";

fn id() -> TenantId {
    TenantId::new("acme").unwrap()
}

fn row(status: TenantStatus, database: Option<&str>, provisioning: bool) -> StoredStatus {
    StoredStatus {
        status,
        database: database.map(str::to_owned),
        provisioning,
    }
}

#[test]
fn parse_accepts_exactly_the_column_spellings() {
    for status in [
        TenantStatus::Active,
        TenantStatus::Inactive,
        TenantStatus::Suspended,
        TenantStatus::Blocked,
    ] {
        assert_eq!(parse_status(status_name(status)).unwrap(), status);
    }
    for bad in ["", "Active", " active", "active ", "enabled", "suspend"] {
        assert!(
            matches!(parse_status(bad), Err(AdminError::Tenant(_))),
            "{bad:?}"
        );
    }
}

#[test]
fn active_activates_and_suspended_or_blocked_suspend() {
    assert_eq!(
        transition_for(TenantStatus::Active),
        Some(Transition::Activated)
    );
    assert_eq!(
        transition_for(TenantStatus::Suspended),
        Some(Transition::Suspended)
    );
    assert_eq!(
        transition_for(TenantStatus::Blocked),
        Some(Transition::Suspended)
    );
    assert_eq!(transition_for(TenantStatus::Inactive), None);
}

#[test]
fn an_unknown_tenant_is_refused() {
    let err = plan_status_change(&id(), None, CENTRAL, TenantStatus::Active).unwrap_err();
    assert!(
        matches!(err, AdminError::Unknown(ref t) if t == "acme"),
        "{err}"
    );
}

#[test]
fn the_central_database_row_is_refused_even_when_unchanged() {
    for name in [CENTRAL, "CENTRAL_DB"] {
        for new in [TenantStatus::Active, TenantStatus::Suspended] {
            let stored = row(TenantStatus::Suspended, Some(name), false);
            let err = plan_status_change(&id(), Some(&stored), CENTRAL, new).unwrap_err();
            assert!(matches!(err, AdminError::DatabaseInUse(_)), "{err}");
        }
    }
}

#[test]
fn the_same_status_is_a_no_op() {
    let stored = row(TenantStatus::Active, Some("tenant_acme"), false);
    let plan = plan_status_change(&id(), Some(&stored), CENTRAL, TenantStatus::Active);
    assert_eq!(plan.unwrap(), StatusPlan::Unchanged);
}

#[test]
fn activating_an_unfinished_create_is_refused_but_suspending_it_is_not() {
    let stored = row(TenantStatus::Inactive, Some("tenant_acme"), true);
    let err = plan_status_change(&id(), Some(&stored), CENTRAL, TenantStatus::Active)
        .unwrap_err()
        .to_string();
    assert!(err.contains("still being provisioned"), "{err}");
    let plan = plan_status_change(&id(), Some(&stored), CENTRAL, TenantStatus::Suspended);
    assert_eq!(
        plan.unwrap(),
        StatusPlan::Change {
            from: TenantStatus::Inactive
        }
    );
}

#[test]
fn a_change_reports_the_previous_status_for_default_and_dedicated_rows() {
    for database in [None, Some("tenant_acme")] {
        let stored = row(TenantStatus::Suspended, database, false);
        let plan = plan_status_change(&id(), Some(&stored), CENTRAL, TenantStatus::Active);
        assert_eq!(
            plan.unwrap(),
            StatusPlan::Change {
                from: TenantStatus::Suspended
            }
        );
    }
}

#[cfg(feature = "laravel")]
#[test]
fn an_invalid_id_is_refused_before_any_connection_is_used() {
    let central = CentralTenants {
        connection: "unregistered",
        database: CENTRAL,
    };
    let err = crate::fake_backend::block_on(set_status(central, "Not Valid", TenantStatus::Active))
        .unwrap_err();
    assert!(matches!(err, AdminError::Tenant(_)), "{err}");
}

/// The statements themselves, against a real table.
#[cfg(all(feature = "laravel", feature = "sqlite"))]
mod stored {
    use laravel::config::database::{ConnectionConfig, SqliteOptions};
    use laravel::db::{AssertSqlSafe, Connection};

    use super::*;

    fn app() -> laravel::Application {
        let path = std::env::temp_dir().join(format!("tp_status_{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&path);
        laravel::Application::configure()
            .replace_env(laravel::config::Env::default())
            .with_config(move |config, _| {
                let options = SqliteOptions::new().filename(&path).create_if_missing(true);
                let central = ConnectionConfig::sqlite(options);
                config
                    .database
                    .connections
                    .insert("central".into(), central);
                config.database.default = "central".into();
            })
            .create()
    }

    async fn run(conn: &Connection, sql: &str) {
        let query = conn.query(AssertSqlSafe(sql.to_owned()));
        query.statement().await.unwrap();
    }

    async fn count(conn: &Connection, sql: &str) -> i64 {
        let query = conn.query(AssertSqlSafe(sql.to_owned()));
        query.scalar::<i64>().await.unwrap().unwrap()
    }

    #[laravel::test]
    async fn a_status_is_stored_and_refusals_write_nothing() {
        app()
            .scope(async || {
                let conn = laravel::db::connection("central").unwrap();
                run(
                    &conn,
                    "CREATE TABLE tenants (id VARCHAR(255) PRIMARY KEY, status VARCHAR(16) NOT \
                     NULL, \"database\" VARCHAR(255), provisioning BOOLEAN NOT NULL, updated_at \
                     TIMESTAMP)",
                )
                .await;
                run(
                    &conn,
                    "CREATE TABLE tenant_deletions (tenant_id VARCHAR(255) PRIMARY KEY, \
                     purge_after BIGINT NOT NULL)",
                )
                .await;
                run(
                    &conn,
                    "INSERT INTO tenants (id, status, \"database\", provisioning) VALUES \
                     ('acme', 'suspended', NULL, FALSE), ('other', 'suspended', 't_other', FALSE), \
                     ('half', 'inactive', 't_half', TRUE), \
                     ('central', 'inactive', 'central_db', FALSE)",
                )
                .await;
                run(
                    &conn,
                    "INSERT INTO tenant_deletions VALUES ('acme', 5), ('other', 5)",
                )
                .await;
                let central = CentralTenants {
                    connection: "central",
                    database: CENTRAL,
                };
                let set = |id: &'static str, status| set_status(central, id, status);

                // The other tenant keeps its status and its scheduled deletion.
                let before = set("acme", TenantStatus::Active).await.unwrap();
                assert_eq!(before, TenantStatus::Suspended);
                let active = "SELECT COUNT(*) FROM tenants WHERE status = 'active' AND updated_at \
                              IS NOT NULL";
                assert_eq!(count(&conn, active).await, 1);
                let left = "SELECT COUNT(*) FROM tenant_deletions WHERE tenant_id = 'other'";
                assert_eq!(count(&conn, left).await, 1);
                let all = "SELECT COUNT(*) FROM tenant_deletions";
                assert_eq!(count(&conn, all).await, 1);

                let again = set("acme", TenantStatus::Active).await.unwrap();
                assert_eq!(again, TenantStatus::Active);
                let before = set("other", TenantStatus::Blocked).await.unwrap();
                assert_eq!(before, TenantStatus::Suspended);
                assert_eq!(count(&conn, left).await, 1, "blocking keeps the schedule");

                assert!(set("half", TenantStatus::Active).await.is_err());
                assert!(set("central", TenantStatus::Active).await.is_err());
                assert!(matches!(
                    set("ghost", TenantStatus::Active).await,
                    Err(AdminError::Unknown(_))
                ));
                assert_eq!(count(&conn, active).await, 1);

                // The write repeats the checks: a row that changed after the read is left alone.
                for (id, from) in [
                    ("other", TenantStatus::Suspended),
                    ("half", TenantStatus::Inactive),
                    ("central", TenantStatus::Inactive),
                ] {
                    let id = TenantId::new(id).unwrap();
                    let changed = sql::change(&conn, &id, from, CENTRAL, TenantStatus::Active);
                    assert_eq!(changed.await.unwrap(), 0, "{id}");
                }
            })
            .await;
    }
}
