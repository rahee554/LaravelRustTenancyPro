//! Looks at one tenant's database and what it still has to run, and keeps the result, so lists
//! never open a tenant database.

use std::collections::HashSet;

use laravel::db::Connection;

use super::inspector::{self, LIMIT, Problem};
use super::store::facts::{self, Facts};
use crate::backend::TenancyBackend;
use crate::plan::Target;

/// The migrations of one database, by name.
#[derive(Debug, Default)]
pub(crate) struct Migrations {
    pub(crate) applied: Vec<String>,
    pub(crate) pending: Vec<String>,
    /// Recorded but no longer in the code.
    pub(crate) orphaned: Vec<String>,
}

/// What the code expects and the database has recorded; `None` when it cannot be told in time.
pub(crate) async fn migrations(target: &Target) -> Option<Migrations> {
    let backend = laravel::resolve::<dyn TenancyBackend>().await.ok()?;
    let read = async {
        let expected = backend.expected_migrations(target).await?;
        let recorded = backend.recorded_migrations(target).await?;
        Ok::<_, crate::backend::BackendError>((expected, recorded))
    };
    let (expected, recorded) = laravel::task::timeout(LIMIT, read).await.ok()?.ok()?;
    let has: HashSet<&str> = recorded.iter().map(String::as_str).collect();
    let knows: HashSet<&str> = expected.iter().map(String::as_str).collect();
    let pending = expected
        .iter()
        .filter(|name| !has.contains(name.as_str()))
        .cloned()
        .collect();
    let orphaned = recorded
        .iter()
        .filter(|name| !knows.contains(name.as_str()))
        .cloned()
        .collect();
    Some(Migrations {
        applied: recorded.clone(),
        pending,
        orphaned,
    })
}

/// Looks at the tenant now and stores what it found.
pub(crate) async fn check(conn: &Connection, id: &str, now: i64) -> laravel::Result<Facts> {
    let mut facts = Facts {
        tenant_id: id.to_owned(),
        engine: "unknown".to_owned(),
        size_bytes: None,
        tables: None,
        pending: None,
        problem: None,
        checked_at: now,
    };
    match inspector::look(id).await {
        Ok(found) => {
            facts.engine = found.engine.to_owned();
            facts.size_bytes = found.size_bytes;
            facts.tables = i64::try_from(found.table_count).ok();
            facts.pending = migrations(&Target::Tenant(id.to_owned()))
                .await
                .and_then(|m| i64::try_from(m.pending.len()).ok());
        }
        Err(problem) => {
            facts.problem = Some(problem.words().to_owned());
            if problem != Problem::UnknownEngine {
                // The last known engine stays.
                if let Some(old) = facts::find(conn, id).await? {
                    facts.engine = old.engine;
                }
            }
        }
    }
    facts::save(conn, &facts).await?;
    Ok(facts)
}
