//! Archives that this package did not write, each with a manifest that fits it: whoever can write one
//! file into the directory of backups can write two.

use std::io::Write as _;

use super::super::names::{FileLimits, Rules};
use super::super::tar::{END, Entry, Kind, padding};
use super::super::unpack::{check, unpack};
use super::Scratch;
use crate::ops::backup::BackupError;
use crate::ops::backup::files::Opened;
use crate::ops::backup::manifest::{Manifest, digest, manifest_path};
use crate::ops::backup::offload::Cancel;

const NAME: &str = "a-1.files.tar";

fn entry(path: &str, kind: Kind, size: u64) -> Entry {
    Entry {
        path: path.to_owned(),
        kind,
        size,
        mode: 0o755,
        mtime: 1_700_000_000,
    }
}

fn folder(path: &str) -> Vec<u8> {
    entry(path, Kind::Folder, 0).blocks()
}

fn file(path: &str, contents: &[u8]) -> Vec<u8> {
    let size = contents.len() as u64;
    let mut out = entry(path, Kind::File, size).blocks();
    out.extend(contents);
    out.extend(padding(size));
    out
}

fn whole(parts: &[Vec<u8>]) -> Vec<u8> {
    let mut out = folder("files");
    out.extend(parts.concat());
    out.extend(END);
    out
}

/// Changes one header and makes its checksum right again.
fn header(mut block: Vec<u8>, change: impl FnOnce(&mut [u8])) -> Vec<u8> {
    change(&mut block[..512]);
    block[148..156].fill(b' ');
    let sum: u32 = block[..512].iter().map(|b| u32::from(*b)).sum();
    block[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    block
}

fn put(dir: &Scratch, archive: &[u8]) {
    std::fs::write(dir.0.join(NAME), archive).unwrap();
    let (bytes, sha256) = digest(&mut &archive[..], |_| Ok(())).unwrap();
    let manifest = Manifest {
        tenant: "a".into(),
        engine: "files".into(),
        database: "tenant_a".into(),
        schema: None,
        bytes,
        sha256,
    };
    let path = manifest_path(&dir.0.join(NAME));
    std::fs::write(path, manifest.text()).unwrap();
}

/// Checks and unpacks `archive`. Whatever it says, nothing but its own folder may have appeared.
fn restore(archive: &[u8], limits: FileLimits) -> Result<Vec<String>, BackupError> {
    let dir = Scratch::new();
    put(&dir, archive);
    let into = dir.0.join("new");
    let mut opened = Opened::open(&dir.0, NAME)?;
    let checked = check(&mut opened, limits, &Cancel::never());
    assert!(!into.exists(), "the check wrote something");
    let done = checked.and_then(|checked| {
        unpack(&mut opened, &checked, &into, limits, &Cancel::never())?;
        Ok(checked)
    });
    let mut around: Vec<_> = std::fs::read_dir(&dir.0)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    around.sort();
    let mut expected = vec![NAME.to_owned(), format!("{NAME}.manifest")];
    expected.extend(done.is_ok().then(|| "new".to_owned()));
    assert_eq!(around, expected);
    done?;
    let mut found = Vec::new();
    walk(&into, "", &mut found);
    found.sort();
    Ok(found)
}

fn walk(dir: &std::path::Path, below: &str, found: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let name = format!("{below}{}", entry.file_name().into_string().unwrap());
        if entry.file_type().unwrap().is_dir() {
            walk(&entry.path(), &format!("{name}/"), found);
        }
        found.push(name);
    }
}

fn refusal(archive: &[u8]) -> String {
    match restore(archive, FileLimits::default()) {
        Ok(found) => panic!("unpacked {found:?}"),
        Err(err) => err.to_string(),
    }
}

#[test]
fn a_good_archive_unpacks_with_long_and_foreign_names() {
    let long = format!("files/{}/{}", "d".repeat(90), "n".repeat(120));
    let archive = whole(&[
        file("files/a.txt", b"one"),
        folder(&format!("files/{}", "d".repeat(90))),
        file(&long, &[7u8; 1000]),
        file("files/\u{645}\u{631}.txt", b""),
        // The name that stands in the header of a long one is an ordinary name too.
        file("files/@long", b"x"),
    ]);
    let found = restore(&archive, FileLimits::default()).unwrap();
    assert_eq!(found.len(), 5, "{found:?}");
    assert!(found.contains(&"\u{645}\u{631}.txt".to_owned()));
}

#[test]
fn names_that_lead_elsewhere_are_refused() {
    for name in [
        "files/../out.txt",
        "files/..",
        "files/sub/../../out.txt",
        "files/./a",
        "files//a",
        "files/",
        "files/a\0b",
        "files/C:",
        "files/C:/out.txt",
        "files/C:out.txt",
        "files/a.txt:stream",
        "files/\\\\server\\share",
        "files/..\\out.txt",
        "files/CON",
        "files/nul.txt",
        "files/com1",
        "files/ends.",
        "files/ends ",
        "/out.txt",
        "C:/out.txt",
        "out.txt",
        "filesystem/out.txt",
        "../out.txt",
        "",
    ] {
        for bytes in [file(name, b"x"), folder(name)] {
            let why = refusal(&whole(&[folder("files/sub"), bytes]));
            assert!(
                ["is not usable", "is not in the folder", "not an archive"]
                    .iter()
                    .any(|part| why.contains(part)),
                "{name:?}: {why}"
            );
        }
    }
}

#[test]
fn links_devices_and_other_kinds_are_refused() {
    for flag in [
        b'1', b'2', b'3', b'4', b'6', b'7', b'S', b'L', b'K', b'g', 0,
    ] {
        let block = header(file("files/a", b""), |block| {
            block[156] = flag;
            block[157..157 + 11].copy_from_slice(b"/etc/passwd");
        });
        let why = refusal(&whole(&[block]));
        assert!(why.contains("not an archive"), "{}: {why}", flag as char);
    }
}

#[test]
fn a_header_with_a_second_reading_is_refused() {
    type Change = fn(&mut [u8]);
    let changes: [(&str, Change); 6] = [
        ("link name", |b| b[157] = b'x'),
        ("name prefix", |b| b[345..347].copy_from_slice(b"..")),
        ("owner", |b| b[108..115].copy_from_slice(b"0000001")),
        ("set-user-id", |b| b[100..107].copy_from_slice(b"0004755")),
        ("binary size", |b| b[124] = 0x80),
        ("rest of the name", |b| b[90] = b'x'),
    ];
    for (what, change) in changes {
        let why = refusal(&whole(&[header(file("files/a", b"x"), change)]));
        assert!(why.contains("not an archive"), "{what}: {why}");
    }
    let mut wrong_sum = file("files/a", b"x");
    wrong_sum[150] ^= 1;
    assert!(refusal(&whole(&[wrong_sum])).contains("not an archive"));
}

#[test]
fn the_same_name_twice_is_refused_also_in_another_case_where_that_is_one_file() {
    let twice = whole(&[file("files/a", b"1"), file("files/a", b"2")]);
    assert!(refusal(&twice).contains("is there twice"));
    let mixed = whole(&[file("files/a", b"1"), folder("files/a")]);
    assert!(refusal(&mixed).contains("is there twice"));

    for (one, two) in [("files/Logo.png", "files/logo.PNG"), ("files/É", "files/é")] {
        for fold in [true, false] {
            let mut rules = Rules::with(FileLimits::default(), fold);
            rules.accept(&entry("files", Kind::Folder, 0)).unwrap();
            rules.accept(&entry(one, Kind::File, 1)).unwrap();
            let second = entry(two, Kind::File, 1);
            assert_eq!(rules.accept(&second).is_err(), fold, "{one} {two}");
        }
        if cfg!(windows) {
            let archive = whole(&[file(one, b"1"), file(two, b"2")]);
            assert!(refusal(&archive).contains("is there twice"));
        }
    }
}

#[test]
fn an_entry_needs_its_folder_before_it_and_the_root_first() {
    let orphan = whole(&[file("files/sub/a", b"x")]);
    assert!(refusal(&orphan).contains("is not before it"));
    let below_a_file = whole(&[file("files/a", b"x"), file("files/a/b", b"x")]);
    assert!(refusal(&below_a_file).contains("is not before it"));
    let mut rootless = file("files/a", b"x");
    rootless.extend(END);
    assert!(refusal(&rootless).contains("does not start with"));
    // Nothing at all would empty the tenant's folder.
    assert!(refusal(&END).contains("not an archive"));
    restore(&[], FileLimits::default()).unwrap_err();
}

#[test]
fn an_archive_that_is_cut_short_or_goes_on_is_refused() {
    let good = whole(&[file("files/a", &[1u8; 700]), folder("files/b")]);
    for length in (0..good.len()).step_by(256) {
        restore(&good[..length], FileLimits::default()).unwrap_err();
    }
    for more in [&[0u8][..], &[0; 512], b"more"] {
        let longer = [&good[..], more].concat();
        assert!(refusal(&longer).contains("not an archive"));
    }
    // Something hidden in what fills a block.
    let mut hidden = good.clone();
    let last = 512 + 512 + 1023;
    assert_eq!(hidden[last], 0);
    hidden[last] = 1;
    assert!(refusal(&hidden).contains("not an archive"));
}

#[test]
fn a_size_that_is_not_true_or_too_large_is_refused_before_anything_is_written() {
    // Says 8 GiB and more, and holds three bytes.
    let mut large = folder("files");
    large.extend(entry("files/a", Kind::File, 9 << 30).blocks());
    large.extend(b"abc");
    assert!(refusal(&large).contains("cut short"));
    let small = FileLimits {
        entries: 3,
        bytes: 10,
    };
    let more = whole(&[file("files/a", b"123456"), file("files/b", b"12345")]);
    let why = restore(&more, small).unwrap_err().to_string();
    assert!(why.contains("larger than 10 bytes"), "{why}");
    let many = whole(&[folder("files/1"), folder("files/2"), folder("files/3")]);
    let why = restore(&many, small).unwrap_err().to_string();
    assert!(why.contains("more than 3 files"), "{why}");
    let fits = whole(&[file("files/a", b"123456"), file("files/b", b"1234")]);
    restore(&fits, small).unwrap();
}

#[test]
fn one_changed_byte_anywhere_is_found() {
    let good = whole(&[file("files/a", b"contents"), folder("files/b")]);
    let dir = Scratch::new();
    put(&dir, &good);
    for at in (0..good.len()).step_by(7) {
        let mut bad = good.clone();
        bad[at] ^= 0x20;
        let path = dir.0.join(NAME);
        let mut out = std::fs::File::create(&path).unwrap();
        out.write_all(&bad).unwrap();
        drop(out);
        let mut opened = Opened::open(&dir.0, NAME).unwrap();
        let limits = FileLimits::default();
        assert!(
            check(&mut opened, limits, &Cancel::never()).is_err(),
            "{at}"
        );
    }
}

#[test]
fn an_archive_without_its_manifest_is_refused() {
    let dir = Scratch::new();
    put(&dir, &whole(&[]));
    std::fs::remove_file(manifest_path(&dir.0.join(NAME))).unwrap();
    let mut opened = Opened::open(&dir.0, NAME).unwrap();
    let err = check(&mut opened, FileLimits::default(), &Cancel::never()).unwrap_err();
    assert!(err.to_string().contains("needs its manifest"), "{err}");
}

#[test]
fn unpacking_that_is_stopped_leaves_nothing() {
    let good = whole(&[file("files/a", &[1u8; 700]), folder("files/b")]);
    let dir = Scratch::new();
    put(&dir, &good);
    let limits = FileLimits::default();
    let mut opened = Opened::open(&dir.0, NAME).unwrap();
    let checked = check(&mut opened, limits, &Cancel::never()).unwrap();
    let into = dir.0.join("new");
    let mut stopped = 0;
    for passes in 0.. {
        let cancel = Cancel::after(passes);
        if unpack(&mut opened, &checked, &into, limits, &cancel).is_ok() {
            break;
        }
        assert!(!into.exists(), "after {passes} checks");
        stopped += 1;
    }
    assert!(stopped >= 4, "{stopped}");
}
