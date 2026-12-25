//! The tenant registry of a test application, in memory: the n-th tenant owns the host
//! `t<n>.tenants.test`, so every tenant id has a valid host, also one with `_`.

use std::sync::Arc;

use crate::backend::{BackendError, BackendResult, BoxFuture, TenancyBackend};
use crate::domain::Domain;
use crate::plan::Target;
use crate::queue::TenantLoader;
use crate::tenant::{Tenant, TenantId};

/// The host of the n-th tenant.
pub(super) fn host(n: usize) -> String {
    format!("t{n}.tenants.test")
}

pub(super) struct Registry(pub(super) Arc<Vec<Tenant>>);

impl TenantLoader for Registry {
    fn load<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, BackendError>> {
        Box::pin(async move { Ok(self.0.iter().find(|tenant| tenant.id == *id).cloned()) })
    }
}

/// Only the domain lookup is used by a request. A test application has no migration registry
/// here, so applying migrations is refused.
impl TenancyBackend for Registry {
    fn tenant_for_domain<'a>(
        &'a self,
        domain: &'a Domain,
    ) -> BoxFuture<'a, BackendResult<Option<String>>> {
        Box::pin(async move {
            Ok(self
                .0
                .iter()
                .enumerate()
                .find(|(n, _)| host(*n) == domain.as_str())
                .map(|(_, tenant)| tenant.id.as_str().to_owned()))
        })
    }

    fn tenant_ids(&self) -> BoxFuture<'_, BackendResult<Vec<String>>> {
        Box::pin(async move {
            Ok(self
                .0
                .iter()
                .map(|tenant| tenant.id.as_str().to_owned())
                .collect())
        })
    }

    fn expected_migrations<'a>(
        &'a self,
        _target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn recorded_migrations<'a>(
        &'a self,
        _target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn pending_seeders<'a>(
        &'a self,
        _target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn apply_migrations<'a>(
        &'a self,
        _target: &'a Target,
        _pending: &'a [String],
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async {
            Err(BackendError::new(
                "test tenants have no migrations; use TestTenants::sql",
            ))
        })
    }
}
