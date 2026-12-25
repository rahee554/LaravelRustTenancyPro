//! Interrupted runs: the stop flag a signal trap sets ends a tool run with the usual cleanup.

use std::sync::Mutex;
use std::time::Instant;

use super::defaults_file::{entries, scratch};
use super::*;

/// A program that accepts any argument (libtest refuses `--defaults-file`) and runs until it is
/// killed.
fn endless(dir: &Path) -> String {
    #[cfg(windows)]
    let path = {
        let path = dir.join("endless.bat");
        std::fs::write(&path, "@echo off\r\n:again\r\ngoto again\r\n").unwrap();
        path
    };
    // `sh` writes the script: with a write handle in this process, a child that another test starts
    // at the same time could hold it open, and running the script would fail with "text file busy".
    #[cfg(not(windows))]
    let path = {
        let path = dir.join("endless.sh");
        let made = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("printf '#!/bin/sh\\nexec sleep 60\\n' > \"$0\" && chmod 700 \"$0\"")
            .arg(&path)
            .status()
            .unwrap();
        assert!(made.success());
        path
    };
    path.to_string_lossy().into_owned()
}

/// Whether the option file of a run under `base` has been written.
fn option_file_exists(base: &Path) -> bool {
    std::fs::read_dir(base)
        .unwrap()
        .any(|dir| dir.unwrap().path().join("client.cnf").exists())
}

#[test]
fn a_run_stopped_by_the_flag_kills_the_tool_and_leaves_no_option_file() {
    let (base, tools) = (scratch("stop-base"), scratch("stop-tool"));
    let mut cmd = command(endless(&tools), &[]);
    cmd.client_password = Some(Secret::new("pw"));
    let stop = StopFlag::default();
    cmd.stop = Some(stop.clone());
    let (outcome, seen, took) = std::thread::scope(|scope| {
        let signal = scope.spawn(|| {
            let deadline = Instant::now() + LONG;
            while !option_file_exists(&base) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            // The tool starts right after its option file was written.
            std::thread::sleep(Duration::from_millis(400));
            let seen = option_file_exists(&base);
            stop.stop();
            (seen, Instant::now())
        });
        let never = AtomicBool::new(false);
        let outcome = process::run_blocking_in(&base, &cmd, ToolIo::default(), LONG, &never);
        let ended = Instant::now();
        let (seen, stopped) = signal.join().unwrap();
        (outcome, seen, ended.saturating_duration_since(stopped))
    });
    assert!(
        matches!(outcome, Err(BackupError::Cancelled)),
        "{outcome:?}"
    );
    assert!(seen, "the tool was still running when the flag was set");
    assert!(took < Duration::from_secs(20), "killed, not waited for");
    assert_eq!(entries(&base), 0, "no option file is left");
    let _ = std::fs::remove_dir_all(&base);
    let _ = std::fs::remove_dir_all(&tools);
}

#[test]
fn a_flag_set_before_the_start_creates_and_starts_nothing() {
    // Neither exists, so making the option file or starting the program would fail another way.
    let base = std::env::temp_dir().join("tenancy-pro-no-such-directory");
    let mut cmd = command("tenancy-pro-no-such-tool".to_owned(), &[]);
    cmd.client_password = Some(Secret::new("pw"));
    for by_caller in [true, false] {
        let stop = StopFlag::default();
        cmd.stop = Some(stop.clone());
        if !by_caller {
            stop.stop();
        }
        let cancel = AtomicBool::new(by_caller);
        let outcome = process::run_blocking_in(&base, &cmd, ToolIo::default(), LONG, &cancel);
        assert!(
            matches!(outcome, Err(BackupError::Cancelled)),
            "{outcome:?}"
        );
    }
}

/// A tool that gets Ctrl-C itself and exits with a failure while the flag is set.
struct Interrupted {
    stop: StopFlag,
    given: Mutex<Vec<Option<StopFlag>>>,
}

impl ProcessRunner for Interrupted {
    fn run<'a>(
        &'a self,
        command: &'a ToolCommand,
        _: ToolIo,
    ) -> BoxFuture<'a, Result<ToolOutput, BackupError>> {
        Box::pin(async move {
            self.given.lock().unwrap().push(command.stop.clone());
            self.stop.stop();
            Ok(ToolOutput {
                success: false,
                status: "signal: 2 (SIGINT)".to_owned(),
                stderr: String::new(),
            })
        })
    }
}

/// The result of a future that never waits.
fn ready<F: std::future::Future>(future: F) -> F::Output {
    use std::task::{Context, Poll, Waker};
    let mut future = std::pin::pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("the future waits"),
    }
}

#[test]
fn the_stoppable_runner_passes_the_flag_and_starts_nothing_once_it_is_set() {
    let stop = StopFlag::default();
    let inner = Interrupted {
        stop: stop.clone(),
        given: Mutex::default(),
    };
    let runner = StoppableRunner {
        inner: &inner,
        stop: stop.clone(),
    };
    let cmd = command("tool".to_owned(), &[]);
    for _ in 0..2 {
        let outcome = ready(runner.run(&cmd, ToolIo::default()));
        assert!(
            matches!(outcome, Err(BackupError::Cancelled)),
            "{outcome:?}"
        );
    }
    assert_eq!(
        *inner.given.lock().unwrap(),
        [Some(stop)],
        "one call, with this very flag"
    );
}
