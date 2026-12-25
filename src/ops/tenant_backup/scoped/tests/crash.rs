//! Every way a restore can be cut off, on a model of the tenant's folder: the process dies before each
//! step or in the middle of a delete, dies again while it recovers, or one step fails and the rest work.

use std::collections::BTreeMap;
use std::io::{Error, ErrorKind};
use std::path::Path;
use std::sync::Mutex;

use super::super::swap::{Folder, Moves};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum What {
    Old,
    New,
    /// Made for a tenant that had no files.
    Empty,
    /// Partly unpacked or partly deleted.
    Part,
}

type Names = BTreeMap<String, What>;

/// What goes wrong at the step with this number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    None,
    /// The process ends: this step and all later ones do nothing.
    Dies(u32),
    /// This step alone reports an error and does nothing.
    Fails(u32),
}

struct Model {
    names: Mutex<Names>,
    fault: Fault,
    step: Mutex<u32>,
}

impl Model {
    fn new(names: Names, fault: Fault) -> Self {
        Self {
            names: Mutex::new(names),
            fault,
            step: Mutex::new(0),
        }
    }

    /// Whether the next step works, and whether it is the one the process dies in.
    fn next(&self) -> (bool, bool) {
        let mut step = self.step.lock().unwrap();
        *step += 1;
        match self.fault {
            Fault::None => (true, false),
            Fault::Dies(at) => (*step < at, *step == at),
            Fault::Fails(at) => (*step != at, false),
        }
    }

    fn dead(&self) -> bool {
        matches!(self.fault, Fault::Dies(at) if *self.step.lock().unwrap() >= at)
    }

    fn change(
        &self,
        change: impl FnOnce(&mut Names) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        let mut names = self.names.lock().unwrap();
        let done = if self.next().0 {
            change(&mut names)
        } else {
            Err(ErrorKind::PermissionDenied.into())
        };
        // The one thing that must hold at every moment, also between two steps.
        let live = names.get("files");
        assert_ne!(live, Some(&What::Part), "a mix is in use: {names:?}");
        done
    }
}

fn key(path: &Path) -> String {
    path.file_name().unwrap().to_str().unwrap().to_owned()
}

impl Moves for Model {
    fn there(&self, path: &Path) -> std::io::Result<bool> {
        if self.dead() {
            return Err(ErrorKind::Other.into());
        }
        Ok(self.names.lock().unwrap().contains_key(&key(path)))
    }

    fn create(&self, path: &Path) -> std::io::Result<()> {
        self.change(|names| match names.insert(key(path), What::Empty) {
            None => Ok(()),
            Some(_) => panic!("made over something"),
        })
    }

    fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        self.change(|names| {
            if names.contains_key(&key(to)) {
                return Err(ErrorKind::AlreadyExists.into());
            }
            let what = names.remove(&key(from));
            names.insert(key(to), what.ok_or(Error::from(ErrorKind::NotFound))?);
            Ok(())
        })
    }

    fn remove(&self, path: &Path) -> std::io::Result<()> {
        let name = key(path);
        assert!(["files.restoring", "files.discarded"].contains(&name.as_str()));
        let (works, dies) = self.next();
        let mut names = self.names.lock().unwrap();
        if works {
            names.remove(&name);
            return Ok(());
        }
        // A delete that is cut off has deleted something.
        if (dies || matches!(self.fault, Fault::Fails(_))) && names.contains_key(&name) {
            names.insert(name, What::Part);
        }
        Err(ErrorKind::PermissionDenied.into())
    }
}

fn names(all: &[(&str, What)]) -> Names {
    all.iter()
        .map(|(name, what)| ((*name).to_owned(), *what))
        .collect()
}

/// The disk after a run, whether the database holds the new data, and how many steps it took.
struct After {
    names: Names,
    database_new: bool,
    steps: u32,
    dead: bool,
}

/// The steps of a restore, as `restore_files` and `restore_both` make them. `loads`: what the restore
/// of the database does; `None` when the backup holds files only.
fn restore(names: Names, loads: Option<bool>, fault: Fault) -> After {
    let model = Model::new(names, fault);
    let folder = Folder::new("t".into(), &model);
    let mut database_new = false;
    let run = |database_new: &mut bool| -> Option<()> {
        folder.heal().ok().filter(|waiting| !waiting)?;
        folder.clear().ok()?;
        folder.staged_for_test(&model)?;
        let unstage = || {
            if let Ok(false) = folder.heal() {
                let _ = folder.clear();
            }
        };
        if folder.put_in_place().is_err() {
            unstage();
            return None;
        }
        match loads {
            // The database changes in one step of its own, and only while the process lives.
            Some(true) if !model.dead() => {
                *database_new = true;
                let _ = folder.commit();
            }
            Some(_) => {
                let _ = folder.undo();
            }
            None => {
                if folder.commit().is_err() {
                    let _ = folder.undo();
                    unstage();
                }
            }
        }
        Some(())
    };
    run(&mut database_new);
    let dead = model.dead();
    let steps = *model.step.lock().unwrap();
    After {
        names: model.names.into_inner().unwrap(),
        database_new,
        steps,
        dead,
    }
}

impl Folder<'_> {
    /// Unpacks: the folder is there from the first moment and complete after the second.
    fn staged_for_test(&self, model: &Model) -> Option<()> {
        for what in [What::Part, What::New] {
            let name = key(&self.staged());
            let put = |names: &mut Names| {
                names.insert(name.clone(), what);
                Ok(())
            };
            model.change(put).ok()?;
        }
        Some(())
    }
}

/// What the next start does; it may die too. Returns what is there and what `heal` said.
fn heal(names: Names, fault: Fault) -> (Names, Option<bool>, u32) {
    let model = Model::new(names, fault);
    let said = Folder::new("t".into(), &model).heal().ok();
    let steps = *model.step.lock().unwrap();
    (model.names.into_inner().unwrap(), said, steps)
}

fn starts() -> Vec<Names> {
    let old = ("files", What::Old);
    vec![
        names(&[old]),
        names(&[]),
        names(&[
            old,
            ("files.restoring", What::Part),
            ("files.discarded", What::Part),
        ]),
    ]
}

/// The files the tenant had: an empty folder is what "none" becomes.
fn earlier(start: &Names) -> [Option<What>; 2] {
    match start.get("files") {
        Some(old) => [Some(*old); 2],
        None => [None, Some(What::Empty)],
    }
}

fn check(start: &Names, loads: Option<bool>, after: &After, why: &str) {
    // Cut off again and again while it recovers, then once in peace.
    let mut disk = after.names.clone();
    for at in 1..=3 {
        disk = heal(disk, Fault::Dies(at)).0;
    }
    let (disk, waiting, _) = heal(disk, Fault::None);
    let waiting = waiting.expect("recovers");
    let live = disk.get("files").copied();
    let is_new = live == Some(What::New);
    let is_old = earlier(start).contains(&live);
    assert!(is_new || is_old, "neither old nor new: {why}: {disk:?}");
    if waiting {
        // Not decided by the program: the old folder is still whole, for the operator.
        let kept = disk.get("files.replaced").copied();
        assert!(
            kept.is_some() && earlier(start).contains(&kept),
            "{why}: {disk:?}"
        );
        return;
    }
    if loads.is_some() {
        assert_eq!(
            is_new, after.database_new,
            "files and database differ: {why}"
        );
    }
}

#[test]
fn a_restore_that_dies_at_any_step_leaves_the_old_or_the_new_files() {
    let mut seen = 0;
    for start in starts() {
        for loads in [None, Some(true), Some(false)] {
            let steps = restore(start.clone(), loads, Fault::None).steps;
            for at in 1..=steps + 1 {
                for fault in [Fault::Dies(at), Fault::Fails(at)] {
                    let after = restore(start.clone(), loads, fault);
                    assert_eq!(
                        after.dead,
                        matches!(fault, Fault::Dies(_)) && at <= after.steps
                    );
                    check(
                        &start,
                        loads,
                        &after,
                        &format!("{start:?} {loads:?} {fault:?}"),
                    );
                    seen += 1;
                }
            }
        }
    }
    assert!(seen > 100, "only {seen} runs");
}

#[test]
fn a_restore_in_peace_ends_with_one_folder() {
    for start in starts() {
        for (loads, live) in [(None, What::New), (Some(true), What::New)] {
            let after = restore(start.clone(), loads, Fault::None);
            assert_eq!(after.names, names(&[("files", live)]));
        }
        let failed = restore(start.clone(), Some(false), Fault::None);
        let live = earlier(&start)[1].unwrap();
        assert_eq!(failed.names, names(&[("files", live)]));
    }
}

#[test]
fn putting_the_old_files_back_can_be_cut_off_at_any_step_and_done_again() {
    let waiting = names(&[("files", What::New), ("files.replaced", What::Old)]);
    for at in 1..=6 {
        for fault in [Fault::Dies(at), Fault::Fails(at)] {
            let model = Model::new(waiting.clone(), fault);
            let done = Folder::new("t".into(), &model).undo().is_ok();
            let (disk, still, _) = heal(model.names.into_inner().unwrap(), Fault::None);
            let live = disk.get("files").copied();
            if still.expect("recovers") {
                assert!(!done, "{fault:?}");
                assert_eq!(disk.get("files.replaced"), Some(&What::Old), "{fault:?}");
                let again = Model::new(disk, Fault::None);
                Folder::new("t".into(), &again).undo().expect("works now");
                let disk = again.names.into_inner().unwrap();
                assert_eq!(disk, names(&[("files", What::Old)]), "{fault:?}");
            } else {
                assert_eq!(live, Some(What::Old), "{fault:?}: {disk:?}");
            }
        }
    }
}

#[test]
fn a_start_beside_a_running_restore_only_ever_ends_in_the_old_or_the_new_folder() {
    // Another process heals after each step of steps 1 and 2.
    for heal_after in 0..=2 {
        let model = Model::new(
            names(&[("files", What::Old), ("files.restoring", What::New)]),
            Fault::None,
        );
        let folder = Folder::new("t".into(), &model);
        let (live, kept) = (folder.live(), folder.path().join("files.replaced"));
        if heal_after == 0 {
            folder.heal().unwrap();
        }
        model.rename(&live, &kept).unwrap();
        if heal_after == 1 {
            folder.heal().unwrap();
        }
        let second = model.rename(&folder.staged(), &live);
        assert_eq!(second.is_err(), heal_after == 1);
        let there = model.names.lock().unwrap().get("files").copied();
        let expected = if heal_after == 1 {
            What::Old
        } else {
            What::New
        };
        assert_eq!(there, Some(expected));
    }
}
