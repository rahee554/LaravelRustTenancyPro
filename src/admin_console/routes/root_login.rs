//! The database administrators' logins (`src/root_login.rs`): owners only. Storing and removing
//! one are dangerous actions; the test reads the stored login and changes nothing.

use laravel::http::Method;

use super::CheckLevel::{Change, Danger, Read};
use super::{Access, AdminRoute, CheckLevel, Handler, route};
use crate::admin_console::role::AdminRole;
use crate::root_login::Family::{self, MySql, Postgres};

const OWNER: Access = Access::Session(AdminRole::Owner);

const fn get(pattern: &'static str, handler: Handler) -> AdminRoute {
    route(Method::GET, pattern, OWNER, Read, handler)
}

const fn post(pattern: &'static str, level: CheckLevel, handler: Handler) -> AdminRoute {
    route(Method::POST, pattern, OWNER, level, handler)
}

const fn save(pattern: &'static str, family: Family) -> AdminRoute {
    post(pattern, Danger, Handler::SaveRootLogin(family))
}

const fn remove(pattern: &'static str, family: Family) -> AdminRoute {
    post(pattern, Danger, Handler::RemoveRootLogin(family))
}

const fn test(pattern: &'static str, family: Family) -> AdminRoute {
    post(pattern, Change, Handler::TestRootLogin(family))
}

/// The last word of a path with a `Danger` action is what must be typed.
pub(super) static ROUTES: &[AdminRoute] = &[
    get("/databases/logins", Handler::RootLogins),
    get("/databases/logins/mysql", Handler::RootLoginPage(MySql)),
    save("/databases/logins/mysql", MySql),
    get(
        "/databases/logins/remove/mysql",
        Handler::RemoveRootLoginPage(MySql),
    ),
    remove("/databases/logins/remove/mysql", MySql),
    test("/databases/logins/test/mysql", MySql),
    get("/databases/logins/pgsql", Handler::RootLoginPage(Postgres)),
    save("/databases/logins/pgsql", Postgres),
    get(
        "/databases/logins/remove/pgsql",
        Handler::RemoveRootLoginPage(Postgres),
    ),
    remove("/databases/logins/remove/pgsql", Postgres),
    test("/databases/logins/test/pgsql", Postgres),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_owners_and_every_stored_change_is_dangerous() {
        for entry in ROUTES {
            assert_eq!(entry.access, OWNER, "{}", entry.pattern);
            let level = match entry.handler {
                Handler::SaveRootLogin(_) | Handler::RemoveRootLogin(_) => Danger,
                Handler::TestRootLogin(_) => Change,
                _ => Read,
            };
            assert_eq!(entry.level, level, "{}", entry.pattern);
        }
    }

    #[test]
    fn each_address_ends_with_its_own_family() {
        for entry in ROUTES {
            let family = match entry.handler {
                Handler::RootLoginPage(f)
                | Handler::SaveRootLogin(f)
                | Handler::RemoveRootLoginPage(f)
                | Handler::RemoveRootLogin(f)
                | Handler::TestRootLogin(f) => f,
                _ => continue,
            };
            assert!(entry.pattern.ends_with(family.key()), "{}", entry.pattern);
        }
    }
}
