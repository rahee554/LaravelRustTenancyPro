//! The test page's entries of the route table. All of them are for owners.

use laravel::http::Method;

use crate::admin_console::role::AdminRole;
use crate::admin_console::routes::{Access, AdminRoute, CheckLevel, Handler, route};
use crate::central_console::{Call, Change, Read};

/// A `GET`, which changes nothing.
const fn page(pattern: &'static str, call: Call) -> AdminRoute {
    route(
        Method::GET,
        pattern,
        Access::Session(AdminRole::Owner),
        CheckLevel::Read,
        Handler::Test(call),
    )
}

const fn read(pattern: &'static str, what: Read) -> AdminRoute {
    page(pattern, Call::Read(what))
}

/// A `POST`: the CSRF token, the exact `Origin` and an audit row first.
const fn change(pattern: &'static str, what: Change) -> AdminRoute {
    route(
        Method::POST,
        pattern,
        Access::Session(AdminRole::Owner),
        CheckLevel::Change,
        Handler::Test(Call::Change(what)),
    )
}

/// Everything the test page needs but its own address, `/tests`: that is the console's
/// (`pages::tests`), because it also says how to turn the page on.
pub(crate) static ROUTES: &[AdminRoute] = &[
    page("/tests/tenant", Call::TenantPage),
    page("/tests/assets/{file}", Call::Asset),
    read("/tests/api/ping", Read::Ping),
    read("/tests/api/tenants", Read::Tenants),
    read("/tests/api/live", Read::Live),
    read("/tests/api/flow", Read::Flow),
    read("/tests/api/fail-closed", Read::FailClosed),
    read("/tests/api/job", Read::Job),
    read("/tests/api/operations", Read::Operations),
    read("/tests/api/operations/tenant", Read::OneTenant),
    read("/tests/api/identity", Read::Identity),
    change("/tests/api/run", Change::Run),
    change("/tests/api/heavy", Change::Heavy),
    change("/tests/api/rows", Change::Rows),
    change("/tests/api/stores", Change::Stores),
    change("/tests/api/engines", Change::Engines),
    change("/tests/api/workers", Change::Workers),
    change("/tests/api/operate", Change::Operate),
    change("/tests/api/render", Change::Render),
    change("/tests/api/stop", Change::Stop),
    change("/tests/api/reset", Change::Reset),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::admin_console::routes::{PREFIX, find};

    /// No `GET` names a change, no `POST` names a read, and nobody below an owner is let in.
    #[test]
    fn every_entry_is_an_owners_and_only_a_post_changes_something() {
        for entry in ROUTES {
            assert_eq!(entry.access, Access::Session(AdminRole::Owner));
            let Handler::Test(call) = entry.handler else {
                panic!("{}", entry.pattern);
            };
            let changes = matches!(call, Call::Change(_));
            assert_eq!(entry.method == Method::POST, changes, "{}", entry.pattern);
            let level = if changes {
                CheckLevel::Change
            } else {
                CheckLevel::Read
            };
            assert_eq!(entry.level, level, "{}", entry.pattern);
            if let Call::Change(what) = call {
                assert!(entry.pattern.ends_with(what.name()));
                assert!(what.action().len() <= 40);
            }
        }
    }

    #[test]
    fn only_the_pages_own_files_have_an_address() {
        let at = |name: &str| {
            let path = format!("{PREFIX}/tests/assets/{name}");
            find(&Method::GET, &path).map(|(entry, file)| (entry.handler, file))
        };
        let found = at("core.js").expect("a file");
        assert_eq!(found, (Handler::Test(Call::Asset), Some("core.js".into())));
        for name in ["", "nothing.js", "../app.css", "core.js/", "index.html"] {
            assert!(at(name).is_none(), "{name:?}");
        }
    }
}
