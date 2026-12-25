//! `ImpersonationGuard`: checks an impersonated session on every request, and records its end.

use laravel::http::{Middleware, Next, Request, Response};
use laravel::session::Session;

use super::mark::{Mark, Standing, standing};
use super::service::{SignIns, now};
use crate::impersonation::SESSION_KEY;
use crate::middleware::{TenantContext, not_found};
use crate::session::TENANT_KEY;
use crate::tenant::{Tenant, TenantId};

/// In the request while the guard runs. The impersonation route refuses to work without it.
#[derive(Clone, Copy, Debug)]
pub(super) struct Guarded;

/// Middleware of the `web` group, added by [`TenancySignInProvider`](super::TenancySignInProvider).
///
/// An ordinary session passes without a query. For an impersonated session it reads the central
/// record first. When the impersonation was ended, or its time is over, the session is dropped and
/// the request answered with 403 before the handler runs. When the handler signs the user out, or
/// signs somebody else in, the guard records the end.
#[derive(Clone, Copy, Debug, Default)]
pub struct ImpersonationGuard;

impl Middleware for ImpersonationGuard {
    async fn handle(&self, mut request: Request, next: Next) -> laravel::Result<Response> {
        let Some(context) = request.extension::<TenantContext>().cloned() else {
            return Ok(not_found());
        };
        let tenant = context.tenant();
        let session = request.session()?.clone();
        let mark = Mark::of(&session);
        // `has`, not `mark`: a mark that cannot be read must not become an ordinary session.
        if session.has(SESSION_KEY) {
            // The framework keeps the user it loaded for the whole request, so a session that is
            // over is never passed on as a guest: it is dropped and the request ends here.
            let standing = stands(mark.as_ref(), &session, tenant).await?;
            if standing != Standing::Live {
                restart(&session, &tenant.id)?;
                if let Some(mark) = mark {
                    let expired = standing == Standing::Expired;
                    let how = if expired { "expired" } else { "signed-out" };
                    end(&mark.shown.id, &tenant.id, how).await;
                }
                return Ok(ended());
            }
        }
        request.extensions_mut().insert(Guarded);
        let response = next.run(request).await;
        if let Some(mark) = mark {
            let marked = Mark::of(&session).is_some_and(|after| after.shown.id == mark.shown.id);
            if !marked || !mark.is_signed_in(&session) {
                if marked {
                    session.forget(SESSION_KEY);
                }
                end(&mark.shown.id, &tenant.id, "signed-out").await;
            }
        }
        Ok(response)
    }
}

async fn stands(
    mark: Option<&Mark>,
    session: &Session,
    tenant: &Tenant,
) -> laravel::Result<Standing> {
    let Some(mark) = mark.filter(|mark| mark.is_signed_in(session)) else {
        return Ok(Standing::Over);
    };
    let sign_ins = laravel::resolve::<SignIns>().await?;
    let row = sign_ins.record(&mark.shown.id).await?;
    Ok(standing(row.as_ref(), &mark.shown, tenant, now()))
}

/// Records the end. The session is already gone, so a central database that fails here is reported
/// and changes no answer; the record still says when the session ended at the latest.
pub(super) async fn end(id: &str, tenant: &TenantId, how: &str) {
    let recorded = async {
        let sign_ins = laravel::resolve::<SignIns>().await?;
        sign_ins.end(id, tenant, how).await
    };
    if let Err(error) = recorded.await {
        laravel::report(error);
    }
}

/// Empties the session, gives it a new id and CSRF token, and binds it to this tenant again.
pub(super) fn restart(session: &Session, tenant: &TenantId) -> laravel::Result<()> {
    session.invalidate()?;
    session.put(TENANT_KEY, tenant.as_str());
    Ok(())
}

fn ended() -> Response {
    Response::new("This impersonation has ended. Open the page again to go on as a guest.")
        .with_status(403)
        .with_header("cache-control", "no-store")
}
