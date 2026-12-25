//! Security review L1, L2: the password reaches `mysqldump` and `mysql` in a private option file
//! passed first as `--defaults-file`, never in `MYSQL_PWD`, and the file is gone after the run.

use std::ffi::OsStr;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use super::*;
use crate::ops::backup::option_file::OptionFile;
use crate::ops::restore::restore_command;

const PW: &str = "  pa\"ss\\w#rd s3cret";

pub(super) fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tp-optfile-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub(super) fn entries(dir: &Path) -> usize {
    std::fs::read_dir(dir).unwrap().count()
}

/// Every external tool this crate runs: the dump and the restore client.
fn tool_commands(password: &str) -> [Result<ToolCommand, BackupError>; 2] {
    let settings = BackupSettings::new("/b");
    [
        dump_command(&settings, &db(password)),
        restore_command(&settings, &db(password)),
    ]
}

#[test]
fn every_tool_invocation_gets_the_option_file_first_and_no_mysql_pwd() {
    let base = scratch("argv");
    for cmd in tool_commands(PW) {
        let mut cmd = cmd.unwrap();
        // Even a command that tries to set it does not get it through.
        cmd.env.push(("MYSQL_PWD".into(), Secret::new(PW)));
        let file = OptionFile::create_in(&base, cmd.client_password.as_ref().unwrap()).unwrap();
        let process = process::build_process(&cmd, Some(&file));
        let args: Vec<&OsStr> = process.get_args().collect();
        // `get_args` starts after the program, so this is argv[1].
        assert_eq!(args[0], file.argument().as_os_str(), "{}", cmd.program);
        assert!(args[0].to_string_lossy().starts_with("--defaults-file="));
        assert!(args.iter().all(|a| !a.to_string_lossy().contains("s3cret")));
        assert!(!args.iter().any(|a| *a == "--no-defaults"));
        let pwd: Vec<_> = process
            .get_envs()
            .filter(|(k, _)| k.eq_ignore_ascii_case("MYSQL_PWD"))
            .collect();
        for name in ["MYSQL_TEST_LOGIN_FILE", "LIBMYSQL_ENABLE_CLEARTEXT_PLUGIN"] {
            assert!(process.get_envs().any(|(k, v)| k == name && v.is_none()));
        }
        assert_eq!(
            pwd,
            [(OsStr::new("MYSQL_PWD"), None)],
            "MYSQL_PWD is removed, never set"
        );
        assert!(
            process
                .get_envs()
                .all(|(_, v)| !matches!(v, Some(v) if v.to_string_lossy().contains("s3cret")))
        );
        let text = std::fs::read_to_string(file.path()).unwrap();
        assert_eq!(text, "[client]\npassword=\"  pa\\\"ss\\\\w#rd s3cret\"\n");
    }
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn values_are_escaped_and_an_empty_password_writes_no_password_line() {
    let base = scratch("escape");
    let file = OptionFile::create_in(&base, &Secret::new("ends\\")).unwrap();
    assert_eq!(
        std::fs::read_to_string(file.path()).unwrap(),
        "[client]\npassword=\"ends\\\\\"\n"
    );
    let empty = OptionFile::create_in(&base, &Secret::new("")).unwrap();
    assert_eq!(std::fs::read_to_string(empty.path()).unwrap(), "[client]\n");
    drop((file, empty));
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a_password_with_a_line_break_or_nul_is_refused_without_echoing_it() {
    let long = format!("s3cret{}", "x".repeat(5000));
    for bad in [
        "s3cret\nhost=evil",
        "s3cret\r",
        "s3cret\0",
        "s3cret\x1A",
        long.as_str(),
    ] {
        for result in tool_commands(bad) {
            let err = result.unwrap_err();
            assert!(matches!(err, BackupError::InvalidConnection(_)), "{err}");
            assert!(!format!("{err} {err:?}").contains("s3cret"));
        }
        let base = scratch("refuse");
        assert!(OptionFile::create_in(&base, &Secret::new(bad)).is_err());
        assert_eq!(entries(&base), 0, "nothing was written");
        let _ = std::fs::remove_dir_all(&base);
    }
}

#[test]
fn the_option_file_and_its_directory_are_removed_on_drop() {
    let base = scratch("drop");
    let file = OptionFile::create_in(&base, &Secret::new(PW)).unwrap();
    let path = file.path().to_owned();
    assert!(path.is_file());
    assert_eq!(entries(&base), 1);
    drop(file);
    assert!(!path.exists());
    assert_eq!(entries(&base), 0, "the private directory is gone too");
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn the_runner_removes_the_option_file_after_the_child_exits_on_every_path() {
    let base = scratch("run");
    let mut cmd = command(this_exe(), &["--exact", "no::such::test"]);
    cmd.client_password = Some(Secret::new(PW));
    let run = |cmd: &ToolCommand, cancel: bool| {
        let flag = AtomicBool::new(cancel);
        process::run_blocking_in(&base, cmd, ToolIo::default(), LONG, &flag)
    };
    // The child ran and exited (libtest refuses the unknown first option): the output path.
    let out = run(&cmd, false).unwrap();
    assert!(!out.success, "{out:?}");
    assert!(!out.stderr.contains("s3cret"));
    assert_eq!(entries(&base), 0);
    // The program is missing: an error path after the file was written.
    let mut missing = cmd.clone();
    missing.program = "tenancy-pro-no-such-tool".to_owned();
    assert!(matches!(
        run(&missing, false),
        Err(BackupError::ToolMissing(_))
    ));
    assert_eq!(entries(&base), 0);
    // Cancelled before the start: no file is made. `stop.rs` cancels a running child.
    assert!(matches!(run(&cmd, true), Err(BackupError::Cancelled)));
    assert_eq!(entries(&base), 0);
    let _ = std::fs::remove_dir_all(&base);
}

#[cfg(unix)]
#[test]
fn the_option_file_is_0600_in_a_0700_directory() {
    use std::os::unix::fs::PermissionsExt;
    let base = scratch("mode");
    let file = OptionFile::create_in(&base, &Secret::new(PW)).unwrap();
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(file.path()), 0o600);
    assert_eq!(mode(file.path().parent().unwrap()), 0o700);
    drop(file);
    let _ = std::fs::remove_dir_all(&base);
}

/// Windows: the file's ACL, read back with `icacls`, has one entry, for the current user.
#[cfg(windows)]
#[test]
fn the_option_file_grants_only_the_current_user() {
    use crate::ops::backup::option_file::{current_user_sid, system_tool};
    assert!(current_user_sid().is_some_and(|sid| sid.starts_with("S-1-")));
    let base = scratch("acl");
    let file = OptionFile::create_in(&base, &Secret::new(PW)).unwrap();
    let out = std::process::Command::new(system_tool("icacls.exe").unwrap())
        .arg(file.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(text.matches(":(").count(), 1, "one access entry: {text}");
    if let Ok(user) = std::env::var("USERNAME") {
        assert!(text.to_lowercase().contains(&user.to_lowercase()), "{text}");
    }
    drop(file);
    let _ = std::fs::remove_dir_all(&base);
}
