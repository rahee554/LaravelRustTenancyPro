//! What the console keeps while the server runs. One value per application, in the container: two
//! applications in one process (the tests) never see each other's runs. Nothing here is unbounded.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use laravel::db;
use laravel::http::Request;
use laravel::http::client::Client;

use super::access::ProbeAccess;
use super::central::client;
use super::central::flow::Flow;
use super::central::jobs::Jobs;
use super::central::live::Live;
use super::central::tokens::Tokens;
use super::fixtures;
use super::options::ConsoleOptions;
use crate::middleware::TenantContext;
use crate::tenant::TenantId;

/// The console's state and its options.
pub(super) struct ConsoleState {
    pub options: ConsoleOptions,
    /// Whether `REDIS_URL` is set. Never the value.
    pub redis: bool,
    /// Where the tenant probes are, and their pass.
    pub probes: ProbeAccess,
    /// The client for the tenants' own hosts.
    pub http: Client,
    pub live: Live,
    pub flow: Flow,
    pub jobs: Jobs,
    pub tokens: Tokens,
    /// The latest marker each tenant wrote, so every isolation call looks for the others'.
    pub canaries: Mutex<HashMap<String, String>>,
    /// Tenants whose probe tables exist, once per server start.
    prepared: tokio::sync::Mutex<HashSet<String>>,
    /// One lock per tenant for the checks and operations that must not overlap.
    locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

/// Locks a mutex whose data stays valid even when another task panicked while holding it.
pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl ConsoleState {
    pub(super) fn new(options: ConsoleOptions, redis: bool, probes: ProbeAccess) -> Self {
        Self {
            live: Live::default(),
            flow: Flow::default(),
            jobs: Jobs::new(options.max_jobs()),
            tokens: Tokens::default(),
            canaries: Mutex::default(),
            prepared: tokio::sync::Mutex::default(),
            locks: Mutex::default(),
            options,
            redis,
            probes,
            http: client::transport(),
        }
    }

    /// Creates the probe tables of the tenant in scope, once. `Err` is why they are not there.
    pub(super) async fn prepare(&self, tenant: &TenantId) -> Result<(), String> {
        let Some(fixtures) = self.options.fixtures() else {
            return Err(fixtures::NOT_ASKED.to_owned());
        };
        // Held across the create: two first requests of one tenant must not both create.
        let mut prepared = self.prepared.lock().await;
        if prepared.contains(tenant.as_str()) {
            return Ok(());
        }
        fixtures
            .prepare(tenant)
            .await
            .map_err(|e| format!("the probe tables could not be created: {e}"))?;
        prepared.insert(tenant.as_str().to_owned());
        Ok(())
    }

    /// The lock of one tenant, for steps that reset or change something of that tenant.
    pub(super) fn tenant_lock(&self, id: &str) -> Arc<tokio::sync::Mutex<()>> {
        lock(&self.locks).entry(id.to_owned()).or_default().clone()
    }
}

/// The application's console state. An error when the console is not mounted.
pub(super) async fn state() -> laravel::Result<Arc<ConsoleState>> {
    laravel::resolve::<ConsoleState>().await.map(Into::into)
}

/// The tenant the resolver put in the request's extensions; never read from what a client sent.
pub(super) fn tenant_of(request: &Request) -> laravel::Result<&TenantContext> {
    request
        .extension::<TenantContext>()
        .ok_or_else(|| laravel::abort_with(404, "Not Found"))
}

/// The first value of `name` in the query string, undecoded: the console only sends plain tokens.
pub(super) fn query<'a>(request: &'a Request, name: &str) -> Option<&'a str> {
    request
        .uri()
        .query()?
        .split('&')
        .map(|pair| pair.split_once('=').unwrap_or((pair, "")))
        .find_map(|(key, value)| (key == name).then_some(value))
}

/// The connection a query without a name uses right now: `tenant:<id>` in a tenant's scope.
pub(super) fn scoped_connection_name() -> String {
    db::manager().default_connection_name()
}

/// Seconds since 1970.
pub(super) fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// A value unique to this process and call. It starts with the tenant id, so a leak is visible.
pub(super) fn marker(id: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    format!("{id}-{nanos}-{}", NEXT.fetch_add(1, Ordering::Relaxed))
}
