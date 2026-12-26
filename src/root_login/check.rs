//! The connection test: does the login work, and what may it do? Reads only; nothing is created.

use std::time::Duration;

use laravel::db::{self, Connection, DatabaseError};

use super::{Family, RootLogin, connect};
use crate::admin_console::audit_log;
use crate::pool::ConnectionEngine;

/// The longest the console waits for the server.
const LIMIT: Duration = Duration::from_secs(12);

const REFUSED: &str = "The server refused this user and password.";
const UNREACHABLE: &str = "No connection to the server. Check the host, the port and the \
     protection of the connection (TLS); the cause is in this server's log.";
const NOT_BUILT: &str = "This program was built without support for this kind of server.";
const NO_ANSWER: &str = "The server did not answer in time.";
const OTHER_SERVER: &str = "The login works, but the server's version could not be read.";

/// What the server said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Report {
    pub(crate) engine: ConnectionEngine,
    pub(crate) version: String,
    pub(crate) rights: Rights,
    /// PostgreSQL: tenant databases there that belong to another user.
    pub(crate) others: i64,
}

/// What the account may do; `None` when that could not be read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Rights {
    pub(crate) databases: Option<bool>,
    /// Users with their rights (MySQL), or roles (PostgreSQL).
    pub(crate) users: Option<bool>,
}

impl Report {
    /// Whether a right that creating a tenant needs was not found.
    pub(crate) fn is_short(&self) -> bool {
        let users = self.engine != ConnectionEngine::Postgres || self.rights.users == Some(true);
        self.rights.databases != Some(true) || !users
    }
}

/// Logs in with `login` on a connection of its own and reads its rights. `Err` is a sentence for
/// the owner.
pub(crate) async fn check(login: &RootLogin) -> Result<Report, &'static str> {
    let mut config = connect::config(login).map_err(|_| NOT_BUILT)?;
    config.max_connections = 1;
    config.acquire_timeout = Duration::from_secs(8).into();
    let conn = db::manager().connect(config).map_err(|_| UNREACHABLE)?;
    let work = async {
        match login.family {
            Family::MySql => mysql(&conn).await,
            Family::Postgres => postgres(&conn).await,
        }
    };
    let answer = laravel::task::timeout(LIMIT, work).await;
    conn.disconnect();
    match answer {
        Err(_) => Err(NO_ANSWER),
        Ok(Ok(Some(report))) => Ok(report),
        Ok(Ok(None)) => Err(OTHER_SERVER),
        Ok(Err(error)) => {
            audit_log::log_failure("database login", &error);
            Err(if is_refusal(&error) {
                REFUSED
            } else {
                UNREACHABLE
            })
        }
    }
}

fn is_refusal(error: &laravel::Error) -> bool {
    let server = error
        .downcast_ref::<DatabaseError>()
        .and_then(DatabaseError::as_server_error);
    server.is_some_and(|e| match e.mysql_errno {
        // 1698: MariaDB's root that only the server's own system user may be.
        Some(number) => matches!(number, 1045 | 1698),
        None => matches!(e.code.as_deref(), Some("28P01" | "28000")),
    })
}

async fn mysql(conn: &Connection) -> laravel::Result<Option<Report>> {
    let version = conn
        .query("SELECT VERSION()")
        .use_write_connection()
        .scalar::<String>()
        .await?;
    let Some(version) = version else {
        return Ok(None);
    };
    let rights = match grants(conn).await {
        Ok(lines) => mysql_rights(&lines),
        Err(error) => {
            audit_log::log_failure("database rights", &error);
            Rights::default()
        }
    };
    let engine = if version.contains("MariaDB") {
        ConnectionEngine::MariaDb
    } else {
        ConnectionEngine::MySql
    };
    Ok(Some(Report {
        engine,
        version,
        rights,
        others: 0,
    }))
}

/// The account's own grants. A line may hold the hash of its password: none is logged or shown.
async fn grants(conn: &Connection) -> laravel::Result<Vec<String>> {
    let rows = conn
        .query("SHOW GRANTS")
        .use_write_connection()
        .select()
        .await?;
    rows.iter().map(|row| row.try_get(0usize)).collect()
}

/// Reads `GRANT <rights> ON <what> TO <account>` lines. A right that comes from a role is not
/// seen, so "not found" is not "refused".
fn mysql_rights(lines: &[String]) -> Rights {
    let (mut databases, mut new_users, mut give, mut accounts) = (false, false, false, false);
    for line in lines {
        let Some(rest) = line.strip_prefix("GRANT ") else {
            continue;
        };
        let Some((rights, rest)) = rest.split_once(" ON ") else {
            continue;
        };
        let what = rest.split(" TO ").next().unwrap_or_default();
        let what = what.replace('`', "");
        let everywhere = what == "*.*";
        let has = |right: &str| {
            rights.starts_with("ALL PRIVILEGES") || rights.split(", ").any(|r| r == right)
        };
        databases |= what.ends_with(".*") && has("CREATE");
        new_users |= everywhere && has("CREATE USER");
        give |= what.ends_with(".*") && rest.contains("WITH GRANT OPTION");
        accounts |= matches!(what.as_str(), "*.*" | "mysql.*" | "mysql.user") && has("SELECT");
    }
    Rights {
        databases: Some(databases),
        users: Some(new_users && give && accounts),
    }
}

const PG_RIGHTS: &str = "SELECT pg_catalog.current_setting('server_version') AS version, \
     (r.rolsuper OR r.rolcreatedb)::int::bigint AS databases, \
     (r.rolsuper OR r.rolcreaterole)::int::bigint AS roles, \
     (SELECT pg_catalog.count(*) FROM pg_catalog.pg_database d WHERE d.datdba <> r.oid \
      AND pg_catalog.shobj_description(d.oid, 'pg_database') \
          LIKE 'laravel-rust-tenancy-pro:tenant:%') AS others \
     FROM pg_catalog.pg_roles r WHERE r.rolname = current_user";

async fn postgres(conn: &Connection) -> laravel::Result<Option<Report>> {
    let row = conn
        .query(PG_RIGHTS)
        .use_write_connection()
        .select_one()
        .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(Report {
        engine: ConnectionEngine::Postgres,
        version: row.try_get("version")?,
        rights: Rights {
            databases: Some(row.try_get::<i64>("databases")? == 1),
            users: Some(row.try_get::<i64>("roles")? == 1),
        },
        others: row.try_get("others")?,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rights(lines: &[&str]) -> (bool, bool) {
        let lines: Vec<String> = lines.iter().map(|line| (*line).to_owned()).collect();
        let found = mysql_rights(&lines);
        (found.databases.unwrap(), found.users.unwrap())
    }

    #[test]
    fn the_rights_are_read_from_the_grants() {
        // MariaDB, then MySQL 8, whose list is written out.
        let all = "GRANT ALL PRIVILEGES ON *.* TO `root`@`localhost` IDENTIFIED BY PASSWORD \
                   '*81F5E21E35407D884A6CD4A731AEBFB6AF209E1B' WITH GRANT OPTION";
        assert_eq!(rights(&[all]), (true, true));
        let list = "GRANT SELECT, INSERT, CREATE, DROP, CREATE USER ON *.* TO `a`@`%` \
                    WITH GRANT OPTION";
        assert_eq!(rights(&[list]), (true, true));
        assert_eq!(rights(&["GRANT USAGE ON *.* TO `a`@`%`"]), (false, false));
        // Only the tenants' databases, and no users.
        let some = "GRANT ALL PRIVILEGES ON `tenant\\_%`.* TO `a`@`%`";
        assert_eq!(
            rights(&["GRANT USAGE ON *.* TO `a`@`%`", some]),
            (true, false)
        );
        // `CREATE VIEW` is not `CREATE`, and one table is no database.
        let view = "GRANT CREATE VIEW, SELECT ON *.* TO `a`@`%`";
        let table = "GRANT CREATE ON `a`.`b` TO `a`@`%`";
        assert_eq!(rights(&[view, table]), (false, false));
    }
}
