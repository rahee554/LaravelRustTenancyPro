//! Whole backups and restores of the three scopes.

use std::time::Duration;

use rusqlite::Connection;

use super::super::heal_all;
use super::super::unpack::check;
use super::world::{Admin, World, id, request, tree};
use crate::fake_backend::block_on;
use crate::ops::backup::BackupScope::{Both, Database, Files};
use crate::ops::backup::files::Opened;
use crate::ops::backup::offload::Cancel;
use crate::ops::backup::{BackupError, BackupScope};
use crate::ops::delete::BeforeDrop as _;
use crate::ops::tenant_backup::BackupTenantBeforeDrop;
use crate::{DatabaseName, TenantStatus};

fn pair(database: &str, files: &str) -> (String, String) {
    (database.to_owned(), files.to_owned())
}

#[test]
fn each_scope_brings_back_what_it_holds_and_nothing_else() {
    for (scope, file, expected, stored) in [
        (
            Database,
            "a-10.sqlite",
            ("a-old", "a-new"),
            &["a-10.sqlite"][..],
        ),
        (
            Files,
            "a-10.files.tar",
            ("a-new", "a-old"),
            &["a-10.files.tar"],
        ),
        (
            Both,
            "a-10.both",
            ("a-old", "a-old"),
            &["a-10.both", "a-10.files.tar", "a-10.sqlite"],
        ),
    ] {
        let w = World::new();
        let old = tree(&w.files("a"));
        let report = w.backup("a", scope, 10).unwrap();
        assert_eq!(report.file, w.backups_dir("a").join(file));
        assert_eq!((report.scope, report.warnings.len()), (scope, 0));
        let mut names = w.stored("a");
        names.retain(|name| !name.ends_with(".manifest"));
        assert_eq!(names, stored);

        w.write("a", "a-new");
        w.put("a", "added.txt", b"later");
        std::fs::remove_file(w.files("a").join("logo.png")).unwrap();
        w.write("b", "b-new");
        let other = tree(&w.files("b"));
        let new = tree(&w.files("a"));

        let done = w.restore("a", file, 20).unwrap();
        assert_eq!(w.read("a"), pair(expected.0, expected.1), "{scope}");
        let files = tree(&w.files("a"));
        assert_eq!(files, if scope.has_files() { old } else { new.clone() });
        assert_eq!(tree(&w.files("b")), other);
        assert_eq!(w.read("b"), pair("b-new", "b-new"));
        assert_eq!(w.names("a"), ["backups", "database", "files"]);
        assert_eq!(done.scope, scope);
        let said = done.lines().join("\n");
        assert_eq!(said.contains("files were not changed"), scope == Database);
        assert_eq!(said.contains("database was not changed"), scope == Files);

        // What was there before is a backup of the same scope, and brings it all back.
        let before = done.pre_restore_backup.expect("a backup first");
        let before = before.file_name().unwrap().to_str().unwrap().to_owned();
        assert_eq!(BackupScope::of_file(&before), scope);
        w.restore("a", &before, 30).unwrap();
        assert_eq!(w.read("a"), pair("a-new", "a-new"));
        assert_eq!(tree(&w.files("a")), new);
    }
}

#[test]
fn a_refused_restore_changes_nothing_and_backs_nothing_up() {
    let w = World::new();
    w.backup("a", Both, 10).unwrap();
    w.backup("b", Both, 10).unwrap();
    let dir = w.backups_dir("a");
    for end in [
        "both",
        "files.tar",
        "files.tar.manifest",
        "sqlite",
        "sqlite.manifest",
    ] {
        // Tenant b's backup under tenant b's name, in tenant a's directory.
        let name = format!("b-10.{end}");
        std::fs::copy(w.backups_dir("b").join(&name), dir.join(&name)).unwrap();
    }
    w.write("a", "a-new");
    let (files, stored) = (tree(&w.files("a")), w.stored("a"));
    let suspended = [TenantStatus::Suspended];
    for file in ["a-10.both", "a-10.files.tar"] {
        let unconfirmed = crate::ops::restore::RestoreRequest::new("a", file);
        let not_backed_up = request("a", file, 20).live(true).backup(None);
        for (what, admin, request) in [
            ("unconfirmed", &suspended[..], unconfirmed),
            ("active", &[TenantStatus::Active], request("a", file, 20)),
            ("live without a backup", &suspended, not_backed_up),
            ("a name that is taken", &suspended, request("a", file, 10)),
        ] {
            let done = w.restore_as(&Admin::says(admin), &request);
            assert!(done.is_err(), "{what} {file}");
        }
    }
    for file in [
        "b-10.both",
        "b-10.files.tar",
        "a-11.both",
        "a-11.files.tar",
        "../a-10.both",
    ] {
        assert!(w.restore("a", file, 20).is_err(), "{file}");
    }
    assert_eq!((tree(&w.files("a")), w.stored("a")), (files, stored));
    assert_eq!(w.read("a"), pair("a-new", "a-new"));
    assert_eq!(w.names("a"), ["backups", "database", "files"]);
}

#[test]
fn a_damaged_part_stops_a_restore_of_both_before_anything_changes() {
    for end in [
        "files.tar",
        "files.tar.manifest",
        "sqlite",
        "sqlite.manifest",
        "both",
    ] {
        for missing in [false, true] {
            let w = World::new();
            w.backup("a", Both, 10).unwrap();
            w.write("a", "a-new");
            let path = w.backups_dir("a").join(format!("a-10.{end}"));
            if missing {
                std::fs::remove_file(&path).unwrap();
            } else {
                let mut bytes = std::fs::read(&path).unwrap();
                let at = bytes.len() / 2;
                bytes[at] ^= 1;
                std::fs::write(&path, bytes).unwrap();
            }
            let stored = w.stored("a");
            let done = w.restore("a", "a-10.both", 20);
            assert!(done.is_err(), "{end}, missing: {missing}");
            assert_eq!(w.read("a"), pair("a-new", "a-new"), "{end}");
            assert_eq!(w.names("a"), ["backups", "database", "files"], "{end}");
            assert_eq!(w.stored("a"), stored, "{end}: nothing was backed up");
        }
    }
}

#[test]
fn a_status_that_changes_while_the_backup_runs_stops_the_restore() {
    for file in ["a-10.both", "a-10.files.tar"] {
        for looks in 1..=3 {
            let w = World::new();
            w.backup("a", Both, 10).unwrap();
            w.write("a", "a-new");
            let mut statuses = vec![TenantStatus::Suspended; looks];
            statuses.push(TenantStatus::Active);
            let done = w.restore_as(&Admin::says(&statuses), &request("a", file, 20));
            if done.is_ok() {
                // It was looked at fewer times than this.
                assert!(looks > 1, "{file}");
                continue;
            }
            assert_eq!(w.read("a"), pair("a-new", "a-new"), "{file} {looks}");
            assert_eq!(w.names("a"), ["backups", "database", "files"]);
        }
    }
}

#[test]
fn files_go_back_when_the_database_cannot_be_loaded() {
    let mut w = World::new();
    w.backup("a", Both, 10).unwrap();
    w.write("a", "a-new");
    let files = tree(&w.files("a"));
    // Somebody holds the right to write, so the last step cannot be done.
    let other = w.open("a");
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    w.within(Duration::from_secs(20));
    let err = w.restore("a", "a-10.both", 20).unwrap_err();
    assert!(
        matches!(&err, BackupError::WithFiles { undo: None, .. }),
        "{err}"
    );
    assert!(
        err.to_string().contains("earlier files are in place"),
        "{err}"
    );
    assert!(err.pre_restore_backup().is_some());
    drop(other);
    assert_eq!(tree(&w.files("a")), files);
    assert_eq!(w.read("a"), pair("a-new", "a-new"));
    assert_eq!(w.names("a"), ["backups", "database", "files"]);
}

#[test]
fn a_backup_of_both_that_cannot_read_the_files_says_that_the_database_is_saved() {
    let w = World::new();
    let logo = w.files("a").join("logo.png");
    std::fs::hard_link(&logo, w.files("a").join("again.png")).unwrap();
    let err = w.backup("a", Both, 10).unwrap_err();
    let BackupError::OnlyDatabase { file, .. } = &err else {
        panic!("{err}");
    };
    assert!(file.exists() && err.to_string().contains("the files are not backed up"));
    assert_eq!(w.stored("a"), ["a-10.sqlite", "a-10.sqlite.manifest"]);
}

#[test]
fn names_that_are_taken_are_refused_before_the_work() {
    for taken in ["a-10.both", "a-10.files.tar"] {
        let w = World::new();
        std::fs::create_dir_all(w.backups_dir("a")).unwrap();
        std::fs::write(w.backups_dir("a").join(taken), b"mine").unwrap();
        let made = w.backup("a", Both, 10);
        assert!(matches!(made, Err(BackupError::AlreadyExists)), "{made:?}");
        assert_eq!(w.stored("a"), [taken]);
    }
}

#[test]
fn after_a_crash_between_the_renames_the_next_start_puts_the_files_back() {
    let w = World::new();
    let (live, kept) = (w.files("a"), w.files("a").with_file_name("files.replaced"));
    let files = tree(&live);
    std::fs::rename(&live, &kept).unwrap();
    assert_eq!(heal_all(&w.folders), [""; 0]);
    assert_eq!(tree(&live), files);
    // And so does a backup, when no application started in between.
    std::fs::rename(&live, &kept).unwrap();
    assert_eq!(w.backup("a", Files, 10).unwrap().files.unwrap().files, 2);
    assert_eq!(tree(&live), files);
}

#[test]
fn a_restore_that_was_cut_off_blocks_the_files_until_they_are_put_back() {
    let w = World::new();
    let suspended = Admin::says(&[TenantStatus::Suspended]);
    let put_back = |at| {
        let request = request("a", "", at);
        block_on(w.backups().put_back(&suspended, &request))
    };
    assert!(matches!(put_back(5), Err(BackupError::NothingToPutBack(_))));
    w.backup("a", Both, 10).unwrap();
    let files = tree(&w.files("a"));
    std::fs::rename(w.files("a"), w.files("a").with_file_name("files.replaced")).unwrap();
    w.put("a", "new.txt", b"from the restore");
    assert_eq!(heal_all(&w.folders), [""; 0]);
    for why in [
        w.backup("a", Files, 20).map(drop),
        w.backup("a", Both, 20).map(drop),
        w.restore("a", "a-10.files.tar", 20).map(drop),
        w.restore("a", "a-10.both", 20).map(drop),
    ] {
        let why = why.unwrap_err().to_string();
        assert!(why.contains("--put-back --confirm=a"), "{why}");
    }
    w.backup("a", Database, 30)
        .expect("the database has nothing to do with it");
    let report = put_back(40).unwrap();
    assert_eq!(tree(&w.files("a")), files);
    assert_eq!(w.names("a"), ["backups", "database", "files"]);
    let saved = report.replaced_files.unwrap();
    assert!(saved.ends_with("a-40.files.tar") && saved.exists());
    w.restore("a", "a-40.files.tar", 50).unwrap();
    assert_eq!(tree(&w.files("a")).len(), 1);
}

#[test]
fn a_tenant_is_dropped_only_after_a_backup_of_both() {
    let w = World::new();
    let name = DatabaseName::new("tenant_a").unwrap();
    let limits = w.limits;
    let hook = |at| {
        BackupTenantBeforeDrop::new(w.backups().database, at).with_files(w.folders.clone(), limits)
    };
    let saves = hook(10);
    let note = block_on(saves.before_drop(&id("a"), &name))
        .unwrap()
        .unwrap();
    assert!(
        note.contains("the database and 2 files") && note.contains("a-10.both"),
        "{note}"
    );
    saves.after_drop(&id("a"));
    w.write("a", "a-new");
    w.restore("a", "a-10.both", 11).unwrap();
    assert_eq!(w.read("a"), pair("a-old", "a-old"));

    // A backup without the files does not count, nor does one of half-exchanged files.
    let link = w.files("a").join("again.png");
    std::fs::hard_link(w.files("a").join("logo.png"), &link).unwrap();
    block_on(hook(20).before_drop(&id("a"), &name)).unwrap_err();
    std::fs::remove_file(link).unwrap();
    std::fs::create_dir(w.files("a").with_file_name("files.replaced")).unwrap();
    block_on(hook(30).before_drop(&id("a"), &name)).unwrap_err();
}

#[test]
fn nothing_with_files_runs_when_their_place_is_not_known() {
    let w = World::new();
    let mut backups = w.backups();
    backups.folders = None;
    for scope in [Files, Both] {
        let why = block_on(backups.backup("a", scope, 10)).unwrap_err();
        assert!(why.to_string().contains("not known where"), "{why}");
    }
    assert_eq!(w.stored("a"), [""; 0]);
    block_on(backups.backup("a", Database, 10)).unwrap();
}

/// `tar` of the system reads what is written here. Skipped where there is none.
#[test]
fn another_tar_reads_the_archive() {
    let w = World::new();
    w.put(
        "a",
        &format!("{}/m\u{fc}ller.txt", "deep".repeat(30)),
        b"found",
    );
    w.backup("a", Files, 10).unwrap();
    let mut opened = Opened::open(&w.backups_dir("a"), "a-10.files.tar").unwrap();
    check(&mut opened, w.limits, &Cancel::never()).unwrap();
    let file = std::fs::File::open(w.backups_dir("a").join("a-10.files.tar")).unwrap();
    let out = std::process::Command::new("tar")
        .args(["-tf", "-"])
        .stdin(file)
        .output();
    let Ok(out) = out else { return };
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let names = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(names.lines().count(), 8, "{names}");
    assert!(names.contains("files/docs/2026/note.txt"), "{names}");
}

/// The database's own check still runs inside a set: one that is no database is refused.
#[test]
fn a_set_does_not_lower_the_checks_of_its_database() {
    let w = World::new();
    w.backup("a", Both, 10).unwrap();
    w.write("a", "a-new");
    let dir = w.backups_dir("a");
    let conn = Connection::open(dir.join("a-10.sqlite")).unwrap();
    conn.execute_batch("INSERT INTO notes VALUES ('changed')")
        .unwrap();
    drop(conn);
    assert!(w.restore("a", "a-10.both", 20).is_err());
    assert_eq!(w.read("a"), pair("a-new", "a-new"));
}
