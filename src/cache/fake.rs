//! Test double for the shared cache store.

use super::*;
use std::collections::HashMap;
use std::pin::pin;
use std::sync::Mutex;
use std::task::{Context, Poll, Waker};

pub(super) fn block_on<F: Future>(fut: F) -> F::Output {
    let mut fut = pin!(fut);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(out) = fut.as_mut().poll(&mut cx) {
            return out;
        }
    }
}

/// Must stay `pub(super)`: it is `Shared`'s `CacheBackend::Error`, which tests name through calls.
#[derive(Debug)]
pub(super) struct Boom;
impl fmt::Display for Boom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("boom")
    }
}
impl std::error::Error for Boom {}

/// A backend operation, for fault injection and the call log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Op {
    Get,
    Put,
    Forget,
    Add,
}

/// A one-shot action a test runs at a chosen point inside a backend call.
type Hook = Box<dyn FnOnce(&Shared) + Send>;

/// One global store, like the framework's: no prefix delete, no key listing. Entries expire by
/// a fake clock, and `evict` drops a key early like a memory-pressure eviction. The race hooks
/// let a test act between two calls of one operation.
#[derive(Default)]
pub(super) struct Shared {
    map: Mutex<HashMap<String, Entry>>,
    now: Mutex<Duration>,
    /// Faults: an operation fails when its key contains the text (empty text matches every key).
    faults: Mutex<Vec<(Op, String)>>,
    /// Every call made, in order, recorded before any fault is applied.
    calls: Mutex<Vec<(Op, String)>>,
    before_add: Mutex<Option<Hook>>,
    after_add: Mutex<Option<Hook>>,
}

struct Entry {
    value: String,
    /// A value that is not a string, like a number another process stored. A typed read fails.
    raw: bool,
    ttl: Duration,
    expires_at: Duration,
}

impl Shared {
    /// A store whose every read fails.
    pub(super) fn failing() -> Self {
        let store = Self::default();
        store.fail_on(Op::Get, "");
        store
    }
    /// Makes `op` fail on every key that contains `key_part`. Empty text matches every key.
    pub(super) fn fail_on(&self, op: Op, key_part: &str) {
        self.faults.lock().unwrap().push((op, key_part.to_owned()));
    }
    /// The calls made so far.
    pub(super) fn calls(&self) -> Vec<(Op, String)> {
        self.calls.lock().unwrap().clone()
    }
    fn enter(&self, op: Op, key: &str) -> Result<(), Boom> {
        self.calls.lock().unwrap().push((op, key.to_owned()));
        let faults = self.faults.lock().unwrap();
        if faults
            .iter()
            .any(|(o, part)| *o == op && key.contains(part.as_str()))
        {
            return Err(Boom);
        }
        Ok(())
    }
    /// Stores a non-string value, as another process would. Typed reads of it fail.
    pub(super) fn set_raw(&self, key: &str, json: &str, ttl: Duration) {
        let mut map = self.map.lock().unwrap();
        self.insert(&mut map, key, json.to_owned(), ttl);
        map.get_mut(key).unwrap().raw = true;
    }
    /// Runs `hook` once, at the start of the next `add`, before it looks at the key.
    pub(super) fn on_next_add_start(&self, hook: impl FnOnce(&Shared) + Send + 'static) {
        *self.before_add.lock().unwrap() = Some(Box::new(hook));
    }
    /// Runs `hook` once, right after the next `add` has decided its result.
    pub(super) fn on_next_add_end(&self, hook: impl FnOnce(&Shared) + Send + 'static) {
        *self.after_add.lock().unwrap() = Some(Box::new(hook));
    }
    /// Writes a raw value, as another process would.
    pub(super) fn set(&self, key: &str, value: &str, ttl: Duration) {
        let mut map = self.map.lock().unwrap();
        self.insert(&mut map, key, value.to_owned(), ttl);
    }
    pub(super) fn advance(&self, by: Duration) {
        *self.now.lock().unwrap() += by;
    }
    pub(super) fn evict(&self, key: &str) {
        self.map.lock().unwrap().remove(key);
    }
    /// True when the key is in the map at all, even if its TTL has passed.
    pub(super) fn is_stored(&self, key: &str) -> bool {
        self.map.lock().unwrap().contains_key(key)
    }
    /// How many entries sit in the map, expired or not.
    pub(super) fn stored_len(&self) -> usize {
        self.map.lock().unwrap().len()
    }
    pub(super) fn keys(&self) -> Vec<String> {
        let map = self.map.lock().unwrap();
        let mut keys: Vec<_> = map
            .keys()
            .filter(|k| self.live(&map, k).is_some())
            .cloned()
            .collect();
        keys.sort();
        keys
    }
    pub(super) fn ttl(&self, key: &str) -> Duration {
        self.map.lock().unwrap()[key].ttl
    }
    pub(super) fn generation_of(&self, tenant: &TenantId) -> Option<String> {
        let map = self.map.lock().unwrap();
        self.live(&map, &generation_key(tenant))
            .map(|e| e.value.clone())
    }
    fn now(&self) -> Duration {
        *self.now.lock().unwrap()
    }
    fn live<'a>(&self, map: &'a HashMap<String, Entry>, key: &str) -> Option<&'a Entry> {
        map.get(key).filter(|e| e.expires_at > self.now())
    }
    fn insert(&self, map: &mut HashMap<String, Entry>, key: &str, value: String, ttl: Duration) {
        let entry = Entry {
            value,
            raw: false,
            ttl,
            expires_at: self.now() + ttl,
        };
        map.insert(key.to_owned(), entry);
    }
}

impl CacheBackend for Shared {
    type Error = Boom;
    async fn get(&self, key: &str) -> Result<Option<String>, Boom> {
        self.enter(Op::Get, key)?;
        let map = self.map.lock().unwrap();
        match self.live(&map, key) {
            Some(e) if e.raw => Err(Boom),
            found => Ok(found.map(|e| e.value.clone())),
        }
    }
    async fn get_generation(&self, key: &str) -> Result<Option<String>, Boom> {
        self.enter(Op::Get, key)?;
        let map = self.map.lock().unwrap();
        Ok(self.live(&map, key).map(|e| {
            if e.raw {
                generation::INVALID.to_owned()
            } else {
                e.value.clone()
            }
        }))
    }
    async fn put(&self, key: &str, value: String, ttl: Duration) -> Result<(), Boom> {
        self.enter(Op::Put, key)?;
        let mut map = self.map.lock().unwrap();
        self.insert(&mut map, key, value, ttl);
        Ok(())
    }
    async fn forget(&self, key: &str) -> Result<bool, Boom> {
        self.enter(Op::Forget, key)?;
        let mut map = self.map.lock().unwrap();
        let was_live = self.live(&map, key).is_some();
        map.remove(key);
        Ok(was_live)
    }
    async fn add(&self, key: &str, value: String, ttl: Duration) -> Result<bool, Boom> {
        self.enter(Op::Add, key)?;
        let before = self.before_add.lock().unwrap().take();
        if let Some(hook) = before {
            hook(self);
        }
        let stored = {
            let mut map = self.map.lock().unwrap();
            if self.live(&map, key).is_some() {
                false
            } else {
                self.insert(&mut map, key, value, ttl);
                true
            }
        };
        let after = self.after_add.lock().unwrap().take();
        if let Some(hook) = after {
            hook(self);
        }
        Ok(stored)
    }
}
