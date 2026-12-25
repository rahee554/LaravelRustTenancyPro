//! The table of what the console answers.

use laravel::http::Method;

use super::{Access, AdminRoute, CheckLevel, Handler, route};
use crate::admin_console::role::AdminRole;

const LINK: Access = Access::Link;
const VIEWER: Access = Access::Session(AdminRole::Viewer);
const OPERATOR: Access = Access::Session(AdminRole::Operator);
const OWNER: Access = Access::Session(AdminRole::Owner);

use CheckLevel::{Change, Read};

/// The sign-in page and its files, for whoever holds a live link.
const fn link(pattern: &'static str, handler: Handler) -> AdminRoute {
    route(Method::GET, pattern, LINK, Read, handler)
}

/// What the console answers, but for `danger::ROUTES` and what is below the test page
/// (`test_page::ROUTES`).
pub(crate) static ROUTES: &[AdminRoute] = &[
    link("/sign-in/{selector}", Handler::SignInPage),
    link("/sign-in/{selector}/app.css", Handler::SignInStyle),
    link("/sign-in/{selector}/app.js", Handler::SignInScript),
    link("/sign-in/{selector}/icon.svg", Handler::SignInIcon),
    route(
        Method::POST,
        "/sign-in/{selector}",
        LINK,
        Change,
        Handler::SignIn,
    ),
    route(Method::POST, "/sign-out", VIEWER, Change, Handler::SignOut),
    route(Method::GET, "/", VIEWER, Read, Handler::Home),
    route(Method::GET, "/assets/app.css", VIEWER, Read, Handler::Style),
    route(Method::GET, "/assets/app.js", VIEWER, Read, Handler::Script),
    route(Method::GET, "/assets/icon.svg", VIEWER, Read, Handler::Icon),
    route(Method::GET, "/tenants", VIEWER, Read, Handler::Tenants),
    // Before `/tenants/{id}`: the first entry that fits answers. No tenant can be named `new` here.
    route(Method::GET, "/tenants/new", OWNER, Read, Handler::NewTenant),
    // Also asks for a fresh code (`auth/fresh_code.rs`), beside its field.
    route(
        Method::POST,
        "/tenants/new",
        OWNER,
        Change,
        Handler::CreateTenant,
    ),
    route(
        Method::GET,
        "/tenants/new/{job}",
        OWNER,
        Read,
        Handler::NewTenantRun,
    ),
    route(Method::GET, "/modules", VIEWER, Read, Handler::Modules),
    route(
        Method::GET,
        "/modules/{module}",
        VIEWER,
        Read,
        Handler::Module,
    ),
    route(
        Method::POST,
        "/modules/rules",
        OWNER,
        Change,
        Handler::ModuleRules,
    ),
    route(
        Method::POST,
        "/modules/seed",
        OPERATOR,
        Change,
        Handler::SeedAll,
    ),
    route(
        Method::GET,
        "/tenants/{id}/modules",
        VIEWER,
        Read,
        Handler::TenantModules,
    ),
    route(
        Method::POST,
        "/tenants/{id}/modules",
        OPERATOR,
        Change,
        Handler::SwitchModule,
    ),
    route(
        Method::POST,
        "/tenants/{id}/modules/type",
        OPERATOR,
        Change,
        Handler::SetTenantType,
    ),
    route(
        Method::POST,
        "/tenants/{id}/modules/setup",
        OPERATOR,
        Change,
        Handler::SetupModules,
    ),
    route(
        Method::POST,
        "/tenants/{id}/modules/seed",
        OPERATOR,
        Change,
        Handler::SeedModules,
    ),
    route(Method::GET, "/tenants/{id}", VIEWER, Read, Handler::Tenant),
    // The tenant's other pages. `nav` lists each tab whose page is in this table.
    route(
        Method::GET,
        "/tenants/{id}/database",
        VIEWER,
        Read,
        Handler::TenantDatabase,
    ),
    route(
        Method::GET,
        "/tenants/{id}/backups",
        VIEWER,
        Read,
        Handler::TenantBackups,
    ),
    route(
        Method::POST,
        "/tenants/{id}/name",
        OWNER,
        Change,
        Handler::RenameTenant,
    ),
    route(
        Method::POST,
        "/tenants/{id}/domains",
        OWNER,
        Change,
        Handler::AddDomain,
    ),
    // The last domain also needs the tenant's id typed.
    route(
        Method::POST,
        "/tenants/{id}/domains/remove",
        OWNER,
        Change,
        Handler::RemoveDomain,
    ),
    route(
        Method::POST,
        "/tenants/{id}/domains/primary",
        OWNER,
        Change,
        Handler::PrimaryDomain,
    ),
    // Also needs the tenant's id typed and a fresh code, beside their fields.
    route(
        Method::POST,
        "/tenants/{id}/abandon",
        OWNER,
        Change,
        Handler::Abandon,
    ),
    route(
        Method::GET,
        "/migrations",
        VIEWER,
        Read,
        Handler::Migrations,
    ),
    route(Method::GET, "/backups", VIEWER, Read, Handler::Backups),
    route(Method::POST, "/backups", OPERATOR, Change, Handler::Backup),
    route(Method::GET, "/databases", VIEWER, Read, Handler::Databases),
    route(
        Method::POST,
        "/databases/measure",
        OPERATOR,
        Change,
        Handler::MeasureSizes,
    ),
    route(
        Method::POST,
        "/tenants/{id}/database/measure",
        OPERATOR,
        Change,
        Handler::MeasureSize,
    ),
    route(Method::GET, "/errors", VIEWER, Read, Handler::Errors),
    route(
        Method::GET,
        "/errors/{error}",
        VIEWER,
        Read,
        Handler::ErrorEntry,
    ),
    route(
        Method::POST,
        "/errors/{error}/solve",
        OPERATOR,
        Change,
        Handler::SolveError,
    ),
    route(
        Method::GET,
        "/tenants/{id}/errors",
        VIEWER,
        Read,
        Handler::TenantErrors,
    ),
    route(
        Method::GET,
        "/tenants/{id}/homepage",
        VIEWER,
        Read,
        Handler::Homepage,
    ),
    route(
        Method::POST,
        "/tenants/{id}/homepage/switch",
        OPERATOR,
        Change,
        Handler::HomepageSwitch,
    ),
    route(
        Method::POST,
        "/tenants/{id}/homepage",
        OPERATOR,
        Change,
        Handler::HomepageSave,
    ),
    route(
        Method::GET,
        "/homepage-default",
        OWNER,
        Read,
        Handler::HomepageDefault,
    ),
    route(
        Method::POST,
        "/homepage-default",
        OWNER,
        Change,
        Handler::SetHomepageDefault,
    ),
    route(Method::GET, "/audit", OWNER, Read, Handler::Audit),
    route(Method::GET, "/sessions", OWNER, Read, Handler::Sessions),
    route(
        Method::POST,
        "/tenants/{id}/maintenance",
        OPERATOR,
        Change,
        Handler::Maintenance,
    ),
    route(
        Method::POST,
        "/tenants/{id}/status",
        OPERATOR,
        Change,
        Handler::Status,
    ),
    route(
        Method::POST,
        "/tenants/{id}/backup",
        OPERATOR,
        Change,
        Handler::Backup,
    ),
    route(
        Method::POST,
        "/tenants/{id}/migrate",
        OPERATOR,
        Change,
        Handler::MigrateTenant,
    ),
    route(Method::POST, "/inspect", OPERATOR, Change, Handler::Inspect),
    route(Method::GET, "/jobs", VIEWER, Read, Handler::Jobs),
    route(Method::GET, "/jobs/{job}", VIEWER, Read, Handler::Job),
    route(
        Method::GET,
        "/jobs/{job}/state",
        VIEWER,
        Read,
        Handler::JobState,
    ),
    route(
        Method::POST,
        "/jobs/{job}/cancel",
        OPERATOR,
        Change,
        Handler::CancelJob,
    ),
    route(Method::GET, "/tests", OWNER, Read, Handler::Tests),
];
