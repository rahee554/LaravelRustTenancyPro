//! BACKUP-001 restore refusals: unreadable, partial and escaping dumps never reach the client.

mod backup_common;

use backup_common::*;
use laravel_rust_tenancy_pro::ops::backup::{BackupError, BackupSettings};
use laravel_rust_tenancy_pro::ops::restore::restore_tenant;

/// Dumps the scanner must refuse outright are refused with `--force` too: force only skips the
/// database-name comparison. Nothing reaches the client.
#[test]
fn restore_refuses_unreadable_and_partial_dumps_even_when_forced() {
    let d = dir("unreadable");
    let files = [
        (
            "r.sql",
            format!(
                "USE `tenant_a`;
\r tenant_b
{TRAILER}"
            ),
        ),
        (
            "g.sql",
            format!(
                "USE `tenant_a`;
GRANT ALL ON *.* TO x;
{TRAILER}"
            ),
        ),
        (
            "d.sql",
            format!(
                "DELIMITER $$
USE tenant_b$$
{TRAILER}"
            ),
        ),
        (
            "m.sql",
            format!(
                "SET sql_mode='ANSI_QUOTES';
USE `tenant_a`;
{TRAILER}"
            ),
        ),
    ];
    for (name, text) in &files {
        std::fs::write(d.join(name), text).unwrap();
    }
    let settings = BackupSettings::new(&d);
    let backend = Backend(vec!["a"]);
    let runner = FakeRunner::new("");
    let restore = |name: &str, force: bool| {
        block_on(restore_tenant(
            &backend,
            &connections(),
            &runner,
            &settings,
            "a",
            name,
            force,
        ))
    };
    for (name, _) in &files {
        for force in [false, true] {
            let outcome = restore(name, force);
            assert!(
                matches!(outcome, Err(BackupError::UnreadableDump(_))),
                "{name} force={force}: {outcome:?}"
            );
        }
    }
    assert!(runner.calls().is_empty(), "the client never ran");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn restore_refuses_a_partial_dump_and_never_reads_a_partial_name() {
    let d = dir("partial-restore");
    // What a killed mysqldump leaves: statements, but no completion line.
    let cut = DUMP_A.replace(TRAILER, "");
    std::fs::write(d.join("cut.sql"), &cut).unwrap();
    std::fs::write(d.join("half.sql"), format!("{}-- Dump compl", cut)).unwrap();
    std::fs::write(d.join("a-1.sql.partial"), DUMP_A).unwrap();
    let settings = BackupSettings::new(&d);
    let backend = Backend(vec!["a"]);
    let runner = FakeRunner::new("");
    for (name, force) in [("cut.sql", false), ("cut.sql", true), ("half.sql", true)] {
        let outcome = block_on(restore_tenant(
            &backend,
            &connections(),
            &runner,
            &settings,
            "a",
            name,
            force,
        ));
        assert!(
            matches!(outcome, Err(BackupError::Incomplete)),
            "{name}: {outcome:?}"
        );
    }
    let outcome = block_on(restore_tenant(
        &backend,
        &connections(),
        &runner,
        &settings,
        "a",
        "a-1.sql.partial",
        true,
    ));
    assert!(
        matches!(outcome, Err(BackupError::UnsafePath(_))),
        "{outcome:?}"
    );
    assert!(runner.calls().is_empty(), "the client never ran");
    let _ = std::fs::remove_dir_all(&d);
}

/// A symlink inside the backup directory that points outside it is refused. Creating a symlink
/// can need a privilege on Windows (Developer Mode); when it is missing this test FAILS and says
/// so, it does not pass silently. The same check also runs on plain paths in the unit test
/// `resolve_inside_refuses_a_file_that_resolves_outside_the_directory`.
#[test]
#[cfg_attr(
    windows,
    ignore = "needs the symlink privilege (Developer Mode or admin)"
)]
fn restore_refuses_a_symlink_that_leaves_the_backup_directory() {
    let root = dir("symlink");
    let inside = root.join("in");
    std::fs::create_dir_all(&inside).unwrap();
    let outside = root.join("secret.sql");
    std::fs::write(&outside, DUMP_A).unwrap();
    let link = inside.join("link.sql");
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&outside, &link);
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_file(&outside, &link);
    if let Err(e) = made {
        panic!("cannot create a symlink here ({e}); enable the privilege to run this test");
    }
    let runner = FakeRunner::new("");
    let result = block_on(restore_tenant(
        &Backend(vec!["a"]),
        &connections(),
        &runner,
        &BackupSettings::new(&inside),
        "a",
        "link.sql",
        false,
    ));
    assert!(
        matches!(result, Err(BackupError::UnsafePath(_))),
        "{result:?}"
    );
    assert!(runner.calls().is_empty());
    let _ = std::fs::remove_dir_all(&root);
}
