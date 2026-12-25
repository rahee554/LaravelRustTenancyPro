//! One resource into one tenant, in one transaction on the tenant's database.

use std::collections::BTreeSet;

use laravel::db::{AssertSqlSafe, Connection, Driver, Transaction, Value};

use super::counts::{SyncCounts, SyncOptions};
use super::decide::{Action, Existing, decide};
use super::ledger;
use super::resource::SyncResource;
use super::rows::{self, LEDGER, LOCKS, mark};

/// Why a tenant's rows were not synced: a fixed text, safe to print.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Refused(pub(super) &'static str);

/// Reports the database's error to the application and keeps only `what`.
pub(super) fn step(what: &'static str) -> impl FnOnce(laravel::Error) -> Refused {
    move |error| {
        laravel::report(error);
        Refused(what)
    }
}

pub(super) const LEDGER_FAILED: &str = "the sync records of the tenant could not be used";
const CENTRAL_FAILED: &str = "reading the central table failed";
const READ_FAILED: &str = "reading the tenant table failed";
const WRITE_FAILED: &str = "writing the tenant table failed";

/// Syncs `resource` into the database behind `target` for tenant `id`. `central` and `target` are
/// named connections, so neither depends on the default connection.
pub(super) async fn apply(
    resource: &SyncResource,
    central: &Connection,
    target: &Connection,
    id: &str,
    options: SyncOptions,
) -> Result<SyncCounts, Refused> {
    let driver = target.driver();
    let has_ledger = if options.dry_run {
        target
            .schema()
            .has_table(LEDGER)
            .await
            .map_err(step(LEDGER_FAILED))?
    } else {
        ledger::prepare(resource, target, driver)
            .await
            .map_err(step(LEDGER_FAILED))?;
        true
    };
    // Dropping the transaction on any early return rolls it back.
    let mut tx = target
        .begin()
        .await
        .map_err(step("the tenant transaction could not start"))?;
    if !options.dry_run {
        // Before the central rows are read: a second run for this tenant waits here, and then
        // reads rows at least as new as ours.
        let sql = format!(
            "UPDATE {LOCKS} SET runs = runs + 1 WHERE resource = {}",
            mark(driver, 1)
        );
        tx.query(AssertSqlSafe(sql))
            .bind(resource.name.clone())
            .update()
            .await
            .map_err(step("another sync holds this tenant"))?;
    }
    let wanted = read_central(resource, central, id).await?;
    let ours = if has_ledger {
        ledger::recorded(&mut tx, resource, driver)
            .await
            .map_err(step(LEDGER_FAILED))?
    } else {
        BTreeSet::new()
    };

    // Every chosen row is looked up before anything is written.
    let mut keys = BTreeSet::new();
    let mut chosen = Vec::with_capacity(wanted.len());
    for row in &wanted {
        let Some(key) = row.first().and_then(rows::key_text) else {
            return Err(Refused("a central row has no usable key"));
        };
        if !keys.insert(key.clone()) {
            return Err(Refused("two central rows have the same key"));
        }
        let found = lookup(&mut tx, resource, driver, &row[0], Some(row)).await?;
        chosen.push((key, row, found));
    }
    // The keys, as the tenant table holds them, of the rows that stay.
    let staying: BTreeSet<&str> = chosen
        .iter()
        .filter_map(|(_, _, found)| found.key.as_deref())
        .collect();

    // Old records and their rows go first: a new row may need a unique value one of them holds.
    let mut counts = SyncCounts::default();
    let mut renamed = BTreeSet::new();
    for key in ours.difference(&keys) {
        let Some(value) = rows::key_value(resource.key.kind, key) else {
            return Err(Refused("a recorded key does not fit the key type"));
        };
        let found = lookup(&mut tx, resource, driver, &value, None).await?;
        // The database takes the old key and a chosen one for the same row (a key column that
        // ignores case): the row stays, and only its record moves to the new key.
        if let Some(stored) = found.key
            && staying.contains(stored.as_str())
        {
            renamed.insert(stored);
            if !options.dry_run {
                ledger::forget(&mut tx, resource, driver, key).await?;
            }
            continue;
        }
        let action = decide(false, found.existing, true, options.delete, resource.adopt);
        let row = [value];
        perform(
            &mut tx,
            resource,
            driver,
            action,
            key,
            &row,
            options.dry_run,
        )
        .await?;
        counts.add(action);
    }

    // Updates before inserts, for the same reason.
    for inserting in [false, true] {
        for (key, row, found) in &chosen {
            let moved = found.key.as_ref().is_some_and(|k| renamed.contains(k));
            let ours = ours.contains(key) || moved;
            let action = decide(true, found.existing, ours, options.delete, resource.adopt);
            if (action == Action::Insert) != inserting {
                continue;
            }
            perform(&mut tx, resource, driver, action, key, row, options.dry_run).await?;
            if moved && !options.dry_run {
                ledger::record(&mut tx, resource, driver, key).await?;
            }
            counts.add(action);
        }
    }

    if options.dry_run {
        tx.rollback().await.map_err(step(READ_FAILED))?;
    } else {
        tx.commit().await.map_err(step(WRITE_FAILED))?;
    }
    Ok(counts)
}

async fn read_central(
    resource: &SyncResource,
    central: &Connection,
    id: &str,
) -> Result<Vec<Vec<Value<'static>>>, Refused> {
    let (sql, values) = rows::select_central(central.driver(), resource, id);
    let mut query = central.query(AssertSqlSafe(sql)).use_write_connection();
    for value in values {
        query = query.bind(value);
    }
    let found = query.select().await.map_err(step(CENTRAL_FAILED))?;
    if found.len() > resource.max_rows {
        return Err(Refused("more central rows than the resource's max_rows"));
    }
    found
        .iter()
        .map(|row| rows::values(row, resource).map_err(step(CENTRAL_FAILED)))
        .collect()
}

/// The tenant table's row for one key.
struct Found {
    existing: Existing,
    /// The key as the row holds it, which the database may spell differently.
    key: Option<String>,
}

/// The tenant's row under `key`, compared with the central `row` when there is one.
async fn lookup(
    tx: &mut Transaction<'_>,
    resource: &SyncResource,
    driver: Driver,
    key: &Value<'static>,
    row: Option<&[Value<'static>]>,
) -> Result<Found, Refused> {
    let found = tx
        .query(AssertSqlSafe(rows::select_one(driver, resource)))
        .bind(key.clone())
        .select()
        .await
        .map_err(step(READ_FAILED))?;
    let one = match found.as_slice() {
        [] => {
            return Ok(Found {
                existing: Existing::Absent,
                key: None,
            });
        }
        [one] => one,
        _ => return Err(Refused("the key is not unique in the tenant table")),
    };
    let stored = rows::value(one, &resource.key).map_err(step(READ_FAILED))?;
    let existing = match row {
        None => Existing::Same,
        // The key matched by the database's own comparison; only the columns are compared.
        Some(row) => {
            let have = rows::values(one, resource).map_err(step(READ_FAILED))?;
            if have.get(1..) == row.get(1..) {
                Existing::Same
            } else {
                Existing::Different
            }
        }
    };
    Ok(Found {
        existing,
        key: rows::key_text(&stored),
    })
}

/// `row` is the central row, key first; for a delete it holds the key only.
async fn perform(
    tx: &mut Transaction<'_>,
    resource: &SyncResource,
    driver: Driver,
    action: Action,
    key: &str,
    row: &[Value<'static>],
    dry_run: bool,
) -> Result<(), Refused> {
    if dry_run {
        return Ok(());
    }
    match action {
        Action::Insert => {
            let mut query = tx.query(AssertSqlSafe(rows::insert(driver, resource)));
            for value in row {
                query = query.bind(value.clone());
            }
            query.insert().await.map_err(step(WRITE_FAILED))?;
            ledger::record(tx, resource, driver, key).await?;
        }
        Action::Update => {
            let mut query = tx.query(AssertSqlSafe(rows::update(driver, resource)));
            for value in row.iter().skip(1).chain(row.first()) {
                query = query.bind(value.clone());
            }
            query.update().await.map_err(step(WRITE_FAILED))?;
        }
        Action::Delete => {
            let mut query = tx.query(AssertSqlSafe(rows::delete(driver, resource)));
            for value in row.iter().take(1) {
                query = query.bind(value.clone());
            }
            query.delete().await.map_err(step(WRITE_FAILED))?;
            ledger::forget(tx, resource, driver, key).await?;
        }
        Action::Forget => ledger::forget(tx, resource, driver, key).await?,
        Action::Unchanged | Action::Conflict | Action::Stale | Action::Nothing => {}
    }
    Ok(())
}
