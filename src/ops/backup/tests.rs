use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::*;
use crate::secret::Secret;
use crate::tenant::DatabaseName;

mod argv;
mod defaults_file;
mod stop;

fn db(password: &str) -> TenantDatabase {
    TenantDatabase {
        host: "db.internal".to_owned(),
        name: DatabaseName::new("tenant_a").unwrap(),
        username: "app".to_owned(),
        password: Secret::new(password),
        engine: None,
    }
}

#[test]
fn path_in_dir_accepts_one_plain_sql_name_only() {
    let dir = Path::new("/backups");
    assert_eq!(path_in_dir(dir, "a-1.sql").unwrap(), dir.join("a-1.sql"));
    for bad in [
        "",
        "../a.sql",
        "..",
        "x/../../a.sql",
        "/etc/passwd.sql",
        "sub/a.sql",
        "./a.sql",
        "a.txt",
        "a.sql\0",
        "C:\\x\\a.sql",
        "..\\a.sql",
        "a\\b.sql",
        "dir\\a.sql",
        "C:a.sql",
        "a:b.sql",
    ] {
        assert!(path_in_dir(dir, bad).is_err(), "{bad:?} must be refused");
    }
}

#[test]
fn file_name_uses_tenant_id_and_time() {
    let id = TenantId::new("acme").unwrap();
    assert_eq!(backup_file_name(&id, 1700000000), "acme-1700000000.sql");
}

#[test]
fn tool_stderr_is_scrubbed_of_the_password_and_truncated() {
    let cmd = dump_command(&BackupSettings::new("/b"), &db("s3cret-pw")).unwrap();
    let raw = format!(
        "Access denied using s3cret-pw
{}",
        "e".repeat(2000)
    );
    let text = process::scrub(raw.as_bytes(), &cmd);
    assert!(!text.contains("s3cret-pw"), "{text}");
    assert!(text.contains("[redacted]") && !text.contains(''));
    assert!(text.chars().count() <= 500);
    let err = BackupError::ToolFailed {
        program: "mysqldump".into(),
        status: "exit 2".into(),
        stderr: text,
    };
    let shown = format!("{err} {err:?}");
    assert!(
        shown.contains("mysqldump") && !shown.contains("s3cret-pw"),
        "{shown}"
    );
}

fn command(program: String, args: &[&str]) -> ToolCommand {
    ToolCommand {
        program,
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        env: Vec::new(),
        client_password: None,
        timeout: LONG,
        stop: None,
    }
}

const LONG: Duration = Duration::from_secs(60);

fn run(cmd: &ToolCommand, limit: Duration) -> Result<ToolOutput, BackupError> {
    process::run_blocking(cmd, ToolIo::default(), limit, &AtomicBool::new(false))
}

#[test]
fn system_runner_reports_a_missing_program() {
    let cmd = command("tenancy-pro-no-such-tool".to_owned(), &[]);
    assert!(matches!(run(&cmd, LONG), Err(BackupError::ToolMissing(_))));
}

fn this_exe() -> String {
    std::env::current_exe()
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

#[test]
fn system_runner_runs_a_real_process_and_reports_its_status() {
    // The test binary is a real program: `--list` succeeds, an unknown flag fails.
    let ok = run(&command(this_exe(), &["--list"]), LONG).unwrap();
    assert!(ok.success, "{ok:?}");
    let bad = run(&command(this_exe(), &["--af-no-such-flag"]), LONG).unwrap();
    assert!(!bad.success && !bad.stderr.is_empty(), "{bad:?}");
}

/// Not a test of its own: when `TENANCY_PRO_TEST_SLEEP` is set it sleeps for a minute, so the
/// timeout tests below have a long-running child that works on Windows and Unix alike. Run
/// normally (variable unset) it returns at once.
#[test]
fn child_that_sleeps_when_asked() {
    if std::env::var_os("TENANCY_PRO_TEST_SLEEP").is_some() {
        std::thread::sleep(Duration::from_secs(60));
    }
}

fn sleeper() -> ToolCommand {
    let mut cmd = command(
        this_exe(),
        &[
            "--exact",
            "ops::backup::tests::child_that_sleeps_when_asked",
        ],
    );
    cmd.env
        .push(("TENANCY_PRO_TEST_SLEEP".into(), Secret::new("1")));
    cmd
}

#[test]
fn a_tool_that_outlives_its_deadline_is_killed_and_reported() {
    let started = std::time::Instant::now();
    let outcome = run(&sleeper(), Duration::from_millis(400));
    assert!(
        matches!(outcome, Err(BackupError::Timeout(d)) if d == Duration::from_millis(400)),
        "{outcome:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "killed at the deadline, not after the child's own sleep"
    );
    assert!(
        BackupError::Timeout(Duration::from_secs(1))
            .to_string()
            .contains("killed")
    );
}

#[test]
fn a_cancelled_run_kills_the_child() {
    let cancel = AtomicBool::new(false);
    let started = std::time::Instant::now();
    let outcome = std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(400));
            cancel.store(true, Ordering::Relaxed);
        });
        process::run_blocking(&sleeper(), ToolIo::default(), LONG, &cancel)
    });
    assert!(
        matches!(outcome, Err(BackupError::Cancelled)),
        "{outcome:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(30));
}

#[test]
fn the_default_deadline_is_thirty_minutes() {
    assert_eq!(TOOL_TIMEOUT, Duration::from_secs(1800));
    assert_eq!(BackupSettings::new("d").timeout, TOOL_TIMEOUT);
}

#[test]
fn the_runner_kills_the_tool_at_the_commands_own_deadline() {
    let started = std::time::Instant::now();
    let mut cmd = sleeper();
    cmd.timeout = Duration::from_millis(400);
    let mut run = SystemRunner.run(&cmd, ToolIo::default());
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    let outcome = loop {
        if let std::task::Poll::Ready(outcome) = run.as_mut().poll(&mut cx) {
            break outcome;
        }
        assert!(started.elapsed() < Duration::from_secs(30), "not killed");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(
        matches!(outcome, Err(BackupError::Timeout(d)) if d == cmd.timeout),
        "{outcome:?}"
    );
}

#[test]
fn the_partial_name_is_not_a_sql_name() {
    let partial = partial::partial_path(Path::new("/b/a-1.sql"));
    assert_eq!(partial, Path::new("/b/a-1.sql.partial"));
    assert!(path_in_dir(Path::new("/b"), "a-1.sql.partial").is_err());
}

#[test]
fn the_completion_line_is_read_from_the_end_of_the_file() {
    let dir = std::env::temp_dir().join(format!("tenancy-pro-ends-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (text, want) in [
        (
            "USE a;
-- Dump completed on 2026-01-01

",
            true,
        ),
        (
            "USE a;
-- Dump completed",
            true,
        ),
        (
            "USE a;
", false,
        ),
        (
            "-- Dump completed
USE a;
",
            false,
        ),
        ("", false),
    ] {
        let path = dir.join("x.sql");
        std::fs::write(
            &path,
            format!(
                "{}{text}",
                "-- x
"
                .repeat(2000)
            ),
        )
        .unwrap();
        let mut file = std::fs::File::open(&path).unwrap();
        assert_eq!(partial::ends_complete(&mut file).unwrap(), want, "{text:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn publishing_never_replaces_an_existing_backup() {
    let dir = std::env::temp_dir().join(format!("tenancy-pro-publish-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let target = dir.join("a-1.sql");
    let part = partial::partial_path(&target);
    std::fs::write(&target, "original").unwrap();
    std::fs::write(&part, "new").unwrap();
    let result = partial::Partial::new(part.clone()).publish(&target);
    assert!(matches!(result, Err(BackupError::AlreadyExists)));
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "original");
    let _ = std::fs::remove_dir_all(&dir);
}
