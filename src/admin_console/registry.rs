//! What the pages read from the central registry: tenants, domains, scheduled deletions and
//! maintenance. Read only, on the central connection passed in.

use std::collections::HashMap;
use std::time::Duration;

use laravel::db::{Connection, any, col};

use super::audit_log;
use crate::errorlog::store as error_log;

/// Tenants on one page.
pub(crate) const PER_PAGE: u64 = 50;

/// One tenant as the registry holds it.
#[derive(Debug)]
pub(crate) struct TenantRow {
    pub(crate) id: String,
    pub(crate) name: Option<String>,
    pub(crate) status: String,
    pub(crate) database: Option<String>,
}

type Columns = (String, Option<String>, String, Option<String>);

fn row((id, name, status, database): Columns) -> TenantRow {
    TenantRow {
        id,
        name,
        status,
        database,
    }
}

/// One page of tenants by id, and how many match. `search` is found in an id, name or domain.
pub(crate) async fn page(
    conn: &Connection,
    search: Option<&str>,
    page: u64,
) -> laravel::Result<(Vec<TenantRow>, u64)> {
    let query = || {
        conn.table("tenants")
            .when_some(search.map(str::to_owned), |query, text| {
                let owners = conn
                    .table("domains")
                    .select(["tenant_id"])
                    .filter(col("domain").contains(&text));
                query.filter(any([
                    col("id").contains(&text),
                    col("name").contains(&text),
                    col("id").is_in(owners),
                ]))
            })
    };
    let total = query().count().await?;
    let rows = query()
        .select(["id", "name", "status", "database"])
        .order_by(col("id").asc())
        .for_page(page, PER_PAGE)
        .get::<Columns>()
        .await?;
    Ok((rows.into_iter().map(row).collect(), total))
}

/// Every tenant that matches `search`, by id; for the orders the database cannot make here.
pub(crate) async fn matching(
    conn: &Connection,
    search: Option<&str>,
) -> laravel::Result<Vec<TenantRow>> {
    let rows = conn
        .table("tenants")
        .when_some(search.map(str::to_owned), |query, text| {
            let owners = conn
                .table("domains")
                .select(["tenant_id"])
                .filter(col("domain").contains(&text));
            query.filter(any([
                col("id").contains(&text),
                col("name").contains(&text),
                col("id").is_in(owners),
            ]))
        })
        .select(["id", "name", "status", "database"])
        .order_by(col("id").asc())
        .get::<Columns>()
        .await?;
    Ok(rows.into_iter().map(row).collect())
}

/// The tenant with exactly this id.
pub(crate) async fn find(conn: &Connection, id: &str) -> laravel::Result<Option<TenantRow>> {
    let found = conn
        .table("tenants")
        .select(["id", "name", "status", "database"])
        .filter(col("id").eq(id))
        .first::<Columns>()
        .await?;
    // A collation may match another spelling.
    Ok(found.map(row).filter(|tenant| tenant.id == id))
}

/// The tenants with these ids, by id.
pub(crate) async fn by_ids(
    conn: &Connection,
    ids: &[String],
) -> laravel::Result<HashMap<String, TenantRow>> {
    let rows = conn
        .table("tenants")
        .select(["id", "name", "status", "database"])
        .filter(col("id").is_in(ids.to_vec()))
        .get::<Columns>()
        .await?;
    let named = |found: Columns| (found.0.clone(), row(found));
    Ok(rows.into_iter().map(named).collect())
}

/// The domains of these tenants, each list sorted.
pub(crate) async fn domains(
    conn: &Connection,
    ids: &[String],
) -> laravel::Result<HashMap<String, Vec<String>>> {
    let rows = conn
        .table("domains")
        .select(["tenant_id", "domain"])
        .filter(col("tenant_id").is_in(ids.to_vec()))
        .order_by(col("domain").asc())
        .get::<(String, String)>()
        .await?;
    let mut all: HashMap<String, Vec<String>> = HashMap::new();
    for (tenant, domain) in rows {
        all.entry(tenant).or_default().push(domain);
    }
    Ok(all)
}

/// When the tenant is due to be deleted, if a deletion is scheduled.
pub(crate) async fn deletion(conn: &Connection, id: &str) -> laravel::Result<Option<i64>> {
    let row = conn
        .table("tenant_deletions")
        .select(["purge_after"])
        .filter(col("tenant_id").eq(id))
        .first::<(i64,)>()
        .await?;
    Ok(row.map(|(at,)| at))
}

/// The maintenance rows that apply to the tenant: scope, message and start.
pub(crate) async fn maintenance(
    conn: &Connection,
    id: &str,
) -> laravel::Result<Vec<(String, Option<String>, i64)>> {
    conn.table("tenancy_maintenance")
        .select(["scope", "message", "started_at"])
        .filter(col("scope").is_in(vec!["all".to_owned(), format!("tenant:{id}")]))
        .order_by(col("scope").asc())
        .get::<(String, Option<String>, i64)>()
        .await
}

/// What the list shows beside its tenants: open errors and maintenance.
#[derive(Debug, Default)]
pub(crate) struct Attention {
    /// `None` when they could not be read: the list then says so instead of showing no errors.
    pub(crate) errors: Option<HashMap<String, i64>>,
    /// The reason is that the table is not there: `migrate` has not run.
    pub(crate) no_error_table: bool,
    maintenance: HashMap<String, Option<String>>,
    /// Maintenance of all tenants, with its message.
    pub(crate) all: Option<Option<String>>,
}

impl Attention {
    /// Open entries of the error log.
    pub(crate) fn errors(&self, id: &str) -> i64 {
        let open = self.errors.as_ref().and_then(|errors| errors.get(id));
        open.copied().unwrap_or(0)
    }

    /// The tenant's own maintenance, with its message.
    pub(crate) fn maintenance(&self, id: &str) -> Option<Option<&str>> {
        self.maintenance.get(id).map(Option::as_deref)
    }
}

/// The longest the list waits for the error table, which a migration may hold a lock on.
const ERRORS_LIMIT: Duration = Duration::from_secs(3);

/// `work`, or an error when it takes longer than `limit`.
async fn in_time<T>(
    limit: Duration,
    work: impl Future<Output = laravel::Result<T>>,
) -> laravel::Result<T> {
    laravel::task::timeout(limit, work).await?
}

/// Open entries of the error log by tenant; `None` without the table.
async fn open_errors(
    conn: &Connection,
    ids: &[String],
) -> laravel::Result<Option<HashMap<String, i64>>> {
    if !error_log::ready(conn).await? {
        return Ok(None);
    }
    let open = conn
        .table(error_log::TABLE)
        .select(("tenant_id", col("id").count().alias("open_entries")))
        .filter(col("tenant_id").is_in(ids.to_vec()))
        .filter(col("solved_at").is_null())
        .group_by(["tenant_id"])
        .get::<(String, i64)>()
        .await?;
    Ok(Some(open.into_iter().collect()))
}

/// [`Attention`] of these tenants, in a fixed number of queries however many they are.
pub(crate) async fn attention(conn: &Connection, ids: &[String]) -> laravel::Result<Attention> {
    let mut found = Attention::default();
    // The marks are extra: without them the list still opens and its actions work.
    match in_time(ERRORS_LIMIT, open_errors(conn, ids)).await {
        Ok(errors) => {
            found.no_error_table = errors.is_none();
            found.errors = errors;
        }
        Err(error) => audit_log::log_failure("open errors", &error),
    }
    let mut scopes = vec!["all".to_owned()];
    scopes.extend(ids.iter().map(|id| format!("tenant:{id}")));
    let rows = conn
        .table("tenancy_maintenance")
        .select(["scope", "message"])
        .filter(col("scope").is_in(scopes))
        .get::<(String, Option<String>)>()
        .await?;
    for (scope, message) in rows {
        match scope.strip_prefix("tenant:") {
            Some(id) => {
                found.maintenance.insert(id.to_owned(), message);
            }
            None => found.all = Some(message),
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[laravel::test]
    async fn a_table_that_does_not_answer_is_an_unreadable_one() {
        let locked = std::future::pending::<laravel::Result<()>>();
        assert!(in_time(Duration::from_millis(20), locked).await.is_err());
        let answered = in_time(Duration::from_secs(3), async { Ok(7) }).await;
        assert_eq!(answered.expect("in time"), 7);
    }
}
