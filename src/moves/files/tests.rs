use super::*;

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("tp-copy-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("a folder");
        Self(root)
    }

    fn copying(&self) -> Copying {
        let id = |text: &str| TenantId::new(text).expect("an id");
        let name = DatabaseName::new("tenant_b_vabcdefghij").expect("a name");
        Copying::of(&TenantFolders::new(&self.0), &id("a"), &id("b"), &name)
    }

    fn write(&self, path: &str, bytes: &[u8]) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().expect("a parent")).expect("folders");
        fs::write(path, bytes).expect("a file");
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn go() -> StopFlag {
    StopFlag::default()
}

#[test]
fn every_file_arrives_and_nothing_beside_the_files_folder() {
    let scratch = Scratch::new("all");
    let big = vec![7; 700_000];
    scratch.write("a/files/logo.png", &big);
    scratch.write("a/files/docs/deep/ünï.txt", b"text");
    scratch.write("a/files/empty", b"");
    fs::create_dir_all(scratch.0.join("a/files/no-files")).expect("a folder");
    scratch.write("a/database/tenant_a.sqlite", b"secret");
    scratch.write("a/backups/a-1.sql", b"secret");
    let copying = scratch.copying();
    let found = copying.look(&go()).expect("fine");
    assert_eq!((found.files, found.bytes), (3, 700_004));
    assert_eq!(copying.stage(&go()).expect("copied"), found);
    assert!(!scratch.0.join("b/files").exists(), "not before the switch");
    copying.put_in_place().expect("in place");
    copying.put_in_place().expect("again");
    let new = scratch.0.join("b");
    assert_eq!(fs::read(new.join("files/logo.png")).expect("there"), big);
    assert_eq!(
        fs::read(new.join("files/docs/deep/ünï.txt")).expect("there"),
        b"text"
    );
    assert!(new.join("files/empty").is_file() && new.join("files/no-files").is_dir());
    let beside = fs::read_dir(&new).expect("a folder").count();
    assert_eq!(beside, 1, "only `files`");
    assert_eq!(
        Size::from_text(&found.to_text().expect("text")).expect("read"),
        found
    );
}

#[test]
fn undoing_a_copy_removes_only_what_it_made() {
    let scratch = Scratch::new("undo");
    scratch.write("a/files/one", b"1");
    let copying = scratch.copying();
    copying.stage(&go()).expect("copied");
    scratch.write("b/files/theirs", b"2");
    assert!(copying.put_in_place().is_err(), "nothing is overwritten");
    copying.discard().expect("removed");
    copying.discard().expect("again");
    assert!(scratch.0.join("b/files/theirs").is_file());
    assert!(scratch.0.join("a/files/one").is_file());
    assert_eq!(fs::read_dir(scratch.0.join("b")).expect("b").count(), 1);
    assert!(copying.look(&go()).is_err(), "the new id has files");
    fs::remove_dir_all(scratch.0.join("b/files")).expect("removed");
    assert!(copying.put_in_place().is_err(), "the files are gone");
}

#[test]
fn a_stop_ends_the_copy_and_a_tenant_without_files_is_fine() {
    let scratch = Scratch::new("stop");
    let copying = scratch.copying();
    assert_eq!(copying.look(&go()).expect("none"), Size::default());
    scratch.write("a/files/one", b"1");
    let stop = go();
    stop.stop();
    assert!(matches!(copying.stage(&stop), Err(MoveError::Stopped(_))));
    copying.discard().expect("removed");
}

#[test]
fn files_that_change_while_they_are_copied_are_copied_again() {
    let scratch = Scratch::new("change");
    let copying = scratch.copying();
    for n in 0..40 {
        scratch.write(&format!("a/files/f{n:03}"), &vec![1; 40_000]);
    }
    let root = scratch.0.clone();
    let writer = std::thread::spawn(move || {
        for n in 0..40 {
            fs::write(root.join("a/files/f000"), vec![2; n + 1]).expect("written");
            let _ = fs::remove_file(root.join("a/files/f001"));
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
    });
    let done = copying.stage(&go());
    writer.join().expect("the writer");
    match done {
        // Whole and equal, or refused: never a mix that is called done.
        Ok(size) => assert_eq!(size.files, 39),
        Err(why) => assert!(matches!(why, MoveError::Refused(_)), "{why}"),
    }
}

#[cfg(unix)]
#[test]
fn a_link_is_refused_wherever_it_is() {
    use std::os::unix::fs::symlink;
    let scratch = Scratch::new("link");
    scratch.write("secret", b"s");
    scratch.write("a/files/one", b"1");
    let copying = scratch.copying();
    symlink(scratch.0.join("secret"), scratch.0.join("a/files/link")).expect("a link");
    assert!(copying.look(&go()).is_err());
    fs::remove_file(scratch.0.join("a/files/link")).expect("removed");
    symlink(&scratch.0, scratch.0.join("b")).expect("a link");
    assert!(copying.look(&go()).is_err());
    assert!(copying.discard().is_err());
}
