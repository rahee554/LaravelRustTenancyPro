//! The one table of what the console answers (ADR-0013 section 14). A handler cannot be reached
//! except through it, and the tests walk it.

use laravel::http::Method;

use super::role::AdminRole;
use crate::root_login::Family;
use crate::tenant::TenantId;

mod danger;
mod root_login;
mod table;

use table::ROUTES;

/// Every console path is this one or below it.
pub(crate) const PREFIX: &str = "/tenancy-pro";
/// Length of a job's id.
pub(crate) const JOB_ID_LENGTH: usize = 26;
/// Length of a sign-in link's selector.
pub(crate) const SELECTOR_LENGTH: usize = 24;

/// What a request needs before the route answers at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Access {
    /// A live sign-in link named by `{selector}`.
    Link,
    /// A live session whose operator has at least this role.
    Session(AdminRole),
}

/// What a request must also bring (ADR-0013 section 6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CheckLevel {
    /// Nothing more. Only for requests that change nothing.
    Read,
    /// The console's own `Origin`, and with a session its CSRF token.
    Change,
    /// [`Change`](Self::Change), and the target typed again in the field `confirm`.
    Confirm,
    /// [`Confirm`](Self::Confirm), a code entered in the last five minutes, and
    /// `TENANCY_PRO_ADMIN_DANGEROUS=true`.
    Danger,
}

/// What answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Handler {
    SignInPage,
    SignInStyle,
    SignInScript,
    SignInIcon,
    SignIn,
    SignOut,
    Home,
    Style,
    Script,
    Icon,
    Databases,
    MeasureSizes,
    MeasureSize,
    Tenants,
    Tenant,
    TenantDatabase,
    TenantBackups,
    Migrations,
    Backups,
    Audit,
    Sessions,
    Maintenance,
    Status,
    Backup,
    MigrateTenant,
    Inspect,
    Jobs,
    Job,
    JobState,
    CancelJob,
    Errors,
    ErrorEntry,
    TenantErrors,
    SolveError,
    Modules,
    Module,
    ModuleRules,
    SeedAll,
    TenantModules,
    SwitchModule,
    SetTenantType,
    SetupModules,
    SeedModules,
    Homepage,
    HomepageSwitch,
    HomepageSave,
    HomepageDefault,
    SetHomepageDefault,
    /// The section "Tests", with the test page or the way to turn it on.
    Tests,
    /// What belongs to the test page (`test_page`).
    #[cfg(feature = "central-console")]
    Test(crate::central_console::Call),
    NewTenant,
    CreateTenant,
    NewTenantRun,
    RenameTenant,
    AddDomain,
    RemoveDomain,
    PrimaryDomain,
    Abandon,
    RestorePage,
    Restore,
    DeletionPage,
    ScheduleDeletion,
    CancelDeletion,
    Deletions,
    PurgePage,
    Purge,
    CentralPage,
    MigrateCentral,
    RootLogins,
    RootLoginPage(Family),
    SaveRootLogin(Family),
    TestRootLogin(Family),
    RemoveRootLoginPage(Family),
    RemoveRootLogin(Family),
}

/// One entry of the table.
#[derive(Debug)]
pub(crate) struct AdminRoute {
    pub(crate) method: Method,
    /// Below [`PREFIX`]; `{selector}` stands for a link's selector.
    pub(crate) pattern: &'static str,
    pub(crate) access: Access,
    pub(crate) level: CheckLevel,
    pub(crate) handler: Handler,
}

pub(crate) const fn route(
    method: Method,
    pattern: &'static str,
    access: Access,
    level: CheckLevel,
    handler: Handler,
) -> AdminRoute {
    AdminRoute {
        method,
        pattern,
        access,
        level,
        handler,
    }
}

impl Handler {
    /// Whether this belongs to the test page, which has conditions of its own.
    pub(crate) const fn is_test(self) -> bool {
        match self {
            #[cfg(feature = "central-console")]
            Self::Test(_) => true,
            _ => false,
        }
    }

    /// Whether an open page asks for this by itself. Such a request must not keep the session alive.
    pub(crate) const fn is_background(self) -> bool {
        match self {
            Self::JobState => true,
            #[cfg(feature = "central-console")]
            Self::Test(call) => call.is_background(),
            _ => false,
        }
    }
}

/// The console's own entries, without those of the test page.
pub(crate) fn own() -> impl Iterator<Item = &'static AdminRoute> {
    ROUTES
        .iter()
        .chain(danger::ROUTES)
        .chain(root_login::ROUTES)
}

/// Every entry of the table, the test page's included when it is compiled in.
pub(crate) fn all() -> impl Iterator<Item = &'static AdminRoute> {
    #[cfg(feature = "central-console")]
    let test_page = super::test_page::ROUTES;
    #[cfg(not(feature = "central-console"))]
    let test_page: &'static [AdminRoute] = &[];
    own().chain(test_page)
}

/// Whether `path` is the console's prefix or below it.
pub(crate) fn inside(path: &str) -> bool {
    path.strip_prefix(PREFIX)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// The entry for this method and path, with the selector or id its pattern names.
pub(crate) fn find(method: &Method, path: &str) -> Option<(&'static AdminRoute, Option<String>)> {
    let rest = path.strip_prefix(PREFIX)?;
    let rest = if rest.is_empty() { "/" } else { rest };
    all()
        .filter(|entry| entry.method == *method)
        .find_map(|entry| matches(entry.pattern, rest).map(|param| (entry, param)))
}

/// `Some` when `path` fits `pattern`; inside it, what stands where the pattern has its one
/// placeholder: `{id}` (a tenant id), `{job}`, `{selector}` or `{file}` (a file of the test page).
fn matches(pattern: &str, path: &str) -> Option<Option<String>> {
    let Some((before, rest)) = pattern.split_once('{') else {
        return (pattern == path).then_some(None);
    };
    let (name, after) = rest.split_once('}')?;
    let value = path.strip_prefix(before)?.strip_suffix(after)?;
    let random =
        |length: usize| value.len() == length && value.bytes().all(|b| b.is_ascii_alphanumeric());
    let well_formed = match name {
        "id" => TenantId::new(value).is_ok(),
        "job" => random(JOB_ID_LENGTH),
        "module" => crate::modules::validate_key(value).is_ok(),
        "selector" => random(SELECTOR_LENGTH),
        "error" => {
            value.len() <= 18 && value.bytes().all(|b| b.is_ascii_digit()) && !value.is_empty()
        }
        #[cfg(feature = "central-console")]
        "file" => crate::central_console::is_asset(value),
        _ => false,
    };
    well_formed.then(|| Some(value.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_prefix_and_below_is_inside() {
        assert!(inside(PREFIX) && inside(&format!("{PREFIX}/tenants")));
        for other in [
            "/".to_owned(),
            format!("{PREFIX}x"),
            format!("/x{PREFIX}"),
            PREFIX.to_uppercase(),
        ] {
            assert!(!inside(&other), "{other}");
        }
    }

    /// A tenant of this name would have its pages at the console's address.
    #[test]
    fn the_prefix_is_a_reserved_name_for_path_tenants() {
        let segment = PREFIX.trim_start_matches('/');
        assert!(crate::resolver::DEFAULT_RESERVED_NAMES.contains(&segment));
    }

    #[test]
    fn a_path_matches_only_its_own_entry() {
        let selector = "a".repeat(SELECTOR_LENGTH);
        let link = format!("{PREFIX}/sign-in/{selector}");
        let (entry, found) = find(&Method::GET, &link).expect("the sign-in page");
        assert_eq!(entry.handler, Handler::SignInPage);
        assert_eq!(found.as_deref(), Some(selector.as_str()));
        let asset = format!("{link}/app.css");
        assert_eq!(
            find(&Method::GET, &asset).map(|(e, _)| e.handler),
            Some(Handler::SignInStyle)
        );
        for bad in [
            format!("{PREFIX}/sign-in/short"),
            format!("{link}/"),
            format!("{link}x"),
        ] {
            assert!(find(&Method::GET, &bad).is_none(), "{bad}");
        }
        assert!(find(&Method::HEAD, &link).is_none());
        assert!(find(&Method::GET, &format!("{PREFIX}/sign-out")).is_none());
    }

    #[test]
    fn the_new_tenant_page_is_never_a_tenant() {
        let handler = |method: Method, path: &str| {
            find(&method, &format!("{PREFIX}{path}")).map(|(entry, param)| (entry.handler, param))
        };
        let form = Some((Handler::NewTenant, None));
        assert_eq!(handler(Method::GET, "/tenants/new"), form);
        let post = Some((Handler::CreateTenant, None));
        assert_eq!(handler(Method::POST, "/tenants/new"), post);
        let newer = Some((Handler::Tenant, Some("newer".to_owned())));
        assert_eq!(handler(Method::GET, "/tenants/newer"), newer);
        let job = "a".repeat(JOB_ID_LENGTH);
        let run = Some((Handler::NewTenantRun, Some(job.clone())));
        assert_eq!(handler(Method::GET, &format!("/tenants/new/{job}")), run);
    }

    #[test]
    fn whatever_is_not_a_get_needs_more_than_reading() {
        for entry in all().filter(|entry| entry.method != Method::GET) {
            assert_ne!(entry.level, CheckLevel::Read, "{}", entry.pattern);
        }
    }
}
