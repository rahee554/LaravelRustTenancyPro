//! The `mysqldump` argument list: exact, password-free, and with the host and port split by the
//! crate's one endpoint parser (security review M3).

use super::*;

#[test]
fn dump_argv_is_exact_and_has_no_password() {
    let settings = BackupSettings::new("/backups");
    let cmd = dump_command(&settings, &db("s3cret-pw")).unwrap();
    assert_eq!(cmd.program, "mysqldump");
    assert_eq!(
        cmd.args,
        [
            "--host=db.internal",
            "--port=3306",
            "--protocol=TCP",
            "--user=app",
            "--set-gtid-purged=OFF",
            "--single-transaction",
            "--skip-routines",
            "--skip-triggers",
            "--skip-events",
            "--ignore-table=tenant_a.tenancy_identity",
            "--no-tablespaces",
            "--databases",
            "tenant_a"
        ]
    );
    assert!(cmd.args.iter().all(|a| !a.contains("s3cret-pw")));
    assert!(cmd.env.is_empty(), "no password in the environment");
    assert_eq!(
        cmd.client_password.as_ref().map(Secret::expose),
        Some("s3cret-pw")
    );
    assert!(
        !format!("{cmd:?}").contains("s3cret-pw"),
        "Debug must redact"
    );
}

/// Owner decision Q-0008 (1A): a default backup writes no routines, triggers or events, so a
/// default restore accepts it; with the opt-in all three are dumped and nothing is skipped.
#[test]
fn routines_triggers_and_events_are_dumped_only_with_the_opt_in() {
    let mut settings = BackupSettings::new("/b");
    let off = dump_command(&settings, &db("x")).unwrap().args;
    for skipped in ["--skip-routines", "--skip-triggers", "--skip-events"] {
        assert!(off.iter().any(|a| a == skipped), "{skipped} in {off:?}");
    }
    assert!(
        !off.iter()
            .any(|a| ["--routines", "--triggers", "--events"].contains(&a.as_str()))
    );
    settings.routines = true;
    let on = dump_command(&settings, &db("x")).unwrap().args;
    for kept in ["--routines", "--triggers", "--events"] {
        assert!(on.iter().any(|a| a == kept), "{kept} in {on:?}");
    }
    assert!(!on.iter().any(|a| a.starts_with("--skip-")), "{on:?}");
}

/// M3: `--host` never carries a port; IPv6 loses its brackets; `localhost` is forced onto TCP.
#[test]
fn host_and_port_are_split_for_the_tools() {
    for (stored, host, port) in [
        ("db.internal:3307", "db.internal", "3307"),
        ("localhost", "localhost", "3306"),
        ("[::1]:3310", "::1", "3310"),
        ("[::1]", "::1", "3306"),
        ("::1", "::1", "3306"),
    ] {
        let mut d = db("x");
        d.host = stored.to_owned();
        let args = connection_args(&d).unwrap();
        assert_eq!(
            args,
            [
                format!("--host={host}"),
                format!("--port={port}"),
                "--protocol=TCP".to_owned(),
                "--user=app".to_owned(),
            ],
            "{stored:?}"
        );
    }
}

#[test]
fn a_malformed_port_is_refused_not_defaulted() {
    let settings = BackupSettings::new("/b");
    for host in [
        "db:",
        "db:0",
        "db:99999",
        "db:abc",
        "[::1",
        "[db]:3306",
        ":3306",
    ] {
        let mut d = db("x");
        d.host = host.to_owned();
        assert!(
            matches!(
                dump_command(&settings, &d),
                Err(BackupError::InvalidConnection("host"))
            ),
            "{host:?}"
        );
    }
}

#[test]
fn empty_password_sets_no_env_but_still_gets_an_option_file() {
    let cmd = dump_command(&BackupSettings::new("/b"), &db("")).unwrap();
    assert!(cmd.env.is_empty());
    assert_eq!(cmd.client_password.as_ref().map(Secret::expose), Some(""));
}

#[test]
fn hostile_host_or_user_is_refused() {
    let settings = BackupSettings::new("/b");
    for host in ["", "h; rm -rf /", "-h", "a b", "h\n"] {
        let mut d = db("x");
        d.host = host.to_owned();
        assert!(
            matches!(
                dump_command(&settings, &d),
                Err(BackupError::InvalidConnection(_))
            ),
            "{host:?}"
        );
    }
    let mut d = db("x");
    d.username = "a b".to_owned();
    assert!(dump_command(&settings, &d).is_err());
}

/// `mysqldump` and `mysql` are never pointed at a tenant that is stored on another engine.
#[test]
fn a_tenant_of_another_engine_gets_no_command() {
    for engine in crate::ConnectionEngine::ALL {
        let command = connection_args(&db("pw").on_engine(*engine));
        let own = ["mysql", "mariadb"].contains(&engine.as_str());
        assert_eq!(command.is_ok(), own, "{engine}");
    }
}
