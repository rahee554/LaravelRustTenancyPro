//! Server-side time limits for a short look at a tenant database. A client that stops waiting
//! does not stop the statement: without these it goes on at the server, for example behind a
//! migration's table lock, and every retry takes one more of the tenant role's connections.

use std::time::Duration;

use laravel::config::database::{ConnectionConfig, Source};
use laravel::db::AssertSqlSafe;

/// The statement limit while somebody waits at the console.
pub(crate) const CONSOLE: Duration = Duration::from_secs(8);

/// The statement limit of `tenant:usage`, which nobody waits at.
pub(crate) const USAGE: Duration = Duration::from_secs(60);

/// Each server runs only the parts its version knows: MySQL 5.7.8, MySQL 8, MariaDB 10.1. A server
/// is often registered as `mysql` while it is MariaDB, and an unknown setting would refuse the
/// connection. With `fresh`, `information_schema` sizes are not a day old (MySQL 8).
fn mysql_limits(limit: Duration, fresh: bool) -> String {
    let (millis, seconds) = (limit.as_millis(), limit.as_secs());
    let expiry = if fresh {
        "/*!80000 , information_schema_stats_expiry = 0 */ "
    } else {
        ""
    };
    format!(
        "SET SESSION wait_timeout = @@SESSION.wait_timeout , lock_wait_timeout = 2 \
         /*!50708 , max_execution_time = {millis} */ {expiry}\
         /*M!100100 , max_statement_time = {seconds} */"
    )
}

/// `config` with the limits of its driver, run on every connection it opens. Only for
/// connections the caller opens and closes itself: a registration with added SQL is never reused.
pub(crate) fn bounded(config: ConnectionConfig, limit: Duration) -> ConnectionConfig {
    limited(config, limit, false)
}

/// [`bounded`] for a connection that reads sizes.
pub(crate) fn metered(config: ConnectionConfig, limit: Duration) -> ConnectionConfig {
    limited(config, limit, true)
}

fn limited(config: ConnectionConfig, limit: Duration, fresh: bool) -> ConnectionConfig {
    let seconds = limit.as_secs();
    match &config.source {
        #[cfg(feature = "postgres")]
        Source::Postgres(_) => config
            .initialize(AssertSqlSafe(format!(
                "SET statement_timeout = '{seconds}s'"
            )))
            .initialize("SET lock_timeout = '2s'"),
        Source::MySql(_) => config.initialize(AssertSqlSafe(mysql_limits(limit, fresh))),
        Source::MariaDb(_) => config.initialize(AssertSqlSafe(format!(
            "SET SESSION max_statement_time = {seconds}, lock_wait_timeout = 2"
        ))),
        // SQLite has no server that goes on without the caller.
        _ => config,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::TenancyConfig;
    use crate::middleware::{ConnectionSettings, TenantEngine};
    use crate::secret::Secret;
    use crate::tenant::{DatabaseName, Tenant, TenantDatabase, TenantId, TenantStatus};

    fn added(engine: &TenantEngine, limit: Duration, fresh: bool) -> Vec<String> {
        let name = DatabaseName::new("app").expect("a name");
        let tenant = Tenant {
            id: TenantId::new("a").expect("an id"),
            status: TenantStatus::Active,
            database: TenantDatabase::new("localhost", name, "user", Secret::new("made-up")),
        };
        let settings = ConnectionSettings::from_config(&TenancyConfig::default());
        let config = engine
            .connection_config(&settings, &tenant, 1)
            .expect("a config");
        assert!(config.init_sql.is_empty());
        let config = if fresh {
            metered(config, limit)
        } else {
            bounded(config, limit)
        };
        config
            .init_sql
            .iter()
            .map(|sql| sql.as_str().to_owned())
            .collect()
    }

    #[test]
    fn mysql_and_mariadb_each_get_their_own_limit() {
        let console = added(&TenantEngine::MySql, CONSOLE, false);
        assert_eq!(
            console,
            [
                "SET SESSION wait_timeout = @@SESSION.wait_timeout , lock_wait_timeout = 2 \
              /*!50708 , max_execution_time = 8000 */ /*M!100100 , max_statement_time = 8 */"
            ]
        );
        // Only the meter asks for fresh sizes, inside the comment that hides it from MariaDB.
        let usage = added(&TenantEngine::MySql, USAGE, true);
        assert_eq!(
            usage,
            [
                "SET SESSION wait_timeout = @@SESSION.wait_timeout , lock_wait_timeout = 2 \
              /*!50708 , max_execution_time = 60000 */ \
              /*!80000 , information_schema_stats_expiry = 0 */ \
              /*M!100100 , max_statement_time = 60 */"
            ]
        );
        let maria = added(&TenantEngine::MariaDb, CONSOLE, true);
        assert_eq!(
            maria,
            ["SET SESSION max_statement_time = 8, lock_wait_timeout = 2"]
        );
    }

    #[cfg(feature = "postgres")]
    #[test]
    fn postgres_limits_statements_and_lock_waits() {
        use crate::postgres::PostgresConnectionSettings;

        let settings = ConnectionSettings::from_config(&TenancyConfig::default());
        let engine = TenantEngine::Postgres(PostgresConnectionSettings::new(settings));
        assert_eq!(
            added(&engine, CONSOLE, false),
            ["SET statement_timeout = '8s'", "SET lock_timeout = '2s'"]
        );
        assert_eq!(
            added(&engine, USAGE, true),
            ["SET statement_timeout = '60s'", "SET lock_timeout = '2s'"]
        );
    }
}
