//! Scope, queue stamps and session binding. A job stamped for one tenant never runs as another, a
//! scope exists only for a resolved servable tenant, and a session from one tenant is not adopted
//! by another.

use std::cell::Cell;
use std::convert::Infallible;

use laravel_rust_tenancy_pro::queue::{
    JobPolicy, JobRefusal, TenantStamp, run_in_tenant, tenant_of_queue, tenant_queue_name,
};
use laravel_rust_tenancy_pro::scope::{ScopeError, TenantScope};
use laravel_rust_tenancy_pro::session::{GuardAction, guard_action};
use laravel_rust_tenancy_pro::{TenantId, TenantStatus};

use super::support::{
    ACME, DB_PASSWORD_ACME, DB_PASSWORD_GLOBEX, GLOBEX, active_context, block_on, restore,
    scope_of, tenant,
};

#[test]
fn job_restores_only_the_tenant_it_was_stamped_for() {
    assert!(
        block_on(run_in_tenant(
            Some(ACME),
            JobPolicy::default(),
            |_id| async { Ok::<_, Infallible>(Some(tenant(ACME, TenantStatus::Active))) },
            |_ctx| async { 1 }
        ))
        .is_ok(),
        "positive control"
    );
    let ran = Cell::new(false);
    // The loader returns globex's record for an acme stamp: a mismatched record, refused.
    let result = block_on(run_in_tenant(
        Some(ACME),
        JobPolicy::default(),
        |_id| async { Ok::<_, Infallible>(Some(tenant(GLOBEX, TenantStatus::Active))) },
        |_ctx| async {
            ran.set(true);
        },
    ));
    assert!(
        matches!(result, Err(JobRefusal::UnknownTenant(ref id, _)) if id.as_str() == ACME),
        "leak: acme job accepted globex's record: {result:?}"
    );
    assert!(!ran.get(), "leak: the job body ran for a mismatched tenant");
}

#[test]
fn job_body_receives_its_own_tenant_and_nothing_else() {
    let seen = block_on(run_in_tenant(
        Some(ACME),
        JobPolicy::default(),
        |_id| async { Ok::<_, Infallible>(Some(tenant(ACME, TenantStatus::Active))) },
        |ctx| async move {
            let id = TenantScope::of(&ctx).expect("servable").tenant_id().clone();
            format!("{id}|{ctx:?}")
        },
    ))
    .expect("positive: acme job runs");
    assert!(
        seen.starts_with("acme|"),
        "positive: scoped to acme: {seen}"
    );
    assert!(
        !seen.contains(DB_PASSWORD_GLOBEX),
        "leak: globex password in acme's job"
    );
    assert!(
        !seen.contains(DB_PASSWORD_ACME),
        "leak: a password is printed in Debug"
    );
    assert!(
        !seen.contains("globex"),
        "leak: globex appears in acme's job context"
    );
}

#[test]
fn missing_or_invalid_stamp_never_loads_or_runs() {
    let ok = block_on(run_in_tenant(
        Some(ACME),
        JobPolicy::default(),
        |_id| async { Ok::<_, Infallible>(Some(tenant(ACME, TenantStatus::Active))) },
        |_ctx| async { 7 },
    ));
    assert_eq!(ok.ok(), Some(7), "positive control: a valid stamp runs");
    for stamp in [
        None,
        Some(""),
        Some("../globex"),
        Some("Acme"),
        Some("acme/globex"),
    ] {
        let loaded = Cell::new(false);
        let ran = Cell::new(false);
        let result = block_on(run_in_tenant(
            stamp,
            JobPolicy::default(),
            |_id| async {
                loaded.set(true);
                Ok::<_, Infallible>(Some(tenant(ACME, TenantStatus::Active)))
            },
            |_ctx| async {
                ran.set(true);
            },
        ));
        assert!(result.is_err(), "stamp {stamp:?} must be refused");
        assert!(
            !loaded.get(),
            "stamp {stamp:?}: the registry must not be consulted"
        );
        assert!(!ran.get(), "stamp {stamp:?}: the job must not run");
    }
}

#[test]
fn suspended_inactive_or_blocked_tenant_gets_no_context() {
    for status in [
        TenantStatus::Suspended,
        TenantStatus::Inactive,
        TenantStatus::Blocked,
    ] {
        let result = restore(ACME, tenant(ACME, status));
        assert!(
            matches!(result, Err(JobRefusal::UnservableTenant(..))),
            "leak: {status:?} tenant got a context: {result:?}"
        );
    }
    assert!(
        restore(ACME, tenant(ACME, TenantStatus::Active)).is_ok(),
        "positive control"
    );
}

#[test]
fn unknown_or_failed_lookup_fails_closed() {
    assert!(
        block_on(run_in_tenant(
            Some(ACME),
            JobPolicy::default(),
            |_id| async { Ok::<_, Infallible>(Some(tenant(ACME, TenantStatus::Active))) },
            |_ctx| async { 1 }
        ))
        .is_ok(),
        "positive control"
    );
    let ran = Cell::new(false);
    let unknown = block_on(run_in_tenant(
        Some(ACME),
        JobPolicy::default(),
        |_id| async { Ok::<_, Infallible>(None) },
        |_ctx| async {
            ran.set(true);
        },
    ));
    assert!(matches!(unknown, Err(JobRefusal::UnknownTenant(..))));

    let failed = block_on(run_in_tenant(
        Some(ACME),
        JobPolicy::default(),
        |_id| async { Err::<Option<_>, _>("registry unavailable") },
        |_ctx| async {
            ran.set(true);
        },
    ));
    assert!(matches!(failed, Err(JobRefusal::LookupFailed(_))));
    assert!(!ran.get(), "leak: a failed lookup ran the job");
}

#[test]
fn stamp_round_trips_the_tenant_and_rejects_other_payloads() {
    let stamp = TenantStamp::from_context(&active_context(ACME));
    assert_eq!(stamp.as_str(), ACME, "positive: stamp carries the acme id");
    assert_ne!(stamp.as_str(), GLOBEX);
    assert!(matches!(
        TenantStamp::from_payload(None),
        Err(JobRefusal::MissingTenant)
    ));
    assert!(matches!(
        TenantStamp::from_payload(Some("")),
        Err(JobRefusal::MissingTenant)
    ));
}

#[test]
fn queue_names_are_per_tenant_and_map_back_to_their_tenant() {
    let acme = scope_of(&active_context(ACME));
    let queue = tenant_queue_name(&acme);
    assert_eq!(queue, "tenant-acme", "positive: acme queue");
    assert_ne!(queue, tenant_queue_name(&scope_of(&active_context(GLOBEX))));
    assert_eq!(tenant_of_queue(&queue), Some(TenantId::new(ACME).unwrap()));
    assert_ne!(
        tenant_of_queue("tenant-globex"),
        Some(TenantId::new(ACME).unwrap()),
        "leak: globex's queue maps to acme"
    );
    for not_tenant in [
        "default",
        "tenant-",
        "tenant-ACME",
        "tenant-acme/../globex",
        "tenant-../x",
    ] {
        assert_eq!(tenant_of_queue(not_tenant), None, "queue {not_tenant:?}");
    }
}

#[test]
fn scope_is_never_central_or_unscoped() {
    assert_eq!(TenantScope::require(None), Err(ScopeError::Missing));
    let ctx = active_context(ACME);
    assert_eq!(
        scope_of(&ctx).tenant_id().as_str(),
        ACME,
        "positive: scope is acme"
    );
}

#[test]
fn session_from_another_tenant_is_reset_not_adopted() {
    let acme = TenantId::new(ACME).unwrap();
    let globex = TenantId::new(GLOBEX).unwrap();
    assert_eq!(
        guard_action(Some(ACME), &acme),
        GuardAction::Keep,
        "positive: own session"
    );
    assert_eq!(
        guard_action(Some(ACME), &globex),
        GuardAction::Reset,
        "leak: acme session adopted"
    );
    assert_eq!(
        guard_action(None, &globex),
        GuardAction::Reset,
        "untagged session adopted"
    );
    assert_eq!(
        guard_action(Some("ACME"), &acme),
        GuardAction::Reset,
        "case-varied id kept"
    );
}
