//! A one-time code within the last five minutes. [`check`] is for a form that shows its own
//! errors: a wrong code must not cost what was typed. `step_up` asks for the same on level Danger;
//! both try a code with [`try_code`], the only place that does it for an open session.

use std::sync::atomic::{AtomicBool, Ordering};

use laravel::db::Connection;

use super::{random, totp};
use crate::admin_console::audit_log;
use crate::admin_console::front::Arrival;
use crate::admin_console::settings::AdminSettings;
use crate::admin_console::store::audit::Outcome;
use crate::admin_console::store::factors;
use crate::admin_console::store::sessions::{self, Session};
use crate::secret::Secret;

/// Characters of a session id.
const ID_LENGTH: usize = 48;

/// What the form has to ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Need {
    Nothing,
    Code,
    /// No second factor on this server: only a new sign-in is fresh.
    SignIn,
}

pub(crate) fn need(session: &Session, now: i64) -> Need {
    if session.is_fresh(now) {
        Need::Nothing
    } else if laravel::config().section::<AdminSettings>().second_factor {
        Need::Code
    } else {
        Need::SignIn
    }
}

pub(crate) enum Fresh {
    /// Go on. With an id, the session has a new one: the response must set it, and must not show
    /// the old CSRF token.
    Yes(Option<Secret>),
    /// Why not, for the field.
    No(&'static str),
    /// The fifth wrong code: the session is gone.
    Ended,
}

/// What became of a code.
pub(super) enum Tried {
    /// Right. The session has this new id: the response must set it.
    Renewed(Secret),
    Wrong {
        /// That was the last try, and the session is gone.
        ended: bool,
    },
    /// No try was left, so the code was not looked at.
    NoneLeft,
}

impl Tried {
    /// The audit log's word for a refusal.
    pub(super) const fn reason(&self) -> &'static str {
        match self {
            Self::NoneLeft => "no tries left",
            Self::Renewed(_) | Self::Wrong { .. } => "code",
        }
    }
}

/// Takes one of the session's five tries, and only then looks at the code: codes sent at the same
/// moment cannot all be tried. The caller records a refusal.
pub(super) async fn try_code(
    arrival: &Arrival,
    conn: &Connection,
    session: &Session,
    code: &str,
) -> laravel::Result<Tried> {
    if !sessions::claim_try(conn, session).await? {
        return Ok(Tried::NoneLeft);
    }
    let step = match factors::find(conn, &session.operator).await? {
        Some(factor) => totp::matched_step(&factor.secret, &session.operator, code, arrival.now)?,
        None => None,
    };
    if let Some(step) = step {
        let id = Secret::new(random(ID_LENGTH)?);
        if renew(arrival, conn, session, &id, step).await? {
            return Ok(Tried::Renewed(id));
        }
    }
    let ended = sessions::end_if_spent(conn, session).await?;
    Ok(Tried::Wrong { ended })
}

/// Run after the `Origin`, CSRF and role checks.
pub(crate) async fn check(
    arrival: &Arrival,
    conn: &Connection,
    session: &Session,
    code: Option<&str>,
) -> laravel::Result<Fresh> {
    match need(session, arrival.now) {
        Need::Nothing => return Ok(Fresh::Yes(None)),
        Need::SignIn => return Ok(Fresh::No("Sign out and in again to do this.")),
        Need::Code => {}
    }
    // An empty field costs no try.
    let Some(code) = code.map(str::trim).filter(|code| !code.is_empty()) else {
        return Ok(Fresh::No("Enter the 6-digit code."));
    };
    let tried = try_code(arrival, conn, session, code).await?;
    let reason = tried.reason();
    let answer = match tried {
        Tried::Renewed(id) => return Ok(Fresh::Yes(Some(id))),
        Tried::Wrong { ended: true } => Fresh::Ended,
        Tried::Wrong { ended: false } | Tried::NoneLeft => {
            Fresh::No("The code was not accepted. Wait for the next one and enter that.")
        }
    };
    let pattern = arrival.route.pattern;
    let (actor, refused) = (&session.operator, Outcome::Refused);
    audit_log::request(
        conn,
        arrival,
        actor,
        "request.refused",
        pattern,
        refused,
        reason,
    )
    .await?;
    Ok(answer)
}

/// Claims the code and gives the session a new id, or neither.
async fn renew(
    arrival: &Arrival,
    conn: &Connection,
    session: &Session,
    id: &Secret,
    step: i64,
) -> laravel::Result<bool> {
    let refused = AtomicBool::new(false);
    let done = conn
        .transaction(async |_| {
            let renewed = factors::claim_step(conn, &session.operator, step).await?
                && sessions::renew(conn, &arrival.key, session, id, arrival.now).await?;
            if !renewed {
                refused.store(true, Ordering::Relaxed);
                return Err(laravel::Error::msg("step-up refused"));
            }
            let (actor, done) = (&session.operator, Outcome::Done);
            audit_log::request(conn, arrival, actor, "step_up", "", done, "").await
        })
        .await;
    match done {
        Ok(()) => Ok(true),
        Err(_) if refused.load(Ordering::Relaxed) => Ok(false),
        Err(error) => Err(error),
    }
}
