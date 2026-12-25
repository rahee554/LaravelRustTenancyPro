//! `POST /sign-in/{selector}`: the key, then the code, in the order of ADR-0013's rules for
//! sign-in.

use std::sync::atomic::{AtomicBool, Ordering};

use laravel::db::Connection;
use laravel::http::Request;

use super::{csrf, keys, random, totp};
use crate::admin_console::access::{Answer, seconds};
use crate::admin_console::audit_log;
use crate::admin_console::directory::role_of;
use crate::admin_console::front::Arrival;
use crate::admin_console::pages::sign_in;
use crate::admin_console::respond;
use crate::admin_console::routes::PREFIX;
use crate::admin_console::secrets::token_matches;
use crate::admin_console::settings::AdminSettings;
use crate::admin_console::store::audit::Outcome;
use crate::admin_console::store::sign_ins::{self, SignIn};
use crate::admin_console::store::{factors, sessions};
use crate::secret::Secret;

/// Length of a link's verifier, the part that proves the link.
pub(crate) const VERIFIER_LENGTH: usize = 48;
/// Length of a session id.
const TOKEN_LENGTH: usize = 48;
/// The audit target: the path without the selector.
const TARGET: &str = "/sign-in";

#[laravel::input]
struct SignInForm {
    key: Option<String>,
    code: Option<String>,
    token: Option<String>,
}

/// Checks the form and, when every value is right, starts a session. `stored` is the selector as
/// the table holds it.
pub(crate) async fn submit(
    arrival: &Arrival,
    conn: &Connection,
    selector: &str,
    stored: &str,
    link: &SignIn,
    request: &mut Request,
) -> laravel::Result<Answer> {
    let Some(form) = csrf::form::<SignInForm>(request).await else {
        return Ok(Answer::Response(respond::forbidden(arrival.https)));
    };
    // Committed on its own, before anything is checked: a rollback cannot give the try back.
    if !sign_ins::claim_try(conn, stored, arrival.now).await? {
        return Ok(Answer::Response(sign_in::wrong(arrival, selector)));
    }
    let settings = laravel::config().section::<AdminSettings>().clone();
    // All three are checked every time, so neither the answer nor its time says which was wrong.
    let key = form.key.unwrap_or_default();
    let presented = keys::verifier_mac(
        &arrival.key,
        &link.operator,
        selector,
        &key,
        link.expires_at,
    );
    let key_right =
        token_matches(presented.expose(), &link.verifier_hash) && key.len() == VERIFIER_LENGTH;
    let token_right = token_matches(&form.token.unwrap_or_default(), &arrival.key);
    let step = if settings.second_factor {
        let code = form.code.unwrap_or_default();
        match factors::find(conn, &link.operator).await? {
            Some(factor) => totp::matched_step(&factor.secret, &link.operator, &code, arrival.now)?,
            None => None,
        }
    } else {
        None
    };
    if !key_right || !token_right || (settings.second_factor && step.is_none()) {
        return wrong(arrival, conn, selector, &link.operator, "wrong value").await;
    }

    let id = Secret::new(random(TOKEN_LENGTH)?);
    let lifetime = seconds(settings.lifetime);
    let lost = AtomicBool::new(false);
    let signed_in = conn
        .transaction(async |_| {
            // A second request with the same link or code loses here, and everything rolls back.
            let claimed = sign_ins::mark_used(conn, stored, arrival.now).await?
                && role_of(&link.operator).await?.is_some()
                && match step {
                    Some(step) => factors::claim_step(conn, &link.operator, step).await?,
                    None => true,
                };
            if !claimed {
                lost.store(true, Ordering::Relaxed);
                return Err(laravel::Error::msg("sign-in refused"));
            }
            audit_log::request(
                conn,
                arrival,
                &link.operator,
                "sign_in",
                TARGET,
                Outcome::Done,
                "",
            )
            .await?;
            sessions::create(
                conn,
                &arrival.key,
                &id,
                &link.operator,
                arrival.now,
                lifetime,
            )
            .await
        })
        .await;
    match signed_in {
        Ok(()) => {
            let to = format!("{PREFIX}/tenants");
            let response = respond::redirect(&to, arrival.https);
            Ok(Answer::Response(respond::with_session(response, &id)))
        }
        Err(_) if lost.load(Ordering::Relaxed) => {
            let reason = "link or code already used";
            wrong(arrival, conn, selector, &link.operator, reason).await
        }
        Err(error) => Err(error),
    }
}

/// Audits a failed try, outside any transaction that rolled back, and shows the one message.
async fn wrong(
    arrival: &Arrival,
    conn: &Connection,
    selector: &str,
    operator: &str,
    reason: &str,
) -> laravel::Result<Answer> {
    audit_log::request(
        conn,
        arrival,
        operator,
        "sign_in",
        TARGET,
        Outcome::Failed,
        reason,
    )
    .await?;
    Ok(Answer::Response(sign_in::wrong(arrival, selector)))
}
