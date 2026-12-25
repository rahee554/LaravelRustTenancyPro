//! Checks 6 to 9 of ADR-0013 section 2 and the dispatch to a handler.
//!
//! Until a live link or session is found the console says nothing: every failure, a database
//! error included, steps aside.

use std::time::Duration;

use laravel::db::{Connection, col};
use laravel::http::{Method, Request, Response};

use super::actions;
use super::audit_log;
use super::auth::{csrf, keys, redeem, sign_out, step_up};
use super::directory::role_of;
use super::front::Arrival;
use super::pages::{self, assets, sign_in};
use super::params;
use super::respond;
use super::role::AdminRole;
use super::routes::{Access, CheckLevel, Handler, PREFIX};
use super::settings::AdminSettings;
use super::store::audit::Outcome;
use super::store::sessions::{self, Session};
use super::store::sign_ins::{self, SignIn};
#[cfg(feature = "central-console")]
use super::test_page;
use crate::backend::TenancyBackend;
use crate::domain::Domain;

/// A console request may not run longer: the framework's route limit does not apply to it.
const HANDLER_LIMIT: Duration = Duration::from_secs(30);

/// What the middleware does next.
pub(crate) enum Answer {
    Response(Response),
    /// Hand the request to the application, as if there were no console.
    StepAside,
}

/// What got the request in.
enum Entered {
    /// `stored` is the selector as the table holds it.
    Link {
        selector: String,
        stored: String,
        link: SignIn,
    },
    /// A used or burnt link posted again: it is answered like a wrong value.
    Spent {
        selector: String,
    },
    Session {
        session: Session,
        role: AdminRole,
    },
}

/// Admits or steps aside, then runs the route's handler.
pub(crate) async fn answer(arrival: &Arrival, request: &mut Request) -> Answer {
    let (conn, entered) = match admit(arrival, request).await {
        Ok(Some(admitted)) => admitted,
        Ok(None) => return Answer::StepAside,
        Err(error) => {
            audit_log::log_failure("admission", &error);
            return Answer::StepAside;
        }
    };
    let work = run(arrival, &conn, entered, request);
    match laravel::task::timeout(HANDLER_LIMIT, work).await {
        Ok(Ok(answer)) => answer,
        Ok(Err(error)) | Err(error) => {
            audit_log::log_failure(arrival.route.pattern, &error);
            Answer::Response(respond::failed(arrival.https))
        }
    }
}

/// Check 6 (a live link or session) and check 8 (no tenant owns the host).
async fn admit(
    arrival: &Arrival,
    request: &Request,
) -> laravel::Result<Option<(Connection, Entered)>> {
    let conn = super::central()?;
    let entered = match arrival.route.access {
        Access::Link => {
            let Some(selector) = arrival.param.clone() else {
                return Ok(None);
            };
            let stored = keys::stored_selector(&arrival.key, &selector);
            match sign_ins::find_live(&conn, &stored, arrival.now).await? {
                Some(link) => Entered::Link {
                    selector,
                    stored,
                    link,
                },
                None if arrival.route.method == Method::POST
                    && sign_ins::is_unexpired(&conn, &stored, arrival.now).await? =>
                {
                    Entered::Spent { selector }
                }
                None => return Ok(None),
            }
        }
        Access::Session(_) => {
            let Some(id) = request.cookie(respond::COOKIE) else {
                return Ok(None);
            };
            let idle = seconds(laravel::config().section::<AdminSettings>().idle);
            let found = sessions::find(&conn, &arrival.key, &id, arrival.now, idle).await?;
            let Some(session) = found else {
                return Ok(None);
            };
            let Some(role) = role_of(&session.operator).await? else {
                return Ok(None);
            };
            Entered::Session { session, role }
        }
    };
    if tenant_owns(&conn, &arrival.host).await? {
        tracing::error!("a tenant owns the admin console's host; the console does not answer");
        return Ok(None);
    }
    Ok(Some((conn, entered)))
}

/// Whether a tenant has `host` as a domain: then the console's cookie would be a tenant's to set.
pub(crate) async fn tenant_owns(conn: &Connection, host: &str) -> laravel::Result<bool> {
    // A host that is no valid domain cannot resolve to a tenant.
    let Ok(domain) = Domain::parse(host) else {
        return Ok(false);
    };
    if let Ok(backend) = laravel::resolve::<dyn TenancyBackend>().await {
        return match backend.tenant_for_domain(&domain).await {
            Ok(owner) => Ok(owner.is_some()),
            Err(error) => Err(laravel::Error::msg(error.to_string())),
        };
    }
    let row = conn
        .table("domains")
        .select(["tenant_id"])
        .filter(col("domain").eq(domain.as_str()))
        .first::<(String,)>()
        .await?;
    Ok(row.is_some())
}

/// A setting in seconds as the stores count time.
pub(crate) fn seconds(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// Check 7 (the change checks), check 9 (role), then the handler.
async fn run(
    arrival: &Arrival,
    conn: &Connection,
    entered: Entered,
    request: &mut Request,
) -> laravel::Result<Answer> {
    let route = arrival.route;
    if route.level != CheckLevel::Read {
        let refused = match &entered {
            _ if !csrf::same_origin(arrival, request) => Some("origin"),
            Entered::Session { session, .. }
                if !csrf::token(session, request, csrf::limit_of(route.handler)).await =>
            {
                Some("csrf")
            }
            _ => None,
        };
        if let Some(reason) = refused {
            return Ok(refuse(arrival, conn, &entered, reason).await);
        }
    }
    let response = match entered {
        Entered::Spent { selector } => sign_in::wrong(arrival, &selector),
        Entered::Link {
            selector,
            stored,
            link,
        } => match route.handler {
            Handler::SignInPage => sign_in::page(arrival, &selector),
            Handler::SignInStyle => assets::style(arrival.https),
            Handler::SignInScript => assets::script(arrival.https),
            Handler::SignInIcon => assets::icon(arrival.https),
            Handler::SignIn => {
                return redeem::submit(arrival, conn, &selector, &stored, &link, request).await;
            }
            _ => return Ok(Answer::StepAside),
        },
        Entered::Session { session, role } => {
            if let Access::Session(least) = route.access
                && role < least
            {
                let entered = Entered::Session { session, role };
                return Ok(refuse(arrival, conn, &entered, "role").await);
            }
            // A page polling a job must not keep the session alive.
            let polled = route.handler.is_background()
                || matches!(route.handler, Handler::Job | Handler::NewTenantRun)
                    && params::get(&arrival.query, "poll").is_some();
            if !polled {
                sessions::touch(conn, &session, arrival.now).await?;
            }
            let mut renewed = None;
            if matches!(route.level, CheckLevel::Confirm | CheckLevel::Danger) {
                match step_up::pass(arrival, conn, &session, request).await? {
                    step_up::Step::Go { id } => renewed = id,
                    step_up::Step::Stop(response) => return Ok(Answer::Response(response)),
                }
            }
            let done = handle(arrival, conn, &session, role, request).await;
            let Some(id) = renewed else {
                return done;
            };
            // Whatever became of it, the browser gets the session's new id.
            match done {
                Ok(Answer::Response(response)) => respond::with_session(response, &id),
                Ok(Answer::StepAside) => return Ok(Answer::StepAside),
                Err(error) => {
                    audit_log::log_failure(route.pattern, &error);
                    respond::with_session(respond::failed(arrival.https), &id)
                }
            }
        }
    };
    Ok(Answer::Response(response))
}

/// The handler of an admitted request that has passed every check.
async fn handle(
    arrival: &Arrival,
    conn: &Connection,
    session: &Session,
    role: AdminRole,
    request: &mut Request,
) -> laravel::Result<Answer> {
    let route = arrival.route;
    let response = match route.handler {
        #[cfg(feature = "central-console")]
        Handler::Test(call) => {
            test_page::answer(arrival, conn, session, role, call, request).await?
        }
        Handler::SignOut => return sign_out::submit(arrival, conn, session).await,
        Handler::Home => respond::redirect(&format!("{PREFIX}/tenants"), arrival.https),
        Handler::Style => assets::style(arrival.https),
        Handler::Script => assets::script(arrival.https),
        Handler::Icon => assets::icon(arrival.https),
        _ if route.method == Method::POST => {
            match actions::submit(arrival, conn, session, role, request).await? {
                Some(response) => response,
                None => return Ok(Answer::StepAside),
            }
        }
        _ => match pages::show(arrival, conn, session, role).await? {
            Some(page) => page,
            None => return Ok(Answer::StepAside),
        },
    };
    Ok(Answer::Response(response))
}

/// The 403 answer, audited. The refusal stands even when the audit row cannot be written.
async fn refuse(arrival: &Arrival, conn: &Connection, entered: &Entered, reason: &str) -> Answer {
    let actor = match entered {
        Entered::Link { link, .. } => link.operator.as_str(),
        Entered::Spent { .. } => "link",
        Entered::Session { session, .. } => session.operator.as_str(),
    };
    if let Err(error) = record_refusal(arrival, conn, entered, actor, reason).await {
        audit_log::log_failure("audit", &error);
    }
    Answer::Response(respond::forbidden(arrival.https))
}

/// Writes the refusal down. Without a session anybody who has a link's address can be refused
/// again and again, so those rows are bounded.
async fn record_refusal(
    arrival: &Arrival,
    conn: &Connection,
    entered: &Entered,
    actor: &str,
    reason: &str,
) -> laravel::Result<()> {
    let session = matches!(entered, Entered::Session { .. });
    if !session && !audit_log::may_refuse(conn, actor, arrival.now).await? {
        return Ok(());
    }
    audit_log::request(
        conn,
        arrival,
        actor,
        "request.refused",
        arrival.route.pattern,
        Outcome::Refused,
        reason,
    )
    .await
}
