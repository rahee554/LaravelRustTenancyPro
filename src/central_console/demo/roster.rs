//! The demo's tenants and names. Everything on a database server starts with [`SERVER_PREFIX`].

use crate::central_console::directory::ConsoleEngine;
use crate::tenant::{DatabaseName, TenantId};

/// The demo's registry: a connection, queue and cache store name nobody else uses.
pub(in crate::central_console) const CONNECTION: &str = "tenancy-pro-demo";

/// The registry's database name, which no tenant may have.
pub(super) const CENTRAL_DATABASE: &str = "central";

/// Databases and logins the demo makes on a server start with this.
pub(super) const SERVER_PREFIX: &str = "tenancy_pro_demo_";

/// SQLite tenants at most.
pub(super) const MAX_SQLITE: u32 = 500;

/// One tenant of the demo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Member {
    pub id: TenantId,
    pub engine: ConsoleEngine,
    pub host: String,
    /// The database, and on a server the login too.
    pub database: DatabaseName,
}

/// The number after `prefix`, written as a plain number from 1.
fn number(id: &str, prefix: &str) -> Option<u32> {
    let digits = id.strip_prefix(prefix)?;
    let number: u32 = digits.parse().ok()?;
    (number > 0 && number.to_string() == digits).then_some(number)
}

/// The demo tenant with this id, or `None` when the demo has no such id. Every name spliced into a
/// setup statement comes from here, so from a fixed prefix and a number.
pub(super) fn member(id: &str) -> Option<Member> {
    let (engine, zone, most) = if number(id, "tenant").is_some() {
        (ConsoleEngine::Sqlite, "", MAX_SQLITE)
    } else if number(id, "mysql").is_some() {
        (ConsoleEngine::MySql, "mysql.", 2)
    } else {
        (ConsoleEngine::Postgres, "pgsql.", 2)
    };
    let prefix = match engine {
        ConsoleEngine::Sqlite => "tenant",
        ConsoleEngine::MySql => "mysql",
        ConsoleEngine::Postgres => "pgsql",
    };
    if number(id, prefix)? > most {
        return None;
    }
    let database = match engine {
        ConsoleEngine::Sqlite => id.to_owned(),
        _ => format!("{SERVER_PREFIX}{id}"),
    };
    Some(Member {
        id: TenantId::new(id).ok()?,
        engine,
        host: format!("{id}.{zone}local"),
        database: DatabaseName::new(database).ok()?,
    })
}

/// The members of one engine, `count` of them.
pub(super) fn members(engine: ConsoleEngine, count: u32) -> Vec<Member> {
    let prefix = match engine {
        ConsoleEngine::Sqlite => "tenant",
        ConsoleEngine::MySql => "mysql",
        ConsoleEngine::Postgres => "pgsql",
    };
    (1..=count)
        .filter_map(|n| member(&format!("{prefix}{n}")))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_demos_own_ids_have_a_member() {
        let one = member("tenant1").expect("a member");
        assert_eq!(
            (one.host.as_str(), one.database.as_str()),
            ("tenant1.local", "tenant1")
        );
        let two = member("mysql2").expect("a member");
        assert_eq!(two.host, "mysql2.mysql.local");
        assert_eq!(two.database.as_str(), "tenancy_pro_demo_mysql2");
        for other in [
            "",
            "tenant",
            "tenant0",
            "tenant01",
            "tenant501",
            "mysql3",
            "pgsql9",
            "acme",
            "tenant1x",
            "tenant+1",
        ] {
            assert_eq!(member(other), None, "{other}");
        }
    }

    #[test]
    fn a_roster_has_the_asked_number_of_members() {
        assert_eq!(members(ConsoleEngine::Sqlite, 10).len(), 10);
        assert_eq!(members(ConsoleEngine::Postgres, 2).len(), 2);
        assert_eq!(members(ConsoleEngine::MySql, 0).len(), 0);
    }
}
