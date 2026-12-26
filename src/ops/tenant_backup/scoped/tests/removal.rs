//! The folder of a dropped tenant goes only when the backup holds its files, and only its own.

use super::gathering::link_folder;
use super::world::{World, id, tree};
use crate::DatabaseName;
use crate::fake_backend::block_on;
use crate::ops::delete::BeforeDrop as _;
use crate::ops::tenant_backup::BackupTenantBeforeDrop;

/// Backs `a` up, runs `between`, and reports the drop: what the hook says.
fn drop_after(w: &World, between: impl FnOnce()) -> String {
    let hook = BackupTenantBeforeDrop::new(w.backups().database, 10)
        .with_files(w.folders.clone(), w.limits);
    let name = DatabaseName::new("tenant_a").unwrap();
    block_on(hook.before_drop(&id("a"), &name)).unwrap();
    between();
    let said = block_on(hook.dropped(&id("a"))).expect("it says something");
    hook.after_drop(&id("a"));
    said
}

#[test]
fn everything_but_the_backups_goes_and_the_last_backup_brings_it_back() {
    let w = World::new();
    let (mine, theirs) = (tree(&w.files("a")), tree(&w.folders.folder(&id("b"))));
    let said = drop_after(&w, || ());
    assert!(said.contains("files were removed"), "{said}");
    assert_eq!(w.names("a"), ["backups"]);
    assert_eq!(tree(&w.folders.folder(&id("b"))), theirs);
    // The backup is still whole: it goes into a new tenant of the same id.
    w.restore("a", "a-10.files.tar", 20).unwrap();
    assert_eq!(tree(&w.files("a")), mine);
}

#[test]
fn with_the_backups_elsewhere_the_whole_folder_goes() {
    let mut w = World::new();
    let elsewhere = w.base().join("all-backups");
    std::fs::create_dir(&elsewhere).unwrap();
    w.keep_backups_in(&elsewhere);
    let said = drop_after(&w, || ());
    assert_eq!(said, "the tenant's folder was removed");
    assert!(!w.folders.folder(&id("a")).exists() && w.files("b").exists());
    assert!(elsewhere.join("a-10.both").exists());
}

#[test]
fn backups_in_a_folder_that_would_go_keep_it() {
    let mut w = World::new();
    let inside = w.folders.database(&id("a")).join("saved");
    std::fs::create_dir_all(&inside).unwrap();
    w.keep_backups_in(&inside);
    let said = drop_after(&w, || ());
    assert!(
        said.contains("stays") && inside.join("a-10.both").exists(),
        "{said}"
    );
    assert!(w.files("a").exists());
}

/// What changed since the backup, and the change.
type Change = (&'static str, fn(&World));

#[test]
fn files_that_are_not_in_the_backup_keep_the_folder() {
    let changes: [Change; 7] = [
        ("a new file", |w| w.put("a", "late.txt", b"late")),
        ("a longer file", |w| w.put("a", "logo.png", &[1; 3001])),
        ("a missing file", |w| {
            std::fs::remove_file(w.files("a").join("logo.png")).unwrap();
        }),
        ("a damaged archive", |w| {
            let path = w.backups_dir("a").join("a-10.files.tar");
            let mut bytes = std::fs::read(&path).unwrap();
            bytes[600] ^= 1;
            std::fs::write(path, bytes).unwrap();
        }),
        ("no database backup", |w| {
            std::fs::remove_file(w.backups_dir("a").join("a-10.sqlite")).unwrap();
        }),
        ("no set", |w| {
            std::fs::remove_file(w.backups_dir("a").join("a-10.both")).unwrap();
        }),
        ("a link", |w| {
            assert!(link_folder(&w.files("b"), &w.files("a").join("link")));
        }),
    ];
    for (what, change) in changes {
        let w = World::new();
        let said = drop_after(&w, || change(&w));
        assert!(
            said.starts_with("the tenant's folder stays"),
            "{what}: {said}"
        );
        assert!(w.files("a").join("docs/2026/note.txt").exists(), "{what}");
        assert!(w.files("b").join("logo.png").exists(), "{what}");
    }
}

#[test]
fn a_link_is_never_followed() {
    // The files folder, the tenant's whole folder, and the database folder are links to tenant b's.
    for part in ["files", "", "database"] {
        let mut w = World::new();
        // The hook holds the tenant's lock, which is beside its backups: not in the folder that is
        // moved here, which Windows would refuse.
        let elsewhere = w.base().join("all-backups");
        std::fs::create_dir(&elsewhere).unwrap();
        w.keep_backups_in(&elsewhere);
        let (own, other) = (w.folders.folder(&id("a")), w.folders.folder(&id("b")));
        let before = tree(&other);
        drop_after(&w, || {
            let place = if part.is_empty() {
                own.clone()
            } else {
                own.join(part)
            };
            let target = if part.is_empty() {
                other.clone()
            } else {
                other.join(part)
            };
            std::fs::rename(&place, w.base().join("aside")).unwrap();
            assert!(link_folder(&target, &place));
        });
        assert_eq!(tree(&other), before, "{part:?}");
    }
}

#[test]
fn what_the_package_did_not_put_there_stays() {
    let w = World::new();
    let mine = w.folders.folder(&id("a")).join("contract.pdf");
    std::fs::write(&mine, b"signed").unwrap();
    drop_after(&w, || ());
    assert_eq!(w.names("a"), ["backups", "contract.pdf"]);
}

#[test]
fn without_the_files_in_the_backup_nothing_is_removed() {
    let w = World::new();
    let hook = BackupTenantBeforeDrop::new(w.backups().database, 10);
    let name = DatabaseName::new("tenant_a").unwrap();
    let note = block_on(hook.before_drop(&id("a"), &name))
        .unwrap()
        .unwrap();
    assert!(note.contains("files are not in it"), "{note}");
    assert_eq!(block_on(hook.dropped(&id("a"))), None);
    assert!(w.files("a").exists());
}
