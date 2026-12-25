//! Reading tenants for `tenant:list` and `tenant:show`.

use std::collections::BTreeMap;

use laravel::db::{AssertSqlSafe, Connection};

use crate::backend::BackendResult;
use crate::ops::admin::TenantSummary;
use crate::tenant::DatabaseName;

use crate::database_mode::DatabasePlacement;
use crate::mysql::central::{fail, fetch_row};
use crate::mysql::row::{RowError, TenantRow, row_from};
use crate::mysql::settings::MysqlSettings;

/// The summary of one stored tenant.
///
/// A default-mode tenant has no database of its own, so it reports the central database name. That
/// keeps `tenant:drop` from touching it (the command layer refuses the central database) until row
/// deletion for default mode exists (CMD-001, ADR-0006 section 6).
pub(super) fn summary_of(
    row: &TenantRow,
    domains: Vec<String>,
    settings: &MysqlSettings,
) -> Result<TenantSummary, RowError> {
    let id = row.tenant_id()?;
    let status = row.status.parse().map_err(|_| RowError::Status)?;
    let (host, database) = match row.placement(settings)? {
        DatabasePlacement::Dedicated(db) => (db.host, db.name),
        DatabasePlacement::Default => (
            settings.server.host.clone(),
            DatabaseName::new(settings.central_database.clone()).map_err(|_| RowError::Database)?,
        ),
    };
    Ok(TenantSummary {
        id,
        status,
        domains,
        host,
        database,
    })
}

fn domains_by_tenant(rows: &[laravel::db::Row]) -> laravel::Result<BTreeMap<String, Vec<String>>> {
    let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for row in rows {
        map.entry(row.try_get("tenant_id")?)
            .or_default()
            .push(row.try_get("domain")?);
    }
    Ok(map)
}

/// One tenant with its domains, or `None`.
pub(super) async fn one(
    conn: &Connection,
    settings: &MysqlSettings,
    id: &str,
) -> BackendResult<Option<TenantSummary>> {
    let Some(row) = fetch_row(conn, id).await? else {
        return Ok(None);
    };
    let rows = conn
        .query("SELECT tenant_id, domain FROM domains WHERE tenant_id = ? ORDER BY domain")
        .bind(id)
        .use_write_connection()
        .select()
        .await
        .map_err(|e| fail("reading the tenant's domains failed", e))?;
    let mut map =
        domains_by_tenant(&rows).map_err(|e| fail("reading the tenant's domains failed", e))?;
    let domains = map.remove(id).unwrap_or_default();
    summary_of(&row, domains, settings)
        .map(Some)
        .map_err(|e| fail("the tenant has invalid stored settings", e))
}

/// Every tenant, with its domains. A row that cannot be read fails the whole call and names the
/// tenant id, so an operator can repair it; nothing is skipped silently.
pub(super) async fn all(
    conn: &Connection,
    settings: &MysqlSettings,
) -> BackendResult<Vec<TenantSummary>> {
    let rows = conn
        .query(AssertSqlSafe(format!(
            "SELECT {} FROM tenants ORDER BY id",
            TenantRow::COLUMNS
        )))
        .use_write_connection()
        .select()
        .await
        .map_err(|e| fail("listing tenants failed", e))?;
    let domains = conn
        .query("SELECT tenant_id, domain FROM domains ORDER BY domain")
        .use_write_connection()
        .select()
        .await
        .map_err(|e| fail("listing domains failed", e))?;
    let mut by_tenant =
        domains_by_tenant(&domains).map_err(|e| fail("listing domains failed", e))?;
    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        let row = row_from(row).map_err(|e| fail("listing tenants failed", e))?;
        let doms = by_tenant.remove(&row.id).unwrap_or_default();
        let summary = summary_of(&row, doms, settings).map_err(|e| {
            fail(
                &format!(
                    "tenant `{}` has invalid stored settings",
                    row.id.escape_default()
                ),
                e,
            )
        })?;
        out.push(summary);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database_mode::DatabaseMode;
    use crate::mysql::settings::test_settings as settings;

    fn row(mode: &str, database: Option<&str>) -> TenantRow {
        TenantRow {
            id: "acme".into(),
            database: database.map(str::to_owned),
            status: "inactive".into(),
            mode: Some(mode.into()),
            host: None,
            port: None,
            username: None,
            password: None,
            user_host: None,
            engine: None,
        }
    }

    #[test]
    fn dedicated_tenant_reports_its_database_and_host() {
        let s = summary_of(
            &row("dedicated", Some("tenant_acme")),
            vec!["a.test".into()],
            &settings(),
        )
        .unwrap();
        assert_eq!(s.database.as_str(), "tenant_acme");
        assert_eq!(s.host, "db.internal");
        assert_eq!(s.domains, vec!["a.test"]);
        assert!(!s.status.is_servable());
    }

    #[test]
    fn default_tenant_reports_the_central_database_so_drop_refuses_it() {
        let s = summary_of(&row("default", None), vec![], &settings()).unwrap();
        assert_eq!(s.database.as_str(), "central_db");
        assert_eq!(DatabaseMode::Default.as_str(), "default");
    }

    #[test]
    fn inconsistent_rows_are_errors_not_guesses() {
        assert!(summary_of(&row("dedicated", None), vec![], &settings()).is_err());
        assert!(summary_of(&row("default", Some("tenant_acme")), vec![], &settings()).is_err());
        assert!(
            summary_of(&row("dedicated", Some("central_db")), vec![], &settings()).is_err(),
            "a row naming the central database is refused (L5)"
        );
    }
}
