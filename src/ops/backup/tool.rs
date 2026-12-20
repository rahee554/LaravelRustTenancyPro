//! The external-program types shared by backup and restore.

use std::fs::File;

use crate::backend::BoxFuture;
use crate::secret::Secret;

use super::BackupError;

/// One external program invocation. No shell: `args` are passed as separate arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCommand {
    /// Program name or path.
    pub program: String,
    /// Arguments, one per element. Never contains a password.
    pub args: Vec<String>,
    /// Environment variables for the tool. Secrets are redacted in `Debug`.
    pub env: Vec<(String, Secret)>,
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
/// A real runner enforces a deadline and kills the child when the call is dropped.
pub trait ProcessRunner: Send + Sync {
    /// Runs the command to completion.
    fn run<'a>(
        &'a self,
        command: &'a ToolCommand,
        io: ToolIo,
    ) -> BoxFuture<'a, Result<ToolOutput, BackupError>>;
}
