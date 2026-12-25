//! What cannot be taken back: restore, deletion, purge and the central migrations. Each has a page
//! that shows what will happen, and a POST that does it when that is still so (`danger`).

use laravel::http::Method;

use super::CheckLevel::{Confirm, Danger, Read};
use super::{Access, AdminRoute, Handler, route};
use crate::admin_console::role::AdminRole;

const VIEWER: Access = Access::Session(AdminRole::Viewer);
const OWNER: Access = Access::Session(AdminRole::Owner);

pub(super) static ROUTES: &[AdminRoute] = &[
    route(
        Method::GET,
        "/tenants/{id}/restore",
        OWNER,
        Read,
        Handler::RestorePage,
    ),
    route(
        Method::POST,
        "/tenants/{id}/restore",
        OWNER,
        Danger,
        Handler::Restore,
    ),
    route(
        Method::GET,
        "/tenants/{id}/deletion",
        OWNER,
        Read,
        Handler::DeletionPage,
    ),
    route(
        Method::POST,
        "/tenants/{id}/deletion",
        OWNER,
        Danger,
        Handler::ScheduleDeletion,
    ),
    // It only restores "not deleted", so it works with the dangerous actions switched off.
    route(
        Method::POST,
        "/tenants/{id}/deletion/cancel",
        OWNER,
        Confirm,
        Handler::CancelDeletion,
    ),
    route(Method::GET, "/deletions", VIEWER, Read, Handler::Deletions),
    route(
        Method::GET,
        "/deletions/purge",
        OWNER,
        Read,
        Handler::PurgePage,
    ),
    route(
        Method::POST,
        "/deletions/purge",
        OWNER,
        Danger,
        Handler::Purge,
    ),
    route(
        Method::GET,
        "/migrations/central",
        OWNER,
        Read,
        Handler::CentralPage,
    ),
    route(
        Method::POST,
        "/migrations/central",
        OWNER,
        Danger,
        Handler::MigrateCentral,
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_change_here_is_for_owners_with_the_target_typed() {
        let changes: Vec<_> = ROUTES.iter().filter(|r| r.method == Method::POST).collect();
        assert_eq!(changes.len(), 5);
        for entry in changes {
            assert_eq!(entry.access, OWNER, "{}", entry.pattern);
            let cancel = entry.handler == Handler::CancelDeletion;
            let level = if cancel { Confirm } else { Danger };
            assert_eq!(entry.level, level, "{}", entry.pattern);
        }
    }
}
