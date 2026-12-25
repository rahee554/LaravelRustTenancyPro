//! `tenant:maintenance` decisions over an in-memory store and a counting admin port.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll, Wake, Waker};
use std::thread;

use super::*;
use crate::backend::{BackendError, BoxFuture};
use crate::maintenance::MemoryMaintenanceStore;
use crate::ops::admin::TenantSummary;
use crate::tenant::{DatabaseName, TenantStatus};

struct ThreadWaker(thread::Thread);

impl Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

fn block_on<T>(fut: impl Future<Output = T>) -> T {
    let mut fut = pin!(fut);
    let waker = Waker::from(Arc::new(ThreadWaker(thread::current())));
    let mut cx = Context::from_waker(&waker);
    loop {
        if let Poll::Ready(v) = fut.as_mut().poll(&mut cx) {
            return v;
        }
        thread::park();
    }
}

/// Knows the tenant `acme` only, and counts lookups.
#[derive(Default)]
struct Admin {
    finds: AtomicUsize,
}

impl TenantAdmin for Admin {
    fn central_database(&self) -> &str {
        "central_db"
    }
    fn list(&self) -> BoxFuture<'_, Result<Vec<TenantSummary>, BackendError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn find<'a>(
        &'a self,
        id: &'a TenantId,
    ) -> BoxFuture<'a, Result<Option<TenantSummary>, BackendError>> {
        self.finds.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            Ok((id.as_str() == "acme").then(|| TenantSummary {
                id: id.clone(),
                status: TenantStatus::Active,
                domains: Vec::new(),
                host: "db.internal".to_owned(),
                database: DatabaseName::new("tenant_acme").expect("valid name"),
            }))
        })
    }
    fn drop_tenant<'a>(
        &'a self,
        _id: &'a TenantId,
        _database: &'a DatabaseName,
    ) -> BoxFuture<'a, Result<bool, BackendError>> {
        Box::pin(async { Err(BackendError::new("not used")) })
    }
}

fn acme() -> MaintenanceScope {
    MaintenanceScope::Tenant(TenantId::new("acme").expect("valid id"))
}

fn on(
    admin: &Admin,
    store: &MemoryMaintenanceStore,
    scope: &MaintenanceScope,
    message: Option<&str>,
    confirm: Option<&str>,
    now: u64,
) -> Result<MaintenanceChange, AdminError> {
    block_on(start_maintenance(
        admin,
        store,
        scope,
        message.map(str::to_owned),
        Some(30),
        confirm,
        now,
    ))
}

#[test]
fn actions_and_scopes_parse_exactly() {
    assert_eq!(parse_action("on").unwrap(), MaintenanceAction::On);
    assert_eq!(parse_action("off").unwrap(), MaintenanceAction::Off);
    assert_eq!(parse_action("status").unwrap(), MaintenanceAction::Status);
    for bad in ["ON", " on", "enable", ""] {
        assert!(parse_action(bad).is_err(), "{bad:?}");
    }
    assert_eq!(select_scope(Some("acme"), false, false).unwrap(), acme());
    assert_eq!(
        select_scope(None, true, false).unwrap(),
        MaintenanceScope::AllTenants
    );
    assert_eq!(
        select_scope(None, false, true).unwrap(),
        MaintenanceScope::Central
    );
    assert!(select_scope(None, false, false).is_err());
    assert!(select_scope(Some("acme"), true, false).is_err());
    assert!(select_scope(None, true, true).is_err());
    assert!(select_scope(Some("Bad.Id"), false, false).is_err());
}

/// A wrong or missing `--confirm` is refused before the port or the store is touched.
#[test]
fn a_wrong_confirmation_is_refused_with_zero_reads_and_writes() {
    let admin = Admin::default();
    let store = MemoryMaintenanceStore::new();
    let cases = [
        (acme(), None),
        (acme(), Some("ACME")),
        (acme(), Some("acme ")),
        (acme(), Some("all")),
        (MaintenanceScope::AllTenants, None),
        (MaintenanceScope::AllTenants, Some("acme")),
        (MaintenanceScope::AllTenants, Some("All")),
        (MaintenanceScope::Central, Some("all")),
    ];
    for (scope, confirm) in cases {
        let err = on(&admin, &store, &scope, None, confirm, 1).unwrap_err();
        let text = err.to_string();
        assert!(text.contains("--confirm="), "{scope:?} {confirm:?}: {text}");
    }
    assert!(matches!(
        on(&admin, &store, &acme(), None, Some("x"), 1),
        Err(AdminError::ConfirmationRequired(id)) if id == "acme"
    ));
    assert_eq!(admin.finds.load(Ordering::SeqCst), 0);
    assert_eq!(store.loads(), 0);
    assert_eq!(store.writes(), 0);
}

#[test]
fn a_bad_message_and_an_unknown_tenant_write_nothing() {
    let admin = Admin::default();
    let store = MemoryMaintenanceStore::new();
    assert!(on(&admin, &store, &acme(), Some("a\nb"), Some("acme"), 1).is_err());
    assert_eq!(admin.finds.load(Ordering::SeqCst), 0);
    let ghost = MaintenanceScope::Tenant(TenantId::new("ghost").expect("valid id"));
    assert!(matches!(
        on(&admin, &store, &ghost, None, Some("ghost"), 1),
        Err(AdminError::Unknown(id)) if id == "ghost"
    ));
    assert_eq!(store.writes(), 0);
}

/// Only real transitions write: the same `on` twice, or `off` when off, writes nothing.
#[test]
fn only_real_transitions_write_and_an_update_keeps_the_start_time() {
    let admin = Admin::default();
    let store = MemoryMaintenanceStore::new();
    let scope = MaintenanceScope::AllTenants;
    assert_eq!(
        on(&admin, &store, &scope, Some("down"), Some("all"), 100).unwrap(),
        MaintenanceChange::Started
    );
    assert_eq!(
        on(&admin, &store, &scope, Some("down"), Some("all"), 200).unwrap(),
        MaintenanceChange::Unchanged
    );
    assert_eq!(store.writes(), 1);
    assert_eq!(
        on(&admin, &store, &scope, Some("later"), Some("all"), 300).unwrap(),
        MaintenanceChange::Updated
    );
    let snapshot = block_on(store.load()).unwrap();
    let entry = snapshot.get(&scope).expect("in maintenance");
    assert_eq!((entry.body(), entry.started_at), ("later", 100));
    assert_eq!(
        block_on(end_maintenance(&store, &scope)).unwrap(),
        MaintenanceChange::Ended
    );
    assert_eq!(
        block_on(end_maintenance(&store, &scope)).unwrap(),
        MaintenanceChange::Unchanged
    );
    assert_eq!(store.writes(), 3);
}

#[test]
fn status_lists_every_entry_or_says_none() {
    let admin = Admin::default();
    let store = MemoryMaintenanceStore::new();
    assert_eq!(
        block_on(maintenance_status(&store)).unwrap(),
        ["Nothing is in maintenance."]
    );
    on(&admin, &store, &acme(), None, Some("acme"), 5).unwrap();
    on(
        &admin,
        &store,
        &MaintenanceScope::Central,
        Some("landlord"),
        Some("central"),
        6,
    )
    .unwrap();
    let lines = block_on(maintenance_status(&store)).unwrap();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].starts_with("tenant acme: since 5"), "{lines:?}");
    assert!(lines[1].starts_with("central: since 6"), "{lines:?}");
    assert!(lines[1].ends_with("message: landlord"), "{lines:?}");
}

/// The lifecycle events go out only on real transitions, and only for a tenant scope.
#[cfg(feature = "laravel")]
#[laravel::test]
async fn events_fire_only_on_real_transitions() {
    use crate::lifecycle::{TenantMaintenanceEnded, TenantMaintenanceStarted};

    let app = laravel::Application::configure()
        .replace_env(laravel::config::Env::default())
        .create();
    app.scope(async || {
        let events = laravel::event::fake();
        let admin = Admin::default();
        let store = MemoryMaintenanceStore::new();
        let start = |scope: MaintenanceScope, message: &'static str, confirm: &'static str| {
            let (admin, store) = (&admin, &store);
            async move {
                start_maintenance(
                    admin,
                    store,
                    &scope,
                    Some(message.into()),
                    None,
                    Some(confirm),
                    1,
                )
                .await
                .unwrap()
            }
        };
        start(acme(), "down", "acme").await;
        start(acme(), "down", "acme").await; // unchanged: no event
        start(acme(), "still down", "acme").await; // message changed: an event
        start(MaintenanceScope::AllTenants, "all", "all").await; // no tenant: no event
        end_maintenance(&store, &acme()).await.unwrap();
        end_maintenance(&store, &acme()).await.unwrap(); // already off: no event
        end_maintenance(&store, &MaintenanceScope::AllTenants)
            .await
            .unwrap();

        events.assert_dispatched_times::<TenantMaintenanceStarted>(2);
        events.assert_dispatched_where::<TenantMaintenanceStarted>(|e| {
            e.tenant == "acme" && e.message.as_deref() == Some("still down")
        });
        events.assert_dispatched_times::<TenantMaintenanceEnded>(1);
    })
    .await;
}
