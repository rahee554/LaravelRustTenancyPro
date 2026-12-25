//! What an impersonated session carries, and the decision whether it still works.

use std::collections::BTreeMap;

use laravel::auth::Authenticatable;
use laravel::session::Session;

use super::store::Row;
use crate::impersonation::{Purpose, SESSION_KEY};
use crate::tenant::Tenant;

/// An impersonation: who acts as whom, in which tenant, and until when.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Impersonation {
    /// Names this impersonation for [`SignIns::end`](super::SignIns::end). It signs nobody in.
    pub id: String,
    /// The tenant's id.
    pub tenant: String,
    /// The central user who acts, as your policy named them.
    pub actor: String,
    /// The tenant user they act as.
    pub user_id: String,
    /// The session stops working at this time, in Unix seconds.
    pub ends_at: i64,
}

impl Impersonation {
    /// The impersonation of a used row; `None` for a handoff or an unused token.
    pub(super) fn of_row(row: &Row) -> Option<Self> {
        let ends_at = row.session_ends_at?;
        (row.token.purpose == Purpose::Impersonation.as_str()).then(|| Self {
            id: row.token.selector.clone(),
            tenant: row.token.tenant_id.clone(),
            actor: row.token.started_by.clone(),
            user_id: row.token.user_id.clone(),
            ends_at,
        })
    }
}

/// The impersonation this session runs under, or `None` for an ordinary session. Use it to show a
/// banner, and to refuse what support staff must not do, such as changing the password:
///
/// ```ignore
/// if tenant_auth::current(&session).is_some() {
///     return Err(laravel::abort(403));
/// }
/// ```
#[must_use]
pub fn current(session: &Session) -> Option<Impersonation> {
    Mark::of(session).map(|mark| mark.shown)
}

/// The mark in the session: the impersonation it runs under.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Mark {
    pub(super) shown: Impersonation,
}

impl Mark {
    /// Marks the session. Call it after the sign-in.
    pub(super) fn put(session: &Session, shown: &Impersonation) {
        let mark = BTreeMap::from([
            ("id", shown.id.clone()),
            ("tenant", shown.tenant.clone()),
            ("actor", shown.actor.clone()),
            ("user", shown.user_id.clone()),
            ("ends_at", shown.ends_at.to_string()),
        ]);
        session.put(SESSION_KEY, mark);
    }

    /// The session's mark; `None` without one, and for one that cannot be read.
    pub(super) fn of(session: &Session) -> Option<Self> {
        let mut mark = session.get::<BTreeMap<String, String>>(SESSION_KEY)?;
        let mut take = |key: &str| mark.remove(key);
        Some(Self {
            shown: Impersonation {
                id: take("id")?,
                tenant: take("tenant")?,
                actor: take("actor")?,
                user_id: take("user")?,
                ends_at: take("ends_at")?.parse().ok()?,
            },
        })
    }

    /// Whether the user of this impersonation is the one signed in.
    pub(super) fn is_signed_in(&self, session: &Session) -> bool {
        is_signed_in(session, &self.shown.user_id)
    }
}

/// Where [`is_user`] writes an id for a moment. It is never saved with the session.
const PROBE: &str = "_tenancy_user_id";

/// Whether the user the framework's session guard signed in has exactly the id `approved`. The
/// guard keeps the id under `_auth.web.id` (`laravel-rust-http-0.5.0/src/auth/guard.rs`).
pub(super) fn is_signed_in(session: &Session, approved: &str) -> bool {
    id_at(session, "_auth.web.id").as_deref() == Some(approved)
}

/// Whether this user's own id is written exactly as `approved`. A lookup may be more lenient than
/// that: it may find user 9 for `09` or `+9`, or `Ann` for `ann`. Whoever approved `09` did not
/// approve user 9. The id is compared as the session guard would store it.
pub(super) fn is_user<U: Authenticatable>(session: &Session, user: &U, approved: &str) -> bool {
    session.put(PROBE, user.auth_id());
    let own = id_at(session, PROBE);
    session.forget(PROBE);
    own.as_deref() == Some(approved)
}

/// The id at `path` as plain text: a JSON string without its quotes, anything else as JSON. `None`
/// when there is none.
fn id_at(session: &Session, path: &str) -> Option<String> {
    let all = session.all();
    let mut keys = path.split('.');
    let first = all.get(keys.next()?)?;
    let id = keys.try_fold(first, |value, key| value.get(key))?;
    if id.is_null() {
        return None;
    }
    Some(id.as_str().map_or_else(|| id.to_string(), str::to_owned))
}

/// Whether an impersonated session may go on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Standing {
    /// It may.
    Live,
    /// Its time is over and nobody recorded the end yet.
    Expired,
    /// It was ended, or the central record is not about this session.
    Over,
}

/// Decides from the central record, never from the session alone: ending the record ends the
/// session at its next request.
pub(super) fn standing(
    found: Option<&Row>,
    shown: &Impersonation,
    tenant: &Tenant,
    now: i64,
) -> Standing {
    let Some(row) = found else {
        return Standing::Over;
    };
    let token = &row.token;
    let same_database = token
        .tenant_identity
        .as_deref()
        .is_none_or(|bound| bound == tenant.database.name.as_str());
    let own = Impersonation::of_row(row).as_ref() == Some(shown)
        && token.tenant_id == tenant.id.as_str()
        && same_database;
    if !own || token.consumed_at.is_none() || row.ended_at.is_some() {
        Standing::Over
    } else if shown.ends_at <= now {
        Standing::Expired
    } else {
        Standing::Live
    }
}
