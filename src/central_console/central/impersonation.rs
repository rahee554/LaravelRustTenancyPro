//! Impersonation and login handoff, end to end: the console issues one-time tokens with the crate's
//! own policy gate, and the tenant's probe redeems them. A token works once, on its own tenant, for
//! its own purpose, and never on the central domain.

use std::time::Instant;

use super::client::Reply;
use super::ops::{Ctx, Outcome};
use crate::central_console::probes::{TOKEN_GUARD, TOKEN_HEADER};
use crate::central_console::state::unix_now;
use crate::central_console::stats::{Checks, brief};
use crate::handoff::{self, HandoffAuthorization};
use crate::impersonation::{
    AdminAuthorization, AuthorizationRequest, IssueError, IssueRequest, Purpose, RedeemRequest,
    accept, token,
};
use crate::queue::TenantLoader;
use crate::secret::Secret;
use crate::tenant::{Tenant, TenantId};

const ACTOR: &str = "console:admin";

fn ask(tenant: &Tenant, on_central_domain: bool) -> AuthorizationRequest<'_> {
    AuthorizationRequest {
        on_central_domain,
        actor: ACTOR,
        tenant,
        user_id: "1",
    }
}

fn now() -> i64 {
    i64::try_from(unix_now()).unwrap_or(i64::MAX)
}

/// Issues a token for `tenant`, keeps its row and returns the secret part.
async fn issue(ctx: &Ctx, tenant: &Tenant, purpose: Purpose) -> Result<Secret, String> {
    let request = if purpose == Purpose::Handoff {
        let grant = HandoffAuthorization::signed_in_user(&ask(tenant, true), |_| true);
        handoff::request(grant.map_err(brief)?, TOKEN_GUARD)
    } else {
        let grant = AdminAuthorization::central_admin(&ask(tenant, true), |r| r.actor == ACTOR);
        IssueRequest::new(grant.map_err(brief)?, TOKEN_GUARD)
    };
    let request = request.redirect_to("/dashboard").map_err(brief)?;
    let issued = token::issue(&request, now()).await.map_err(brief)?;
    ctx.state.tokens.store(issued.row);
    Ok(issued.secret)
}

/// Sends `secret` to a tenant host, in a header: an address may be logged.
async fn redeem(ctx: &Ctx, host: &str, secret: &Secret, purpose: &str) -> Reply {
    let path = ctx.probe(&format!("impersonate?purpose={purpose}"));
    let headers = [(TOKEN_HEADER, secret.expose())];
    ctx.target.post(host, &path, &headers).await
}

fn said(reply: &Reply) -> String {
    let text = format!("{} {}", reply.text_of("result"), reply.text_of("reason"));
    format!("HTTP {} {}", reply.status, text.trim())
}

fn is(reply: &Reply, result: &str) -> bool {
    reply.status == 200 && reply.text_of("result") == result
}

pub(super) async fn op(ctx: &Ctx) -> Outcome {
    let Ok(loader) = laravel::resolve::<dyn TenantLoader>().await else {
        return Outcome::skipped("the application registered no tenant loader");
    };
    let tenant = match TenantId::new(ctx.tenant.id.clone()) {
        Ok(id) => loader.load(&id).await.ok().flatten(),
        Err(_) => None,
    };
    let Some(tenant) = tenant else {
        return Outcome::skipped("the application's tenant loader does not know this tenant");
    };
    let mut checks = Checks::default();
    let started = Instant::now();
    let off_central = AdminAuthorization::central_admin(&ask(&tenant, false), |_| true);
    checks.add(
        "issue_only_on_central_domain",
        matches!(off_central, Err(IssueError::NotCentralDomain)),
        "issuing on a tenant's domain is refused",
    );
    let denied = AdminAuthorization::central_admin(&ask(&tenant, true), |_| false);
    checks.add(
        "policy_can_refuse",
        matches!(denied, Err(IssueError::NotAuthorized)),
        "the application's policy said no",
    );
    let own = ctx.tenant.host.as_str();
    match issue(ctx, &tenant, Purpose::Impersonation).await {
        Err(error) => checks.add("token_issued", false, error),
        Ok(secret) => {
            if ctx.peer.id == ctx.tenant.id {
                checks.skip("refused_on_other_tenant", "needs a second active tenant");
            } else {
                let foreign = redeem(ctx, &ctx.peer.host, &secret, "impersonation").await;
                checks.add(
                    "refused_on_other_tenant",
                    is(&foreign, "refused"),
                    said(&foreign),
                );
            }
            let first = redeem(ctx, own, &secret, "impersonation").await;
            checks.add("works_on_own_tenant", is(&first, "signed_in"), said(&first));
            let line = first.text_of("audit_line");
            let clean = first.field("audit_has_token").and_then(|v| v.as_bool()) == Some(false);
            checks.add(
                "audited_without_the_token",
                clean && line.contains(&format!("tenant={}", ctx.tenant.id)),
                line,
            );
            let again = redeem(ctx, own, &secret, "impersonation").await;
            checks.add(
                "refused_the_second_time",
                is(&again, "refused"),
                said(&again),
            );
            let central = RedeemRequest {
                on_central_domain: true,
                tenant: Some(&tenant),
                tenant_identity: None,
                guard: TOKEN_GUARD,
                purpose: Purpose::Impersonation,
                now: now(),
            };
            checks.add(
                "refused_on_central_domain",
                accept(&central, secret.expose(), None, false).is_err(),
                "a token is only for a tenant's own domain",
            );
        }
    }
    match issue(ctx, &tenant, Purpose::Handoff).await {
        Err(error) => checks.add("handoff_issued", false, error),
        Ok(secret) => {
            let wrong = redeem(ctx, own, &secret, "impersonation").await;
            checks.add(
                "handoff_is_not_impersonation",
                is(&wrong, "refused"),
                said(&wrong),
            );
            let right = redeem(ctx, own, &secret, "handoff").await;
            checks.add("handoff_works", is(&right, "signed_in"), said(&right));
        }
    }
    Outcome::of(started.elapsed().as_secs_f64() * 1000.0, checks)
}
