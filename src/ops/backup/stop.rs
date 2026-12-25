//! Stopping a tool run from outside: [`StopFlag`], and [`StoppableRunner`], which gives it to every
//! command.
//!
//! Ctrl-C and SIGTERM end a process without running `Drop`, so the password option file and a
//! `.sql.partial` file would stay behind and the tool could go on. The console commands therefore
//! trap both signals and set a flag: the run then ends with [`BackupError::Cancelled`] after the
//! usual cleanup.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::backend::BoxFuture;

use super::{BackupError, ProcessRunner, ToolCommand, ToolIo, ToolOutput};

/// A shared request to stop. Clones share it, and it cannot be taken back. Two flags are equal when
/// they are clones of one another.
#[derive(Debug, Clone, Default)]
pub struct StopFlag(Arc<AtomicBool>);

impl StopFlag {
    /// Asks every run that carries this flag to stop.
    pub fn stop(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    /// Whether [`stop`](Self::stop) was called.
    pub fn is_stopped(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

impl PartialEq for StopFlag {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for StopFlag {}

/// Runs commands on `inner` with [`ToolCommand::stop`] set to `stop`. Starts none once it is set.
pub struct StoppableRunner<'r> {
    /// Runs the commands.
    pub inner: &'r dyn ProcessRunner,
    /// The flag each command carries.
    pub stop: StopFlag,
}

impl ProcessRunner for StoppableRunner<'_> {
    fn run<'a>(
        &'a self,
        command: &'a ToolCommand,
        io: ToolIo,
    ) -> BoxFuture<'a, Result<ToolOutput, BackupError>> {
        let mut command = command.clone();
        command.stop = Some(self.stop.clone());
        Box::pin(async move {
            if self.stop.is_stopped() {
                return Err(BackupError::Cancelled);
            }
            let out = self.inner.run(&command, io).await?;
            // Ctrl-C reaches the tool too, which may exit on its own before it is killed.
            if !out.success && self.stop.is_stopped() {
                return Err(BackupError::Cancelled);
            }
            Ok(out)
        })
    }
}
