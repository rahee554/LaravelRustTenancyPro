//! The tenant scope every tenant-owned operation takes (ISO-SCOPE-001).
//!
//! A [`TenantScope`] is proof that a request, job or command was resolved to one servable tenant.
//! It can only be made from a [`TenantContext`], and a context is only made inside this crate by
//! the resolution path (`resolve_request`, `restore_tenant`) from a tenant the loader returned.
//! Request input never reaches a constructor: a client can name a tenant, but the name is looked up
//! first. The loader the application passes to that path is a trusted root: it is the
//! application's own tenant registry, and a loader that lies about a tenant's database can point
//! it anywhere, with or without this crate. Everything downstream of the loader is checked (id
//! match, servable status). There is no `Default`, no `Clone` and no constructor that takes a bare id or a
//! [`Tenant`] directly, so code that forgets the scope does not compile instead of running
//! unscoped.
//!
//! Tenant-owned operations take `&TenantScope` and read the id from it. The central database has
//! its own type, [`CentralScope`], which cannot be passed where a [`TenantScope`] is required and
//! whose constructor is private to the crate. A missing tenant is [`ScopeError::Missing`]; it never
//! becomes the central scope.

use std::fmt;

use crate::middleware::TenantContext;
use crate::tenant::{Tenant, TenantId, TenantStatus};

/// Why a [`TenantScope`] could not be made.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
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

/// Proof that work runs for one resolved, active tenant.
///
/// Tenant-owned operations take `&TenantScope`. The type has no unscoped variant, no `Default` and
/// no `Clone`, and its fields are private, so a scope cannot be copied out of the context it came
/// from or built by hand. The only public way in is [`TenantScope::of`] or
/// [`TenantScope::require`], from a [`TenantContext`] that the resolver made.
///
/// ```
/// use laravel_rust_tenancy_pro::scope::{ScopeError, TenantScope};
///
/// // A request that resolved to no tenant is an error, never an unscoped or central scope.
/// assert_eq!(TenantScope::require(None), Err(ScopeError::Missing));
/// ```
///
/// An unscoped call does not build: the scope argument is required (E0061).
///
/// ```compile_fail,E0061
/// let mailers = laravel_rust_tenancy_pro::mail::TenantMailers::new();
/// let message: laravel_rust_tenancy_pro::mail::Outgoing = todo!();
/// let _ = mailers.resolve(message);
/// ```
///
/// A bare tenant id is not a scope (E0308).
///
/// ```compile_fail,E0308
/// let id = laravel_rust_tenancy_pro::TenantId::new("acme").unwrap();
/// let mailers = laravel_rust_tenancy_pro::mail::TenantMailers::new();
/// let message: laravel_rust_tenancy_pro::mail::Outgoing = todo!();
/// let _ = mailers.resolve(&id, message);
/// ```
///
/// There is no `Default` (E0599).
///
/// ```compile_fail,E0599
/// let _ = laravel_rust_tenancy_pro::scope::TenantScope::default();
/// ```
///
/// There is no `Clone`, so a scope cannot be copied out of the context it came from (E0277).
///
/// ```compile_fail,E0277
/// fn must_be_clone<T: Clone>() {}
/// must_be_clone::<laravel_rust_tenancy_pro::scope::TenantScope>();
/// ```
///
/// The fields are private, so a scope cannot be built by hand (E0451).
///
/// ```compile_fail,E0451
/// let id = laravel_rust_tenancy_pro::TenantId::new("acme").unwrap();
/// let _ = laravel_rust_tenancy_pro::scope::TenantScope { id, shared: true };
/// ```
///
/// The fields cannot be read from outside either (E0616).
///
/// ```compile_fail,E0616
/// fn read(scope: &laravel_rust_tenancy_pro::scope::TenantScope) {
///     let _ = &scope.id;
/// }
/// ```
#[derive(Debug, PartialEq, Eq)]
pub struct TenantScope {
    id: TenantId,
    /// Whether the tenant's record says that its rows are in the shared database (ADR-0014).
    shared: bool,
}

impl TenantScope {
    /// The scope for the tenant a context resolved to. Only an active tenant is served.
    pub fn of(context: &TenantContext) -> Result<Self, ScopeError> {
        Self::for_tenant(context.tenant())
    }

    /// The scope for a lookup that may have found no context, such as a request-extension read. A
    /// missing context is an error, never the central scope.
    pub fn require(context: Option<&TenantContext>) -> Result<Self, ScopeError> {
        match context {
            Some(context) => Self::of(context),
            None => Err(ScopeError::Missing),
        }
    }

    /// Crate-private: a bare [`Tenant`] is not proof of resolution, because its fields are public.
    /// Only code that holds a registry- or loader-resolved tenant calls this.
    pub(crate) fn for_tenant(tenant: &Tenant) -> Result<Self, ScopeError> {
        if tenant.status.is_servable() {
            Ok(Self {
                id: tenant.id.clone(),
                shared: tenant.is_shared(),
            })
        } else {
            Err(ScopeError::NotServable {
                id: tenant.id.clone(),
                status: tenant.status,
            })
        }
    }

    /// For code of this crate that read the tenant's row itself and found it active. The mode of its
    /// database is not known, so the shared database refuses this scope.
    #[cfg(feature = "laravel")]
    pub(crate) fn of_active(id: TenantId) -> Self {
        Self { id, shared: false }
    }

    /// Whether the tenant was in the shared database when its record was read.
    #[cfg(feature = "postgres")]
    pub(crate) fn is_shared(&self) -> bool {
        self.shared
    }

    /// The tenant this scope belongs to.
    pub fn tenant_id(&self) -> &TenantId {
        &self.id
    }
}

/// The central database, named explicitly. A different type from [`TenantScope`], so central work
/// cannot be passed to a tenant-owned operation and tenant work cannot silently become central.
/// Its constructor is crate-private, so tenant request code cannot obtain it.
///
/// ```compile_fail,E0624
/// let _ = laravel_rust_tenancy_pro::scope::CentralScope::new();
/// ```
#[derive(Debug, PartialEq, Eq)]
pub struct CentralScope(());

impl CentralScope {
    /// Reserved for code that is central by design (the tenant registry, central migrations).
    #[allow(dead_code)]
    pub(crate) fn new() -> Self {
        Self(())
    }
}

/// A scope for tests, from an id, without a resolver. Its tenant has its own database.
#[cfg(test)]
pub(crate) fn scope_for_tests(id: &str) -> TenantScope {
    TenantScope {
        id: TenantId::new(id).expect("valid id"),
        shared: false,
    }
}

#[cfg(test)]
mod tests;
