//! The POSTs of signed-in operators. Every one has passed the `Origin`, CSRF, role and level
//! checks of its route before it gets here. To add one: a `Handler` variant, its line in
//! `ROUTES`, a file here, and an arm below.

mod abandon;
mod danger;
mod errors;
mod homepage;
mod homepage_default;
mod jobs;
mod maintenance;
mod measure;
mod modules;
mod new_tenant;
mod root_login;
mod status;
mod tenant_details;

use laravel::db::Connection;
use laravel::http::{Request, Response, StatusCode};

use super::front::Arrival;
use super::jobs::JobKind;
use super::layout;
use super::pages::Frame;
use super::params;
use super::respond;
use super::role::AdminRole;
use super::routes::{Handler, PREFIX};
use super::store::sessions::Session;
pub(crate) use root_login::tenants_server;
use tenant_details::Change;

/// What an action is given.
pub(crate) struct Post<'a> {
    pub(crate) arrival: &'a Arrival,
    pub(crate) conn: &'a Connection,
    pub(crate) session: &'a Session,
    pub(crate) role: AdminRole,
}

impl Post<'_> {
    /// For an answer that is a page, such as a form with its errors.
    pub(crate) fn frame(&self) -> Frame<'_> {
        Frame {
            arrival: self.arrival,
            session: self.session,
            role: self.role,
        }
    }

    /// The id the path names.
    pub(crate) fn id(&self) -> &str {
        self.arrival.param.as_deref().unwrap_or_default()
    }

    /// `303` to a page below the console's prefix, such as `/jobs`.
    pub(crate) fn go(&self, path: &str) -> Response {
        respond::redirect(&format!("{PREFIX}{path}"), self.arrival.https)
    }

    /// [`go`](Self::go) after an action on the tenant `id`. A form of the tenants list says
    /// `from=list` and leads back there with a notice; the address itself is never the browser's.
    pub(crate) fn done(
        &self,
        from: Option<&str>,
        id: &str,
        what: &'static str,
        otherwise: &str,
    ) -> Response {
        if from == Some("list") {
            let id = params::encode(id);
            return self.go(&format!("/tenants?done={what}&tenant={id}"));
        }
        self.go(otherwise)
    }

    /// After the fifth wrong code: the session is gone, and so is its cookie.
    pub(crate) fn signed_out(&self) -> Response {
        let words = "Five wrong codes: you are signed out. Make a new sign-in link.";
        respond::without_session(self.refuse(StatusCode::UNPROCESSABLE_ENTITY, words))
    }

    /// Nothing was done, and why, in a sentence.
    pub(crate) fn refuse(&self, status: StatusCode, words: &str) -> Response {
        let back = layout::back(self.arrival.route.pattern, self.arrival.param.as_deref());
        let body = layout::refusal(words, &back);
        respond::html(status, body, self.arrival.https)
    }
}

/// `None` when the route has no action here.
pub(crate) async fn submit(
    arrival: &Arrival,
    conn: &Connection,
    session: &Session,
    role: AdminRole,
    request: &mut Request,
) -> laravel::Result<Option<Response>> {
    let post = Post {
        arrival,
        conn,
        session,
        role,
    };
    let response = match arrival.route.handler {
        Handler::Maintenance => maintenance::submit(&post, request).await?,
        Handler::Status => status::submit(&post, request).await?,
        Handler::Backup => jobs::backup(&post, request).await?,
        Handler::MigrateTenant => jobs::migrate(&post, request).await?,
        Handler::Inspect => jobs::inspect(&post, request).await?,
        Handler::MeasureSizes => measure::all(&post, request).await?,
        Handler::MeasureSize => measure::one(&post, request).await?,
        Handler::CancelJob => jobs::cancel(&post).await?,
        Handler::SolveError => errors::submit(&post, request).await?,
        Handler::SwitchModule => modules::switch(&post, request).await?,
        Handler::SetTenantType => modules::tenant_type(&post, request).await?,
        Handler::SetupModules => modules::tenant_job(&post, request, JobKind::Setup).await?,
        Handler::SeedModules => modules::tenant_job(&post, request, JobKind::Seed).await?,
        Handler::SeedAll => modules::seed_all(&post, request).await?,
        Handler::ModuleRules => modules::rules(&post, request).await?,
        Handler::HomepageSwitch => homepage::switch(&post, request).await?,
        Handler::HomepageSave => homepage::save(&post, request).await?,
        Handler::SetHomepageDefault => homepage_default::submit(&post, request).await?,
        Handler::CreateTenant => new_tenant::submit(&post, request).await?,
        Handler::RenameTenant => tenant_details::rename(&post, request).await?,
        Handler::AddDomain => tenant_details::domain(&post, request, Change::Add).await?,
        Handler::RemoveDomain => tenant_details::domain(&post, request, Change::Remove).await?,
        Handler::PrimaryDomain => tenant_details::domain(&post, request, Change::Primary).await?,
        Handler::Abandon => abandon::submit(&post, request).await?,
        Handler::Restore => danger::restore(&post, request).await?,
        Handler::ScheduleDeletion => danger::schedule(&post, request).await?,
        Handler::CancelDeletion => danger::cancel(&post).await?,
        Handler::Purge => danger::purge(&post, request).await?,
        Handler::MigrateCentral => danger::migrate_central(&post, request).await?,
        Handler::SaveRootLogin(family) => root_login::save(&post, request, family).await?,
        Handler::TestRootLogin(family) => root_login::test(&post, family).await?,
        Handler::RemoveRootLogin(family) => root_login::remove(&post, request, family).await?,
        _ => return Ok(None),
    };
    Ok(Some(response))
}
