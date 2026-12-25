//! The domains of SQLite tenants, in the central database: the shared statements on the
//! application's central connection.

use crate::backend::BackendResult;
use crate::domain::Domain;
use crate::ops::admin::rows as shared;
use crate::ops::admin::{DomainInsert, DomainSet};
use crate::tenant::TenantId;

pub(super) async fn all(on: &str, id: &TenantId) -> BackendResult<Option<DomainSet>> {
    shared::domains(on, id).await
}

pub(super) async fn insert(
    on: &str,
    id: &TenantId,
    domain: &Domain,
) -> BackendResult<DomainInsert> {
    shared::insert_domain(on, id, domain).await
}

pub(super) async fn delete(on: &str, id: &TenantId, domain: &Domain) -> BackendResult<bool> {
    shared::delete_domain(on, id, domain).await
}

pub(super) async fn set_primary(on: &str, id: &TenantId, domain: &Domain) -> BackendResult<bool> {
    shared::set_primary(on, id, domain).await
}
