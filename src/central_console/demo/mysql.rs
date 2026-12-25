//! The MySQL or MariaDB tenants: a database and a login each. A login may use its own database and
//! nothing else.

use laravel::config::database::{ConnectionConfig, MySqlOptions};
use laravel::db::{self, AssertSqlSafe, Connection};

use super::open::DemoState;
use super::ownership::{OWNER_TABLE, claim_folder};
use super::roster::Member;
use super::schema;
use super::settings::Server;
use crate::central_console::stats::brief;

pub(super) fn admin(server: &Server) -> Result<Connection, String> {
    let options = MySqlOptions::new()
        .host(server.host.clone())
        .port(server.port)
        .username("root")
        .password(server.admin.expose());
    let config = ConnectionConfig::mysql(options).max_connections(1);
    db::manager().connect(config).map_err(brief)
}

/// Runs a statement whose names come from the roster only.
async fn run(conn: &Connection, sql: String) -> Result<(), String> {
    let done = conn.query(AssertSqlSafe(sql)).unprepared().await;
    done.map(|_| ()).map_err(brief)
}

async fn count(conn: &Connection, sql: String) -> Result<i64, String> {
    let found = conn.query(AssertSqlSafe(sql)).scalar::<i64>().await;
    Ok(found.map_err(brief)?.unwrap_or(0))
}

/// Whether the server says it is MariaDB.
pub(super) async fn is_mariadb(admin: &Connection) -> Result<bool, String> {
    let version = admin.query("SELECT VERSION()").scalar::<String>().await;
    let version = version.map_err(brief)?.unwrap_or_default();
    Ok(version.to_ascii_lowercase().contains("mariadb"))
}

/// Whether the member's database exists, and if so that it is the demo's.
///
/// An empty database without the mark is one the demo was stopped in the middle of making: nobody
/// loses anything when it goes on.
async fn check(admin: &Connection, member: &Member) -> Result<bool, String> {
    let (name, id) = (member.database.as_str(), member.id.as_str());
    let there =
        format!("SELECT COUNT(*) FROM information_schema.schemata WHERE schema_name = '{name}'");
    let exists = count(admin, there).await? > 0;
    let tables = |filter: &str| {
        format!(
            "SELECT COUNT(*) FROM information_schema.tables WHERE table_schema = '{name}'{filter}"
        )
    };
    let marked =
        exists && count(admin, tables(&format!(" AND table_name = '{OWNER_TABLE}'"))).await? > 0;
    if marked {
        let own = format!("SELECT COUNT(*) FROM `{name}`.{OWNER_TABLE} WHERE tenant_id = '{id}'");
        if count(admin, own).await? == 1 {
            return Ok(true);
        }
    }
    let user = count(
        admin,
        format!("SELECT COUNT(*) FROM mysql.user WHERE user = '{name}'"),
    )
    .await?
        > 0;
    if user || (exists && count(admin, tables("")).await? > 0) {
        return Err(format!(
            "a database or user named {name} exists that the demo did not make; it was left alone"
        ));
    }
    Ok(false)
}

/// Makes the member's folder, database and login with the first tables, or says why not.
pub(super) async fn make(
    state: &DemoState,
    server: &Server,
    admin: &Connection,
    member: &Member,
) -> Result<(), String> {
    claim_folder(&state.folders.folder(&member.id), member.id.as_str())?;
    let (name, id) = (member.database.as_str(), member.id.as_str());
    if !check(admin, member).await? {
        run(admin, format!("CREATE DATABASE IF NOT EXISTS `{name}`")).await?;
        // The mark comes first, so that a login never exists without it.
        run(admin, format!("CREATE TABLE IF NOT EXISTS `{name}`.{OWNER_TABLE} (tenant_id VARCHAR(64) NOT NULL PRIMARY KEY)")).await?;
        run(
            admin,
            format!("INSERT IGNORE INTO `{name}`.{OWNER_TABLE} (tenant_id) VALUES ('{id}')"),
        )
        .await?;
    }
    let password = server.password_of(name);
    let password = password.expose();
    run(
        admin,
        format!("CREATE USER IF NOT EXISTS '{name}'@'%' IDENTIFIED BY '{password}'"),
    )
    .await?;
    run(
        admin,
        format!("ALTER USER '{name}'@'%' IDENTIFIED BY '{password}'"),
    )
    .await?;
    run(
        admin,
        format!("GRANT ALL PRIVILEGES ON `{name}`.* TO '{name}'@'%'"),
    )
    .await?;
    let conn = state.open(member)?;
    let made = schema::run(&conn, &schema::first()).await;
    conn.close().await;
    made.map(|_| ()).map_err(brief)
}

/// Drops the member's login and database when they are the demo's.
pub(super) async fn drop(server: &Server, member: &Member) -> Result<(), String> {
    let admin = admin(server)?;
    let name = member.database.as_str();
    let done = async {
        if check(&admin, member).await? {
            run(&admin, format!("DROP USER IF EXISTS '{name}'@'%'")).await?;
            run(&admin, format!("DROP DATABASE IF EXISTS `{name}`")).await?;
        }
        Ok(())
    };
    let done = done.await;
    admin.close().await;
    done
}
