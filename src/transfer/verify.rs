//! The checks after a copy.
//!
//! They do not trust the copy. Each reads the new database again on a new connection: the number of
//! rows by `COUNT(*)`, every row's content by digest, the foreign keys, and the next ids. The source
//! is then read a second time, to show that it is still what was copied.

use std::collections::BTreeMap;

use laravel::config::database::ConnectionConfig;
use laravel::db::AssertSqlSafe;
use sha2::{Digest as _, Sha256};

use super::catalog::{self, Catalog};
use super::digest::TableDigest;
use super::error::{TransferResult, failed, refused};
use super::plan::{TablePlan, plan, widest};
use super::quote::quote;
use super::read::Reader;
use super::row::convert_row;
use super::run::{Choices, Copied, Digests, EVERY, TransferProgress, Watch, fields};
use super::session::Session;
use super::{keys, next_id};

async fn count(session: &mut Session, table: &str) -> TransferResult<u64> {
    let name = quote(session.engine, table).map_err(|problem| refused(problem.to_string()))?;
    let rows = session
        .tx
        .query(AssertSqlSafe(format!("SELECT COUNT(*) FROM {name}")))
        .scalar::<i64>()
        .await
        .map_err(failed(format!("counting table {table:?}")))?;
    Ok(rows.and_then(|rows| u64::try_from(rows).ok()).unwrap_or(0))
}

/// Checks the new database against what was copied, on a new connection.
pub(crate) async fn verify(
    source: &mut Session,
    target: &ConnectionConfig,
    copied: &Copied,
    skip: &[String],
    watch: Watch<'_>,
) -> TransferResult {
    let mut session = Session::source(
        copied.route.to,
        target.clone(),
        super::session::Hold::Snapshot,
        &[],
    )
    .await?;
    let checked = verify_on(source, &mut session, copied, skip, watch).await;
    session.close().await;
    checked
}

async fn verify_on(
    source: &mut Session,
    target: &mut Session,
    copied: &Copied,
    skip: &[String],
    watch: Watch<'_>,
) -> TransferResult {
    for (table, next) in copied.tables.iter().zip(&copied.next_ids) {
        watch.go_on()?;
        let name = table.name();
        let copy = copied.digests.get(name).cloned().unwrap_or_default();
        let (here, there) = (
            count(source, &table.source.name).await?,
            count(target, name).await?,
        );
        if here != copy.rows || there != copy.rows {
            return Err(refused(format!(
                "table {name:?} has {there} rows in the new database, {here} in the current one, \
                 and {} were copied",
                copy.rows
            )));
        }
        if read_back(target, table, copy.rows, watch).await? != copy {
            return Err(refused(format!(
                "the content of table {name:?} is not the same in the new database"
            )));
        }
        next_id::check(target, &table.target, *next).await?;
    }
    let made = catalog::read(&mut target.tx, copied.route.to).await?;
    let keys_of = |catalog: &[catalog::Table]| -> usize {
        catalog.iter().map(|table| table.foreign_keys.len()).sum()
    };
    let planned: Vec<_> = copied.tables.iter().map(|t| t.target.clone()).collect();
    let still: Vec<_> = made
        .tables
        .iter()
        .filter(|table| !skip.contains(&table.name))
        .cloned()
        .collect();
    if keys_of(&planned) != keys_of(&still) {
        return Err(refused("a foreign key of the new database is missing"));
    }
    keys::check(target, &made, "new", skip).await
}

async fn read_back(
    target: &mut Session,
    table: &TablePlan,
    of: u64,
    watch: Watch<'_>,
) -> TransferResult<TableDigest> {
    let mut digest = TableDigest::default();
    let mut reader = Reader::open(target, table.name(), &table.write)?;
    while let Some(raw) = reader.next().await? {
        let mut values = Vec::with_capacity(raw.len());
        for (pair, cell) in table.pairs.iter().zip(&raw) {
            values.push(pair.read_back(cell).map_err(|problem| {
                refused(format!(
                    "table {:?}, column {:?} of the new database: {problem}",
                    table.name(),
                    pair.target.name
                ))
            })?);
        }
        digest.add(&fields(table, &values));
        if digest.rows % EVERY == 0 {
            watch.go_on()?;
            (watch.tell)(TransferProgress::Verifying {
                table: table.name().to_owned(),
                rows: digest.rows,
                of,
            });
        }
    }
    Ok(digest)
}

/// Reads the source again, from the start, on its own connection, and refuses when it is not exactly
/// what was copied. Returns the digests [`look`] would find, for a later comparison.
pub(crate) async fn unchanged(
    source: &mut Session,
    copied: &Copied,
    choices: &Choices,
    watch: Watch<'_>,
) -> TransferResult<Digests> {
    let route = copied.route;
    let current = catalog::read(&mut source.tx, route.from).await?;
    let looks = plan(route, &current, &widest(route, &current), &choices.skip)?;
    if looks.len() != copied.tables.len() {
        return Err(refused(
            "the tenant's tables changed while they were copied",
        ));
    }
    let mut digests = Digests::new();
    for (table, look) in copied.tables.iter().zip(&looks) {
        let name = table.name();
        let changed = || refused(format!("table {name:?} changed while it was copied"));
        if table.read != look.read {
            return Err(changed());
        }
        let (mut now, mut later) = (TableDigest::default(), TableDigest::default());
        let mut reader = Reader::open(source, &table.source.name, &table.read)?;
        while let Some(raw) = reader.next().await? {
            let (values, _) = convert_row(name, &table.pairs, &raw, choices.zero_dates)?;
            now.add(&fields(table, &values));
            let (values, _) = convert_row(name, &look.pairs, &raw, choices.zero_dates)?;
            later.add(&fields(look, &values));
            if now.rows % EVERY == 0 {
                watch.go_on()?;
            }
        }
        if copied.digests.get(name) != Some(&now) {
            return Err(changed());
        }
        digests.insert(name.to_owned(), later);
    }
    Ok(digests)
}

/// One text for all tables: their names, row counts and contents.
pub(crate) fn seal(digests: &Digests) -> String {
    let mut hash = Sha256::new();
    for (name, digest) in digests {
        hash.update((name.len() as u64).to_be_bytes());
        hash.update(name.as_bytes());
        hash.update(digest.rows.to_be_bytes());
        hash.update(digest.sum);
    }
    hash.finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The row counts of a database, for the report on what going back would lose.
pub(crate) async fn row_counts(session: &mut Session) -> TransferResult<BTreeMap<String, u64>> {
    let found: Catalog = catalog::read(&mut session.tx, session.engine).await?;
    let mut counts = BTreeMap::new();
    for table in &found.tables {
        counts.insert(table.name.clone(), count(session, &table.name).await?);
    }
    Ok(counts)
}
