//! What goes into an archive of files, and what does not.

use std::fs::File;
use std::io::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::world::{World, tree};
use crate::ops::backup::BackupError;
use crate::ops::backup::BackupScope::{Both, Files};

/// Makes a link to a folder: a junction on Windows, which needs no special right.
pub(super) fn link_folder(to: &Path, at: &Path) -> bool {
    #[cfg(windows)]
    return std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .args([plain(at), plain(to)])
        .output()
        .is_ok_and(|out| out.status.success());
    #[cfg(unix)]
    return std::os::unix::fs::symlink(to, at).is_ok();
}

/// `cmd` does not know the `\\?\` form.
#[cfg(windows)]
fn plain(path: &Path) -> String {
    let text = path.to_str().unwrap().replace('/', "\\");
    text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned()
}

#[test]
fn links_are_left_out_counted_and_never_followed() {
    let w = World::new();
    let made = link_folder(&w.files("b"), &w.files("a").join("other-tenant"));
    assert!(made, "the link could not be made");
    assert!(w.files("a").join("other-tenant/logo.png").exists());
    let report = w.backup("a", Files, 10).unwrap();
    assert_eq!(report.files.unwrap().files, 2);
    let warned = report.warnings.join(" ");
    assert!(warned.contains("1 links or special files"), "{warned}");
    let archive = std::fs::read(&report.file).unwrap();
    let has = |text: &str| archive.windows(text.len()).any(|at| at == text.as_bytes());
    assert!(has("a-old") && !has("b-old") && !has("other-tenant"));
}

#[test]
fn a_files_folder_that_is_a_link_is_refused_for_backup_and_restore() {
    let w = World::new();
    w.backup("a", Files, 10).unwrap();
    std::fs::rename(w.files("a"), w.base().join("aside")).unwrap();
    assert!(link_folder(&w.files("b"), &w.files("a")));
    let before = tree(&w.files("b"));
    for result in [
        w.backup("a", Files, 20).map(drop),
        w.restore("a", "a-10.files.tar", 30).map(drop),
    ] {
        let why = result.unwrap_err().to_string();
        assert!(why.contains("is a link or no folder"), "{why}");
    }
    assert_eq!(tree(&w.files("b")), before);
}

#[test]
fn a_file_with_a_second_name_is_refused() {
    let w = World::new();
    let theirs = w.files("b").join("docs/2026/note.txt");
    std::fs::hard_link(theirs, w.files("a").join("mine.txt")).unwrap();
    let why = w.backup("a", Files, 10).unwrap_err().to_string();
    assert!(
        why.contains("mine.txt") && why.contains("hard link"),
        "{why}"
    );
    assert_eq!(w.stored("a"), [""; 0], "no partial file is left");
}

#[test]
fn what_the_disk_is_still_writing_is_left_out() {
    let w = World::new();
    w.put("a", "docs/.laravel-storage-5f3a", b"half");
    assert_eq!(w.backup("a", Files, 10).unwrap().files.unwrap().files, 2);
}

#[test]
fn only_the_files_folder_is_in_it() {
    let w = World::new();
    w.backup("a", Both, 10).unwrap();
    std::fs::write(
        w.folders.folder(&super::world::id("a")).join("beside"),
        b"x",
    )
    .unwrap();
    let report = w.backup("a", Files, 20).unwrap();
    let archive = std::fs::read(&report.file).unwrap();
    let has = |text: &str| archive.windows(text.len()).any(|at| at == text.as_bytes());
    for other in [
        "beside",
        ".sqlite",
        ".lock",
        ".manifest",
        "backups",
        "database",
    ] {
        assert!(!has(other), "{other}");
    }
}

#[test]
fn a_file_that_keeps_changing_ends_the_backup_and_one_that_stops_does_not() {
    let w = World::new();
    let path = w.files("a").join("log.txt");
    std::fs::write(&path, vec![b'x'; 64 << 20]).unwrap();
    let (done, writing) = (AtomicBool::new(false), AtomicBool::new(false));
    let result = std::thread::scope(|scope| {
        scope.spawn(|| {
            // One handle: opening a file of this size again can take longer than reading it.
            let mut file = File::options().append(true).open(&path).unwrap();
            while !done.load(Ordering::Relaxed) {
                file.write_all(b"more").unwrap();
                writing.store(true, Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        while !writing.load(Ordering::Relaxed) {
            std::thread::yield_now();
        }
        let result = w.backup("a", Files, 10);
        done.store(true, Ordering::Relaxed);
        result
    });
    let why = result.unwrap_err().to_string();
    assert!(
        why.contains("log.txt") && why.contains("changed each time"),
        "{why}"
    );
    assert_eq!(w.stored("a"), [""; 0]);
    w.backup("a", Files, 20).expect("it is quiet now");
}

#[test]
fn a_file_that_comes_while_others_are_read_is_reported() {
    let w = World::new();
    std::fs::write(w.files("a").join("big.bin"), vec![1u8; 128 << 20]).unwrap();
    let report = std::thread::scope(|scope| {
        scope.spawn(|| {
            // Once the archive has grown, the list was made.
            let growing = || {
                let dir = std::fs::read_dir(w.backups_dir("a")).ok()?;
                // Windows does not keep the length in the folder current for an open file.
                let sizes = dir.filter_map(|e| Some(std::fs::metadata(e.ok()?.path()).ok()?.len()));
                sizes.max().filter(|size| *size > 1 << 20)
            };
            while growing().is_none() {
                std::thread::sleep(Duration::from_millis(1));
            }
            w.put("a", "late.txt", b"late");
        });
        w.backup("a", Files, 10).unwrap()
    });
    let warned = report.warnings.join(" ");
    assert!(warned.contains("not of one moment"), "{warned}");
}

#[test]
fn the_limits_hold_when_it_is_written() {
    let mut w = World::new();
    w.limits.bytes = 3004;
    let why = w.backup("a", Files, 10).unwrap_err().to_string();
    assert!(why.contains("TENANCY_PRO_BACKUP_FILES_MAX_GB"), "{why}");
    w.limits.bytes = 3005;
    w.backup("a", Files, 10).unwrap();
    w.limits.entries = 5;
    let why = w.backup("a", Files, 20).unwrap_err().to_string();
    assert!(why.contains("more than 5 files and folders"), "{why}");
    w.limits.entries = 6;
    w.backup("a", Files, 20).unwrap();
}

#[test]
fn a_tenant_without_a_files_folder_has_an_empty_archive_and_gets_an_empty_folder_back() {
    let w = World::new();
    std::fs::remove_dir_all(w.files("a")).unwrap();
    let report = w.backup("a", Files, 10).unwrap();
    assert_eq!(report.files.unwrap().files, 0);
    w.put("a", "new.txt", b"x");
    w.restore("a", "a-10.files.tar", 20).unwrap();
    assert!(w.files("a").exists() && tree(&w.files("a")).is_empty());
}

#[test]
fn a_directory_of_backups_inside_the_files_is_refused() {
    let w = World::new();
    let inside = w.files("a").join("backups");
    std::fs::create_dir_all(&inside).unwrap();
    let location = crate::ops::backup::BackupLocation::Directory(inside);
    let mut backups = w.backups();
    backups.database.location = &location;
    let made = crate::fake_backend::block_on(backups.backup("a", Files, 10));
    assert!(matches!(made, Err(BackupError::UnsafePath(_))), "{made:?}");
}

#[test]
fn a_stopped_backup_leaves_nothing() {
    let w = World::new();
    w.stop.stop();
    let made = w.backup("a", Files, 10);
    assert!(matches!(made, Err(BackupError::Cancelled)), "{made:?}");
    assert_eq!(w.stored("a"), [""; 0]);
}

#[cfg(unix)]
#[test]
fn an_archive_is_private_and_modes_come_back() {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o7777;
    let set = |path: &Path, mode| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    let w = World::new();
    let logo = w.files("a").join("logo.png");
    set(&logo, 0o4640);
    set(&w.files("a").join("empty"), 0o750);
    let report = w.backup("a", Files, 10).unwrap();
    assert_eq!(mode(&report.file), 0o600);
    set(&logo, 0o600);
    w.restore("a", "a-10.files.tar", 20).unwrap();
    assert_eq!(mode(&logo), 0o640, "never set-user-id");
    assert_eq!(mode(&w.files("a").join("empty")), 0o750);
}
