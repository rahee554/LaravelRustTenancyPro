//! The domains of SQLite tenants, in the central database: the shared statements on the
//! application's default connection.

use super::rows::name;
use crate::backend::BackendResult;
use crate::domain::Domain;
use crate::ops::admin::rows as shared;
use crate::ops::admin::{DomainInsert, DomainSet};
use crate::tenant::TenantId;

pub(super) async fn all(id: &TenantId) -> BackendResult<Option<DomainSet>> {
    shared::domains(&name(), id).await
}

pub(super) async fn insert(id: &TenantId, domain: &Domain) -> BackendResult<DomainInsert> {
    shared::insert_domain(&name(), id, domain).await
}

pub(super) async fn delete(id: &TenantId, domain: &Domain) -> BackendResult<bool> {
    shared::delete_domain(&name(), id, domain).await
}

pub(super) async fn set_primary(id: &TenantId, domain: &Domain) -> BackendResult<bool> {
    shared::set_primary(&name(), id, domain).await
}
