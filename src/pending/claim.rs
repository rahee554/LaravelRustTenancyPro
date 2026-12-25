//! `tenant:create` with the pool: claim a ready database, or create one the normal way.

use super::PendingPool;
use super::PendingState::{Claimed, Ready};
use super::admin::PendingAdmin;
use crate::backend::BackendResult;
use crate::ops::admin::{AdminError, StepReport, TenantAdmin, Wanted, create_tenant_reported};
use crate::secret::Secret;
use crate::tenant::{DatabaseName, TenantId};

/// The input of [`create_tenant_pooled`]: that of
/// [`create_tenant`](crate::ops::admin::create_tenant), with an optional database.
#[derive(Debug)]
pub struct CreateRequest<'a> {
    /// The new tenant id.
    pub id: &'a str,
    /// The tenant's first domain.
    pub domain: &'a str,
    /// A database of the operator's own choice. The pool is not used then.
    pub database: Option<&'a str>,
    /// Database host.
    pub host: Option<String>,
    /// Database user.
    pub username: Option<String>,
    /// Database password.
    pub password: Secret,
}

/// What [`create_tenant_pooled`] made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Created {
    /// The tenant id.
    pub id: TenantId,
    /// The tenant's database.
    pub database: DatabaseName,
    /// Whether it was a pre-created one.
    pub pre_created: bool,
}

/// The database name of a tenant that gets no pre-created one and names none.
pub fn default_database_name(id: &TenantId) -> String {
    format!("tenant_{}", id.as_str().replace('-', "_"))
}

/// A claimed database, and whether this call claimed it (not a run that stopped earlier).
pub(super) struct Claim {
    pub(super) name: DatabaseName,
    pub(super) fresh: bool,
}

/// The database claimed for `id`: the one it already holds, else a ready one with the current
/// migrations. `None` when there is none to use.
pub(super) async fn claim(pool: &PendingPool, id: &TenantId) -> BackendResult<Option<Claim>> {
    if pool.engine.refusal().is_some() {
        return Ok(None);
    }
    let rows = pool.store.list().await?;
    let held = rows
        .iter()
        .find(|r| r.state == Claimed && r.claimed_by.as_ref() == Some(id));
    if let Some(row) = held {
        if pool.engine.exists(&row.name).await? {
            let name = row.name.clone();
            return Ok(Some(Claim { name, fresh: false }));
        }
        pool.store.delete(&row.name).await?;
    }
    if !rows.iter().any(|r| r.state == Ready) {
        return Ok(None);
    }
    let current = pool.engine.migrations().await?;
    for row in rows {
        if row.state != Ready || row.claimed_by.is_some() || row.migrations != current {
            continue;
        }
        if !pool.engine.exists(&row.name).await? {
            pool.store.delete(&row.name).await?;
            continue;
        }
        // Never a database that a tenant already names.
        if pool.store.tenant_naming(&row.name).await?.is_some() {
            continue;
        }
        if pool.store.claim(&row.name, id).await? {
            let name = row.name;
            return Ok(Some(Claim { name, fresh: true }));
        }
    }
    Ok(None)
}

/// Whether the record of `name` is claimed by `id`.
pub(super) async fn holds(
    pool: &PendingPool,
    name: &DatabaseName,
    id: &TenantId,
) -> BackendResult<bool> {
    Ok(pool
        .store
        .list()
        .await?
        .iter()
        .any(|r| &r.name == name && r.state == Claimed && r.claimed_by.as_ref() == Some(id)))
}

/// `tenant:create` (ADR-0008 order, [`create_tenant`](crate::ops::admin::create_tenant)). Without a database in the request it takes
/// a pre-created one when `pool` has a current one, the request names no host and the tenant is on
/// the pool's engine, else [`default_database_name`]. A tenant row
/// that already exists keeps its database, so a rerun resumes. A claim made by a call that then
/// failed before any tenant row stayed is given back.
pub async fn create_tenant_pooled(
    admin: &dyn TenantAdmin,
    pool: Option<&PendingPool>,
    request: CreateRequest<'_>,
) -> Result<Created, AdminError> {
    create_tenant_pooled_reported(admin, pool, request, &()).await
}

/// [`create_tenant_pooled`], telling `report` each step as it begins.
pub(crate) async fn create_tenant_pooled_reported(
    admin: &dyn TenantAdmin,
    pool: Option<&PendingPool>,
    request: CreateRequest<'_>,
    report: &dyn StepReport,
) -> Result<Created, AdminError> {
    let id = TenantId::new(request.id)?;
    let mut fresh = false;
    // A new claim is made only for a tenant on no particular host (`--host`, `--server`) and on
    // the pool's engine. A claim this id already holds is finished either way (below).
    let claimable = match pool {
        Some(pool) if request.host.is_none() => pool.engine.matches_new_tenant().await?,
        _ => false,
    };
    let database = match request.database {
        Some(name) => DatabaseName::new(name)?,
        None => match admin.find(&id).await? {
            Some(row) => row.database,
            None => match pool.filter(|_| claimable) {
                Some(pool) => match claim(pool, &id).await? {
                    Some(claim) => {
                        fresh = claim.fresh;
                        claim.name
                    }
                    None => DatabaseName::new(default_database_name(&id))?,
                },
                None => DatabaseName::new(default_database_name(&id))?,
            },
        },
    };
    // An operator's own database never comes from the pool.
    let pooled = match pool {
        Some(pool) if request.database.is_none() && holds(pool, &database, &id).await? => {
            Some(pool)
        }
        _ => None,
    };
    let wrapper = pooled.map(|pool| PendingAdmin::new(admin, pool, database.clone(), id.clone()));
    let target: &dyn TenantAdmin = match &wrapper {
        Some(wrapper) => wrapper,
        None => admin,
    };
    let wanted = Wanted {
        id: request.id,
        domain: request.domain,
        database: database.as_str(),
        host: request.host,
        username: request.username,
        password: request.password,
    };
    let made = create_tenant_reported(target, wanted, report).await;
    match made {
        Ok(id) => Ok(Created {
            id,
            database,
            pre_created: pooled.is_some(),
        }),
        Err(error) => {
            // With no tenant row the database never served anyone, so it is free again. A failed
            // release leaves a claim that the next run of this id or `pending-clear` handles.
            if fresh
                && let Some(pool) = pooled
                && matches!(admin.find(&id).await, Ok(None))
            {
                let _ = pool.store.release(&database, &id).await;
            }
            Err(error)
        }
    }
}
