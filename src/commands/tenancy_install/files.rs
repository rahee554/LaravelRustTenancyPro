//! The files `tenancy:install` creates. An existing file is never opened for writing.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write as _};
use std::path::Path;

use super::Engine;

pub(super) const WIRING: &str = "src/tenancy.rs";
pub(super) const SESSIONS: &str =
    "src/tenant_migrations/core/2026_01_01_000001_create_sessions_table.rs";
pub(super) const ITEMS: &str =
    "src/tenant_migrations/inventory/2026_02_02_000001_create_items_table.rs";

/// `src/tenancy.rs` for one engine.
pub(super) const fn wiring(engine: Engine) -> &'static str {
    match engine {
        Engine::MySql | Engine::MariaDb => include_str!("stubs/tenancy.stub"),
        Engine::Sqlite => include_str!("stubs/tenancy_sqlite.stub"),
        Engine::Postgres => include_str!("stubs/tenancy_postgres.stub"),
    }
}

const SESSIONS_STUB: &str = include_str!("stubs/sessions.stub");
const ITEMS_STUB: &str = include_str!("stubs/items.stub");

/// What is at a file's place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum State {
    /// Nothing: it is created.
    Missing,
    /// The file, with the same text.
    Same,
    /// The file, with other text. It is kept.
    Differs,
    /// Not needed: the application already has its own.
    Covered(&'static str),
    /// Creating it would break the build.
    Blocked(&'static str),
}

/// One file of the setup and what is there now.
#[derive(Debug)]
pub(super) struct SetupFile {
    pub(super) path: &'static str,
    pub(super) body: &'static str,
    pub(super) state: State,
}

/// Whether `dir` has a `.rs` file whose name contains `part`.
fn has_migration(dir: &Path, part: &str) -> bool {
    fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.ends_with(".rs") && name.contains(part)
        })
    })
}

fn state_of(base: &Path, path: &str, body: &str) -> State {
    let file = base.join(path);
    if file.symlink_metadata().is_ok() {
        return match fs::read_to_string(&file) {
            Ok(text) if text.replace("\r\n", "\n") == body.replace("\r\n", "\n") => State::Same,
            _ => State::Differs,
        };
    }
    match path {
        WIRING if base.join("src/tenancy").exists() => {
            State::Blocked("src/tenancy/ already is the module `tenancy`")
        }
        SESSIONS
            if has_migration(
                &base.join("src/tenant_migrations/core"),
                "create_sessions_table",
            ) =>
        {
            State::Covered("the core folder already has a sessions migration")
        }
        ITEMS if has_migration(&base.join("src/tenant_migrations/inventory"), "") => {
            State::Covered("the inventory folder already has migrations")
        }
        _ => State::Missing,
    }
}

/// Every setup file and its state. Reads only the three paths and their folders.
pub(super) fn plan(base: &Path, engine: Engine) -> Vec<SetupFile> {
    [
        (WIRING, wiring(engine)),
        (SESSIONS, SESSIONS_STUB),
        (ITEMS, ITEMS_STUB),
    ]
    .into_iter()
    .map(|(path, body)| SetupFile {
        path,
        body,
        state: state_of(base, path, body),
    })
    .collect()
}

/// Creates `file` when it is missing and returns what happened. `create_new` makes this safe
/// against a file that appeared since [`plan`].
pub(super) fn write(base: &Path, file: &SetupFile) -> Result<State, ErrorKind> {
    if file.state != State::Missing {
        return Ok(file.state);
    }
    let target = base.join(file.path);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| e.kind())?;
    }
    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&target)
    {
        Ok(mut out) => {
            out.write_all(file.body.as_bytes()).map_err(|e| e.kind())?;
            Ok(State::Missing)
        }
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(State::Differs),
        Err(e) => Err(e.kind()),
    }
}

/// The console line of one file.
pub(super) fn line(path: &str, state: State, dry_run: bool) -> String {
    match state {
        State::Missing if dry_run => format!("would create  {path}"),
        State::Missing => format!("created       {path}"),
        State::Same => format!("unchanged     {path}"),
        State::Differs => format!("kept          {path} (it differs; not changed)"),
        State::Covered(why) => format!("skipped       {path} ({why})"),
        State::Blocked(why) => format!("NOT created   {path} ({why})"),
    }
}
