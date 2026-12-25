//! The small file that joins two backups, when somebody else wrote it.

use super::super::set::{BackupSet, parts_of};
use super::world::World;
use crate::ops::backup::BackupScope::Both;

/// A set of tenant `a` after `change` was made to its text.
fn changed(change: impl Fn(&str) -> String) -> World {
    let w = World::new();
    w.backup("a", Both, 10).unwrap();
    w.backup("b", Both, 10).unwrap();
    let path = w.backups_dir("a").join("a-10.both");
    let text = std::fs::read_to_string(&path).unwrap();
    let new = change(&text);
    assert_ne!(new, text);
    std::fs::write(&path, new).unwrap();
    w
}

#[test]
fn a_set_names_only_the_two_files_of_its_own_name() {
    for (from, to) in [
        ("database: a-10.sqlite", "database: b-10.sqlite"),
        (
            "database: a-10.sqlite",
            "database: ../../b/backups/b-10.sqlite",
        ),
        ("database: a-10.sqlite", "database: a-10.files.tar"),
        ("database: a-10.sqlite", "database: a-10.both"),
        ("database: a-10.sqlite", "database: a-10.sqlite.manifest"),
        ("files: a-10.files.tar", "files: a-11.files.tar"),
        ("files: a-10.files.tar", "files: a-10.sqlite"),
        ("scope: both", "scope: database"),
        ("tenant: a", "tenant: a\ntenant: a"),
        ("database-bytes: ", "database-bytes: 0"),
        ("database-bytes: ", "database-bytes: +"),
        ("\n", "\r\n"),
    ] {
        let w = changed(|text| text.replacen(from, to, 1));
        let dir = w.backups_dir("a");
        assert!(BackupSet::open(&dir, "a-10.both").is_err(), "{to}");
        assert_eq!(parts_of(&dir.join("a-10.both")), None, "{to}");
        assert!(w.restore("a", "a-10.both", 20).is_err(), "{to}");
    }
}

#[test]
fn a_set_of_another_tenant_or_with_other_checksums_is_refused() {
    let other = changed(|text| text.replacen("tenant: a", "tenant: b", 1));
    let why = other.restore("a", "a-10.both", 20).unwrap_err();
    assert!(why.to_string().contains("\"b\""), "{why}");
    for key in ["database-sha256: ", "files-sha256: "] {
        let w = changed(|text| {
            let at = text.find(key).unwrap() + key.len();
            let digit = if &text[at..=at] == "0" { "1" } else { "0" };
            format!("{}{digit}{}", &text[..at], &text[at + 1..])
        });
        let why = w.restore("a", "a-10.both", 20).unwrap_err().to_string();
        assert!(why.contains("not the file it describes"), "{key}: {why}");
        assert_eq!(w.names("a"), ["backups", "database", "files"]);
    }
}

#[test]
fn a_set_too_long_to_be_one_is_not_read() {
    let w = changed(|text| format!("{text}{}", "x".repeat(5000)));
    assert!(w.restore("a", "a-10.both", 20).is_err());
}

#[test]
fn a_list_joins_a_set_only_when_both_parts_are_there() {
    let w = World::new();
    w.backup("a", Both, 10).unwrap();
    let dir = w.backups_dir("a");
    let set = dir.join("a-10.both");
    let parts = ["a-10.sqlite".to_owned(), "a-10.files.tar".to_owned()];
    assert_eq!(parts_of(&set), Some(parts));
    std::fs::remove_file(dir.join("a-10.sqlite")).unwrap();
    assert_eq!(parts_of(&set), None);
}
