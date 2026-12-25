//! Can this tenant's database login open another tenant's database? The question is put to the
//! server: with the login of the request's own connection, once to its own database (the control:
//! the login and the server work) and once to the peer's, which must be refused.
//!
//! Also the other facts of the database comparison. Every one is a yes, a no or "not tested" with
//! the reason. No login name, host or path is sent to the page.

use laravel::config::database::{ConnectionConfig, Source};
use laravel::db::{self, Connection};
use laravel::http::{Json, Request};
use serde_json::{Value, json};

use super::Probe;
use super::database::{central_tables, open_database};
use crate::central_console::directory::ConsoleEngine;
use crate::central_console::state::query;
use crate::central_console::stats::{Checks, brief};
use crate::queue::TenantLoader;
use crate::tenant::{TenantDatabase, TenantId};

/// What trying the peer's database showed.
pub(super) enum Access {
    /// The server refused this tenant's login on the peer's database.
    Refused,
    /// The login opened it.
    Opened,
    /// Not tried, with the reason.
    Untested(String),
}

/// The peer's record from the application's registry.
async fn peer_database(id: &str) -> Result<TenantDatabase, String> {
    let id = TenantId::new(id).map_err(brief)?;
    let loader = laravel::resolve::<dyn TenantLoader>()
        .await
        .map_err(|_| "the application registered no tenant loader".to_owned())?;
    let peer = loader.load(&id).await.map_err(brief)?;
    peer.map(|t| t.database)
        .ok_or_else(|| "the other tenant is not in the registry".to_owned())
}

/// `config` with another database and nothing else changed; the login is never read or copied out.
fn pointed_at(mut config: ConnectionConfig, database: &str) -> Option<ConnectionConfig> {
    match &mut config.source {
        Source::MySql(options) | Source::MariaDb(options) => {
            options.database = Some(database.to_owned());
        }
        #[cfg(feature = "postgres")]
        Source::Postgres(options) => options.database = Some(database.to_owned()),
        _ => return None,
    }
    Some(config.max_connections(1))
}

/// Opens one unregistered connection and asks for its database.
async fn login(config: ConnectionConfig) -> Result<(), String> {
    let conn = db::manager().connect(config).map_err(brief)?;
    let answer = open_database(&conn).await;
    conn.close().await;
    answer.map(drop).map_err(brief)
}

/// Tries `peer`'s database with the login of `conn`.
pub(super) async fn access(probe: &Probe<'_>, conn: &Connection, peer: &str) -> Access {
    if ConsoleEngine::of(conn.driver()) == ConsoleEngine::Sqlite {
        return Access::Untested(
            "SQLite has no logins: each tenant has its own file, and the crate opens only that one"
                .to_owned(),
        );
    }
    let theirs = match peer_database(peer).await {
        Ok(database) => database,
        Err(reason) => return Access::Untested(reason),
    };
    let own = &probe.context.tenant().database;
    if theirs.username == own.username {
        return Access::Untested("both tenants use the same database login".to_owned());
    }
    let to = |name: &str| pointed_at(conn.configuration().clone(), name);
    let (Some(control), Some(foreign)) = (to(own.name.as_str()), to(theirs.name.as_str())) else {
        return Access::Untested("the connection is not a plain server connection".to_owned());
    };
    if let Err(reason) = login(control).await {
        return Access::Untested(format!(
            "a second login to the own database failed: {reason}"
        ));
    }
    match login(foreign).await {
        Ok(()) => Access::Opened,
        Err(_) => Access::Refused,
    }
}

/// Adds the peer check to the isolation checks.
pub(super) async fn add_check(
    checks: &mut Checks,
    probe: &Probe<'_>,
    conn: &Connection,
    peer: &str,
) {
    const NAME: &str = "login_refused_on_other_database";
    match access(probe, conn, peer).await {
        Access::Refused => checks.add(
            NAME,
            true,
            format!("this tenant's login works on its own database and is refused on {peer}'s"),
        ),
        Access::Opened => checks.add(NAME, false, format!("the login OPENED {peer}'s database")),
        Access::Untested(reason) => checks.skip(NAME, reason),
    }
}

/// One fact of the comparison: `yes`, `no` or `not tested`, with its reason or detail.
fn fact(answer: Option<bool>, detail: impl Into<String>) -> Value {
    let text = match answer {
        Some(true) => "yes",
        Some(false) => "no",
        None => "not tested",
    };
    json!({ "answer": text, "detail": detail.into() })
}

async fn encrypted(conn: &Connection) -> Value {
    match ConsoleEngine::of(conn.driver()) {
        ConsoleEngine::Sqlite => fact(None, "SQLite uses no network connection"),
        ConsoleEngine::MySql => {
            match db::query!(conn, "SHOW SESSION STATUS LIKE 'Ssl_cipher'")
                .select_one()
                .await
            {
                Ok(row) => {
                    let cipher = row.and_then(|r| r.try_get::<String>("Value").ok());
                    let cipher = cipher.unwrap_or_default();
                    fact(Some(!cipher.is_empty()), cipher)
                }
                Err(error) => fact(None, brief(error)),
            }
        }
        ConsoleEngine::Postgres => {
            let sql = db::query!(
                conn,
                "SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()"
            );
            match sql.scalar::<bool>().await {
                Ok(Some(ssl)) => fact(Some(ssl), ""),
                Ok(None) => fact(None, "the server did not say"),
                Err(error) => fact(None, brief(error)),
            }
        }
    }
}

/// The settings that decide how safely, and so how slowly, a save is written to disk. A value that
/// cannot be read is `not measured`.
async fn durability(conn: &Connection) -> Value {
    let settings: &[(&str, &'static str)] = match ConsoleEngine::of(conn.driver()) {
        ConsoleEngine::MySql => &[
            (
                "innodb_flush_log_at_trx_commit",
                "SELECT CAST(@@global.innodb_flush_log_at_trx_commit AS CHAR)",
            ),
            ("sync_binlog", "SELECT CAST(@@global.sync_binlog AS CHAR)"),
        ],
        ConsoleEngine::Postgres => &[
            (
                "synchronous_commit",
                "SELECT current_setting('synchronous_commit')",
            ),
            ("fsync", "SELECT current_setting('fsync')"),
        ],
        ConsoleEngine::Sqlite => &[
            (
                "journal_mode",
                "SELECT journal_mode FROM pragma_journal_mode()",
            ),
            (
                "synchronous",
                "SELECT CAST(synchronous AS TEXT) FROM pragma_synchronous()",
            ),
        ],
    };
    let mut out = Vec::new();
    for (name, sql) in settings {
        let value = conn.query(*sql).scalar::<String>().await.ok().flatten();
        out.push(
            json!({ "name": name, "value": value.unwrap_or_else(|| "not measured".to_owned()) }),
        );
    }
    json!(out)
}

/// `POST /probe/peer-access?peer=<id>`: this engine's version, durability settings and facts.
pub(super) async fn show(request: Request) -> laravel::Result<Json<Value>> {
    let probe = Probe::of(&request)?;
    let conn = db::default_connection()?;
    let sqlite = probe.engine == Some(ConsoleEngine::Sqlite);
    let peer = query(&request, "peer").filter(|p| !p.is_empty() && *p != probe.id);
    let (own_login, opens_peer) = match peer {
        None => {
            let reason = "needs a second tenant on the same engine";
            (fact(None, reason), fact(None, reason))
        }
        Some(_) if sqlite => (
            fact(Some(false), "no logins; each tenant has its own file"),
            fact(
                None,
                "no login to refuse: the crate opens only the tenant's own file, and access to the \
                 files is up to the operating system",
            ),
        ),
        Some(peer) => {
            let own = &probe.context.tenant().database.username;
            let login = match peer_database(peer).await {
                Ok(theirs) => fact(Some(theirs.username != *own), ""),
                Err(reason) => fact(None, reason),
            };
            let opens = match access(&probe, &conn, peer).await {
                Access::Refused => fact(Some(false), "the server refused the login"),
                Access::Opened => fact(Some(true), "the login opened the other database"),
                Access::Untested(reason) => fact(None, reason),
            };
            (login, opens)
        }
    };
    let central = match central_tables(&conn).await {
        Ok(count) => fact(Some(count > 0), format!("{count} found")),
        Err(error) => fact(None, brief(error)),
    };
    Ok(Json(json!({
        "tenant": probe.id,
        "engine": probe.engine,
        "driver": conn.driver_name(),
        "version": conn.server_version().await.unwrap_or_else(|_| "not measured".to_owned()),
        "durability": durability(&conn).await,
        "facts": {
            "own_file": fact(Some(sqlite), if sqlite { "one file per tenant" } else { "one database per tenant on a server" }),
            "own_login": own_login,
            "opens_other_tenant": opens_peer,
            "encrypted_connection": encrypted(&conn).await,
            "sees_central_tables": central,
        },
    })))
}
