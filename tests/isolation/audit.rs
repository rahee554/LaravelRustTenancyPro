//! Audit of the tenant-context trust boundary (ISO-TEST-001).
//!
//! Question: can downstream code mint a `TenantContext` or `TenantScope` for an arbitrary
//! `Tenant` and bypass resolution?
//!
//! Answer, from the source:
//! - `TenantContext::new(Arc<Tenant>)` is `pub(crate)`. Downstream code cannot call it.
//!   `tests/ui/hand_built_context.rs` proves the call is refused (E0624). `TenantContext`'s field
//!   is private too, so a tuple-struct literal is refused: `tests/ui/context_tuple_private.rs`.
//! - `TenantScope::for_tenant(&Tenant)` is `pub(crate)`, and `TenantScope` has a private field.
//!   `tests/ui/hand_built_tenant.rs` proves the scope cannot be built from a bare `Tenant`.
//! - The only public constructors of a context are `resolve_request` (feature `laravel`) and
//!   `run_in_tenant` (`restore_tenant` is crate-private). It takes a loader closure or trait object. The crate
//!   trusts that loader (`scope.rs` module docs). It checks what the loader returns: the id must
//!   equal the requested id, and the status must be servable. Those checks are what these tests
//!   pin down.
//! - `Tenant`'s fields are public, so a caller can build a `Tenant` by hand. It becomes a scope
//!   only through a loader, and the loader is the application's own tenant registry. A loader
//!   that returns a wrong record for the right id is outside this crate's trust boundary. It is
//!   documented, not a bypass of resolution.
//!
//! No bypass was found. The tests below prove the id and status checks hold through the public
//! path.

use std::cell::Cell;
use std::convert::Infallible;

use laravel_rust_tenancy_pro::queue::{JobPolicy, JobRefusal, run_in_tenant};
use laravel_rust_tenancy_pro::scope::TenantScope;
use laravel_rust_tenancy_pro::{Tenant, TenantId, TenantStatus};

use super::support::{ACME, GLOBEX, block_on, tenant};

/// Runs the public path with `stamp_id` and a loader that returns `loaded`, and reports whether
/// the loader was asked for the stamped id.
fn restore_with(stamp_id: &str, loaded: Tenant) -> (Result<(), JobRefusal>, Option<TenantId>) {
    let asked = Cell::new(None);
    let result = block_on(run_in_tenant(
        Some(stamp_id),
        JobPolicy::default(),
        |id| {
            asked.set(Some(id));
            async move { Ok::<_, Infallible>(Some(loaded)) }
        },
        |ctx| async move { ctx },
    ))
    .map(|_| ());
    (result, asked.take())
}

#[test]
fn loader_record_for_another_tenant_is_refused() {
    assert!(
        restore_with(ACME, tenant(ACME, TenantStatus::Active))
            .0
            .is_ok(),
        "positive control"
    );
    // The loader was asked for acme and returned globex's record. No context is minted.
    let (result, asked) = restore_with(ACME, tenant(GLOBEX, TenantStatus::Active));
    assert_eq!(
        asked.as_ref().map(TenantId::as_str),
        Some(ACME),
        "the loader was asked for acme"
    );
    assert!(
        matches!(result, Err(JobRefusal::UnknownTenant(ref id, _)) if id.as_str() == ACME),
        "bypass: a foreign record became acme's context: {result:?}"
    );
}

#[test]
fn loader_record_for_a_suspended_tenant_is_refused() {
    assert!(
        restore_with(ACME, tenant(ACME, TenantStatus::Active))
            .0
            .is_ok(),
        "positive control"
    );
    let (result, _) = restore_with(ACME, tenant(ACME, TenantStatus::Suspended));
    assert!(
        matches!(result, Err(JobRefusal::UnservableTenant(..))),
        "bypass: a suspended tenant got a context: {result:?}"
    );
}

#[test]
fn context_carries_exactly_the_loader_record() {
    // A matching, servable record: the context is that record and nothing else.
    let (result, _) = restore_with(ACME, tenant(ACME, TenantStatus::Active));
    assert!(result.is_ok(), "positive: matching servable record");
    let ctx = block_on(run_in_tenant(
        Some(ACME),
        JobPolicy::default(),
        |_| async { Ok::<_, Infallible>(Some(tenant(ACME, TenantStatus::Active))) },
        |ctx| async move { ctx },
    ))
    .unwrap();
    assert_eq!(ctx.tenant().id.as_str(), ACME);
    assert_eq!(ctx.tenant().database.name.as_str(), "tenant_acme");
    let scope = TenantScope::of(&ctx).unwrap();
    assert_eq!(
        scope.tenant_id().as_str(),
        ACME,
        "the scope is the record's id"
    );
}

#[test]
fn scope_refuses_a_non_servable_context_source() {
    assert!(
        restore_with(ACME, tenant(ACME, TenantStatus::Active))
            .0
            .is_ok(),
        "positive control"
    );
    // A hand-built `Tenant` has public fields, but it is not a scope. Only a context from the
    // loader path makes one, so a suspended hand-built record is refused at the path, not here.
    let suspended: Tenant = tenant(ACME, TenantStatus::Blocked);
    assert!(!suspended.status.is_servable());
    let (result, _) = restore_with(ACME, suspended);
    assert!(result.is_err(), "a blocked record cannot become a scope");
}
