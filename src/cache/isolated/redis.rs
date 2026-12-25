//! Redis behind the tenant-aware store, with the commands of the framework's own store
//! (`laravel-rust-cache-0.5.0/src/cache/redis.rs`). It never runs `FLUSHDB`.

use std::sync::LazyLock;
use std::time::Duration;

use laravel::cache::Store;
use laravel::config::cache::RedisStore as Settings;
use laravel::redis::client::{ExistenceCheck, RedisError, Script, SetExpiry, SetOptions, cmd};
use laravel::redis::{Commands as _, Connection};

pub(super) struct RedisStore(Settings);

static INCREMENT: LazyLock<Script> = LazyLock::new(|| {
    Script::new(
        r"if redis.call('exists', KEYS[1]) == 1 then return redis.call('incrby', KEYS[1], ARGV[1]) end
        return false",
    )
});

static INCREMENT_OR_ADD: LazyLock<Script> = LazyLock::new(|| {
    Script::new(
        r"redis.call('set', KEYS[1], 0, 'NX', 'PX', ARGV[2])
        return redis.call('incrby', KEYS[1], ARGV[1])",
    )
});

static COMPARE_AND_SWAP: LazyLock<Script> = LazyLock::new(|| {
    Script::new(
        r"if redis.call('get', KEYS[1]) == ARGV[1] then
            redis.call('set', KEYS[1], ARGV[2], 'PX', ARGV[3])
            return 1
        end
        return 0",
    )
});

static RELEASE_LOCK: LazyLock<Script> = LazyLock::new(|| {
    Script::new(
        r"if redis.call('get', KEYS[1]) == ARGV[1] then return redis.call('del', KEYS[1]) end
        return 0",
    )
});

static REFRESH_LOCK: LazyLock<Script> = LazyLock::new(|| {
    Script::new(
        r"if redis.call('get', KEYS[1]) == ARGV[1] then return redis.call('pexpire', KEYS[1], ARGV[2]) end
        return 0",
    )
});

impl RedisStore {
    pub(super) fn new(settings: Settings) -> Self {
        Self(settings)
    }

    fn connection(&self) -> laravel::Result<Connection> {
        laravel::redis::connection(&self.0.connection)
    }

    fn locks(&self) -> laravel::Result<Connection> {
        laravel::redis::connection(&self.0.lock_connection)
    }

    /// Removes the values and locks whose keys start with `space`, except its `generation`. It
    /// walks through the whole database in steps, so other commands run in between.
    pub(super) async fn forget_space(&self, space: &str, generation: &str) -> laravel::Result<()> {
        let pattern = format!("{}*", literal(space));
        for mut connection in [self.connection()?, self.locks()?] {
            let mut cursor = 0_u64;
            loop {
                let (next, mut keys): (u64, Vec<String>) = cmd("SCAN")
                    .arg(cursor)
                    .arg("MATCH")
                    .arg(&pattern)
                    .arg("COUNT")
                    .arg(1000)
                    .query_async(&mut connection)
                    .await
                    .map_err(failed)?;
                keys.retain(|key| key != generation);
                if !keys.is_empty() {
                    let _: usize = connection.del(&keys).await.map_err(failed)?;
                }
                if next == 0 {
                    break;
                }
                cursor = next;
            }
        }
        Ok(())
    }
}

/// `text` as a part of a `MATCH` pattern that matches only itself.
fn literal(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for letter in text.chars() {
        if matches!(letter, '*' | '?' | '[' | ']' | '^' | '-' | '\\') {
            out.push('\\');
        }
        out.push(letter);
    }
    out
}

fn failed(error: RedisError) -> laravel::Error {
    laravel::Error::from(error).context("the tenant cache store's Redis connection failed")
}

/// Whole milliseconds, as `PX` takes them: at least 1, and a number Redis can add to the time.
fn milliseconds(ttl: Duration) -> u64 {
    u64::try_from(ttl.as_millis())
        .unwrap_or(u64::MAX)
        .clamp(1, i64::MAX as u64 / 2)
}

fn only_new(ttl: Duration) -> SetOptions {
    SetOptions::default()
        .conditional_set(ExistenceCheck::NX)
        .with_expiration(SetExpiry::PX(milliseconds(ttl)))
}

impl Store for RedisStore {
    async fn get(&self, key: &str) -> laravel::Result<Option<String>> {
        self.connection()?.get(key).await.map_err(failed)
    }

    async fn put(&self, key: &str, value: String, ttl: Duration) -> laravel::Result<()> {
        self.connection()?
            .pset_ex(key, value, milliseconds(ttl))
            .await
            .map_err(failed)
    }

    async fn add(&self, key: &str, value: String, ttl: Duration) -> laravel::Result<bool> {
        let stored = self
            .connection()?
            .set_options(key, value, only_new(ttl))
            .await
            .map_err(failed)?;
        Ok(stored.is_some())
    }

    async fn increment(&self, key: &str, by: i64) -> laravel::Result<Option<i64>> {
        INCREMENT
            .key(key)
            .arg(by)
            .invoke_async(&mut self.connection()?)
            .await
            .map_err(failed)
    }

    async fn increment_or_add(&self, key: &str, by: i64, ttl: Duration) -> laravel::Result<i64> {
        INCREMENT_OR_ADD
            .key(key)
            .arg(by)
            .arg(milliseconds(ttl))
            .invoke_async(&mut self.connection()?)
            .await
            .map_err(failed)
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
        COMPARE_AND_SWAP
            .key(key)
            .arg(current)
            .arg(new)
            .arg(milliseconds(ttl))
            .invoke_async(&mut self.connection()?)
            .await
            .map_err(failed)
    }

    async fn forget(&self, key: &str) -> laravel::Result<bool> {
        Ok(self.connection()?.del(key).await.map_err(failed)? > 0)
    }

    async fn touch(&self, key: &str, ttl: Duration) -> laravel::Result<bool> {
        let ttl = i64::try_from(milliseconds(ttl)).unwrap_or(i64::MAX);
        self.connection()?.pexpire(key, ttl).await.map_err(failed)
    }

    async fn many(&self, keys: &[String]) -> laravel::Result<Vec<Option<String>>> {
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        self.connection()?.mget(keys).await.map_err(failed)
    }

    /// Never called: the tenant-aware store clears by generation. It must not empty the database.
    async fn flush(&self) -> laravel::Result<()> {
        Err(laravel::Error::msg(
            "the shared Redis database is not emptied",
        ))
    }

    async fn acquire_lock(&self, name: &str, owner: &str, ttl: Duration) -> laravel::Result<bool> {
        let taken = self
            .locks()?
            .set_options(name, owner, only_new(ttl))
            .await
            .map_err(failed)?;
        Ok(taken.is_some())
    }

    async fn release_lock(&self, name: &str, owner: &str) -> laravel::Result<bool> {
        RELEASE_LOCK
            .key(name)
            .arg(owner)
            .invoke_async(&mut self.locks()?)
            .await
            .map_err(failed)
    }

    async fn force_release_lock(&self, name: &str) -> laravel::Result<()> {
        self.locks()?.del(name).await.map_err(failed)?;
        Ok(())
    }

    async fn refresh_lock(&self, name: &str, owner: &str, ttl: Duration) -> laravel::Result<bool> {
        REFRESH_LOCK
            .key(name)
            .arg(owner)
            .arg(milliseconds(ttl))
            .invoke_async(&mut self.locks()?)
            .await
            .map_err(failed)
    }

    async fn lock_owner(&self, name: &str) -> laravel::Result<Option<String>> {
        self.locks()?.get(name).await.map_err(failed)
    }
}
