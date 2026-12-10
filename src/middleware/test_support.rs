//! Test-only: serialises the lib tests that boot a `laravel::Application`.
//!
//! The framework's database manager and the tests' shared `PoolBudget` are process-global, so a
//! test that reads the default connection or the pool counts would see another test's changes
//! when they run in parallel. Each such test takes this lock first and holds it until it ends.

use std::sync::{Mutex, MutexGuard};

static SERIAL: Mutex<()> = Mutex::new(());

/// Takes the shared lock, recovering it if an earlier test panicked while holding it.
pub(crate) fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}
