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
    let admin = suspended();
    let restore = |name: &str, force: bool| {
        block_on(restore_tenant(
            &backend,
            &connections(),
            &admin,
            &runner,
            &settings,
            &request("a", name).forced(force),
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

/// Owner decision Q-0008 (1A): a dump with a trigger is refused by default, `--force` or not, and
/// nothing reaches the client; `BackupSettings::routines` (`--allow-routines`) lets it through.
#[test]
fn restore_refuses_routines_unless_allowed_and_force_does_not_imply_it() {
    let d = dir("routines");
    let dump = format!(
        "USE `tenant_a`;\nDELIMITER ;;\n\
         /*!50003 CREATE*/ /*!50017 DEFINER=`root`@`localhost`*/ /*!50003 TRIGGER `t_bi` BEFORE INSERT ON `t` FOR EACH ROW SET NEW.a = 1 */;;\n\
         DELIMITER ;\n-- Host: x    Database: tenant_a\n{TRAILER}"
    );
    std::fs::write(d.join("trg.sql"), &dump).unwrap();
    let mut settings = BackupSettings::new(&d);
    let backend = Backend(vec!["a"]);
    let runner = FakeRunner::new("");
    for force in [false, true] {
        let outcome = block_on(restore_tenant(
            &backend,
            &connections(),
            &suspended(),
            &runner,
            &settings,
            &request("a", "trg.sql").forced(force),
        ));
        assert!(
            matches!(&outcome, Err(BackupError::UnreadableDump(why)) if why.contains("--allow-routines")),
            "force={force}: {outcome:?}"
        );
    }
    assert!(runner.calls().is_empty(), "the client never ran");
    settings.routines = true;
    let report = block_on(restore_tenant(
        &backend,
        &connections(),
        &suspended(),
        &runner,
        &settings,
        &request("a", "trg.sql"),
    ))
    .expect("the opt-in accepts the trigger");
    assert!(report.routines);
    assert!(
        report
            .lines()
            .iter()
            .any(|l| l.contains("--allow-routines"))
    );
    assert_eq!(*runner.stdin_seen.lock().unwrap(), [dump]);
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
            &suspended(),
            &runner,
            &settings,
            &request("a", name).forced(force),
        ));
        assert!(
            matches!(outcome, Err(BackupError::Incomplete)),
            "{name}: {outcome:?}"
        );
    }
    let outcome = block_on(restore_tenant(
        &backend,
        &connections(),
        &suspended(),
        &runner,
        &settings,
        &request("a", "a-1.sql.partial").forced(true),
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
        &suspended(),
        &runner,
        &BackupSettings::new(&inside),
        &request("a", "link.sql"),
    ));
    assert!(
        matches!(result, Err(BackupError::UnsafePath(_))),
        "{result:?}"
    );
    assert!(runner.calls().is_empty());
    let _ = std::fs::remove_dir_all(&root);
}
