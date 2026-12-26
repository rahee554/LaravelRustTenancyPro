//! The transfer of one database into another, new one: the look before anything is made, and the
//! copy. The checks after it are in `verify.rs`.

use std::collections::BTreeMap;

use laravel::config::database::ConnectionConfig;

use super::catalog;
use super::digest::{Field, TableDigest};
use super::encode::ZeroDates;
use super::error::{TransferError, TransferResult, refused};
use super::family::Route;
use super::plan::{TablePlan, plan, widest};
use super::read::Reader;
use super::row::convert_row;
use super::session::{Session, run_ddl};
use super::write::{Writer, empty};
use super::{keys, next_id};
use crate::ops::backup::StopFlag;

/// How far a transfer is.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum TransferProgress {
    /// Rows read from the current database before anything is made.
    Checking {
        /// The table.
        table: String,
        /// Rows so far.
        rows: u64,
    },
    /// Rows written to the new database.
    Copying {
        /// The table.
        table: String,
        /// Rows so far.
        rows: u64,
        /// Rows it had when it was checked.
        of: u64,
    },
    /// Rows read back from the new database.
    Verifying {
        /// The table.
        table: String,
        /// Rows so far.
        rows: u64,
        /// Rows that were copied.
        of: u64,
    },
}

/// Who is told, and who can stop it.
#[derive(Clone, Copy)]
pub(crate) struct Watch<'a> {
    pub(crate) stop: &'a StopFlag,
    pub(crate) tell: &'a (dyn Fn(TransferProgress) + Send + Sync),
}

impl Watch<'_> {
    pub(super) fn go_on(self) -> TransferResult {
        if self.stop.is_stopped() {
            Err(TransferError::Stopped)
        } else {
            Ok(())
        }
    }
}

/// How often a long table reports.
pub(super) const EVERY: u64 = 1000;

/// What to leave out and what to do with zero dates.
#[derive(Debug, Clone, Default)]
pub(crate) struct Choices {
    pub(crate) skip: Vec<String>,
    pub(crate) zero_dates: ZeroDates,
}

pub(crate) type Digests = BTreeMap<String, TableDigest>;

/// What the look at the source found.
#[derive(Debug)]
pub(crate) struct Found {
    /// The names of all tables, for the lock.
    pub(crate) tables: Vec<String>,
    pub(crate) digests: Digests,
    pub(crate) notes: Vec<String>,
}

pub(super) fn fields<'a>(table: &'a TablePlan, values: &'a [super::cell::Cell]) -> Vec<Field<'a>> {
    table
        .pairs
        .iter()
        .zip(values)
        .map(|(pair, value)| (pair.target.name.as_str(), pair.canon, value))
        .collect()
}

/// Reads one table of the source and digests what it would become.
async fn scan(
    source: &mut Session,
    table: &TablePlan,
    zero_dates: ZeroDates,
    watch: Watch<'_>,
) -> TransferResult<TableDigest> {
    let mut digest = TableDigest::default();
    let mut reader = Reader::open(source, &table.source.name, &table.read)?;
    let told = |rows| {
        (watch.tell)(TransferProgress::Checking {
            table: table.name().to_owned(),
            rows,
        });
    };
    while let Some(raw) = reader.next().await? {
        let (values, _) = convert_row(table.name(), &table.pairs, &raw, zero_dates)?;
        digest.add(&fields(table, &values));
        if digest.rows % EVERY == 0 {
            watch.go_on()?;
            told(digest.rows);
        }
    }
    told(digest.rows);
    Ok(digest)
}

/// Reads all of the source and refuses what no database of the other engine could hold, before
/// one is made. Column sizes of the new database are not known yet; the copy checks those.
pub(crate) async fn look(
    source: &mut Session,
    route: Route,
    choices: &Choices,
    watch: Watch<'_>,
) -> TransferResult<Found> {
    let found = catalog::read(&mut source.tx, route.from).await?;
    found.check("current", &choices.skip)?;
    if let Some(unknown) = choices
        .skip
        .iter()
        .find(|name| found.table(name).is_none() && !found.problems.iter().any(|p| p.0 == **name))
    {
        return Err(refused(format!("there is no table {unknown:?} to skip")));
    }
    keys::check(source, &found, "current", &choices.skip).await?;
    let mut digests = Digests::new();
    for table in plan(route, &found, &widest(route, &found), &choices.skip)? {
        watch.go_on()?;
        let digest = scan(source, &table, choices.zero_dates, watch).await?;
        digests.insert(table.name().to_owned(), digest);
    }
    let mut notes = found.notes.clone();
    if route.lookups_become_case_sensitive() {
        notes.push(
            "text is compared with case on the new engine: a lookup that found \"Ann\" for \
             \"ann\" no longer does"
                .to_owned(),
        );
    }
    Ok(Found {
        tables: found
            .tables
            .iter()
            .map(|table| table.name.clone())
            .collect(),
        digests,
        notes,
    })
}

/// What was copied, for the checks.
#[derive(Debug)]
pub(crate) struct Copied {
    pub(super) route: Route,
    pub(super) tables: Vec<TablePlan>,
    pub(super) next_ids: Vec<Option<i128>>,
    pub(crate) digests: Digests,
}

/// Copies every row into the new database, whose migrations have run.
pub(crate) async fn copy(
    source: &mut Session,
    target: &ConnectionConfig,
    route: Route,
    choices: &Choices,
    found: &Found,
    watch: Watch<'_>,
) -> TransferResult<Copied> {
    let current = catalog::read(&mut source.tx, route.from).await?;
    current.check("current", &choices.skip)?;
    let names: Vec<&String> = current.tables.iter().map(|table| &table.name).collect();
    // A table made since the look is not among those that were locked.
    if names != found.tables.iter().collect::<Vec<_>>() {
        return Err(refused("the tenant's tables changed while the move began"));
    }
    let mut into = Session::target(route.to, target.clone()).await?;
    let made = match catalog::read(&mut into.tx, route.to).await {
        Ok(made) => made,
        Err(error) => {
            into.close().await;
            return Err(error);
        }
    };
    made.check("new", &choices.skip)?;
    let tables = plan(route, &current, &made, &choices.skip)?;
    let taken = keys::take_off(&mut into).await?;
    let mut digests = Digests::new();
    let mut next_ids = Vec::new();
    let mut ddl = Vec::new();
    for table in &tables {
        watch.go_on()?;
        let of = found.digests.get(table.name()).map_or(0, |d| d.rows);
        let digest = copy_table(source, &mut into, table, choices.zero_dates, of, watch).await?;
        digests.insert(table.name().to_owned(), digest);
        let next = next_id::read(source, &table.source).await?;
        ddl.extend(next_id::carry(&mut into, &table.target, next).await?);
        next_ids.push(next);
        into = into.commit().await?;
    }
    keys::put_back(&mut into, taken).await?;
    into.finish().await?;
    run_ddl(target.clone(), ddl).await?;
    Ok(Copied {
        route,
        tables,
        next_ids,
        digests,
    })
}

async fn copy_table(
    source: &mut Session,
    target: &mut Session,
    table: &TablePlan,
    zero_dates: ZeroDates,
    of: u64,
    watch: Watch<'_>,
) -> TransferResult<TableDigest> {
    empty(target, table.name()).await?;
    let mut digest = TableDigest::default();
    let mut writer = Writer::new(target, table.name(), &table.write, table.target.identity);
    let mut reader = Reader::open(source, &table.source.name, &table.read)?;
    let told = |rows| {
        (watch.tell)(TransferProgress::Copying {
            table: table.name().to_owned(),
            rows,
            of,
        });
    };
    while let Some(raw) = reader.next().await? {
        let (values, binds) = convert_row(table.name(), &table.pairs, &raw, zero_dates)?;
        digest.add(&fields(table, &values));
        if writer.push(target, binds).await? {
            watch.go_on()?;
            told(digest.rows);
        }
    }
    writer.flush(target).await?;
    told(digest.rows);
    Ok(digest)
}
