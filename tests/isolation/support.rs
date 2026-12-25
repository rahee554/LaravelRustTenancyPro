//! Shared fixtures for the canary isolation suite (ISO-TEST-001).
//!
//! Every tenant-owned value in these tests is a canary: a unique, greppable string. A leak shows
//! up as that string where it must not be. Contexts are built only through the crate's public
//! resolution path (`run_in_tenant`), never by hand.
#![allow(dead_code)]

use std::convert::Infallible;
use std::future::Future;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread};

use laravel_rust_tenancy_pro::queue::{JobPolicy, JobRefusal, TenantStamp, run_in_tenant};
use laravel_rust_tenancy_pro::scope::TenantScope;
use laravel_rust_tenancy_pro::{
    DatabaseName, Secret, Tenant, TenantContext, TenantDatabase, TenantId, TenantStatus,
};

pub const ACME: &str = "acme";
pub const GLOBEX: &str = "globex";
pub const ACME_DB: &str = "tenant_acme";
pub const GLOBEX_DB: &str = "tenant_globex";

pub const DB_PASSWORD_ACME: &str = "CANARY-DBPASS-ACME-5a1f0c";
pub const DB_PASSWORD_GLOBEX: &str = "CANARY-DBPASS-GLOBEX-9e27d3";
pub const MAIL_KEY_ACME: &str = "CANARY-MAILKEY-ACME-3b8e61";
pub const MAIL_KEY_GLOBEX: &str = "CANARY-MAILKEY-GLOBEX-f04a92";
pub const LOG_SECRET: &str = "CANARY-LOGSECRET-c7d2e8";
pub const TITLE_ACME: &str = "CANARY-SITE-ACME-61d9";
pub const TITLE_GLOBEX: &str = "CANARY-SITE-GLOBEX-08ce";
pub const VALUE_ACME: &str = "CANARY-VALUE-ACME-44be";
pub const VALUE_GLOBEX: &str = "CANARY-VALUE-GLOBEX-7a10";

/// Drives a future to completion on the current thread. The fakes in these tests complete
/// without waiting on anything external, so the park is only a backstop.
pub fn block_on<F: Future>(fut: F) -> F::Output {
    struct ThreadWaker(Thread);
    impl Wake for ThreadWaker {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let mut fut = std::pin::pin!(fut);
    let waker = Waker::from(Arc::new(ThreadWaker(thread::current())));
    let mut cx = Context::from_waker(&waker);
    loop {
        if let Poll::Ready(value) = fut.as_mut().poll(&mut cx) {
            return value;
        }
        thread::park();
    }
}

pub fn database(name: &str, password: &str) -> TenantDatabase {
    TenantDatabase {
        host: "db.internal.example".into(),
        name: DatabaseName::new(name).expect("database name"),
        username: format!("{name}_user"),
        password: Secret::new(password),
        engine: None,
    }
}

pub fn tenant(id: &str, status: TenantStatus) -> Tenant {
    let (name, password) = if id == ACME {
        (ACME_DB, DB_PASSWORD_ACME)
    } else {
        (GLOBEX_DB, DB_PASSWORD_GLOBEX)
    };
    Tenant {
        id: TenantId::new(id).expect("tenant id"),
        status,
        database: database(name, password),
    }
}

/// A context from the public resolution path. `run_in_tenant` is the only public constructor, so
/// a context exists only if the loader returned a matching, servable tenant.
pub fn restore(stamp_id: &str, loaded: Tenant) -> Result<TenantContext, JobRefusal> {
    TenantStamp::from_payload(Some(stamp_id)).expect("stamp");
    block_on(run_in_tenant(
        Some(stamp_id),
        JobPolicy::default(),
        |_| async move { Ok::<_, Infallible>(Some(loaded)) },
        |ctx| async move { ctx },
    ))
}

/// The context for an active tenant, through the public path.
pub fn active_context(id: &str) -> TenantContext {
    restore(id, tenant(id, TenantStatus::Active)).expect("active tenant restores")
}

pub fn scope_of(context: &TenantContext) -> TenantScope {
    TenantScope::of(context).expect("servable tenant has a scope")
}

/// True when `haystack` contains any of the canaries in `canaries`.
pub fn contains_any(haystack: &str, canaries: &[&str]) -> bool {
    canaries.iter().any(|c| haystack.contains(c))
}
