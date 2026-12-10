//! The tenant scope every tenant-owned operation takes (ISO-SCOPE-001).
//!
//! A [`TenantScope`] can only be made in three ways: from a resolved tenant that is active
//! ([`TenantScope::for_tenant`]), from a lookup that may have found nothing
//! ([`TenantScope::require`], which turns "nothing" into an error), or explicitly for the central
//! database ([`TenantScope::central`]). There is no constructor that yields "no tenant" silently,
//! and no `Default`, so code that forgets the scope does not compile instead of running unscoped.

use std::fmt;

use crate::tenant::{Tenant, TenantId, TenantStatus};

/// Why a [`TenantScope`] could not be made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScopeError {
    /// No tenant was resolved. Fails closed: it never falls back to the central scope.
    Missing,
    /// The tenant exists but is not active, so it serves nothing.
    NotServable {
        /// The tenant that was refused.
        id: TenantId,
        /// Its status.
        status: TenantStatus,
    },
}

impl fmt::Display for ScopeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => f.write_str("no tenant resolved; refusing to run unscoped"),
            Self::NotServable { id, status } => {
                write!(f, "tenant `{id}` is {status:?} and serves nothing")
            }
        }
    }
}

impl std::error::Error for ScopeError {}

/// Which database a piece of work belongs to. Private variants: the only ways in are the
/// constructors below.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Scope {
    Tenant(TenantId),
    Central,
}

/// Proof that work runs for one tenant, or explicitly for the central database.
///
/// Tenant-owned operations take `&TenantScope`. The type has no unscoped variant and no `Default`.
///
/// An unscoped call does not build: the scope argument is required (E0061).
///
/// ```compile_fail,E0061
/// fn lookup(_scope: &af_multitenancy::scope::TenantScope) {}
/// lookup();
/// ```
///
/// There is no `Default`, so a scope cannot be made without a constructor (E0599).
///
/// ```compile_fail,E0599
/// let _ = af_multitenancy::scope::TenantScope::default();
/// ```
///
/// The field is private, so a scope cannot be built by hand (E0603 for the private type).
///
/// ```compile_fail,E0603
/// let _ = af_multitenancy::scope::TenantScope(af_multitenancy::scope::Scope::Central);
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TenantScope(Scope);

impl TenantScope {
    /// The scope for a resolved tenant. Only an active tenant is served.
    pub fn for_tenant(tenant: &Tenant) -> Result<Self, ScopeError> {
        if tenant.status.is_servable() {
            Ok(Self(Scope::Tenant(tenant.id.clone())))
        } else {
            Err(ScopeError::NotServable {
                id: tenant.id.clone(),
                status: tenant.status,
            })
        }
    }

    /// The scope for a lookup that may have found no tenant. A missing tenant is an error, never
    /// the central scope.
    pub fn require(tenant: Option<&Tenant>) -> Result<Self, ScopeError> {
        match tenant {
            Some(tenant) => Self::for_tenant(tenant),
            None => Err(ScopeError::Missing),
        }
    }

    /// The central database, named explicitly. Use it only for work that is central by design
    /// (the tenant registry, central migrations), never as a fallback.
    pub fn central() -> Self {
        Self(Scope::Central)
    }

    /// The tenant this scope belongs to, or `None` for the central scope.
    pub fn tenant_id(&self) -> Option<&TenantId> {
        match &self.0 {
            Scope::Tenant(id) => Some(id),
            Scope::Central => None,
        }
    }

    /// Whether this is the central scope.
    pub fn is_central(&self) -> bool {
        matches!(self.0, Scope::Central)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secret::Secret;
    use crate::tenant::{DatabaseName, TenantDatabase};

    fn tenant(id: &str, status: TenantStatus) -> Tenant {
        Tenant {
            id: TenantId::new(id).expect("valid id"),
            status,
            database: TenantDatabase {
                host: "db.internal".to_owned(),
                name: DatabaseName::new(format!("tenant_{id}")).expect("valid name"),
                username: "u".to_owned(),
                password: Secret::new("p"),
            },
        }
    }

    #[test]
    fn an_active_tenant_gets_its_own_scope() {
        let scope = TenantScope::for_tenant(&tenant("acme", TenantStatus::Active)).unwrap();
        assert_eq!(scope.tenant_id().map(TenantId::as_str), Some("acme"));
        assert!(!scope.is_central());
    }

    #[test]
    fn a_missing_tenant_is_an_error_never_the_central_scope() {
        assert_eq!(TenantScope::require(None), Err(ScopeError::Missing));
    }

    #[test]
    fn every_non_active_tenant_is_refused() {
        for status in [
            TenantStatus::Inactive,
            TenantStatus::Suspended,
            TenantStatus::Blocked,
        ] {
            let err = TenantScope::require(Some(&tenant("acme", status))).unwrap_err();
            assert!(matches!(err, ScopeError::NotServable { status: s, .. } if s == status));
        }
    }

    #[test]
    fn central_is_only_reached_by_name() {
        let scope = TenantScope::central();
        assert!(scope.is_central());
        assert_eq!(scope.tenant_id(), None);
    }

    #[test]
    fn a_tenant_scope_never_equals_the_central_scope() {
        let tenant_scope =
            TenantScope::require(Some(&tenant("acme", TenantStatus::Active))).unwrap();
        assert_ne!(tenant_scope, TenantScope::central());
    }
}
