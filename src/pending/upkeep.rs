//! `tenant:pending-create`, `-list`, `-migrate` and `-clear`.

use super::PendingState::{Building, Claimed, Ready, Removing};
use super::{PendingDatabase, PendingPool};
use crate::backend::{BackendError, BackendResult};
use crate::tenant::DatabaseName;

/// What [`fill`] did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct FillReport {
    /// New databases.
    pub built: Vec<DatabaseName>,
    /// Ready databases that were out of date and were migrated.
    pub migrated: Vec<DatabaseName>,
    /// Ready, current databases afterwards.
    pub ready: usize,
}

/// What [`migrate`] did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct MigrateReport {
    /// Migrated databases.
    pub migrated: Vec<DatabaseName>,
    /// Databases that failed, with the reason. They stay out of date, so they are never claimed.
    pub failed: Vec<(DatabaseName, String)>,
}

/// What [`clear`] did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ClearReport {
    /// Databases dropped, with their records.
    pub removed: Vec<DatabaseName>,
    /// Databases not dropped, with the reason.
    pub kept: Vec<(DatabaseName, &'static str)>,
    /// Databases whose drop failed. The next run tries again.
    pub failed: Vec<(DatabaseName, String)>,
}

fn supported(pool: &PendingPool) -> BackendResult<()> {
    match pool.engine.refusal() {
        Some(why) => Err(BackendError::new(why)),
        None => Ok(()),
    }
}

fn current_ready(rows: &[PendingDatabase], current: &[String]) -> usize {
    rows.iter()
        .filter(|r| r.state == Ready && r.migrations == current)
        .count()
}

/// Migrates every ready database that is out of date.
pub async fn migrate(pool: &PendingPool) -> BackendResult<MigrateReport> {
    supported(pool)?;
    let current = pool.engine.migrations().await?;
    let mut report = MigrateReport::default();
    for row in pool.store.list().await? {
        if row.state != Ready || row.migrations == current {
            continue;
        }
        if !pool.engine.exists(&row.name).await? {
            pool.store.delete(&row.name).await?;
            continue;
        }
        match pool.engine.migrate(&row.name).await {
            Ok(()) => {
                if pool.store.publish(&row.name, Ready, &current).await? {
                    report.migrated.push(row.name);
                }
            }
            Err(e) => report.failed.push((row.name, e.to_string())),
        }
    }
    Ok(report)
}

/// Makes one new ready database.
async fn build(pool: &PendingPool, current: &[String]) -> BackendResult<DatabaseName> {
    let name = pool.engine.new_name()?;
    if pool.store.tenant_naming(&name).await?.is_some() {
        return Err(BackendError::new("a tenant already names the new database"));
    }
    pool.store.insert(&name).await?;
    if let Err(e) = pool.engine.create(&name).await {
        // The record stays when the database may be there.
        if matches!(pool.engine.exists(&name).await, Ok(false)) {
            pool.store.delete(&name).await?;
        }
        return Err(e);
    }
    let failure = match pool.engine.migrate(&name).await {
        Ok(()) => {
            // An error here keeps everything: the write may have applied.
            if pool.store.publish(&name, Building, current).await? {
                return Ok(name);
            }
            BackendError::new("the new database was cleared while it was being built")
        }
        Err(e) => e,
    };
    match pool.engine.drop_database(&name).await {
        Ok(()) => {
            pool.store.delete(&name).await?;
            Err(failure)
        }
        Err(e) => Err(BackendError::new(format!(
            "{failure}; the database `{}` could not be dropped ({e}); run tenant:pending-clear",
            name.as_str()
        ))),
    }
}

/// Tops the pool up to `target` ready, current databases: migrates the outdated ones first, then
/// builds what is missing. Two runs at once can end with more than `target`.
pub async fn fill(pool: &PendingPool, target: usize) -> BackendResult<FillReport> {
    let migrated = migrate(pool).await?;
    if let Some((name, why)) = migrated.failed.first() {
        return Err(BackendError::new(format!(
            "migrating the pre-created database `{}` failed: {why}",
            name.as_str()
        )));
    }
    let current = pool.engine.migrations().await?;
    let mut report = FillReport {
        migrated: migrated.migrated,
        ..FillReport::default()
    };
    for _ in 0..target {
        if current_ready(&pool.store.list().await?, &current) >= target {
            break;
        }
        report.built.push(build(pool, &current).await?);
    }
    report.ready = current_ready(&pool.store.list().await?, &current);
    Ok(report)
}

/// One line per record: name, state, and `outdated` or the claiming tenant.
pub async fn list_lines(pool: &PendingPool) -> BackendResult<Vec<String>> {
    supported(pool)?;
    let current = pool.engine.migrations().await?;
    let mut rows = pool.store.list().await?;
    rows.sort_by(|a, b| a.name.as_str().cmp(b.name.as_str()));
    Ok(rows
        .iter()
        .map(|r| {
            let note = match (&r.claimed_by, r.state) {
                (Some(id), _) => format!("tenant {id}"),
                (None, Ready) if r.migrations != current => "outdated".to_owned(),
                (None, Ready) => "current".to_owned(),
                _ => "-".to_owned(),
            };
            format!("{}\t{}\t{note}", r.name.as_str(), r.state.as_str())
        })
        .collect())
}

/// Drops every pre-created database and its record. A database that a `tenants` row names is never
/// dropped. Each record is first moved to `removing`, so a create that is running either already
/// has its tenant row (seen here) or finds its claim gone and fails.
pub async fn clear(pool: &PendingPool) -> BackendResult<ClearReport> {
    supported(pool)?;
    let mut report = ClearReport::default();
    for row in pool.store.list().await? {
        let name = row.name;
        if row.state != Removing && !pool.store.set_state(&name, row.state, Removing).await? {
            report.kept.push((name, "it changed meanwhile; run again"));
            continue;
        }
        match pool.store.tenant_naming(&name).await? {
            Some(true) => {
                // A record already `removing` has lost its earlier state.
                let back = match row.state {
                    Removing if row.claimed_by.is_some() => Claimed,
                    Removing => Ready,
                    other => other,
                };
                pool.store.set_state(&name, Removing, back).await?;
                report
                    .kept
                    .push((name, "a tenant:create that has not finished uses it"));
            }
            Some(false) => {
                pool.store.delete(&name).await?;
                report
                    .kept
                    .push((name, "a tenant uses it; only its pool record was removed"));
            }
            None => match pool.engine.drop_database(&name).await {
                Ok(()) => {
                    pool.store.delete(&name).await?;
                    report.removed.push(name);
                }
                Err(e) => report.failed.push((name, e.to_string())),
            },
        }
    }
    Ok(report)
}
