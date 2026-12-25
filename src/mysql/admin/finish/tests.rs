//! `finish_create` when its `UPDATE` reports an error or fits no row. SQLite stands in for the
//! central server. Without the column `updated_at` the `UPDATE` always fails, and the stored flag
//! says whether an earlier attempt had already applied it. Without the flag nothing says so.

use laravel::Application;
use laravel::config::database::{ConnectionConfig, SqliteOptions};

use super::*;
use crate::mysql::settings::test_settings;

const COLUMNS: &str = "id TEXT PRIMARY KEY, `database` TEXT, status TEXT, database_mode TEXT, \
    db_host TEXT, db_port INTEGER, db_username TEXT, db_password TEXT, db_user_host TEXT, \
    db_engine TEXT";

/// Finishes a tenant whose stored flag is `provisioning`, or that has no such column, with an
/// `UPDATE` that fails.
async fn finish(name: &str, provisioning: Option<i64>) -> BackendResult<()> {
    let flag = provisioning.map_or(String::new(), |flag| {
        format!(", provisioning INTEGER DEFAULT {flag}")
    });
    finish_on(name, &flag).await
}

/// Finishes a tenant in a table that has `more` columns.
async fn finish_on(name: &str, more: &str) -> BackendResult<()> {
    let file = format!("tp_finish_{name}_{}.sqlite", std::process::id());
    let path = std::env::temp_dir().join(file);
    let _ = std::fs::remove_file(&path);
    let database = path.clone();
    let app = Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_config(move |config, _| {
            let options = SqliteOptions::new()
                .filename(&database)
                .create_if_missing(true);
            let connections = &mut config.database.connections;
            connections.insert("mysql".into(), ConnectionConfig::sqlite(options));
            config.database.default = "mysql".into();
        })
        .create();
    let outcome = app
        .scope(async move || {
            let conn = laravel::db::connection("mysql").unwrap();
            for sql in [
                format!("CREATE TABLE tenants ({COLUMNS}{more})"),
                "INSERT INTO tenants (id, `database`, status, database_mode) \
                 VALUES ('acme', 'tenant_acme', 'inactive', 'dedicated')"
                    .to_owned(),
            ] {
                let sql = laravel::db::AssertSqlSafe(sql);
                conn.query(sql).statement().await.unwrap();
            }
            let outcome = finish_create(&test_settings(), &TenantId::new("acme").unwrap()).await;
            conn.close().await;
            outcome
        })
        .await;
    let _ = std::fs::remove_file(&path);
    outcome
}

#[laravel::test]
async fn a_row_already_finished_is_a_success_and_an_unfinished_one_is_not() {
    finish("done", Some(0))
        .await
        .expect("the earlier attempt applied");
    let err = finish("open", Some(1)).await.unwrap_err().to_string();
    assert!(
        err.starts_with("clearing the provisioning marker failed"),
        "{err}"
    );
    assert!(!err.contains("unknown"), "{err}");
}

/// Another run's rollback dropped the database and took its record back while this run migrated.
#[laravel::test]
async fn a_tenant_whose_database_another_run_dropped_is_not_finished() {
    let flag = |flag: i64| format!(", updated_at TEXT, provisioning INTEGER DEFAULT {flag}");
    finish_on("made", &flag(2)).await.expect("its own database");
    let err = finish_on("undone", &flag(1)).await.unwrap_err().to_string();
    assert!(err.contains("another run of this create undid it"), "{err}");
}

#[laravel::test]
async fn a_row_that_cannot_be_read_is_unknown_not_unfinished() {
    let err = finish("unread", None).await.unwrap_err().to_string();
    assert!(
        err.contains("whether the tenant is finished is unknown"),
        "{err}"
    );
}

/// The account may already be the login of a finished tenant, so it stays and is named.
#[test]
fn an_unknown_outcome_names_the_user_it_keeps() {
    let user = ProvisionedUser {
        user: crate::mysql::DbUser::new("t_acme").unwrap(),
        password: crate::secret::Secret::new("pw-of-acme"),
        host: crate::mysql::DbHost::new("%").unwrap(),
    };
    let err = unknown(BackendError::new("lost"), Some(&user)).to_string();
    assert!(err.contains("`t_acme` was kept"), "{err}");
    assert!(!err.contains("pw-of-acme"), "{err}");
}
