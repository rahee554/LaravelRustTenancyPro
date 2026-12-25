//! Where the tenant ids of a run come from, one page at a time.

use laravel::db;

use super::RunError;
use crate::backend::{BackendError, BackendResult, BoxFuture};
use crate::tenant::TenantId;

/// Lists tenant ids in pages. [`SqlTenantSource`] reads the central `tenants` table; an
/// application that keeps its tenants elsewhere implements this.
pub trait TenantSource: Send + Sync {
    /// At most `limit` ids that come after `after` (`None`: from the start), in the source's own
    /// order, which must be the same on every call. An empty page ends the list.
    fn page<'a>(
        &'a self,
        after: Option<&'a str>,
        limit: usize,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>>;
}

/// The ids of the central `tenants` table, through the framework connection named at construction
/// (the central one). Every status is listed; the run skips the tenants that are not active. The
/// SQL is the same for MySQL, MariaDB, PostgreSQL and SQLite.
#[derive(Debug, Clone)]
pub struct SqlTenantSource {
    connection: String,
}

impl SqlTenantSource {
    /// Reads from `connection`, which must reach the central database.
    pub fn new(connection: impl Into<String>) -> Self {
        Self {
            connection: connection.into(),
        }
    }
}

impl TenantSource for SqlTenantSource {
    fn page<'a>(
        &'a self,
        after: Option<&'a str>,
        limit: usize,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async move {
            let failed = |e: laravel::Error| {
                BackendError::new(format!("reading the tenant list failed: {e}"))
            };
            let conn = db::connection(&self.connection).map_err(failed)?;
            // No tenant id is empty, so the empty text comes before all of them.
            let after = after.unwrap_or_default();
            let limit = i64::try_from(limit).unwrap_or(i64::MAX);
            let rows = db::query!(
                conn,
                "SELECT id FROM tenants WHERE id > {after} ORDER BY id LIMIT {limit}"
            )
            .select()
            .await
            .map_err(failed)?;
            rows.iter()
                .map(|row| row.try_get::<String>("id").map_err(failed))
                .collect()
        })
    }
}

/// The pages of one run: the named tenants, or the source's.
pub(super) struct Pages<'a> {
    source: &'a dyn TenantSource,
    named: Option<&'a [TenantId]>,
    size: usize,
    cursor: Option<String>,
}

impl<'a> Pages<'a> {
    pub(super) fn new(
        source: &'a dyn TenantSource,
        named: Option<&'a [TenantId]>,
        size: usize,
    ) -> Self {
        Self {
            source,
            named,
            size,
            cursor: None,
        }
    }

    pub(super) async fn next(&mut self) -> Result<Option<Vec<TenantId>>, RunError> {
        if let Some(named) = self.named {
            let (page, rest) = named.split_at(self.size.min(named.len()));
            self.named = Some(rest);
            return Ok((!page.is_empty()).then(|| page.to_vec()));
        }
        let page = self
            .source
            .page(self.cursor.as_deref(), self.size)
            .await
            .map_err(|error| {
                laravel::report(laravel::Error::msg(error.to_string()));
                RunError::Source
            })?;
        let Some(last) = page.last() else {
            return Ok(None);
        };
        // A source that does not move on would run the same tenants for ever.
        if self.cursor.as_ref() == Some(last) {
            return Err(RunError::Source);
        }
        self.cursor = Some(last.clone());
        page.into_iter()
            .map(|id| TenantId::new(id).map_err(|_| RunError::Source))
            .collect::<Result<Vec<_>, _>>()
            .map(Some)
    }

    /// The named tenants no page has handed out yet; nothing for a source's list.
    pub(super) fn remaining_named(&self) -> impl Iterator<Item = TenantId> + use<'a> {
        self.named.unwrap_or_default().iter().cloned()
    }
}
