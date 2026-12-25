//! `CentralSignIn`: the ready routes on the central side, which issue a link and send the browser
//! to it, and `CentralConnection`, which central routes with a session need.

use std::fmt;
use std::sync::Arc;

use laravel::db;
use laravel::http::middleware::PreventRequestForgery;
use laravel::http::{Middleware, Next, Request, Response};
use laravel::routing::Router;

use super::page::{Fields, go_to, refused};
use super::path::{PREFIX, same_tenant_path};
use super::service::{GUARD, SignIns};
use crate::domain::CentralDomains;
use crate::handoff::{self, HandoffAuthorization, STARTED_BY};
use crate::impersonation::{
    AdminAuthorization, AuthorizationRequest, DEFAULT_REDIRECT, IssueRequest, Purpose,
};
use crate::middleware::TenantContext;
use crate::queue::TenantLoader;
use crate::routes::HostKind;
use crate::session::TENANT_KEY;
use crate::tenant::{Tenant, TenantId};

const REFUSED: &str = "You cannot sign in to this tenant.";

/// Your rules for [`CentralSignIn`]. Read who is asking from the signed-in session of `request`,
/// never from a field of the form. Both questions answer "no" until you write them.
pub trait SignInPolicy: Send + Sync + 'static {
    /// Who is asking (such as `support:7`), if they may act as `user_id` in `tenant`. The name goes
    /// into the audit trail. `None` refuses.
    ///
    /// `user_id` is the text from the form, unchecked. You approve exactly this text: the tenant
    /// signs somebody in only when the user's own id is written the same, letter for letter. So a
    /// rule that refuses `9` cannot be passed with `09` or `+9`; both are refused on the tenant.
    fn may_impersonate(
        &self,
        request: &Request,
        tenant: &Tenant,
        user_id: &str,
    ) -> impl Future<Output = laravel::Result<Option<String>>> + Send {
        let _ = (request, tenant, user_id);
        async { Ok(None) }
    }

    /// The id, in `tenant`, of the person signed in on the central side, written exactly as the
    /// user's own id. `None` refuses.
    fn tenant_user(
        &self,
        request: &Request,
        tenant: &Tenant,
    ) -> impl Future<Output = laravel::Result<Option<String>>> + Send {
        let _ = (request, tenant);
        async { Ok(None) }
    }

    /// Where the tenant is served, such as `https://acme.example.com`. Take it from your tenants'
    /// domains, not from the request.
    fn address(&self, tenant: &Tenant) -> impl Future<Output = laravel::Result<String>> + Send;
}

/// The central routes that issue a one-time link and send the browser to it with a 303.
///
/// ```ignore
/// let sign_in = CentralSignIn::new(&central, MyPolicy).with_impersonation();
/// routing.routes(move |route| {
///     central_only(route, &central, |route| {
///         let session = (CentralConnection, EncryptCookies::default(), StartSession);
///         route.middleware(session).group(|route| sign_in.routes(route));
///     })
///     .expect("a central domain is set");
/// });
/// ```
///
/// | Route | Fields | Needs |
/// |---|---|---|
/// | `POST /tenancy/issue/impersonation` | `tenant`, `user`, `redirect` (may be left out) | `with_impersonation` |
/// | `POST /tenancy/issue/handoff` | `tenant`, `redirect` (may be left out) | `with_handoff` |
///
/// The routes run behind [`PreventRequestForgery`]. A session that was made on a tenant is refused:
/// nobody signed in on a tenant asks as a central user. An unknown tenant, a suspended one and a "no"
/// from the policy get the same 403.
pub struct CentralSignIn<P> {
    central: CentralDomains,
    policy: Arc<P>,
    impersonation: bool,
    handoff: bool,
}

impl<P> Clone for CentralSignIn<P> {
    fn clone(&self) -> Self {
        Self {
            central: self.central.clone(),
            policy: Arc::clone(&self.policy),
            ..*self
        }
    }
}

impl<P> fmt::Debug for CentralSignIn<P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CentralSignIn")
            .field("impersonation", &self.impersonation)
            .field("handoff", &self.handoff)
            .finish_non_exhaustive()
    }
}

impl<P: SignInPolicy> CentralSignIn<P> {
    /// No route is on yet.
    pub fn new(central: &CentralDomains, policy: P) -> Self {
        Self {
            central: central.clone(),
            policy: Arc::new(policy),
            impersonation: false,
            handoff: false,
        }
    }

    /// Adds the route for support staff.
    #[must_use]
    pub fn with_impersonation(mut self) -> Self {
        self.impersonation = true;
        self
    }

    /// Adds the route for people who continue to their own tenant.
    #[must_use]
    pub fn with_handoff(mut self) -> Self {
        self.handoff = true;
        self
    }

    /// Registers the routes that were asked for.
    pub fn routes(&self, router: &mut Router) {
        router
            .prefix(PREFIX)
            .middleware(PreventRequestForgery::new())
            .group(|route| {
                if self.impersonation {
                    self.issue_route(route, "/issue/impersonation", Purpose::Impersonation);
                }
                if self.handoff {
                    self.issue_route(route, "/issue/handoff", Purpose::Handoff);
                }
            });
    }

    fn issue_route(&self, route: &mut Router, path: &str, purpose: Purpose) {
        let this = self.clone();
        route.post(path, move |request: Request| async move {
            this.issue(purpose, &request).await
        });
    }

    async fn issue(&self, purpose: Purpose, request: &Request) -> laravel::Result<Response> {
        let central = HostKind::of(&self.central, &request.host()) == HostKind::Central;
        if !central || request.extension::<TenantContext>().is_some() {
            return Err(laravel::abort(404));
        }
        if request.session()?.exists(TENANT_KEY) {
            return Ok(refused(REFUSED));
        }
        let fields = Fields::of(request).await;
        let Some(tenant) = servable(fields.get("tenant")).await? else {
            return Ok(refused(REFUSED));
        };
        let asked = match purpose {
            Purpose::Impersonation => {
                let user = fields.get("user");
                let actor = self.policy.may_impersonate(request, &tenant, user);
                actor.await?.map(|actor| (actor, user.to_owned()))
            }
            Purpose::Handoff => {
                let user = self.policy.tenant_user(request, &tenant).await?;
                user.map(|user| (STARTED_BY.to_owned(), user))
            }
        };
        let redirect = match fields.get("redirect") {
            "" => DEFAULT_REDIRECT,
            path => path,
        };
        let approved = asked
            .filter(|_| same_tenant_path(redirect))
            .and_then(|(actor, user)| approve(purpose, &tenant, &actor, &user, redirect));
        let Some(approved) = approved else {
            return Ok(refused(REFUSED));
        };
        let address = self.policy.address(&tenant).await?;
        let sign_ins = laravel::resolve::<SignIns>().await?;
        let link = sign_ins.issue(approved, &tenant, &address).await?;
        Ok(go_to(link.expose()))
    }
}

/// The tenant with this id, from the application's registry, if it may be served.
async fn servable(id: &str) -> laravel::Result<Option<Tenant>> {
    let Ok(id) = TenantId::new(id) else {
        return Ok(None);
    };
    let loader = laravel::resolve::<dyn TenantLoader>().await?;
    let tenant = loader.load(&id).await?;
    Ok(tenant.filter(|tenant| tenant.id == id && tenant.status.is_servable()))
}

/// The policy already said yes; this makes the request for exactly what it approved. `None` for an
/// empty actor or user.
fn approve(
    purpose: Purpose,
    tenant: &Tenant,
    actor: &str,
    user_id: &str,
    redirect: &str,
) -> Option<IssueRequest> {
    let asked = AuthorizationRequest {
        on_central_domain: true,
        actor,
        tenant,
        user_id,
    };
    let request = match purpose {
        Purpose::Impersonation => {
            let approval = AdminAuthorization::central_admin(&asked, |_| true).ok()?;
            IssueRequest::new(approval, GUARD)
        }
        Purpose::Handoff => {
            let approval = HandoffAuthorization::signed_in_user(&asked, |_| true).ok()?;
            handoff::request(approval, GUARD)
        }
    };
    request.redirect_to(redirect).ok()
}

/// Middleware that runs central routes on the central connection. Outside a tenant there is no
/// default connection, so without it a `database` session cannot be read there. Put it in front of
/// `StartSession`, inside [`central_only`](crate::routes::central_only). A request that belongs to a
/// tenant gets 404 and never reaches the central database through it.
#[derive(Clone, Copy, Debug, Default)]
pub struct CentralConnection;

impl Middleware for CentralConnection {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        if request.extension::<TenantContext>().is_some() {
            return Err(laravel::abort(404));
        }
        let central = laravel::config().database.default.clone();
        Ok(db::using_connection(central, async move { next.run(request).await }).await)
    }
}
