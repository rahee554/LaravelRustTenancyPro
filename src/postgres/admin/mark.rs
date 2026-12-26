//! Who made a tenant database or role. The comment on it is the mark: the tenant and a number
//! derived from the random placeholder password of its row, so another installation's create of
//! the same name is told apart. Between `CREATE DATABASE` and the comment the same number is the
//! database's connection limit. Only a database owned by the admin role counts (ADR-0015).

use laravel::db::Connection;
use sha2::{Digest, Sha256};

use super::rows;
use crate::backend::{BackendError, BackendResult};
use crate::postgres::comment_mark::{has_proof, with_proof};
use crate::secret::Secret;
use crate::tenant::TenantId;

/// `owned:open:connection limit:comment` of database `$1`: no row when there is no such database.
/// The comment is last because it may hold the separator.
const DATABASE_FOUND: &str = "SELECT pg_catalog.concat_ws(':', \
     (pg_catalog.pg_get_userbyid(d.datdba) = current_user)::pg_catalog.int4, \
     d.datallowconn::pg_catalog.int4, d.datconnlimit, \
     COALESCE(pg_catalog.shobj_description(d.oid, 'pg_database'), '')) \
     FROM pg_catalog.pg_database d WHERE d.datname = $1::text";

/// What the server says about a tenant database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DatabaseState {
    Missing,
    /// Carries this tenant's mark: this package made it for this tenant.
    Ours,
    /// This tenant's unfinished create made it and stopped before the mark.
    Unsealed,
    /// Anything else. Never adopted, never dropped.
    Unmarked,
}

/// What the tenant's row lets this installation claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Claim {
    /// The create is unfinished: only the mark with this proof. `None` claims nothing.
    Unfinished(Option<i32>),
    /// The row is finished and its placeholder is gone: the mark with any proof.
    Finished,
}

impl Claim {
    /// Whether `comment` is the mark `base` as this claim accepts it.
    pub(super) fn covers(self, comment: &str, base: &str) -> bool {
        match self {
            Self::Unfinished(proof) => proof.is_some_and(|p| comment == with_proof(base, p)),
            Self::Finished => has_proof(comment, base),
        }
    }
}

/// The comment on the database of `tenant`, without the proof.
fn base(tenant: &str) -> String {
    format!("laravel-rust-tenancy-pro:tenant:{tenant}")
}

/// The comment this package puts on a tenant's database.
pub(super) fn mark(tenant: &str, proof: i32) -> String {
    with_proof(&base(tenant), proof)
}

/// Only a row that says its create is finished accepts any proof; no row claims nothing.
fn claim_of(row: Option<(bool, Option<Secret>)>) -> Claim {
    match row {
        Some((false, _)) => Claim::Finished,
        Some((true, password)) => Claim::Unfinished(password.map(|p| proof_limit(&p))),
        None => Claim::Unfinished(None),
    }
}

/// What the row of `tenant` in the central tables claims now.
pub(super) async fn claim(central: &Connection, tenant: &str) -> BackendResult<Claim> {
    let Ok(id) = TenantId::new(tenant) else {
        return Ok(Claim::Unfinished(None));
    };
    Ok(claim_of(rows::create_state(central, &id).await?))
}

/// The connection limit a create gives its database until the mark is written. It is far above
/// any real limit, so no operator sets it by chance.
pub(super) fn proof_limit(placeholder: &Secret) -> i32 {
    let digest = Sha256::new()
        .chain_update(b"laravel-rust-tenancy-pro:database:")
        .chain_update(placeholder.expose().as_bytes())
        .finalize();
    let mut first = [0_u8; 4];
    first.copy_from_slice(&digest[..4]);
    let part = u32::from_be_bytes(first) % 1_000_000_000;
    1_000_000_000 + i32::try_from(part).unwrap_or(0)
}

/// `found` is the answer of [`DATABASE_FOUND`].
pub(super) fn classify(found: Option<&str>, tenant: &str, claim: Claim) -> DatabaseState {
    let Some(found) = found else {
        return DatabaseState::Missing;
    };
    let mut parts = found.splitn(4, ':');
    let (Some("1"), Some(open), Some(limit), Some(comment)) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return DatabaseState::Unmarked;
    };
    let unsealed = comment.is_empty()
        && open == "0"
        && matches!(claim, Claim::Unfinished(Some(p)) if limit == p.to_string());
    if claim.covers(comment, &base(tenant)) {
        DatabaseState::Ours
    } else if unsealed {
        DatabaseState::Unsealed
    } else {
        DatabaseState::Unmarked
    }
}

/// `server` is the hardened admin connection, `central` the connection of the central tables.
pub(super) async fn database_state(
    server: &Connection,
    central: &Connection,
    database: &str,
    tenant: &str,
) -> BackendResult<DatabaseState> {
    state_for(server, database, tenant, claim(central, tenant).await?).await
}

/// [`database_state`] for a caller that knows what it may claim.
pub(super) async fn state_for(
    server: &Connection,
    database: &str,
    tenant: &str,
    claim: Claim,
) -> BackendResult<DatabaseState> {
    let found = server
        .query(DATABASE_FOUND)
        .bind(database)
        .use_write_connection()
        .scalar::<String>()
        .await
        .map_err(|_| BackendError::new("checking for the tenant database failed"))?;
    Ok(classify(found.as_deref(), tenant, claim))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(owned: u8, open: u8, limit: i32, comment: &str) -> String {
        format!("{owned}:{open}:{limit}:{comment}")
    }

    #[test]
    fn only_an_owned_database_with_this_tenants_mark_is_ours() {
        let own = mark("acme", 7);
        let state = |f: String| classify(Some(&f), "acme", Claim::Finished);
        assert_eq!(
            classify(None, "acme", Claim::Finished),
            DatabaseState::Missing
        );
        assert_eq!(state(found(1, 1, -1, &own)), DatabaseState::Ours);
        assert_eq!(state(found(1, 0, 7, &own)), DatabaseState::Ours);
        assert_eq!(state(found(0, 1, -1, &own)), DatabaseState::Unmarked);
        for other in [
            "",
            "something",
            "laravel-rust-tenancy-pro:tenant:acme",
            "laravel-rust-tenancy-pro:tenant:acme:x",
            &mark("acme2", 7),
            &mark("other", 7),
        ] {
            assert_eq!(state(found(1, 1, -1, other)), DatabaseState::Unmarked);
        }
        assert_eq!(state("garbage".to_owned()), DatabaseState::Unmarked);
    }

    #[test]
    fn an_unfinished_create_accepts_only_its_own_proof() {
        let claim = Claim::Unfinished(Some(7));
        let state = |comment: &str, claim| classify(Some(&found(1, 1, -1, comment)), "acme", claim);
        assert_eq!(state(&mark("acme", 7), claim), DatabaseState::Ours);
        assert_eq!(state(&mark("acme", 8), claim), DatabaseState::Unmarked);
        assert_eq!(
            state(&mark("acme", 7), Claim::Unfinished(None)),
            DatabaseState::Unmarked
        );
    }

    #[test]
    fn an_unmarked_database_is_ours_only_with_the_proof_of_this_create() {
        let limit = proof_limit(&Secret::new("placeholder-a"));
        assert!((1_000_000_000..2_000_000_000).contains(&limit));
        assert_ne!(limit, proof_limit(&Secret::new("placeholder-b")));
        let claim = Claim::Unfinished(Some(limit));
        let state = |f: String, claim| classify(Some(&f), "acme", claim);
        let good = found(1, 0, limit, "");
        assert_eq!(state(good.clone(), claim), DatabaseState::Unsealed);
        assert_eq!(state(good, Claim::Finished), DatabaseState::Unmarked);
        for bad in [
            found(0, 0, limit, ""),
            found(1, 1, limit, ""),
            found(1, 0, -1, ""),
            found(1, 0, limit + 1, ""),
            found(1, 0, limit, "someone else"),
        ] {
            assert_eq!(state(bad, claim), DatabaseState::Unmarked);
        }
    }

    #[test]
    fn a_missing_row_claims_nothing() {
        assert_eq!(claim_of(None), Claim::Unfinished(None));
        assert_eq!(claim_of(Some((false, None))), Claim::Finished);
        assert_eq!(claim_of(Some((true, None))), Claim::Unfinished(None));
        let found = found(1, 1, -1, &mark("acme", 7));
        assert_eq!(
            classify(Some(&found), "acme", claim_of(None)),
            DatabaseState::Unmarked
        );
    }

    #[test]
    fn the_lookup_names_the_catalog() {
        assert!(DATABASE_FOUND.contains("$1"));
        assert!(DATABASE_FOUND.contains("pg_catalog.pg_database"));
    }
}
