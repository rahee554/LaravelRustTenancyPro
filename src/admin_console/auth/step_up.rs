//! Levels Confirm and Danger (ADR-0013 section 6): the target typed again and, for Danger, the
//! server's switch and a code entered within the last five minutes. The fields travel with the
//! action's own form.

use laravel::db::Connection;
use laravel::http::{Request, Response, StatusCode};

use super::csrf;
use super::fresh_code::{Tried, try_code};
use crate::admin_console::audit_log;
use crate::admin_console::front::Arrival;
use crate::admin_console::layout;
use crate::admin_console::respond;
use crate::admin_console::routes::CheckLevel;
use crate::admin_console::settings::AdminSettings;
use crate::admin_console::store::audit::Outcome;
use crate::admin_console::store::sessions::Session;
use crate::secret::Secret;

#[laravel::input]
struct StepForm {
    confirm: Option<String>,
    code: Option<String>,
}

/// What the check decided.
pub(crate) enum Step {
    /// Run the handler. `id` is the session's new id after a fresh code: the response must set
    /// it.
    Go {
        id: Option<Secret>,
    },
    Stop(Response),
}

/// What must be typed: the id the path names, or the last word of a path without one
/// (`central`, `purge`, `end`).
pub(crate) fn expected<'a>(pattern: &'a str, param: Option<&'a str>) -> &'a str {
    param.unwrap_or_else(|| pattern.rsplit('/').next().unwrap_or(pattern))
}

/// Whether the body holds `wanted` as it is: the framework trims a form's fields before they are
/// read. An id and the fixed words have no character that a browser encodes.
fn is_exact(request: &Request, wanted: &str) -> bool {
    let field = format!("confirm={wanted}");
    let body = request
        .content()
        .map(|body| body.split(|byte| *byte == b'&'));
    body.is_some_and(|mut fields| fields.any(|found| found == field.as_bytes()))
}

/// Run after the `Origin`, CSRF and role checks.
pub(crate) async fn pass(
    arrival: &Arrival,
    conn: &Connection,
    session: &Session,
    request: &mut Request,
) -> laravel::Result<Step> {
    let settings = laravel::config().section::<AdminSettings>().clone();
    let danger = arrival.route.level == CheckLevel::Danger;
    if danger && !settings.dangerous {
        let words = "Switched off on this server (TENANCY_PRO_ADMIN_DANGEROUS).";
        return stop(arrival, conn, session, "dangerous actions are off", words).await;
    }
    let Some(form) = csrf::form::<StepForm>(request).await else {
        return stop(arrival, conn, session, "form", "The form was not complete.").await;
    };
    let wanted = expected(arrival.route.pattern, arrival.param.as_deref());
    if form.confirm.as_deref() != Some(wanted) || !is_exact(request, wanted) {
        let words = "What was typed to confirm does not match.";
        return stop(arrival, conn, session, "confirmation", words).await;
    }
    if !danger || session.is_fresh(arrival.now) {
        return Ok(Step::Go { id: None });
    }
    if !settings.second_factor {
        let words = "Sign in again to do this.";
        return stop(arrival, conn, session, "no fresh sign-in", words).await;
    }
    let code = form.code.as_deref().map(str::trim).unwrap_or_default();
    if code.is_empty() {
        // An empty field costs no try.
        return stop(arrival, conn, session, "no code", "Enter the 6-digit code.").await;
    }
    let tried = try_code(arrival, conn, session, code).await?;
    let reason = tried.reason();
    match tried {
        Tried::Renewed(id) => Ok(Step::Go { id: Some(id) }),
        Tried::Wrong { ended: true } => {
            let words = "Five wrong codes: you are signed out. Make a new sign-in link.";
            Ok(match stop(arrival, conn, session, reason, words).await? {
                Step::Stop(response) => Step::Stop(respond::without_session(response)),
                go @ Step::Go { .. } => go,
            })
        }
        Tried::Wrong { ended: false } | Tried::NoneLeft => {
            stop(arrival, conn, session, reason, "The code was not accepted.").await
        }
    }
}

async fn stop(
    arrival: &Arrival,
    conn: &Connection,
    session: &Session,
    reason: &str,
    words: &str,
) -> laravel::Result<Step> {
    audit_log::request(
        conn,
        arrival,
        &session.operator,
        "request.refused",
        arrival.route.pattern,
        Outcome::Refused,
        reason,
    )
    .await?;
    let back = layout::back(arrival.route.pattern, arrival.param.as_deref());
    let body = layout::refusal(words, &back);
    let response = respond::html(StatusCode::UNPROCESSABLE_ENTITY, body, arrival.https);
    Ok(Step::Stop(response))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_typed_is_the_id_or_the_last_word_of_the_path() {
        assert_eq!(expected("/tenants/{id}/restore", Some("acme")), "acme");
        assert_eq!(expected("/migrations/central", None), "central");
    }
}
