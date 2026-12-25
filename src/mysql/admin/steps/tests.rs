//! Security review H1 through the real create step: `tenant:create --host=B` for a dedicated tenant
//! is refused before anything is sent to a server.
//!
//! The app registers `mysql` (the central and admin connection of `test_settings()`) at
//! `127.0.0.1:1`, where nothing listens. Registering a connection opens nothing
//! (`laravel-rust-database-0.5.0/src/db.rs:292-311`), so no server is needed: a refusal that names
//! the H1 reason was decided before the `INSERT`, and so before any `CREATE DATABASE`, which
//! `ops::admin::create_tenant` runs only after this step succeeds. The control case shows the same
//! step does try the central server once the host matches.

use std::time::Duration;

use laravel::Application;
use laravel::config::database::ConnectionConfig;

use super::*;
use crate::domain::Domain;
use crate::mysql::settings::{DbUserSettings, test_settings};
use crate::secret::Secret;

/// The admin (and central) server of this app. Nothing listens there.
const ADMIN_SERVER: &str = "127.0.0.1:1";

fn app() -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(|config, _| {
            let mut mysql = ConnectionConfig::new(format!("mysql://{ADMIN_SERVER}/central_db"));
            mysql.acquire_timeout = Duration::from_millis(500).into();
            config.database.connections.insert("mysql".into(), mysql);
            config.database.default = "mysql".into();
        })
        .create()
}

/// `test_settings()` with the tenant default server on the admin server.
fn settings() -> MysqlSettings {
    let mut settings = test_settings();
    settings.server.host = ADMIN_SERVER.into();
    settings
}

fn new_tenant(host: Option<&str>) -> NewTenant {
    NewTenant {
        id: TenantId::new("acme").unwrap(),
        domain: Domain::parse("acme.test").unwrap(),
        database: DatabaseName::new("tenant_acme").unwrap(),
        host: host.map(str::to_owned),
        username: None,
        password: Secret::new(""),
    }
}

#[laravel::test(app = app)]
async fn create_on_another_host_is_refused_before_any_statement_reaches_a_server() {
    let s = settings();
    for host in [
        "tenant-db-b",
        "tenant-db-b:3306",
        "127.0.0.1:2",
        "localhost:1",
    ] {
        let err = reserve(&s, &new_tenant(Some(host)))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("not supported yet") && err.contains(&format!("`{ADMIN_SERVER}`")),
            "{host}: {err}"
        );
        assert!(
            !err.contains("registering the tenant failed"),
            "{host}: {err}"
        );
    }
}

/// A default host that is not the admin server is refused too, with no `--host` given.
#[laravel::test(app = app)]
async fn create_with_a_default_server_off_the_admin_server_is_refused() {
    let mut s = settings();
    s.server.host = "tenant-db-b".into();
    let err = reserve(&s, &new_tenant(None))
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("not supported yet") && err.contains("`tenant-db-b`"),
        "{err}"
    );
}

/// With the per-tenant user wanted, `reserve` probes the server before its first write. Nothing
/// listens here, so the probe fails and the error is the probe's, not the `INSERT`'s: the row is
/// never written. (The MariaDB refusal itself is tested on a recorder in `mysql::user::tests`.)
#[laravel::test(app = app)]
async fn a_wanted_user_probes_the_server_before_the_row_is_written() {
    let s = settings().with_db_users(DbUserSettings {
        enabled: true,
        ..Default::default()
    });
    let err = reserve(&s, &new_tenant(None))
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.starts_with("checking the database server version failed"),
        "{err}"
    );
    assert!(!err.contains("registering the tenant failed"), "{err}");
}

/// Control: on the admin server the step passes the check and tries the central `INSERT`, which
/// fails only because nothing listens. So the refusals above are the H1 check, not a dead server.
#[laravel::test(app = app)]
async fn create_on_the_admin_server_passes_the_check_and_reaches_the_insert() {
    for host in [None, Some(ADMIN_SERVER)] {
        let err = reserve(&settings(), &new_tenant(host))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.starts_with("registering the tenant failed"),
            "{host:?}: {err}"
        );
    }
}
