//! `TenantSignIn`: the ready routes on the tenant's side.

use std::fmt;
use std::sync::Arc;

use laravel::Error;
use laravel::auth::{Auth, Authenticatable};
use laravel::http::middleware::PreventRequestForgery;
use laravel::http::{Request, Response};
use laravel::routing::Router;
use laravel::session::Session;

use super::guard::{Guarded, end, restart};
use super::mark::{Mark, is_signed_in, is_user};
use super::page::{Fields, confirm, go_to, refused, script};
use super::path::{PREFIX, base_of, below};
use super::service::{FindUser, GUARD, SignIns, now};
use crate::backend::BoxFuture;
use crate::domain::CentralDomains;
use crate::impersonation::{Purpose, RedeemRequest, Refusal};
use crate::middleware::{TenantContext, not_found};
use crate::routes::HostKind;

const REFUSED: &str = "This link does not work. Ask for a new one.";

/// The routes that sign a user in on a tenant from a one-time link, for the user type `U` of your
/// session guard. Register them in the `web` group:
///
/// ```ignore
/// let sign_in = TenantSignIn::new(&central, |id: String| async move {
///     let Ok(id) = id.parse::<u64>() else { return Ok(None) };
///     User::query().find(id).await // runs on the tenant's own database
/// })
/// .with_impersonation()
/// .with_handoff();
/// routing.web(move |route| sign_in.routes(route));
/// ```
///
/// Nothing is on until you ask for it:
///
/// | Route | Does | Needs |
/// |---|---|---|
/// | `GET /tenancy/impersonate`, `GET /tenancy/handoff` | shows a page with a button | |
/// | `POST /tenancy/impersonate` | acts as the user | `with_impersonation` |
/// | `POST /tenancy/handoff` | signs in as the user | `with_handoff` |
/// | `POST /tenancy/leave` | ends the impersonation | `with_impersonation` |
/// | `GET /tenancy/sign-in.js` | the page's script | either |
///
/// Each `POST` runs behind [`PreventRequestForgery`], also when your application took it out of the
/// `web` group. With the path resolver, call `routes` inside `route.prefix("{tenant}")`.
pub struct TenantSignIn<U> {
    central: CentralDomains,
    find: FindUser<U>,
    impersonation: bool,
    handoff: bool,
}

impl<U> Clone for TenantSignIn<U> {
    fn clone(&self) -> Self {
        Self {
            central: self.central.clone(),
            find: Arc::clone(&self.find),
            ..*self
        }
    }
}

impl<U> fmt::Debug for TenantSignIn<U> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TenantSignIn")
            .field("impersonation", &self.impersonation)
            .field("handoff", &self.handoff)
            .finish_non_exhaustive()
    }
}

impl<U: Authenticatable> TenantSignIn<U> {
    /// `find` looks a user up by the id on the token. It runs on the connection of the tenant whose
    /// address was opened; `None` means there is no such user, or they may not sign in.
    ///
    /// The user it returns must have exactly that id, letter for letter. When `find` is lenient and
    /// gives user 9 for `09`, `+9` or another spelling, the link is refused and the token stays
    /// unused: your policy approved the text `09`, not user 9.
    pub fn new<F, Fut>(central: &CentralDomains, find: F) -> Self
    where
        F: Fn(String) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = laravel::Result<Option<U>>> + Send + 'static,
    {
        Self {
            central: central.clone(),
            find: Arc::new(
                move |id: String| -> BoxFuture<'static, laravel::Result<Option<U>>> {
                    Box::pin(find(id))
                },
            ),
            impersonation: false,
            handoff: false,
        }
    }

    /// Adds the routes to act as a user, and to stop.
    #[must_use]
    pub fn with_impersonation(mut self) -> Self {
        self.impersonation = true;
        self
    }

    /// Adds the routes of the login handoff.
    #[must_use]
    pub fn with_handoff(mut self) -> Self {
        self.handoff = true;
        self
    }

    /// Registers the routes that were asked for.
    pub fn routes(&self, router: &mut Router) {
        if !self.impersonation && !self.handoff {
            return;
        }
        router
            .prefix(PREFIX)
            .middleware(PreventRequestForgery::new())
            .group(|route| {
                if self.impersonation {
                    self.link(route, "/impersonate", Purpose::Impersonation);
                    route.post("/leave", leave);
                }
                if self.handoff {
                    self.link(route, "/handoff", Purpose::Handoff);
                }
                route.get("/sign-in.js", || async { script() });
            });
    }

    fn link(&self, route: &mut Router, path: &str, purpose: Purpose) {
        let (shown, entered) = (self.clone(), self.clone());
        route.get(path, move |session: Session, request: Request| async move {
            match shown.tenant(&request) {
                Some(_) => confirm(purpose, &session.token()),
                None => not_found(),
            }
        });
        route.post(
            path,
            move |session: Session, auth: Auth<U>, request: Request| async move {
                entered.enter(purpose, &session, &auth, &request).await
            },
        );
    }

    /// The tenant of the request; `None` on a central host, as in
    /// [`tenant_only`](crate::routes::tenant_only).
    fn tenant(&self, request: &Request) -> Option<TenantContext> {
        let central = HostKind::of(&self.central, &request.host()) == HostKind::Central;
        request
            .extension::<TenantContext>()
            .filter(|_| !central)
            .cloned()
    }

    /// `find`, but only for a user whose own id is written as on the token.
    fn exactly(&self, session: &Session) -> FindUser<U> {
        let (find, session) = (Arc::clone(&self.find), session.clone());
        Arc::new(
            move |id: String| -> BoxFuture<'static, laravel::Result<Option<U>>> {
                let (find, session) = (Arc::clone(&find), session.clone());
                Box::pin(async move {
                    let user = find(id.clone()).await?;
                    Ok(user.filter(|user| is_user(&session, user, &id)))
                })
            },
        )
    }

    async fn enter(
        &self,
        purpose: Purpose,
        session: &Session,
        auth: &Auth<U>,
        request: &Request,
    ) -> laravel::Result<Response> {
        let Some(context) = self.tenant(request) else {
            return Ok(not_found());
        };
        let tenant = context.tenant();
        if purpose == Purpose::Impersonation && request.extension::<Guarded>().is_none() {
            return Err(Error::msg(
                "impersonation needs `TenancySignInProvider`, and its routes in the `web` group",
            ));
        }
        let fields = Fields::of(request).await;
        let redeem = RedeemRequest {
            on_central_domain: false,
            tenant: Some(tenant),
            tenant_identity: Some(tenant.database.name.as_str()),
            guard: GUARD,
            purpose,
            now: now(),
        };
        let sign_ins = laravel::resolve::<SignIns>().await?;
        let outcome = sign_ins
            .redeem(&redeem, fields.get("token"), &self.exactly(session))
            .await?;
        let redeemed = match outcome {
            Ok(redeemed) => redeemed,
            Err(refusal) => return Ok(refuse(tenant.id.as_str(), purpose, refusal)),
        };

        // Nothing of the session before stays: new id, new CSRF token, this tenant's stamp.
        restart(session, &tenant.id)?;
        let signed_in = auth.login(&redeemed.user).await;
        if let Some(shown) = &redeemed.impersonation {
            Mark::put(session, shown);
        }
        let marked = Mark::of(session).map(|mark| mark.shown) == redeemed.impersonation;
        // The user was compared before the token was used. This is the second line: who is signed
        // in now must be the one who was approved.
        if signed_in.is_err() || !marked || !is_signed_in(session, &redeemed.user_id) {
            // First what cannot fail, so no error below leaves somebody signed in.
            session.flush();
            // Also forgets the user the framework keeps for the rest of this request. It leaves
            // the user's remember token alone, which `logout` would change.
            let signed_out = auth.logout_current_device().await;
            let restarted = restart(session, &tenant.id);
            if let Some(shown) = &redeemed.impersonation {
                end(&shown.id, &tenant.id, "failed").await;
            }
            signed_in.and(signed_out).and(restarted)?;
            return Err(Error::msg("the signed-in user is not the approved one"));
        }
        let target = below(base_of(request.path()), &redeemed.redirect);
        Ok(go_to(target.as_deref().unwrap_or("/")))
    }
}

/// Ends the impersonation of this session. An ordinary session is left as it is.
async fn leave(session: Session, request: Request) -> laravel::Result<Response> {
    let Some(context) = request.extension::<TenantContext>() else {
        return Ok(not_found());
    };
    if let Some(mark) = Mark::of(&session) {
        let tenant = &context.tenant().id;
        restart(&session, tenant)?;
        end(&mark.shown.id, tenant, "left").await;
    }
    let base = base_of(request.path());
    Ok(go_to(if base.is_empty() { "/" } else { base }))
}

/// The reason goes to the log, without the token. The browser gets one answer for all of them.
fn refuse(tenant: &str, purpose: Purpose, refusal: Refusal) -> Response {
    tracing::warn!(
        tenant,
        purpose = purpose.as_str(),
        reason = refusal.reason(),
        "sign-in link refused"
    );
    refused(REFUSED)
}
