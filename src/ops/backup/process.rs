//! The real [`ProcessRunner`]: spawns the tool directly, with no shell.
//!
//! The child is waited for on a dedicated OS thread, and the async caller awaits a hand-off, so
//! an async worker is never blocked while `mysqldump` or `mysql` runs. This needs no runtime.
//!
//! A MySQL client gets its password in a private option file ([`OptionFile`]) passed as the first
//! argument, never in the environment: `MYSQL_PWD` is removed from what the child inherits. The
//! file is created just before the child starts and removed after it has exited, whenever
//! [`run_blocking_in`] returns. A signal that ends this process skips that, so the console commands
//! trap Ctrl-C and SIGTERM and set [`ToolCommand::stop`]; `option_file` states the limit.

use std::fs::{File, OpenOptions};
use std::future::Future;
use std::io::{ErrorKind, Read};
use std::path::Path;
use std::pin::Pin;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use crate::backend::BoxFuture;

use super::option_file::OptionFile;
use super::{BackupError, ProcessRunner, StopFlag, ToolCommand, ToolIo, ToolOutput};

const MAX_STDERR: usize = 500;
const KEEP_STDERR: usize = 64 * 1024;
const POLL: Duration = Duration::from_millis(25);

/// How long a dump or restore may run before the child is killed, unless
/// [`BackupSettings::timeout`](super::BackupSettings::timeout) says otherwise.
pub const TOOL_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// Variables a tool would read for its password or target, for a login file, or to allow sending
/// the password in clear text. Removed after the command's own
/// variables are set, so neither the parent's environment nor the command can supply them.
///
/// The `PG*` ones would send `pg_dump` or `pg_restore` to another server, database or login than the
/// arguments say (`PGHOSTADDR` wins over `--host`), or change the session (`PGOPTIONS`).
const CLEARED_ENV: [&str; 15] = [
    "MYSQL_PWD",
    "MYSQL_HOST",
    "MYSQL_TCP_PORT",
    "MYSQL_UNIX_PORT",
    "MYSQL_TEST_LOGIN_FILE",
    "LIBMYSQL_ENABLE_CLEARTEXT_PLUGIN",
    "PGPASSWORD",
    "PGHOST",
    "PGHOSTADDR",
    "PGPORT",
    "PGDATABASE",
    "PGUSER",
    "PGSERVICE",
    "PGSERVICEFILE",
    "PGOPTIONS",
];

/// Runs [`ToolCommand`]s as child processes, each with its own [`ToolCommand::timeout`].
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemRunner;

/// Creates a new private file and returns its handle; fails if the name exists. The caller writes
/// through this handle and never reopens the name, so a file swapped in later is never touched.
pub(crate) fn claim_file(path: &Path) -> Result<File, BackupError> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true); // never overwrite; read to check the tail
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path).map_err(|e| match e.kind() {
        ErrorKind::AlreadyExists => BackupError::AlreadyExists,
        kind => BackupError::Io(kind.to_string()),
    })
}

pub(crate) fn scrub(raw: &[u8], command: &ToolCommand) -> String {
    let mut text = String::from_utf8_lossy(raw).into_owned();
    for secret in command
        .env
        .iter()
        .map(|(_, s)| s)
        .chain(&command.client_password)
    {
        if !secret.expose().is_empty() {
            text = text.replace(secret.expose(), "[redacted]");
        }
    }
    let text: String = text
        .chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .collect();
    text.trim().chars().take(MAX_STDERR).collect()
}

/// Drains the child's stderr so a full pipe never stalls it, keeping the first bytes.
fn drain_stderr(mut pipe: impl Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut kept = Vec::new();
        let mut buf = [0u8; 4096];
        while let Ok(n) = pipe.read(&mut buf) {
            if n == 0 {
                break;
            }
            let room = KEEP_STDERR.saturating_sub(kept.len());
            kept.extend_from_slice(&buf[..n.min(room)]);
        }
        kept
    })
}

/// The child process: the option file's `--defaults-file` first (MySQL reads it only there), then
/// the command's arguments; the password and target variables are removed from its environment.
pub(crate) fn build_process(command: &ToolCommand, option_file: Option<&OptionFile>) -> Command {
    let mut process = Command::new(&command.program);
    if let Some(file) = option_file {
        process.arg(file.argument());
    }
    process.args(&command.args);
    for (key, value) in &command.env {
        process.env(key, value.expose());
    }
    for key in CLEARED_ENV {
        process.env_remove(key);
    }
    process
}

/// Blocking: starts the child with `io` as its streams and polls it until it exits. Past
/// `timeout`, or once `cancel` or the command's own stop flag is set, the child is killed and
/// reaped. A flag that is set before the start means that nothing is created or started.
pub(crate) fn run_blocking(
    command: &ToolCommand,
    io: ToolIo,
    timeout: Duration,
    cancel: &AtomicBool,
) -> Result<ToolOutput, BackupError> {
    run_blocking_in(&std::env::temp_dir(), command, io, timeout, cancel)
}

/// [`run_blocking`] with the option file's directory made under `base`. The file outlives the
/// child: it is dropped when this returns, after every path below has waited for the child.
pub(crate) fn run_blocking_in(
    base: &Path,
    command: &ToolCommand,
    io: ToolIo,
    timeout: Duration,
    cancel: &AtomicBool,
) -> Result<ToolOutput, BackupError> {
    let stopped = || {
        cancel.load(Ordering::Relaxed) || command.stop.as_ref().is_some_and(StopFlag::is_stopped)
    };
    if stopped() {
        return Err(BackupError::Cancelled);
    }
    let option_file = match &command.client_password {
        Some(password) => Some(OptionFile::create_in(base, password)?),
        None => None,
    };
    let mut process = build_process(command, option_file.as_ref());
    process.stdout(io.stdout.map_or_else(Stdio::null, Stdio::from));
    process.stdin(io.stdin.map_or_else(Stdio::null, Stdio::from));
    process.stderr(Stdio::piped());
    // Making the option file takes a while on Windows, where it runs two system tools.
    if stopped() {
        return Err(BackupError::Cancelled);
    }
    let mut child = process.spawn().map_err(|e| match e.kind() {
        ErrorKind::NotFound => BackupError::ToolMissing(command.program.clone()),
        kind => BackupError::Io(kind.to_string()),
    })?;
    let stderr = child.stderr.take().map(drain_stderr);
    // `None`: a timeout past what the clock can count, so no deadline.
    let deadline = Instant::now().checked_add(timeout);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(BackupError::Io(e.kind().to_string()));
            }
        }
        let cancelled = stopped();
        if cancelled || deadline.is_some_and(|at| Instant::now() >= at) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(if cancelled {
                BackupError::Cancelled
            } else {
                BackupError::Timeout(timeout)
            });
        }
        std::thread::sleep(POLL);
    };
    let raw = stderr.and_then(|h| h.join().ok()).unwrap_or_default();
    Ok(ToolOutput {
        success: status.success(),
        status: status.to_string(),
        stderr: scrub(&raw, command),
    })
}

type Slot = Arc<Mutex<(Option<Result<ToolOutput, BackupError>>, Option<Waker>)>>;

struct Handoff(Slot, Arc<AtomicBool>);

/// Dropping the future (the caller was cancelled) tells the worker to kill the child.
impl Drop for Handoff {
    fn drop(&mut self) {
        self.1.store(true, Ordering::Relaxed);
    }
}

impl Future for Handoff {
    type Output = Result<ToolOutput, BackupError>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut slot = self.0.lock().unwrap_or_else(|p| p.into_inner());
        match slot.0.take() {
            Some(result) => Poll::Ready(result),
            None => {
                slot.1 = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

impl ProcessRunner for SystemRunner {
    fn run<'a>(
        &'a self,
        command: &'a ToolCommand,
        io: ToolIo,
    ) -> BoxFuture<'a, Result<ToolOutput, BackupError>> {
        let command = command.clone();
        let slot: Slot = Arc::new(Mutex::new((None, None)));
        let worker = slot.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let spawned = std::thread::Builder::new()
            .name("tenancy-pro-tool".to_owned())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    run_blocking(&command, io, command.timeout, &flag)
                }))
                .unwrap_or_else(|_| Err(BackupError::Io("tool thread panicked".to_owned())));
                let mut slot = worker.lock().unwrap_or_else(|p| p.into_inner());
                slot.0 = Some(result);
                if let Some(waker) = slot.1.take() {
                    waker.wake();
                }
            });
        Box::pin(async move {
            match spawned {
                Ok(_) => Handoff(slot, cancel).await,
                Err(e) => Err(BackupError::Io(e.kind().to_string())),
            }
        })
    }
}
