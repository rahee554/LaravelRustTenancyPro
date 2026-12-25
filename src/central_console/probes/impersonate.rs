//! The tenant's side of impersonation and login handoff: redeems a token the console issued with
//! the crate's own decision (`accept`, `handoff::redeem`), marks it used and writes the audit
//! line. Nobody is signed in: the answer says who would be.

use std::convert::Infallible;

use laravel::http::{Json, Request};
use serde_json::{Value, json};

use crate::central_console::state::{query, state, tenant_of, unix_now};
use crate::handoff;
use crate::impersonation::{Purpose, RedeemRequest, accept, finalize_redeem, token};
use crate::logging::Redactor;
use crate::secret::Secret;

/// The guard the console's tokens are for.
pub(in crate::central_console) const GUARD: &str = "web";
/// The header the console sends a token in, so it is never part of a logged address.
pub(in crate::central_console) const TOKEN_HEADER: &str = "x-tenancy-console-token";

fn refused(reason: &str) -> Json<Value> {
    Json(json!({ "result": "refused", "reason": reason }))
}

/// `POST /probe/impersonate?purpose=impersonation|handoff`.
pub(super) async fn show(request: Request) -> laravel::Result<Json<Value>> {
    let tenant = tenant_of(&request)?.tenant().clone();
    let presented = request.header(TOKEN_HEADER).unwrap_or_default().to_owned();
    let purpose = if query(&request, "purpose") == Some("handoff") {
        Purpose::Handoff
    } else {
        Purpose::Impersonation
    };
    let now = i64::try_from(unix_now()).unwrap_or(i64::MAX);
    let state = state().await?;
    let (selector, verifier) = token::parse(&presented).unwrap_or(("", ""));
    let found = state.tokens.find(selector);
    let matches = match &found {
        Some(row) => token::verify(verifier, &row.verifier_hash).await,
        None => false,
    };
    let redeem = RedeemRequest {
        on_central_domain: false,
        tenant: Some(&tenant),
        tenant_identity: None,
        guard: GUARD,
        purpose,
        now,
    };
    if purpose == Purpose::Handoff {
        if let Err(refusal) = handoff::redeem(&redeem, &presented, found.as_ref(), matches) {
            return Ok(refused(refusal.reason()));
        }
        if !state.tokens.mark_used(selector, now) {
            return Ok(refused("expired or already used"));
        }
        return Ok(Json(json!({ "result": "signed_in", "purpose": "handoff" })));
    }
    let accepted = match accept(&redeem, &presented, found.as_ref(), matches) {
        Ok(accepted) => accepted,
        Err(refusal) => return Ok(refused(refusal.reason())),
    };
    let marked = state.tokens.mark_used(accepted.selector(), now);
    let redactor = Redactor::new([Secret::new(presented.clone())]);
    let mut line = String::new();
    let sign_in = finalize_redeem(accepted, marked, now, &redactor, |audit| {
        audit.clone_into(&mut line);
        Ok::<(), Infallible>(())
    });
    Ok(match sign_in {
        Err(error) => refused(&error.to_string()),
        Ok(sign_in) => Json(json!({
            "result": "signed_in",
            "purpose": "impersonation",
            "tenant": tenant.id.as_str(),
            "user": sign_in.user_id,
            "audit_has_token": line.contains(selector) || line.contains(verifier),
            "audit_line": line,
        })),
    })
}
