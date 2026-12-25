//! The framework's `Store` on the cache tables.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use laravel::cache::Store;
use laravel::db::{Values, col};
use laravel::time::Timestamp;

use super::{DatabaseStore, now, read, write};

impl Store for DatabaseStore {
    async fn get(&self, key: &str) -> laravel::Result<Option<String>> {
        read(self.values()?, key).await
    }

    async fn put(&self, key: &str, value: String, ttl: Duration) -> laravel::Result<()> {
        self.put_many(vec![(key.to_owned(), value)], ttl).await
    }

    async fn put_many(&self, values: Vec<(String, String)>, ttl: Duration) -> laravel::Result<()> {
        self.prune_when_due();
        // One statement cannot change a row twice: a repeated key keeps its last value.
        let unique: BTreeMap<String, String> = values.into_iter().collect();
        let rows = unique
            .into_iter()
            .map(|(key, value)| self.row(&key, value, ttl))
            .collect::<laravel::Result<Vec<_>>>()?;
        if rows.is_empty() {
            return Ok(());
        }
        write(self.values()?, rows).await
    }

    async fn many(&self, keys: &[String]) -> laravel::Result<Vec<Option<String>>> {
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        let rows = self
            .values()?
            .select(["key", "value", "expiration"])
            .filter(col("key").is_in(keys))
            .use_write_connection()
            .get::<(String, String, Timestamp)>()
            .await?;
        let now = now();
        let found: HashMap<String, String> = rows
            .into_iter()
            .filter(|(_, _, expires)| *expires > now)
            .map(|(key, value, _)| (key, value))
            .collect();
        Ok(keys.iter().map(|key| found.get(key).cloned()).collect())
    }

    async fn add(&self, key: &str, value: String, ttl: Duration) -> laravel::Result<bool> {
        self.prune_when_due();
        let row = self.row(key, value, ttl)?;
        self.insert(self.values()?, row, key).await
    }

    async fn increment(&self, key: &str, by: i64) -> laravel::Result<Option<i64>> {
        let row = self.values()?.filter(col("key").eq(key));
        loop {
            // A locking read sees the latest committed value inside a transaction too. A plain one
            // would go on returning the value that the update no longer matches.
            let found = row
                .clone()
                .select(["value", "expiration"])
                .lock_for_update()
                .first::<(String, Timestamp)>()
                .await?;
            let Some((current, _)) = found.filter(|(_, expires)| *expires > now()) else {
                return Ok(None);
            };
            let value = current
                .parse::<i64>()
                .ok()
                .and_then(|value| value.checked_add(by))
                .ok_or_else(|| {
                    laravel::Error::msg("the cached value is not an integer, or would overflow")
                })?;
            if by == 0 {
                return Ok(Some(value));
            }
            let changed = row
                .clone()
                .filter(col("value").eq(current))
                .update(Values::new().set("value", value.to_string()))
                .await?;
            if changed > 0 {
                return Ok(Some(value));
            }
        }
    }

    async fn compare_and_swap(
        &self,
        key: &str,
        current: Option<&str>,
        new: String,
        ttl: Duration,
    ) -> laravel::Result<bool> {
        let Some(current) = current else {
            return self.add(key, new, ttl).await;
        };
        let changed = self
            .values()?
            .filter(col("key").eq(key))
            .filter(col("value").eq(current))
            .filter(col("expiration").gt(now()))
            .update(
                Values::new()
                    .set("value", new)
                    .set("expiration", self.value_expiry(ttl)?),
            )
            .await?;
        Ok(changed > 0)
    }

    async fn touch(&self, key: &str, ttl: Duration) -> laravel::Result<bool> {
        let changed = self
            .values()?
            .filter(col("key").eq(key))
            .filter(col("expiration").gt(now()))
            .update(Values::new().set("expiration", self.value_expiry(ttl)?))
            .await?;
        Ok(changed > 0)
    }

    async fn forget(&self, key: &str) -> laravel::Result<bool> {
        let row = self.values()?.filter(col("key").eq(key));
        let live = row.filter(col("expiration").gt(now())).delete().await?;
        Ok(live > 0)
    }

    /// Never called: the tenant-aware store clears by generation. It must not empty the table.
    async fn flush(&self) -> laravel::Result<()> {
        Err(laravel::Error::msg("the shared cache table is not emptied"))
    }

    async fn prune(&self) -> laravel::Result<bool> {
        self.prune_expired().await?;
        Ok(true)
    }

    async fn acquire_lock(&self, name: &str, owner: &str, ttl: Duration) -> laravel::Result<bool> {
        self.prune_when_due();
        let expires = self.lock_expiry(ttl)?;
        let row = Values::new()
            .set("key", name)
            .set("owner", owner)
            .set("expiration", expires);
        if self.locks()?.insert_or_ignore(row).await? > 0 {
            return Ok(true);
        }
        let taken = self
            .locks()?
            .filter(col("key").eq(name))
            .filter(col("expiration").le(now()))
            .update(Values::new().set("owner", owner).set("expiration", expires))
            .await?;
        Ok(taken > 0)
    }

    async fn release_lock(&self, name: &str, owner: &str) -> laravel::Result<bool> {
        let released = self
            .locks()?
            .filter(col("key").eq(name))
            .filter(col("owner").eq(owner))
            .filter(col("expiration").gt(now()))
            .delete()
            .await?;
        Ok(released > 0)
    }

    async fn force_release_lock(&self, name: &str) -> laravel::Result<()> {
        self.locks()?.filter(col("key").eq(name)).delete().await?;
        Ok(())
    }

    async fn refresh_lock(&self, name: &str, owner: &str, ttl: Duration) -> laravel::Result<bool> {
        let refreshed = self
            .locks()?
            .filter(col("key").eq(name))
            .filter(col("owner").eq(owner))
            .filter(col("expiration").gt(now()))
            .update(Values::new().set("expiration", self.lock_expiry(ttl)?))
            .await?;
        Ok(refreshed > 0)
    }

    async fn lock_owner(&self, name: &str) -> laravel::Result<Option<String>> {
        self.locks()?
            .filter(col("key").eq(name))
            .filter(col("expiration").gt(now()))
            .use_write_connection()
            .value("owner")
            .await
    }
}
