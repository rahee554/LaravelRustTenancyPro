//! The external-program types shared by backup and restore.

use std::fs::File;
use std::time::Duration;

use crate::backend::BoxFuture;
use crate::secret::Secret;

use super::{BackupError, StopFlag};

/// One external program invocation. No shell: `args` are passed as separate arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCommand {
    /// Program name or path.
    pub program: String,
    /// Arguments, one per element. Never contains a password.
    pub args: Vec<String>,
    /// Extra environment variables for the tool, redacted in `Debug`. Never a password: the
    /// runner removes `MYSQL_PWD` (and the other variables that pick a target) after setting
    /// these, so a password cannot reach the tool through its environment.
    pub env: Vec<(String, Secret)>,
    /// The MySQL login password, for a MySQL client program. When `Some`, the runner writes it to
    /// a private option file and passes `--defaults-file=<that file>` as the first argument,
    /// ahead of `args`, then removes the file once the tool has exited (see the `option_file`
    /// module). An empty password writes a file with no password line. `None`: no option file,
    /// for a program that is not a MySQL client.
    pub client_password: Option<Secret>,
    /// How long the tool may run before the runner kills it and the run fails with
    /// [`BackupError::Timeout`].
    pub timeout: Duration,
    /// Ends the run early once it is set: nothing is started, or the tool is killed, and the run
    /// fails with [`BackupError::Cancelled`]. [`super::StoppableRunner`] sets it.
    pub stop: Option<StopFlag>,
}

/// The files wired to the tool's streams. They are open handles, never paths: the file the caller
/// checked or created is the file the tool reads or writes, so nothing can be swapped in by name.
#[derive(Debug, Default)]
pub struct ToolIo {
    /// Becomes the tool's stdin (the caller has positioned it).
    pub stdin: Option<File>,
    /// Becomes the tool's stdout.
    pub stdout: Option<File>,
}

/// What a finished tool reported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutput {
    /// Whether it exited with success.
    pub success: bool,
    /// Exit status text.
    pub status: String,
    /// Scrubbed, truncated stderr.
    pub stderr: String,
}

/// Runs a [`ToolCommand`]. Real code uses [`super::SystemRunner`]; tests use a fake.
///
/// The call is async so a real runner can wait for the child without blocking an async worker.
/// A real runner kills the child when the call is dropped. It must honour
/// [`ToolCommand::client_password`], [`ToolCommand::timeout`] and [`ToolCommand::stop`]: the
/// commands this crate builds carry no `--no-defaults`, because the `--defaults-file` the runner
/// puts first takes its place.
pub trait ProcessRunner: Send + Sync {
    /// Runs the command to completion.
    fn run<'a>(
        &'a self,
        command: &'a ToolCommand,
        io: ToolIo,
    ) -> BoxFuture<'a, Result<ToolOutput, BackupError>>;
}
