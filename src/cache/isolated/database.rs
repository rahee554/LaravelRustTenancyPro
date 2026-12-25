//! The framework's cache tables, used by the tenant-aware store.
//!
//! It does what the framework's own store does
//! (`laravel-rust-0.5.0/src/cache/database.rs`), on the tables of `laravel::cache::tables!()`, with
//! two differences: every read goes to the writer, so a cleared entry never comes back from a
//! replica that lags, and generations are read and written outside an open transaction, so all
//! callers agree on them.

mod store;

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use laravel::config::cache::DatabaseStore as Settings;
use laravel::db::{self, Builder, Connection, Driver, Values, col};
use laravel::time::Timestamp;

use crate::cache::GENERATION_TTL;

/// Rows deleted by one statement when pruning.
const PRUNE_BATCH: u64 = 1000;

#[derive(Clone)]
pub(super) struct DatabaseStore {
    settings: Arc<Settings>,
    /// When this process prunes next, in Unix seconds.
    next_prune: Arc<AtomicI64>,
}

impl DatabaseStore {
    /// `settings` name both connections (`setup::plan`).
    pub(super) fn new(settings: Settings) -> Self {
        Self {
            settings: Arc::new(settings),
            next_prune: Arc::new(AtomicI64::new(0)),
        }
    }

    fn connection(&self) -> laravel::Result<Connection> {
        named(self.settings.connection.as_deref())
    }

    fn lock_connection(&self) -> laravel::Result<Connection> {
        named(self.settings.lock_connection.as_deref()).map(apart)
    }

    fn values(&self) -> laravel::Result<Builder> {
        Ok(self.connection()?.table(self.settings.table.as_str()))
    }

    fn values_apart(&self) -> laravel::Result<Builder> {
        Ok(apart(self.connection()?).table(self.settings.table.as_str()))
    }

    fn locks(&self) -> laravel::Result<Builder> {
        Ok(self
            .lock_connection()?
            .table(self.settings.lock_table.as_str()))
    }

    fn value_expiry(&self, ttl: Duration) -> laravel::Result<Timestamp> {
        let precision = self.connection()?.configuration().time_precision;
        Ok(expiry(now(), ttl, precision))
    }

    fn lock_expiry(&self, ttl: Duration) -> laravel::Result<Timestamp> {
        let precision = self.lock_connection()?.configuration().time_precision;
        Ok(expiry(now(), ttl, precision))
    }

    fn row(&self, key: &str, value: String, ttl: Duration) -> laravel::Result<Values> {
        Ok(Values::new()
            .set("key", key)
            .set("value", value)
            .set("expiration", self.value_expiry(ttl)?))
    }

    async fn insert(&self, table: Builder, row: Values, key: &str) -> laravel::Result<bool> {
        table
            .clone()
            .filter(col("key").eq(key))
            .filter(col("expiration").le(now()))
            .delete()
            .await?;
        Ok(table.insert_or_ignore(row).await? > 0)
    }

    pub(super) async fn generation(&self, key: &str) -> laravel::Result<Option<String>> {
        read(self.values_apart()?, key).await
    }

    pub(super) async fn add_generation(&self, key: &str, token: &str) -> laravel::Result<bool> {
        let row = self.row(key, token.to_owned(), GENERATION_TTL)?;
        self.insert(self.values_apart()?, row, key).await
    }

    pub(super) async fn set_generation(&self, key: &str, token: &str) -> laravel::Result<()> {
        let row = self.row(key, token.to_owned(), GENERATION_TTL)?;
        write(self.values_apart()?, vec![row]).await
    }

    /// Removes the values and locks whose keys start with `space`, except its `generation`.
    pub(super) async fn forget_space(&self, space: &str, generation: &str) -> laravel::Result<()> {
        for table in [self.values_apart()?, self.locks()?] {
            let own = table
                .filter(col("key").starts_with(space))
                .filter(col("key").ne(generation));
            remove(&own).await?;
        }
        Ok(())
    }

    /// Starts a prune in the background when this process has not done one for `prune_every`.
    fn prune_when_due(&self) {
        let Some(every) = self.settings.prune_every.map(Duration::from) else {
            return;
        };
        let seconds = now().as_second();
        let next = self.next_prune.load(Ordering::Relaxed);
        let every = i64::try_from(every.as_secs()).unwrap_or(i64::MAX);
        let following = seconds.saturating_add(every);
        let (order, seen) = (Ordering::Relaxed, Ordering::Relaxed);
        if seconds < next
            || self
                .next_prune
                .compare_exchange(next, following, order, seen)
                .is_err()
        {
            return;
        }
        let store = self.clone();
        // Refused while the application stops; the next process prunes then.
        let _ = laravel::task::background(async move { store.prune_expired().await });
    }

    async fn prune_expired(&self) -> laravel::Result<()> {
        for table in [self.values()?, self.locks()?] {
            remove(&table.clone().filter(col("expiration").le(now()))).await?;
        }
        Ok(())
    }
}

/// Deletes the rows in batches, so that no statement holds many locks.
async fn remove(rows: &Builder) -> laravel::Result<()> {
    loop {
        let batch = rows.clone().limit(PRUNE_BATCH).use_write_connection();
        let keys: Vec<String> = batch.pluck("key").await?;
        if keys.is_empty() {
            return Ok(());
        }
        let last = (keys.len() as u64) < PRUNE_BATCH;
        rows.clone()
            .filter(col("key").is_in(&keys))
            .delete()
            .await?;
        if last {
            return Ok(());
        }
    }
}

fn named(connection: Option<&str>) -> laravel::Result<Connection> {
    let name = connection
        .ok_or_else(|| laravel::Error::msg("the tenant cache store has no database connection"))?;
    db::manager().connection(name)
}

/// `connection` outside any open transaction. SQLite has one writer, so a write outside would wait
/// for the transaction it was started in; there it joins.
fn apart(connection: Connection) -> Connection {
    match connection.driver() {
        Driver::Sqlite => connection,
        _ => connection.outside_transaction(),
    }
}

async fn read(table: Builder, key: &str) -> laravel::Result<Option<String>> {
    let row = table
        .filter(col("key").eq(key))
        .select(["value", "expiration"])
        .use_write_connection()
        .first::<(String, Timestamp)>()
        .await?;
    let now = now();
    Ok(row.and_then(|(value, expires)| (expires > now).then_some(value)))
}

async fn write(table: Builder, rows: Vec<Values>) -> laravel::Result<()> {
    table.upsert(rows, ["key"], ["value", "expiration"]).await?;
    Ok(())
}

fn now() -> Timestamp {
    laravel::now().timestamp()
}

/// When something written at `now` for `ttl` ends, rounded up to the digits the column keeps. A
/// column drops the rest, which would end it early.
fn expiry(now: Timestamp, ttl: Duration, precision: u8) -> Timestamp {
    let Ok(ends) = now.checked_add(ttl) else {
        return Timestamp::MAX;
    };
    let step = 10_i128.pow(9 - u32::from(precision.min(9)));
    let nanoseconds = ends.as_nanosecond();
    let rounded = nanoseconds + (step - nanoseconds.rem_euclid(step)) % step;
    Timestamp::from_nanosecond(rounded).unwrap_or(Timestamp::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_end_is_never_before_its_time_at_any_precision() {
        let now = Timestamp::from_nanosecond(1_700_000_000_123_456_789).unwrap();
        for precision in 0..=9 {
            for ttl in [1, 999, 1_000_001, 1_500_000_000] {
                let ttl = Duration::from_nanos(ttl);
                let ends = expiry(now, ttl, precision);
                let step = 10_i128.pow(9 - u32::from(precision));
                assert!(ends >= now + ttl, "{precision}");
                assert_eq!(ends.as_nanosecond() % step, 0, "{precision}");
            }
        }
        assert_eq!(expiry(now, Duration::MAX, 6), Timestamp::MAX);
    }
}
