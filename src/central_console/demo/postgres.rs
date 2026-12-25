//! The PostgreSQL tenants: a database owned by a login of its own. Nobody else may connect to it.

use laravel::config::database::{ConnectionConfig, PostgresOptions, SslMode};
use laravel::db::{self, AssertSqlSafe, Connection};

use super::open::DemoState;
use super::ownership::{claim_folder, comment};
use super::roster::Member;
use super::schema;
use super::settings::Server;
use crate::central_console::stats::brief;
use crate::middleware::ConnectionSettings;
use crate::postgres::{PgBackup, PostgresConnectionSettings};

/// The connection settings of the demo's PostgreSQL tenants. A local test server has no
/// certificate, so the connection is not encrypted, and the comparison says so.
pub(in crate::central_console) fn settings(
    timeouts: ConnectionSettings,
) -> PostgresConnectionSettings {
    PostgresConnectionSettings::new(timeouts).with_ssl_mode(SslMode::Disable)
}

/// How they are backed up, with the tools `TENANCY_PRO_PG_DUMP` and `TENANCY_PRO_PG_RESTORE` name.
pub(super) fn backup(timeouts: ConnectionSettings) -> PgBackup {
    let mut backup = PgBackup::new(settings(timeouts));
    if let Ok(program) = std::env::var("TENANCY_PRO_PG_DUMP") {
        backup.dump_program = program;
    }
    if let Ok(program) = std::env::var("TENANCY_PRO_PG_RESTORE") {
        backup.restore_program = program;
    }
    backup
}

pub(super) fn admin(server: &Server) -> Result<Connection, String> {
    let options = PostgresOptions::new()
        .host(server.host.clone())
        .port(server.port)
        .username("postgres")
        .password(server.admin.expose())
        .database("postgres")
        .ssl_mode(SslMode::Disable);
    let config = ConnectionConfig::postgres(options).max_connections(1);
    db::manager().connect(config).map_err(brief)
}

/// Runs a statement whose names come from the roster only.
async fn run(conn: &Connection, sql: String) -> Result<(), String> {
    let done = conn.query(AssertSqlSafe(sql)).unprepared().await;
    done.map(|_| ()).map_err(brief)
}

/// The comment on the database or login: `None` when it does not exist, an empty text when it has
/// no comment.
async fn mark(admin: &Connection, sql: String) -> Result<Option<String>, String> {
    admin
        .query(AssertSqlSafe(sql))
        .scalar::<String>()
        .await
        .map_err(brief)
}

/// Whether the member's login and database exist. Refuses either without the demo's mark.
async fn check(admin: &Connection, member: &Member) -> Result<(bool, bool), String> {
    let name = member.database.as_str();
    let role = mark(admin, format!("SELECT COALESCE(shobj_description(oid, 'pg_authid'), '') FROM pg_roles WHERE rolname = '{name}'")).await?;
    let database = mark(admin, format!("SELECT COALESCE(shobj_description(oid, 'pg_database'), '') FROM pg_database WHERE datname = '{name}'")).await?;
    let own = comment(member.id.as_str());
    for found in [&role, &database].into_iter().flatten() {
        if *found != own {
            return Err(format!(
                "a database or login named {name} exists that the demo did not make; it was left alone"
            ));
        }
    }
    Ok((role.is_some(), database.is_some()))
}

/// Makes the member's folder, login and database with the first tables, or says why not.
pub(super) async fn make(
    state: &DemoState,
    server: &Server,
    admin: &Connection,
    member: &Member,
) -> Result<(), String> {
    claim_folder(&state.folders.folder(&member.id), member.id.as_str())?;
    let (role, database) = check(admin, member).await?;
    let (name, mark) = (member.database.as_str(), comment(member.id.as_str()));
    let password = server.password_of(name);
    let password = password.expose();
    let how = if role { "ALTER" } else { "CREATE" };
    run(
        admin,
        format!(
            "{how} ROLE \"{name}\" LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE PASSWORD '{password}'"
        ),
    )
    .await?;
    run(admin, format!("COMMENT ON ROLE \"{name}\" IS '{mark}'")).await?;
    if !database {
        run(
            admin,
            format!("CREATE DATABASE \"{name}\" OWNER \"{name}\""),
        )
        .await?;
        run(admin, format!("COMMENT ON DATABASE \"{name}\" IS '{mark}'")).await?;
    }
    run(
        admin,
        format!("REVOKE ALL ON DATABASE \"{name}\" FROM PUBLIC"),
    )
    .await?;
    let conn = state.open(member)?;
    let made = schema::run(&conn, &schema::first()).await;
    conn.close().await;
    made.map(|_| ()).map_err(brief)
}

/// Drops the member's database and login when they are the demo's.
pub(super) async fn drop(server: &Server, member: &Member) -> Result<(), String> {
    let admin = admin(server)?;
    let name = member.database.as_str();
    let done = async {
        let (role, database) = check(&admin, member).await?;
        if database {
            run(&admin, format!("DROP DATABASE \"{name}\"")).await?;
        }
        if role {
            run(&admin, format!("DROP ROLE \"{name}\"")).await?;
        }
        Ok(())
    };
    let done = done.await;
    admin.close().await;
    done
}
