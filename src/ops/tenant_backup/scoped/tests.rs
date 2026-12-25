//! Tests of the backups with files: hostile archives, crashes, and whole runs on SQLite tenants.

mod archive;
mod crash;
#[cfg(feature = "sqlite")]
mod gathering;
#[cfg(feature = "sqlite")]
mod removal;
#[cfg(feature = "sqlite")]
mod runs;
#[cfg(feature = "sqlite")]
mod sets;
#[cfg(feature = "sqlite")]
mod world;

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

/// A new empty folder that goes with the test.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("tp-scoped-{}-{n}", std::process::id());
        let path = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
