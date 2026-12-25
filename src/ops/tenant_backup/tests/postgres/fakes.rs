//! A PostgreSQL server that follows the steps, and tools that write what they are told.

use std::collections::BTreeSet;
use std::io::{Read as _, Write as _};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::*;
use crate::backend::BoxFuture;
use crate::ops::backup::{ToolCommand, ToolIo, ToolOutput};
use crate::postgres::backup::{PgHolder, PgLock, PgServer, PgTarget};

/// The lock of a run, as the server and the tools see it.
#[derive(Default)]
pub(super) struct Lock {
    held: AtomicBool,
    lost: AtomicBool,
    /// Who took it, and that it was given back.
    log: Mutex<Vec<String>>,
}

impl Lock {
    pub(super) fn log(&self) -> Vec<String> {
        std::mem::take(&mut *self.log.lock().unwrap())
    }
    fn note(&self, what: String) {
        self.log.lock().unwrap().push(what);
    }
}

fn holder() -> PgHolder {
    PgHolder {
        pid: 71,
        started: 5,
        transaction: "3/9".to_owned(),
    }
}

struct Held(Arc<Lock>);

impl PgLock for Held {
    fn holder(&self) -> PgHolder {
        holder()
    }
    fn held(&mut self) -> BoxFuture<'_, Result<(), BackupError>> {
        let lost = self.0.lost.load(Ordering::Relaxed);
        Box::pin(async move {
            if lost {
                return Err(BackupError::LockLost);
            }
            Ok(())
        })
    }
    fn release(self: Box<Self>) -> BoxFuture<'static, ()> {
        self.0.held.store(false, Ordering::Relaxed);
        self.0.note("released".to_owned());
        Box::pin(async {})
    }
}

/// Whose rows are where, by the names of `proofs/models/restore_fixed.py`: `D` the tenant's first
/// data, `N` and `W` what it wrote later, `R` out of the archive.
#[derive(Default)]
pub(super) struct Rows {
    pub(super) here: BTreeSet<&'static str>,
    pub(super) aside: BTreeSet<&'static str>,
    pub(super) dumped: BTreeSet<&'static str>,
}

/// Follows the steps. `holds` is the tenant's schema, `aside` the kept one while
/// `holds.interrupted`.
#[derive(Default)]
pub(super) struct Server {
    pub(super) tenant: PgLogin,
    pub(super) owner: PgLogin,
    pub(super) holds: Mutex<PgState>,
    pub(super) aside: Mutex<PgState>,
    /// What the archive brings.
    pub(super) loads: PgState,
    /// A step whose statements hold this text fails.
    pub(super) fails: Option<&'static str>,
    /// Another run moves the data aside just before this one tries to.
    pub(super) overtaken: bool,
    /// Another run has the lock.
    pub(super) busy: bool,
    pub(super) lock: Arc<Lock>,
    pub(super) ran: Mutex<Vec<String>>,
    pub(super) rows: Mutex<Rows>,
    /// The lock is lost, and the tenant writes `W`, at this moment of the run; the first is 1.
    pub(super) loses_at: usize,
    pub(super) moments: AtomicUsize,
    /// The lock is lost when this step is done.
    pub(super) loses_after: Option<&'static str>,
}

/// The mark of a run other than the one under test.
pub(super) const OTHER_RUN: &str = "tenancy-pro-other";

impl Server {
    fn moment(&self) {
        if self.moments.fetch_add(1, Ordering::Relaxed) + 1 == self.loses_at {
            self.lock.lost.store(true, Ordering::Relaxed);
            self.rows.lock().unwrap().here.insert("W");
            let mut holds = self.holds.lock().unwrap();
            (holds.relations, holds.objects) = (holds.relations + 1, holds.objects + 1);
        }
    }

    pub(super) fn lost_its_lock(&self) -> bool {
        self.lock.lost.load(Ordering::Relaxed)
    }

    /// Applies one step, or says why it fails and changes nothing.
    fn apply(&self, step: &str, all: &str) -> Result<(), BackupError> {
        let failed = |why: &str| Err(BackupError::Refused(why.to_owned()));
        let (mut holds, mut aside) = (self.holds.lock().unwrap(), self.aside.lock().unwrap());
        if step == "begin" && self.overtaken {
            *aside = std::mem::take(&mut *holds);
            (holds.interrupted, holds.mark) = (true, OTHER_RUN.to_owned());
        }
        if self.fails.is_some_and(|text| all.contains(text)) {
            return failed("the statement failed");
        }
        let ours = holds.interrupted && all.contains(&format!("'{}'", holds.mark));
        if all.contains("belongs to another run") && !ours {
            return failed("the schema with the earlier data belongs to another run");
        }
        let mut rows = self.rows.lock().unwrap();
        match step {
            "begin" if holds.interrupted => return failed("the schema exists"),
            "put back" if holds.objects > 0 => return failed("the schema is not empty"),
            "begin" => {
                rows.aside = std::mem::take(&mut rows.here);
                let mark = all.split_once(" IS '").unwrap().1;
                let mark = mark.split_once('\'').unwrap().0.to_owned();
                *aside = std::mem::replace(
                    &mut *holds,
                    PgState {
                        interrupted: true,
                        mark,
                        ..self.loads.clone()
                    },
                );
            }
            "undo" | "put back" | "replace" => {
                *holds = std::mem::take(&mut *aside);
                rows.here = std::mem::take(&mut rows.aside);
            }
            "finish" => {
                rows.aside.clear();
                (holds.interrupted, holds.mark) = (false, String::new());
            }
            _ => {}
        }
        Ok(())
    }
}

fn step(all: &str) -> &'static str {
    let ours = all.contains("belongs to another run");
    if all.contains("DROP SCHEMA \"tenancy_pro_before_restore\" CASCADE") {
        "finish"
    } else if all.contains("pg_terminate_backend") {
        if all.contains("LIKE 'tenancy-pro-%'") {
            "end all sessions"
        } else {
            "end sessions"
        }
    } else if all.contains("CREATE SCHEMA") {
        "begin"
    } else if all.contains("is not empty") {
        "put back"
    } else {
        assert!(all.contains("DROP %s"), "{all}");
        if ours { "undo" } else { "replace" }
    }
}

impl PgServer for Server {
    fn login<'a>(
        &'a self,
        at: &'a PgTarget,
        _: &'a str,
    ) -> BoxFuture<'a, Result<PgLogin, BackupError>> {
        let mut login = if at.db.username == "owner" {
            self.owner.clone()
        } else {
            self.tenant.clone()
        };
        login.database = at.db.name.as_str().to_owned();
        Box::pin(async move { Ok(login) })
    }
    fn state<'a>(
        &'a self,
        _: &'a PgTarget,
        _: &'a str,
    ) -> BoxFuture<'a, Result<PgState, BackupError>> {
        self.moment();
        let state = self.holds.lock().unwrap().clone();
        self.moment();
        Box::pin(async move { Ok(state) })
    }
    fn lock<'a>(
        &'a self,
        at: &'a PgTarget,
    ) -> BoxFuture<'a, Result<Option<Box<dyn PgLock>>, BackupError>> {
        let taken = !self.busy && !self.lock.held.swap(true, Ordering::Relaxed);
        if taken {
            self.lock.lost.store(false, Ordering::Relaxed);
            self.lock.note(format!("taken as {}", at.db.username));
        }
        let lock = taken.then(|| Box::new(Held(self.lock.clone())) as Box<dyn PgLock>);
        Box::pin(async move { Ok(lock) })
    }
    fn run<'a>(
        &'a self,
        at: &'a PgTarget,
        by_holder: Option<&'a PgHolder>,
        statements: Vec<String>,
    ) -> BoxFuture<'a, Result<(), BackupError>> {
        assert!(self.lock.held.load(Ordering::Relaxed), "only with the lock");
        let all = statements.join("; ");
        let step = step(&all);
        let by = &at.db.username;
        self.ran.lock().unwrap().push(format!("{step} as {by}"));
        self.moment();
        let result = match by_holder {
            // What the real one asks in the transaction of the step.
            Some(it) => {
                assert_eq!(*it, holder(), "the lock of this run");
                if self.lost_its_lock() {
                    Err(BackupError::LockLost)
                } else {
                    self.apply(step, &all)
                }
            }
            None => {
                assert_eq!(step, "end sessions", "the only step without the lock");
                self.apply(step, &all)
            }
        };
        if self.loses_after == Some(step) {
            lose_the_lock(self);
        }
        Box::pin(async move { result })
    }
}

/// Something that happens on the server, such as [`lose_the_lock`].
type ServerAction = fn(&Server);

/// `pg_dump` writes `archive` and `pg_restore --list` prints `list`; `pg_restore` reads its input.
/// All succeed, but the one named `fails`.
pub(super) struct Tools {
    pub(super) archive: &'static [u8],
    pub(super) list: &'static str,
    pub(super) fails: Option<&'static str>,
    /// Done by the server when the tool of this name has run.
    pub(super) then: Option<(&'static str, ServerAction)>,
    pub(super) server: Arc<Server>,
    pub(super) ran: Mutex<Vec<String>>,
}

/// For [`Tools::then`].
pub(super) fn lose_the_lock(server: &Server) {
    server.lock.lost.store(true, Ordering::Relaxed);
}

impl ProcessRunner for Tools {
    fn run<'a>(
        &'a self,
        command: &'a ToolCommand,
        io: ToolIo,
    ) -> BoxFuture<'a, Result<ToolOutput, BackupError>> {
        let locked = self.server.lock.held.load(Ordering::Relaxed);
        assert!(locked, "the tools run only with the lock");
        let lists = command.args == ["--list"];
        let name = match command.program.as_str() {
            "pg_restore" if lists => "pg_restore --list",
            "pg_restore" => "pg_restore",
            _ => "pg_dump",
        };
        self.ran.lock().unwrap().push(name.to_owned());
        self.server.moment();
        let success = self.fails != Some(name);
        match name {
            "pg_dump" => {
                let mut rows = self.server.rows.lock().unwrap();
                rows.dumped = rows.here.clone();
            }
            "pg_restore" if success => {
                self.server.rows.lock().unwrap().here.insert("R");
            }
            _ => {}
        }
        if let Some(mut out) = io.stdout {
            let text = if lists {
                self.list.as_bytes()
            } else {
                self.archive
            };
            out.write_all(text).unwrap();
        }
        if let Some(mut input) = io.stdin {
            let mut read = vec![];
            input.read_to_end(&mut read).unwrap();
            assert_eq!(read, self.archive);
        }
        if let Some((after, then)) = self.then
            && after == name
        {
            then(&self.server);
        }
        self.server.moment();
        Box::pin(async move {
            Ok(ToolOutput {
                success,
                status: "exit code: 1".to_owned(),
                stderr: "bad tenant-pw here".to_owned(),
            })
        })
    }
}
