//! Helpers for the live canary in `live.rs`: the app, the settings built from
//! `TENANCY_PRO_TEST_MYSQL_URL` (never printed), scratch cleanup and refusal checks.

use std::sync::Arc;
use std::time::Duration;

use laravel::config::database::ConnectionConfig;
use laravel::db::{AssertSqlSafe, Connection};
use laravel_rust_tenancy_pro::mysql::{DbHost, DbUserSettings, MysqlSettings, ServerDefaults};
use laravel_rust_tenancy_pro::{ConnectionSettings, Secret, Tenant};

const URL: &str = "TENANCY_PRO_TEST_MYSQL_URL";
pub const CENTRAL: &str = "tp_dbuser_central";
const DBS: [&str; 4] = [CENTRAL, "tp_dbuser_a", "tp_dbuser_b", "tp_dbuser_c"];
const USERS: [&str; 3] = ["u_tp_dbuser_a", "u_tp_dbuser_b", "u_tp_dbuser_c"];

/// `(user, password, host:port)` of `mysql://user:password@host:port/db`, password decoded.
fn server() -> (String, String, String) {
    let url = std::env::var(URL).unwrap_or_else(|_| panic!("set {URL} to run this test"));
    let rest = url.strip_prefix("mysql://").expect("a mysql:// URL");
    let (creds, rest) = rest.rsplit_once('@').expect("credentials in the URL");
    let (user, password) = creds.split_once(':').expect("user:password");
    let endpoint = rest.split(['/', '?']).next().unwrap_or_default();
    (user.into(), percent_decode(password), endpoint.into())
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < bytes.len() {
        let hex = (bytes[i] == b'%')
            .then(|| text.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        if let Some(b) = hex {
            out.push(b);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).expect("a UTF-8 password")
}

pub fn live_app() -> laravel::Application {
    let url = std::env::var(URL).unwrap_or_else(|_| panic!("set {URL} to run this test"));
    let (base, _) = url.rsplit_once('/').expect("a URL that names a database");
    let central = format!("{base}/{CENTRAL}");
    laravel::Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(move |config, _| {
            let c = &mut config.database.connections;
            c.insert("tp_dbuser_setup".into(), ConnectionConfig::new(url.clone()));
            c.insert(
                "tp_dbuser_central".into(),
                ConnectionConfig::new(central.clone()),
            );
            config.database.default = "tp_dbuser_central".into();
        })
        .create()
}

pub fn err(what: &str) -> impl Fn(laravel::Error) -> String + '_ {
    move |e| format!("{what}: {e}")
}

pub async fn run(conn: &Connection, sql: String) -> Result<(), String> {
    conn.query(AssertSqlSafe(sql.clone()))
        .statement()
        .await
        .map(|_| ())
        .map_err(|e| format!("{sql}: {e}"))
}

pub async fn count(conn: &Connection, sql: &str, bind: &str) -> Result<i64, String> {
    let found = conn
        .query(AssertSqlSafe(sql.to_owned()))
        .bind(bind)
        .scalar::<i64>();
    Ok(found.await.map_err(err(sql))?.unwrap_or(0))
}

pub async fn reset() {
    let setup = laravel::db::connection("tp_dbuser_setup").expect("setup connection");
    for db in DBS {
        let _ = run(&setup, format!("DROP DATABASE IF EXISTS `{db}`")).await;
    }
    for user in USERS {
        for host in ["%", "localhost"] {
            let _ = run(&setup, format!("DROP USER IF EXISTS '{user}'@'{host}'")).await;
        }
    }
}

pub fn settings() -> Arc<MysqlSettings> {
    let (username, password, host) = server();
    let server = ServerDefaults {
        host,
        username,
        password: Secret::new(password),
    };
    let timeouts = ConnectionSettings {
        acquire_timeout: Duration::from_secs(10).into(),
        idle_timeout: Duration::from_secs(30).into(),
    };
    let users = DbUserSettings {
        enabled: true,
        host: DbHost::new("%").expect("explicit any-host pattern"),
        max_user_connections: Some(5),
    };
    let s = MysqlSettings::new("tp_dbuser_central", CENTRAL, server, timeouts).expect("settings");
    Arc::new(s.with_db_users(users))
}

/// Registers the tenant's connection exactly as the middleware builds it and opens it.
pub fn tenant_connection(tenant: &Tenant, name: &str) -> Result<Connection, String> {
    let timeouts = ConnectionSettings {
        acquire_timeout: Duration::from_secs(10).into(),
        idle_timeout: Duration::from_secs(30).into(),
    };
    let config = timeouts
        .connection_config(tenant, 2)
        .map_err(|e| e.to_string())?;
    laravel::db::manager().add_connection(name, config);
    laravel::db::connection(name).map_err(err("tenant connection"))
}

pub fn check(ok: bool, what: &str) -> Result<(), String> {
    ok.then_some(()).ok_or_else(|| what.to_owned())
}

/// The error of a statement that must be refused by the server, never a password in it.
pub async fn denied(conn: &Connection, sql: &str, secrets: &[&str]) -> Result<String, String> {
    match conn.query(AssertSqlSafe(sql.to_owned())).select().await {
        Ok(_) => Err(format!("the server allowed: {sql}")),
        Err(e) => {
            let text = e.to_string();
            check(
                text.contains("denied"),
                &format!("{sql}: not an access error: {text}"),
            )?;
            check(
                secrets.iter().all(|s| !text.contains(s)),
                "a password in an error",
            )?;
            Ok(text)
        }
    }
}
