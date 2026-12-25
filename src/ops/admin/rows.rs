//! A tenant's rows in the central `tenants` and `domains` tables, for the package's own
//! `TenantAdmin`s whose central database may be any engine. Everything goes through the query
//! builder. Errors are fixed texts: the framework's may name a host or a path.

use std::collections::HashMap;

use laravel::db::{self, Connection, Values, col};

use crate::backend::{BackendError, BackendResult};
use crate::domain::Domain;
use crate::ops::admin::{DomainInsert, DomainSet, TenantSummary};
use crate::tenant::TenantId;

pub(crate) use super::lookup::{connection, failed};

const READING: &str = "reading the tenants";

type Columns = (String, String, Option<String>, Option<String>);

fn summary(row: Columns, domains: Vec<String>) -> BackendResult<TenantSummary> {
    let (id, status, database, host) = row;
    let unusable = || BackendError::new("a stored tenant cannot be read");
    Ok(TenantSummary {
        id: TenantId::new(id).map_err(|_| unusable())?,
        status: status.parse().map_err(|_| unusable())?,
        domains,
        host: host.unwrap_or_default(),
        database: crate::tenant::DatabaseName::new(database.unwrap_or_default())
            .map_err(|_| unusable())?,
    })
}

/// Every tenant that can be read. This is only the early check on a taken domain or database: the
/// table's unique keys decide.
pub(crate) async fn all(central: &str) -> BackendResult<Vec<TenantSummary>> {
    let conn = connection(central)?;
    let rows = conn
        .table("tenants")
        .select(["id", "status", "database", "db_host"])
        .order_by(col("id").asc())
        .use_write_connection()
        .get::<Columns>()
        .await
        .map_err(failed(READING))?;
    let mut domains: HashMap<String, Vec<String>> = HashMap::new();
    for (tenant, domain) in conn
        .table("domains")
        .select(["tenant_id", "domain"])
        .use_write_connection()
        .get::<(String, String)>()
        .await
        .map_err(failed(READING))?
    {
        domains.entry(tenant).or_default().push(domain);
    }
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let own = domains.remove(&row.0).unwrap_or_default();
            summary(row, own).ok()
        })
        .collect())
}

/// One tenant, or `None`.
pub(crate) async fn one(central: &str, id: &TenantId) -> BackendResult<Option<TenantSummary>> {
    let conn = connection(central)?;
    let row = conn
        .table("tenants")
        .select(["id", "status", "database", "db_host"])
        .filter(col("id").eq(id.as_str()))
        .use_write_connection()
        .first::<Columns>()
        .await
        .map_err(failed(READING))?;
    let Some(row) = row else {
        return Ok(None);
    };
    summary(row, domain_names(&conn, id).await?).map(Some)
}

/// Whether the row still carries the provisioning marker.
pub(crate) async fn provisioning(central: &str, id: &TenantId) -> BackendResult<bool> {
    let row = connection(central)?
        .table("tenants")
        .select(["provisioning"])
        .filter(col("id").eq(id.as_str()))
        .use_write_connection()
        .first::<(bool,)>()
        .await
        .map_err(failed(READING))?;
    Ok(row.is_some_and(|(flag,)| flag))
}

/// Removes the row and its domains, only while the create is unfinished.
pub(crate) async fn release(central: &str, id: &TenantId) -> BackendResult<()> {
    let conn = connection(central)?;
    conn.transaction(async |_| {
        let removed = conn
            .table("tenants")
            .filter(col("id").eq(id.as_str()))
            .filter(col("provisioning").eq(true))
            .delete()
            .await?;
        if removed > 0 {
            // The foreign key does this too, where foreign keys are enforced.
            conn.table("domains")
                .filter(col("tenant_id").eq(id.as_str()))
                .delete()
                .await?;
        }
        Ok(())
    })
    .await
    .map_err(failed("removing the provisioning row"))
}

const DOMAINS: &str = "reading the tenant's domains";

async fn domain_names(conn: &Connection, id: &TenantId) -> BackendResult<Vec<String>> {
    let rows = conn
        .table("domains")
        .select(["domain"])
        .filter(col("tenant_id").eq(id.as_str()))
        .order_by(col("domain").asc())
        .use_write_connection()
        .get::<(String,)>()
        .await
        .map_err(failed(DOMAINS))?;
    Ok(rows.into_iter().map(|(domain,)| domain).collect())
}

/// The stored domains of `id`, or `None` when there is no such tenant.
pub(crate) async fn domains(central: &str, id: &TenantId) -> BackendResult<Option<DomainSet>> {
    let conn = connection(central)?;
    let known = conn
        .table("tenants")
        .filter(col("id").eq(id.as_str()))
        .use_write_connection()
        .count()
        .await
        .map_err(failed(READING))?;
    if known == 0 {
        return Ok(None);
    }
    let primary = conn
        .table("domains")
        .select(["domain"])
        .filter(col("tenant_id").eq(id.as_str()))
        .filter(col("is_primary").eq(true))
        .use_write_connection()
        .first::<(String,)>()
        .await
        .map_err(failed(DOMAINS))?;
    Ok(Some(DomainSet {
        all: domain_names(&conn, id).await?,
        primary: primary.map(|(domain,)| domain),
    }))
}

/// Gives `domain` to the tenant; the unique key keeps one owner.
pub(crate) async fn insert_domain(
    central: &str,
    id: &TenantId,
    domain: &Domain,
) -> BackendResult<DomainInsert> {
    let conn = connection(central)?;
    let row = Values::new()
        .set("domain", domain.as_str())
        .set("tenant_id", id.as_str())
        .set("created_at", db::raw!("CURRENT_TIMESTAMP"))
        .set("updated_at", db::raw!("CURRENT_TIMESTAMP"));
    match conn.table("domains").insert(row).await {
        Ok(_) => Ok(DomainInsert::Added),
        Err(error) if db::is_unique_violation(&error) => {
            let owner = conn
                .table("domains")
                .select(["tenant_id"])
                .filter(col("domain").eq(domain.as_str()))
                .use_write_connection()
                .first::<(String,)>()
                .await
                .map_err(failed(DOMAINS))?;
            Ok(if owner.is_some_and(|(owner,)| owner == id.as_str()) {
                DomainInsert::AlreadyOwn
            } else {
                DomainInsert::Taken
            })
        }
        Err(_) => Err(BackendError::new("adding the domain failed")),
    }
}

/// Removes `domain`, only when it is that tenant's.
pub(crate) async fn delete_domain(
    central: &str,
    id: &TenantId,
    domain: &Domain,
) -> BackendResult<bool> {
    let removed = connection(central)?
        .table("domains")
        .filter(col("tenant_id").eq(id.as_str()))
        .filter(col("domain").eq(domain.as_str()))
        .delete()
        .await
        .map_err(failed("removing the domain"))?;
    Ok(removed > 0)
}

/// Marks `domain` as the tenant's only primary domain.
pub(crate) async fn set_primary(
    central: &str,
    id: &TenantId,
    domain: &Domain,
) -> BackendResult<bool> {
    let conn = connection(central)?;
    conn.transaction(async |_| {
        let own = || {
            conn.table("domains")
                .filter(col("tenant_id").eq(id.as_str()))
        };
        let found = own()
            .filter(col("domain").eq(domain.as_str()))
            .count()
            .await?;
        if found == 0 {
            return Ok(false);
        }
        own().update(Values::new().set("is_primary", false)).await?;
        own()
            .filter(col("domain").eq(domain.as_str()))
            .update(Values::new().set("is_primary", true))
            .await?;
        Ok(true)
    })
    .await
    .map_err(failed("setting the primary domain"))
}
