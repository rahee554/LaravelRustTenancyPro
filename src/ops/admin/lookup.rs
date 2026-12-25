//! Lookups in the central tables that every backend of the package needs, for a central database
//! of any engine. Errors are fixed texts: the framework's may name a host or a path.

use laravel::db::{self, Connection, col};

use crate::backend::{BackendError, BackendResult};
use crate::domain::Domain;

/// The central connection registered under `name`.
pub(crate) fn connection(name: &str) -> BackendResult<Connection> {
    db::connection(name)
        .map_err(|_| BackendError::new("the central database connection is unavailable"))
}

/// The error for a statement that failed while doing `what`.
pub(crate) fn failed(what: &'static str) -> impl Fn(laravel::Error) -> BackendError {
    move |_| BackendError::new(format!("{what} failed"))
}

/// The id of the tenant that owns `domain`.
pub(crate) async fn tenant_for_domain(
    central: &str,
    domain: &Domain,
) -> BackendResult<Option<String>> {
    let row = connection(central)?
        .table("domains")
        .select(["tenant_id"])
        .filter(col("domain").eq(domain.as_str()))
        .use_write_connection()
        .first::<(String,)>()
        .await
        .map_err(failed("looking up the domain"))?;
    Ok(row.map(|(id,)| id))
}

/// Every tenant id, in order.
pub(crate) async fn tenant_ids(central: &str) -> BackendResult<Vec<String>> {
    let rows = connection(central)?
        .table("tenants")
        .select(["id"])
        .order_by(col("id").asc())
        .use_write_connection()
        .get::<(String,)>()
        .await
        .map_err(failed("listing tenants"))?;
    Ok(rows.into_iter().map(|(id,)| id).collect())
}
