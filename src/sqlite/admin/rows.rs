//! The central rows of SQLite tenants: what only this admin does. The statements it shares with
//! the other admins are in `ops/admin/rows.rs`. Errors are fixed texts.

use laravel::db::{self, Connection, Values, col};

use crate::backend::{BackendError, BackendResult};
use crate::ops::admin::rows as shared;
use crate::ops::admin::{NewTenant, TenantSummary};
use crate::tenant::{DatabaseName, TenantId};

pub(super) fn central() -> BackendResult<Connection> {
    db::connection(&laravel::config().database.default)
        .map_err(|_| BackendError::new("the central database connection is unavailable"))
}

pub(super) use shared::failed;

pub(super) const READING: &str = "reading the tenants";

/// The central connection's name, for the statements in `ops/admin/rows.rs`.
pub(super) fn name() -> String {
    laravel::config().database.default.clone()
}

pub(super) async fn all() -> BackendResult<Vec<TenantSummary>> {
    shared::all(&name()).await
}

pub(super) async fn one(id: &TenantId) -> BackendResult<Option<TenantSummary>> {
    shared::one(&name(), id).await
}

/// The tenant whose row names `database`.
pub(super) async fn owner(database: &DatabaseName) -> BackendResult<Option<TenantId>> {
    let row = central()?
        .table("tenants")
        .select(["id"])
        .filter(col("database").eq(database.as_str()))
        .use_write_connection()
        .first::<(String,)>()
        .await
        .map_err(failed(READING))?;
    row.map(|(id,)| TenantId::new(id))
        .transpose()
        .map_err(|_| BackendError::new("a stored tenant cannot be read"))
}

/// Stores the row and its domain. `claimed` runs once the id and the database are this row's, before
/// anyone else can see it; when it fails, nothing is stored.
pub(super) async fn reserve(
    new: &NewTenant,
    claimed: impl FnOnce() -> BackendResult<()>,
) -> BackendResult<()> {
    let conn = central()?;
    let now = || db::raw!("CURRENT_TIMESTAMP");
    let tenant = Values::new()
        .set("id", new.id.as_str())
        .set("database", new.database.as_str())
        .set("status", "inactive")
        .set("database_mode", "dedicated")
        .set("db_engine", "sqlite")
        .set("provisioning", true)
        .set("created_at", now())
        .set("updated_at", now());
    let domain = Values::new()
        .set("domain", new.domain.as_str())
        .set("tenant_id", new.id.as_str())
        .set("created_at", now())
        .set("updated_at", now());
    let mut refused = None;
    let stored = conn
        .transaction(async |_| {
            conn.table("tenants").insert(tenant).await?;
            conn.table("domains").insert(domain).await?;
            claimed().map_err(|why| {
                refused = Some(why);
                laravel::Error::msg("refused")
            })
        })
        .await;
    match (stored, refused) {
        (Ok(()), _) => Ok(()),
        (Err(_), Some(why)) => Err(why),
        (Err(error), None) => Err(BackendError::new(if db::is_unique_violation(&error) {
            "the tenant id, domain or database already exists"
        } else {
            "registering the tenant failed"
        })),
    }
}

pub(super) async fn provisioning(id: &TenantId) -> BackendResult<bool> {
    shared::provisioning(&name(), id).await
}

/// Runs `work` while the row of `id` is held and says whether it is still provisioning. Two runs of
/// one create may overlap: whoever undoes or finishes it does so here, one after the other.
async fn holding(
    what: &'static str,
    id: &TenantId,
    work: impl AsyncFnOnce(&Connection, bool) -> laravel::Result<BackendResult<()>>,
) -> BackendResult<()> {
    let conn = central()?;
    conn.transaction(async |_| {
        // A write that changes nothing takes the lock on every engine; SQLite locks no row for a
        // read.
        conn.table("tenants")
            .filter(col("id").eq(id.as_str()))
            .update(Values::new().set("provisioning", db::raw!("provisioning")))
            .await?;
        let row = conn
            .table("tenants")
            .select(["provisioning"])
            .filter(col("id").eq(id.as_str()))
            .use_write_connection()
            .first::<(bool,)>()
            .await?;
        match row {
            Some((flag,)) => work(&conn, flag).await,
            None => Ok(Err(BackendError::new("the tenant row is gone"))),
        }
    })
    .await
    .map_err(failed(what))?
}

/// Clears the marker of an unfinished create if `made` finds that its database is there. A tenant
/// that is already finished stays as it is.
pub(super) async fn finish(
    id: &TenantId,
    made: impl FnOnce() -> BackendResult<bool>,
) -> BackendResult<()> {
    holding("finishing the tenant", id, async |conn, provisioning| {
        if !provisioning {
            return Ok(Ok(()));
        }
        match made() {
            Ok(true) => {}
            Ok(false) => {
                return Ok(Err(BackendError::new(
                    "the tenant's database is gone: another run of this create undid it",
                )));
            }
            Err(why) => return Ok(Err(why)),
        }
        let values = Values::new()
            .set("provisioning", false)
            .set("updated_at", db::raw!("CURRENT_TIMESTAMP"));
        conn.table("tenants")
            .filter(col("id").eq(id.as_str()))
            .update(values)
            .await?;
        Ok(Ok(()))
    })
    .await
}

/// Runs `undo` only while the create is unfinished, and holds the row until it is done.
pub(super) async fn while_unfinished(
    id: &TenantId,
    undo: impl FnOnce() -> BackendResult<()>,
) -> BackendResult<()> {
    holding("undoing the create", id, async |_, provisioning| {
        Ok(if provisioning {
            undo()
        } else {
            Err(BackendError::new("refusing: the tenant is finished"))
        })
    })
    .await
}

/// Removes the row and its domains, only while the create is unfinished.
pub(super) async fn release(id: &TenantId) -> BackendResult<()> {
    shared::release(&name(), id).await
}
