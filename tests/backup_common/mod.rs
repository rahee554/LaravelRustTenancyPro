//! Shared fakes for the backup and restore integration tests.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Mutex;

use laravel_rust_tenancy_pro::backend::{BackendResult, BoxFuture};
use laravel_rust_tenancy_pro::ops::backup::{
    BackupError, ProcessRunner, TenantConnections, ToolCommand, ToolIo, ToolOutput,
};
use laravel_rust_tenancy_pro::plan::Target;
use laravel_rust_tenancy_pro::{DatabaseName, Domain, Secret, TenancyBackend, TenantDatabase};

mod guard;
#[allow(unused_imports)] // not every test file uses the guard fakes
pub use guard::*;

pub const PASSWORD_A: &str = "pw-for-a-9f3k";

pub struct Backend(pub Vec<&'static str>);

impl TenancyBackend for Backend {
    fn tenant_for_domain<'a>(
        &'a self,
        _: &'a Domain,
    ) -> BoxFuture<'a, BackendResult<Option<String>>> {
        Box::pin(async { Ok(None) })
    }
    fn tenant_ids(&self) -> BoxFuture<'_, BackendResult<Vec<String>>> {
        Box::pin(async move { Ok(self.0.iter().map(|s| (*s).to_owned()).collect()) })
    }
    fn expected_migrations<'a>(
        &'a self,
        _: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn recorded_migrations<'a>(
        &'a self,
        _: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn pending_seeders<'a>(&'a self, _: &'a Target) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn apply_migrations<'a>(
        &'a self,
        _: &'a Target,
        _: &'a [String],
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async { Ok(()) })
    }
}

pub struct Connections(pub BTreeMap<&'static str, TenantDatabase>);

impl TenantConnections for Connections {
    fn connection<'a>(
        &'a self,
        id: &'a str,
    ) -> BoxFuture<'a, BackendResult<Option<TenantDatabase>>> {
        Box::pin(async move { Ok(self.0.get(id).cloned()) })
    }
}

pub fn database(name: &str, password: &str) -> TenantDatabase {
    TenantDatabase {
        host: "db.internal".into(),
        name: DatabaseName::new(name).unwrap(),
        username: "app".into(),
        password: Secret::new(password),
        engine: None,
    }
}

pub fn connections() -> Connections {
    Connections(BTreeMap::from([
        ("a", database("tenant_a", PASSWORD_A)),
        ("b", database("tenant_b", "pw-for-b-77zz")),
    ]))
}

/// Records every command; writes `dump` to the stdout handle like mysqldump would, and records
/// what it reads from the stdin handle like the mysql client would.
pub struct FakeRunner {
    pub calls: Mutex<Vec<ToolCommand>>,
    /// The calls that empty the database before a load, each with the number of `calls` before it.
    pub cleared: Mutex<Vec<(usize, ToolCommand)>>,
    pub dump: String,
    pub result: Result<bool, ()>,
    /// Text read from the stdin handle, per call.
    pub stdin_seen: Mutex<Vec<String>>,
    /// The file names in this directory while the tool ran, per call.
    pub watch: Option<PathBuf>,
    pub listings: Mutex<Vec<Vec<String>>>,
    /// This program alone fails (exit 2, writes nothing); the others behave as above.
    pub fail_program: Option<String>,
    /// How many programs had run at each call that ends a restore. `failing("end")` fails it.
    pub ended: Mutex<Vec<usize>>,
    /// This program alone is killed at its deadline; the others behave as above.
    pub late_program: Option<String>,
}

pub fn listing(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

impl FakeRunner {
    pub fn new(dump: &str) -> Self {
        Self {
            calls: Mutex::new(vec![]),
            cleared: Mutex::new(vec![]),
            ended: Mutex::new(vec![]),
            dump: dump.into(),
            result: Ok(true),
            stdin_seen: Mutex::new(vec![]),
            watch: None,
            listings: Mutex::new(vec![]),
            fail_program: None,
            late_program: None,
        }
    }
    pub fn watching(mut self, dir: &std::path::Path) -> Self {
        self.watch = Some(dir.to_path_buf());
        self
    }
    pub fn failing(mut self, program: &str) -> Self {
        self.fail_program = Some(program.to_owned());
        self
    }
    pub fn too_slow(mut self, program: &str) -> Self {
        self.late_program = Some(program.to_owned());
        self
    }
    /// The program of each call, in order.
    pub fn programs(&self) -> Vec<String> {
        self.calls().into_iter().map(|c| c.program).collect()
    }
    pub fn calls(&self) -> Vec<ToolCommand> {
        self.calls.lock().unwrap().clone()
    }
}

impl ProcessRunner for FakeRunner {
    fn run<'a>(
        &'a self,
        command: &'a ToolCommand,
        mut io: ToolIo,
    ) -> BoxFuture<'a, Result<ToolOutput, BackupError>> {
        Box::pin(async move {
            if command.args.iter().any(|a| a.starts_with("--execute=")) && self.result.is_ok() {
                let before = self.calls.lock().unwrap().len();
                // The last call of a restore: the data is complete, and the tenant's.
                if command
                    .args
                    .iter()
                    .any(|a| a.contains("UPDATE tenancy_identity"))
                {
                    self.ended.lock().unwrap().push(before);
                    let success = self.fail_program.as_deref() != Some("end");
                    return Ok(ToolOutput {
                        success,
                        status: format!("exit {}", i32::from(!success)),
                        stderr: String::new(),
                    });
                }
                let mut cleared = self.cleared.lock().unwrap();
                cleared.push((before, command.clone()));
                // `failing("clear")` fails this step alone.
                let success = self.fail_program.as_deref() != Some("clear");
                return Ok(ToolOutput {
                    success,
                    status: format!("exit {}", i32::from(!success)),
                    stderr: String::new(),
                });
            }
            self.calls.lock().unwrap().push(command.clone());
            if self.result.is_err() {
                return Err(BackupError::ToolMissing(command.program.clone()));
            }
            if self.fail_program.as_deref() == Some(command.program.as_str()) {
                return Ok(ToolOutput {
                    success: false,
                    status: "exit 2".into(),
                    stderr: "simulated failure".into(),
                });
            }
            if self.late_program.as_deref() == Some(command.program.as_str()) {
                return Err(BackupError::Timeout(command.timeout));
            }
            if let Some(dir) = &self.watch {
                self.listings.lock().unwrap().push(listing(dir));
            }
            if let Some(out) = io.stdout.as_mut() {
                out.write_all(self.dump.as_bytes()).unwrap();
            }
            if let Some(input) = io.stdin.as_mut() {
                let mut text = String::new();
                input.read_to_string(&mut text).unwrap();
                self.stdin_seen.lock().unwrap().push(text);
            }
            Ok(ToolOutput {
                success: self.result == Ok(true),
                status: "exit 0".into(),
                stderr: String::new(),
            })
        })
    }
}

pub fn dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("af-backup-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub fn block_on<T>(fut: impl std::future::Future<Output = T>) -> T {
    use std::sync::Arc;
    use std::task::{Context, Poll, Wake, Waker};
    struct W(std::thread::Thread);
    impl Wake for W {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let mut fut = std::pin::pin!(fut);
    let waker = Waker::from(Arc::new(W(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    loop {
        if let Poll::Ready(v) = fut.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::park();
    }
}

pub const TRAILER: &str = "-- Dump completed on 2026-12-13 10:00:00\n";

pub const DUMP_A: &str = "-- Host: x    Database: tenant_a\nCREATE DATABASE /*!32312 IF NOT EXISTS*/ `tenant_a`;\nUSE `tenant_a`;\nINSERT INTO t VALUES (1);\n-- Dump completed on 2026-12-13 10:00:00\n";

/// Polls a future once with a waker that does nothing; true when it finished.
pub fn poll_once<F: std::future::Future + Unpin>(fut: &mut F) -> bool {
    use std::task::{Context, Poll, Waker};
    matches!(
        std::pin::Pin::new(fut).poll(&mut Context::from_waker(Waker::noop())),
        Poll::Ready(_)
    )
}

/// A tool that writes half a dump and then never finishes (the caller is cancelled).
pub struct HangingRunner;

impl ProcessRunner for HangingRunner {
    fn run<'a>(
        &'a self,
        _: &'a ToolCommand,
        mut io: ToolIo,
    ) -> BoxFuture<'a, Result<ToolOutput, BackupError>> {
        Box::pin(async move {
            io.stdout
                .as_mut()
                .unwrap()
                .write_all(b"-- half a dump\n")
                .unwrap();
            std::future::pending().await
        })
    }
}

/// A tool set that dumps and loads, except that the program named here writes half a dump and then
/// runs until the command's stop flag is set, as the real runner does.
pub struct UntilStopped(pub &'static str);

impl ProcessRunner for UntilStopped {
    fn run<'a>(
        &'a self,
        command: &'a ToolCommand,
        mut io: ToolIo,
    ) -> BoxFuture<'a, Result<ToolOutput, BackupError>> {
        use std::task::Poll;
        Box::pin(async move {
            let hangs = command.program == self.0;
            if let Some(out) = io.stdout.as_mut() {
                let text = if hangs { "-- half a dump\n" } else { DUMP_A };
                out.write_all(text.as_bytes()).unwrap();
            }
            if !hangs {
                return Ok(ToolOutput {
                    success: true,
                    status: "exit 0".into(),
                    stderr: String::new(),
                });
            }
            let stop = command.stop.clone().expect("the command traps signals");
            std::future::poll_fn(|cx| {
                if stop.is_stopped() {
                    return Poll::Ready(());
                }
                cx.waker().wake_by_ref();
                Poll::Pending
            })
            .await;
            Err(BackupError::Cancelled)
        })
    }
}
