//! BACKUP-001 restore: a dump naming another tenant's database is refused unless forced.

mod backup_common;

use backup_common::*;
use laravel_rust_tenancy_pro::ops::backup::{BackupError, BackupSettings};
use laravel_rust_tenancy_pro::ops::restore::restore_tenant;

#[test]
fn restore_refuses_another_tenants_dump_unless_forced() {
    let d = dir("restore");
    std::fs::write(d.join("a.sql"), DUMP_A).unwrap();
    let settings = BackupSettings::new(&d);
    let backend = Backend(vec!["a", "b"]);
    let runner = FakeRunner::new("");
    let admin = suspended();
    let restore = |id: &str, file: &str, force: bool| {
        block_on(restore_tenant(
            &backend,
            &connections(),
            &admin,
            &runner,
            &settings,
            &request(id, file).forced(force),
        ))
    };
    let err = restore("b", "a.sql", false).unwrap_err();
    assert!(matches!(err, BackupError::DatabaseMismatch { .. }), "{err}");
    assert!(runner.calls().is_empty(), "the client never ran");
    assert!(!err.to_string().contains(PASSWORD_A));

    let report = restore("a", "a.sql", false).unwrap();
    assert!(!report.forced);
    let calls = runner.calls();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].args.contains(&"--database=tenant_a".to_owned()));
    // The client got the one open handle, rewound after the scan: it read the whole file.
    assert_eq!(runner.stdin_seen.lock().unwrap()[0], DUMP_A);
    assert!(
        calls[0].args.iter().all(|a| !a.ends_with(".sql")),
        "no path in argv"
    );

    // --force cannot move the target: the dump's own `USE tenant_a` would leave tenant b's database.
    assert!(matches!(
        restore("b", "a.sql", true),
        Err(BackupError::ForeignSwitch { .. })
    ));
    assert_eq!(
        runner.calls().len(),
        1,
        "the client never ran for the forced attempt"
    );
    // A dump without USE or CREATE DATABASE (mysqldump without --databases) can be forced in.
    let loose = format!("-- Host: x    Database: tenant_a\nINSERT INTO t VALUES (1);\n{TRAILER}");
    std::fs::write(d.join("loose.sql"), &loose).unwrap();
    assert!(matches!(
        restore("b", "loose.sql", false),
        Err(BackupError::DatabaseMismatch { .. })
    ));
    assert!(restore("b", "loose.sql", true).unwrap().forced);
    assert!(
        runner.calls()[1]
            .args
            .contains(&"--database=tenant_b".to_owned())
    );
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn restore_refuses_traversal_absolute_paths_and_unnamed_dumps() {
    let d = dir("paths");
    let anon = format!("INSERT INTO t VALUES (1);\n{TRAILER}");
    std::fs::write(d.join("anon.sql"), anon).unwrap();
    let outside = d
        .parent()
        .unwrap()
        .join(format!("outside-{}.sql", std::process::id()));
    std::fs::write(&outside, DUMP_A).unwrap();
    let settings = BackupSettings::new(&d);
    let runner = FakeRunner::new("");
    let backend = Backend(vec!["a"]);
    let admin = suspended();
    let restore = |file: &str| {
        block_on(restore_tenant(
            &backend,
            &connections(),
            &admin,
            &runner,
            &settings,
            &request("a", file),
        ))
    };
    let name = outside.file_name().unwrap().to_str().unwrap().to_owned();
    for bad in [
        format!("../{name}"),
        outside.to_str().unwrap().to_owned(),
        "sub/a.sql".into(),
        "".into(),
    ] {
        assert!(
            matches!(restore(&bad), Err(BackupError::UnsafePath(_))),
            "{bad}"
        );
    }
    assert!(matches!(
        restore("anon.sql"),
        Err(BackupError::DatabaseMismatch { .. })
    ));
    assert!(runner.calls().is_empty());
    let _ = std::fs::remove_file(&outside);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn restore_refuses_comment_disguised_and_second_statement_dumps() {
    let d = dir("hostile");
    let hostile = [
        (
            "c.sql",
            "/* x */ USE tenant_b;
",
        ),
        (
            "t.sql",
            "USE	tenant_b;
",
        ),
        (
            "s.sql",
            "USE `tenant_a`;
INSERT INTO t VALUES (1); USE tenant_b;
",
        ),
        (
            "q.sql",
            "USE `tenant_a`;
INSERT INTO tenant_b.t VALUES (1);
",
        ),
        (
            "m.sql",
            "USE `tenant_a`;
CREATE TABLE t (a int, FOREIGN KEY (a) REFERENCES tenant_b.p (id));
",
        ),
    ];
    for (name, text) in hostile {
        std::fs::write(d.join(name), format!("{text}{TRAILER}")).unwrap();
    }
    let settings = BackupSettings::new(&d);
    let backend = Backend(vec!["a"]);
    let runner = FakeRunner::new("");
    for (name, _) in hostile {
        let result = block_on(restore_tenant(
            &backend,
            &connections(),
            &suspended(),
            &runner,
            &settings,
            &request("a", name),
        ));
        assert!(
            matches!(result, Err(BackupError::DatabaseMismatch { .. })),
            "{name}"
        );
    }
    assert!(runner.calls().is_empty(), "the client never ran");
    let _ = std::fs::remove_dir_all(&d);
}
