use std::collections::HashMap;
use std::convert::Infallible;
use std::future::Future;
use std::pin::pin;
use std::sync::Mutex;
use std::task::{Context, Poll, Waker};

use super::*;
use crate::middleware::TenantContext;
use crate::secret::Secret;
use crate::tenant::{DatabaseName, Tenant, TenantDatabase, TenantStatus};

fn block_on<F: Future>(fut: F) -> F::Output {
    let mut fut = pin!(fut);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(out) = fut.as_mut().poll(&mut cx) {
            return out;
        }
    }
}

fn tid(id: &str) -> TenantId {
    TenantId::new(id).unwrap()
}

fn tenant(id: &str, status: TenantStatus) -> Tenant {
    Tenant {
        id: tid(id),
        status,
        database: TenantDatabase {
            host: "127.0.0.1".into(),
            name: DatabaseName::new(format!("db_{}", id.replace('-', "_"))).unwrap(),
            username: "app".into(),
            password: Secret::new("pw"),
            engine: None,
        },
    }
}

fn registry() -> HashMap<String, Tenant> {
    [
        tenant("a", TenantStatus::Active),
        tenant("b", TenantStatus::Active),
        tenant("sus", TenantStatus::Suspended),
    ]
    .into_iter()
    .map(|t| (t.id.as_str().to_owned(), t))
    .collect()
}

async fn load(reg: &HashMap<String, Tenant>, id: TenantId) -> Result<Option<Tenant>, Infallible> {
    Ok(reg.get(id.as_str()).cloned())
}

fn run(raw: Option<&str>, policy: JobPolicy, ran: &Mutex<Vec<String>>) -> Result<(), JobRefusal> {
    let reg = registry();
    block_on(run_in_tenant(
        raw,
        policy,
        |id| load(&reg, id),
        |ctx| async move {
            ran.lock().unwrap().push(ctx.tenant().id.to_string());
        },
    ))
}

#[test]
fn queue_names_derive_from_the_tenant_id_and_round_trip() {
    assert_eq!(
        tenant_queue_name(&crate::scope::scope_for_tests("acme-1")),
        "tenant-acme-1"
    );
    assert_ne!(
        tenant_queue_name(&crate::scope::scope_for_tests("a")),
        tenant_queue_name(&crate::scope::scope_for_tests("b"))
    );
    assert_eq!(tenant_of_queue("tenant-acme-1"), Some(tid("acme-1")));
    assert_eq!(tenant_of_queue("default"), None);
    assert_eq!(tenant_of_queue("tenant-Bad Id"), None);
}

#[test]
fn stamp_comes_from_the_request_context() {
    let ctx = TenantContext::new(std::sync::Arc::new(tenant("a", TenantStatus::Active)));
    assert_eq!(TenantStamp::from_context(&ctx).as_str(), "a");
}

#[test]
fn missing_or_invalid_stamp_fails_closed_without_running() {
    let ran = Mutex::new(Vec::new());
    for raw in [None, Some("")] {
        let err = run(raw, JobPolicy::default(), &ran).unwrap_err();
        assert_eq!(err, JobRefusal::MissingTenant);
        assert_eq!(err.action(), RefusalAction::Fail);
    }
    let err = run(Some("A/../b"), JobPolicy::default(), &ran).unwrap_err();
    assert_eq!(err, JobRefusal::InvalidTenant);
    assert!(ran.lock().unwrap().is_empty());
}

#[test]
fn unknown_and_suspended_tenants_are_refused_per_policy() {
    let ran = Mutex::new(Vec::new());
    let err = run(Some("ghost"), JobPolicy::default(), &ran).unwrap_err();
    assert_eq!(
        err,
        JobRefusal::UnknownTenant(tid("ghost"), RefusalAction::Fail)
    );
    let policy = JobPolicy {
        unknown_tenant: RefusalAction::Discard,
        unservable_tenant: RefusalAction::Discard,
    };
    assert_eq!(
        run(Some("ghost"), policy, &ran).unwrap_err().action(),
        RefusalAction::Discard
    );
    let err = run(Some("sus"), JobPolicy::default(), &ran).unwrap_err();
    assert_eq!(
        err,
        JobRefusal::UnservableTenant(tid("sus"), RefusalAction::Fail)
    );
    assert_eq!(
        run(Some("sus"), policy, &ran).unwrap_err().action(),
        RefusalAction::Discard
    );
    assert!(ran.lock().unwrap().is_empty());
}

#[test]
fn a_loader_returning_another_tenant_is_refused() {
    let stamp = TenantStamp::new(&crate::scope::scope_for_tests("a"));
    let err = block_on(restore_tenant(&stamp, JobPolicy::default(), |_| async {
        Ok::<_, Infallible>(Some(tenant("b", TenantStatus::Active)))
    }))
    .unwrap_err();
    assert!(matches!(err, JobRefusal::UnknownTenant(..)));
}

#[test]
fn a_failed_lookup_refuses_the_job() {
    let stamp = TenantStamp::new(&crate::scope::scope_for_tests("a"));
    let err = block_on(restore_tenant(&stamp, JobPolicy::default(), |_| async {
        Err::<Option<Tenant>, _>("db down")
    }))
    .unwrap_err();
    assert_eq!(err, JobRefusal::LookupFailed(tid("a")));
    assert!(!err.to_string().contains("db down"));
    assert!(err.is_retryable(), "a failed lookup is temporary");
}

#[test]
fn only_a_failed_lookup_is_retryable() {
    let refusals = [
        JobRefusal::MissingTenant,
        JobRefusal::InvalidTenant,
        JobRefusal::UnknownTenant(tid("a"), RefusalAction::Fail),
        JobRefusal::UnservableTenant(tid("a"), RefusalAction::Discard),
        JobRefusal::QueueMismatch,
    ];
    assert!(refusals.iter().all(|r| !r.is_retryable()));
}
