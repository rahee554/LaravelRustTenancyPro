//! The application of the fake server, and a way to run a future without a runtime.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::time::Duration;

use super::*;
use crate::Domain;
use crate::backend::{BackendResult, BoxFuture};
use crate::identity::{MarkAction, MarkState};
use crate::ops::admin::TenantSummary;
use crate::plan::Target;
use crate::tenant::TenantStatus;

struct Unpark(std::thread::Thread);
impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

pub(super) fn block_on<T>(future: impl Future<Output = T>) -> T {
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut future = pin!(future);
    loop {
        match future.as_mut().poll(&mut Context::from_waker(&waker)) {
            Poll::Ready(out) => return out,
            Poll::Pending => std::thread::park_timeout(Duration::from_secs(5)),
        }
    }
}

/// The tenants `a` and `b`, suspended.
#[derive(Default)]
pub(super) struct App {
    /// `b` has the login of `a`.
    pub(super) shared: bool,
    /// What the tenant's database says; without it the backend handles no marks.
    pub(super) mark: Option<MarkState>,
}

impl TenancyBackend for App {
    fn tenant_for_domain<'a>(
        &'a self,
        _: &'a Domain,
    ) -> BoxFuture<'a, BackendResult<Option<String>>> {
        Box::pin(async { Ok(None) })
    }
    fn tenant_ids(&self) -> BoxFuture<'_, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(vec!["a".to_owned(), "b".to_owned()]) })
    }
    fn expected_migrations<'a>(
        &'a self,
        _: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn recorded_migrations<'a>(
        &'a self,
        _: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn pending_seeders<'a>(&'a self, _: &'a Target) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn database_mark<'a>(
        &'a self,
        _: &'a crate::TenantId,
        action: MarkAction,
    ) -> BoxFuture<'a, BackendResult<MarkState>> {
        let mark = self.mark.clone().unwrap_or(MarkState::Unsupported);
        Box::pin(async move {
            // The restore itself has marked it by the time it is asked again.
            let done = action == MarkAction::Write && mark == MarkState::Unfinished;
            Ok(if done { MarkState::Own } else { mark })
        })
    }
    fn apply_migrations<'a>(
        &'a self,
        _: &'a Target,
        _: &'a [String],
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async { Ok(()) })
    }
}

impl TenantConnections for App {
    fn connection<'a>(
        &'a self,
        id: &'a str,
    ) -> BoxFuture<'a, BackendResult<Option<TenantDatabase>>> {
        Box::pin(async move {
            Ok(Some(TenantDatabase {
                host: "db.internal".to_owned(),
                name: DatabaseName::new(format!("tenant_{id}")).unwrap(),
                username: format!("tr_{}", if self.shared { "a" } else { id }),
                password: Secret::new("tenant-pw"),
                engine: None,
            }))
        })
    }
}

impl TenantAdmin for App {
    fn central_database(&self) -> &str {
        "central"
    }
    fn list(&self) -> BoxFuture<'_, BackendResult<Vec<TenantSummary>>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn find<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, BackendResult<Option<TenantSummary>>> {
        Box::pin(async move {
            Ok(Some(TenantSummary {
                id: id.clone(),
                status: TenantStatus::Suspended,
                domains: vec![],
                host: "db.internal".to_owned(),
                database: DatabaseName::new(format!("tenant_{}", id.as_str())).unwrap(),
            }))
        })
    }
    fn drop_tenant<'a>(
        &'a self,
        _: &'a TenantId,
        _: &'a DatabaseName,
    ) -> BoxFuture<'a, BackendResult<bool>> {
        Box::pin(async { Ok(false) })
    }
}
