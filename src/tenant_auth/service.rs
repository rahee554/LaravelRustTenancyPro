//! `SignIns`: issues links, redeems them, and ends impersonations. All its queries name the central
//! connection, so they work the same inside a tenant's request.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use laravel::Error;
use laravel::db::{self, Connection};

use super::mark::Impersonation;
use super::path::{PREFIX, same_tenant_path, tenant_address};
use super::store::{self, Row};
use crate::backend::BoxFuture;
use crate::handoff;
use crate::impersonation::{
    FinalizeError, IssueRequest, Purpose, RedeemRequest, Refusal, StoredToken, accept, audit,
    finalize_redeem, token,
};
use crate::logging::Redactor;
use crate::secret::Secret;
use crate::tenant::{Tenant, TenantId};

/// The session guard name on every token. The framework has one session guard per application and
/// keeps it under this name.
pub const GUARD: &str = "web";

/// The longest user id or actor the table holds.
const MAX_NAME: usize = 191;

/// Finds a user of the tenant whose request this is.
pub(super) type FindUser<U> =
    Arc<dyn Fn(String) -> BoxFuture<'static, laravel::Result<Option<U>>> + Send + Sync>;

/// A redeemed token: whom to sign in, and the impersonation when it is one.
pub(super) struct Redeemed<U> {
    pub(super) user: U,
    /// The id on the token: exactly the one that was approved.
    pub(super) user_id: String,
    pub(super) redirect: String,
    pub(super) impersonation: Option<Impersonation>,
}

/// The one-time sign-ins of the application. [`TenancySignInProvider`](super::TenancySignInProvider)
/// registers it; get it with `laravel::resolve::<SignIns>()` or `Inject<SignIns>`.
#[derive(Clone, Debug)]
pub struct SignIns {
    session_seconds: i64,
}

impl SignIns {
    pub(super) fn new(longest_session: Duration) -> Self {
        Self {
            session_seconds: i64::try_from(longest_session.as_secs()).unwrap_or(i64::MAX),
        }
    }

    /// Issues a one-time link and returns it. `request` comes from
    /// [`IssueRequest::new`] or [`handoff::request`], both with the guard [`GUARD`]; `tenant` is the
    /// tenant it was approved for, freshly loaded; `address` is where that tenant is served, such
    /// as `https://acme.example.com`.
    ///
    /// The token stands behind a `#`, so the browser sends it to no server and it is in no access
    /// log. The link still signs in whoever opens it first: send the browser to it, do not log it.
    ///
    /// # Errors
    ///
    /// When the request is refused (a suspended tenant, a redirect that leaves the tenant), was
    /// approved for another tenant or guard, or the central database fails.
    pub async fn issue(
        &self,
        request: IssueRequest,
        tenant: &Tenant,
        address: &str,
    ) -> laravel::Result<Secret> {
        let address = tenant_address(address)?;
        let request = request.bound_to_identity(tenant.database.name.as_str());
        let now = now();
        let issued = token::issue(&request, now).await?;
        let row = &issued.row;
        if row.tenant_id != tenant.id.as_str() || !tenant.status.is_servable() {
            return Err(Error::msg("the sign-in was not approved for this tenant"));
        }
        if row.guard != GUARD {
            return Err(Error::msg("the sign-in must use the session guard `web`"));
        }
        if !same_tenant_path(&row.redirect_path) {
            return Err(Error::msg("the redirect must be a path on the tenant"));
        }
        if row.user_id.len() > MAX_NAME || row.started_by.len() > MAX_NAME {
            return Err(Error::msg("the user id or the actor is too long"));
        }
        store::insert(&central()?, row, now).await?;
        Ok(Secret::new(format!(
            "{address}{PREFIX}/{}#{}",
            route_of(&row.purpose),
            issued.secret.expose()
        )))
    }

    /// The impersonations of this tenant that are running now, oldest first.
    ///
    /// # Errors
    ///
    /// When the central database fails.
    pub async fn live(&self, tenant: &TenantId) -> laravel::Result<Vec<Impersonation>> {
        let rows = store::live(&central()?, tenant, now()).await?;
        Ok(rows.iter().filter_map(Impersonation::of_row).collect())
    }

    /// Ends an impersonation from the central side; `by` says who did it. The session stops at its
    /// next request. False when there is none with this id in this tenant, or it had ended.
    ///
    /// # Errors
    ///
    /// When the central database fails, or `by` is empty or longer than 191 bytes.
    pub async fn end(&self, id: &str, tenant: &TenantId, by: &str) -> laravel::Result<bool> {
        if by.trim().is_empty() || by.len() > MAX_NAME {
            return Err(Error::msg(
                "say in 1 to 191 bytes who ends the impersonation",
            ));
        }
        let conn = central()?;
        let Some(row) = store::find(&conn, id).await? else {
            return Ok(false);
        };
        let now = now();
        let ended = store::end(&conn, id, tenant, by, now).await?;
        if ended {
            let (actor, user) = (&row.token.started_by, &row.token.user_id);
            audit::record_stop(tenant, actor, user, now, &Redactor::default(), log);
        }
        Ok(ended)
    }

    /// The central record of this impersonation.
    pub(super) async fn record(&self, id: &str) -> laravel::Result<Option<Row>> {
        store::find(&central()?, id).await
    }

    /// Checks a presented token and uses it up. In this order: the token is right for this request,
    /// the redirect stays on the tenant, the user exists, and only then the one update that uses
    /// the token. An impersonation's start is in the central record before anyone is signed in.
    pub(super) async fn redeem<U>(
        &self,
        request: &RedeemRequest<'_>,
        presented: &str,
        find: &FindUser<U>,
    ) -> laravel::Result<Result<Redeemed<U>, Refusal>> {
        let conn = central()?;
        let parsed = token::parse(presented);
        let found = match parsed {
            Some((selector, _)) => store::find(&conn, selector).await?.map(|row| row.token),
            None => None,
        };
        let matches = match (parsed, &found) {
            (Some((_, verifier)), Some(row)) => token::verify(verifier, &row.verifier_hash).await,
            _ => false,
        };
        let checked = match request.purpose {
            Purpose::Impersonation => accept(request, presented, found.as_ref(), matches).map(Some),
            Purpose::Handoff => {
                handoff::redeem(request, presented, found.as_ref(), matches).map(|()| None)
            }
        };
        let accepted = match checked {
            Ok(accepted) => accepted,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let Some(row) = &found else {
            return Ok(Err(Refusal::UnknownToken));
        };
        if !same_tenant_path(&row.redirect_path) {
            return Ok(Err(Refusal::BadRedirect));
        }
        let Some(user) = find(row.user_id.clone()).await? else {
            return Ok(Err(Refusal::UserMissing));
        };
        let ends_at = accepted
            .is_some()
            .then(|| request.now.saturating_add(self.session_seconds));
        let marked = store::mark_used(&conn, row, request.now, ends_at).await?;
        let impersonation = match accepted {
            None if marked => {
                tracing::info!(tenant = %row.tenant_id, user = ?row.user_id, "handoff.completed");
                None
            }
            None => return Ok(Err(Refusal::Used)),
            Some(accepted) => {
                let sink = |line: &str| -> laravel::Result<()> {
                    log(line);
                    Ok(())
                };
                match finalize_redeem(accepted, marked, request.now, &Redactor::default(), sink) {
                    Ok(_) => running(row, ends_at),
                    Err(FinalizeError::Refused(refusal)) => return Ok(Err(refusal)),
                    Err(FinalizeError::Audit(error)) => return Err(error),
                }
            }
        };
        Ok(Ok(Redeemed {
            user,
            user_id: row.user_id.clone(),
            redirect: row.redirect_path.clone(),
            impersonation,
        }))
    }
}

fn running(token: &StoredToken, session_ends_at: Option<i64>) -> Option<Impersonation> {
    Impersonation::of_row(&Row {
        token: token.clone(),
        session_ends_at,
        ended_at: None,
    })
}

/// Writes one audit line. Lines hold no token, selector or hash.
fn log(line: &str) {
    tracing::info!("{line}");
}

/// The route that redeems tokens of this purpose.
fn route_of(purpose: &str) -> &'static str {
    if purpose == Purpose::Handoff.as_str() {
        "handoff"
    } else {
        "impersonate"
    }
}

/// The central connection, by its configured name. Outside a tenant the default connection does not
/// exist, and inside one it is the tenant's.
pub(super) fn central() -> laravel::Result<Connection> {
    db::connection(&laravel::config().database.default)
}

/// Unix seconds. A clock before 1970 gives the largest time, at which every token has expired.
pub(super) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|time| i64::try_from(time.as_secs()).ok())
        .unwrap_or(i64::MAX)
}
