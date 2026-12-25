//! The private MySQL option file that carries the login password to `mysqldump` and `mysql`
//! (security review L1, L2).
//!
//! The password is never put in `MYSQL_PWD`: other local processes can read a child's
//! environment (`/proc/<pid>/environ`, `ps e`), and MySQL deprecates that variable. It is written
//! to a `[client]` option file only the current user can read, and the tool gets
//! `--defaults-file=<file>` as its first argument (MySQL reads that option only in first place).
//! `--defaults-file` and not `--defaults-extra-file`: the tool then reads that one file and no
//! global or user `my.cnf`, which is what `--no-defaults` did before. `--no-defaults` cannot stay,
//! because MySQL then ignores `--defaults-file` and `--defaults-extra-file` as well. As with
//! `--no-defaults`, a client still reads the login path file `.mylogin.cnf`.
//!
//! - The file sits in a new directory under the user's temp directory. The directory gets a unique,
//!   unpredictable name and is created exclusively (`create_dir`), and the file inside it with
//!   `create_new`, so nothing can be planted under either name in advance. A clash fails and is
//!   retried with a fresh name.
//! - Unix: the directory is created with mode 0700 and the file with mode 0600.
//! - Windows: before the file is written, `icacls <dir> /inheritance:r /grant:r *<SID>:(OI)(CI)F`
//!   removes every inherited entry and gives the current user (its SID, read with
//!   `whoami /user`) sole access; the file inherits exactly that. If `whoami` or `icacls` cannot
//!   run or fails, the run fails closed and no password is written. A test reads the file's ACL
//!   back with `icacls` and checks it has one entry.
//! - The value is double-quoted with `\` and `"` escaped, the escapes MySQL's option-file reader
//!   undoes. A password with a line break, NUL or 0x1A cannot be one option value and is refused, as is
//!   one too long for the reader's 4096-byte line buffer.
//! - [`OptionFile`] removes the file and its directory when dropped. The runner holds it until the
//!   child process has exited, on success and on every error path. The console commands trap Ctrl-C
//!   and SIGTERM, so these take that path too.
//! - Limit: a process that ends without running `Drop` (SIGKILL, a power loss, an untrapped signal)
//!   leaves the file behind, readable by the current user only. Remove a leftover
//!   `tenancy-pro-<pid>-*` directory from the temp directory by hand.

use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use crate::secret::Secret;

use super::BackupError;

/// Longest escaped password written: the reader's line buffer is 4096 bytes, `password=""` and the
/// line end need the rest.
const MAX_ESCAPED: usize = 4000;
const FILE_NAME: &str = "client.cnf";
const ATTEMPTS: usize = 8;

/// Refuses a password the option file cannot hold. Called when a command is built, so a bad
/// password fails before any file or process exists. The error never contains the value.
pub(crate) fn check_password(password: &Secret) -> Result<(), BackupError> {
    quoted(password).map(drop)
}

/// The password as an option-file value: `"..."` with `\` and `"` escaped.
fn quoted(password: &Secret) -> Result<String, BackupError> {
    let raw = password.expose();
    // On Windows the tools read the file as text, where 0x1A ends it.
    if raw.contains(['\n', '\r', '\0', '\x1A']) {
        return Err(BackupError::InvalidConnection(
            "password contains a line break, NUL or 0x1A, which an option file cannot hold",
        ));
    }
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for c in raw.chars() {
        if c == '\\' || c == '"' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    if out.len() > MAX_ESCAPED {
        return Err(BackupError::InvalidConnection(
            "password is too long for an option file",
        ));
    }
    Ok(out)
}

/// A private `[client]` option file. Dropping it removes the file and its directory.
#[derive(Debug)]
pub(crate) struct OptionFile {
    dir: PathBuf,
    path: PathBuf,
}

impl OptionFile {
    /// Writes `password` (no password line when it is empty) to a new private file under `base`.
    pub(crate) fn create_in(base: &Path, password: &Secret) -> Result<Self, BackupError> {
        let mut contents = String::from("[client]\n");
        if !password.expose().is_empty() {
            contents.push_str("password=");
            contents.push_str(&quoted(password)?);
            contents.push('\n');
        }
        let dir = private_dir(base)?;
        // From here on the guard removes whatever was created, on every error path.
        let file = Self {
            path: dir.join(FILE_NAME),
            dir,
        };
        restrict(&file.dir)?;
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut handle = options.open(&file.path).map_err(io_error)?;
        handle.write_all(contents.as_bytes()).map_err(io_error)?;
        Ok(file)
    }

    /// The file's path.
    #[cfg(test)]
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// `--defaults-file=<path>`, the tool's first argument.
    pub(crate) fn argument(&self) -> OsString {
        let mut arg = OsString::from("--defaults-file=");
        arg.push(self.path.as_os_str());
        arg
    }
}

impl Drop for OptionFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_dir(&self.dir);
    }
}

pub(crate) fn io_error(e: std::io::Error) -> BackupError {
    BackupError::Io(format!("option file: {}", e.kind()))
}

/// A unique, unpredictable name: SipHash with the process's random keys over a counter, the time
/// and the process id.
fn unique_name() -> String {
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    hasher.write_u128(nanos);
    hasher.write_u32(std::process::id());
    format!(
        "tenancy-pro-{}-{:016x}",
        std::process::id(),
        hasher.finish()
    )
}

/// Creates a new directory under `base` that did not exist before (0700 on Unix).
pub(crate) fn private_dir(base: &Path) -> Result<PathBuf, BackupError> {
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = std::fs::DirBuilder::new();
        builder.mode(0o700);
        builder
    };
    #[cfg(not(unix))]
    let builder = std::fs::DirBuilder::new();
    for _ in 0..ATTEMPTS {
        let dir = base.join(unique_name());
        match builder.create(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(io_error(e)),
        }
    }
    Err(BackupError::Io(
        "option file: no unused directory name".to_owned(),
    ))
}

/// Unix: the modes set at creation already restrict the directory and the file.
#[cfg(unix)]
pub(crate) fn restrict(_dir: &Path) -> Result<(), BackupError> {
    Ok(())
}

/// Windows: only the current user may use the directory and what is created in it.
#[cfg(windows)]
pub(crate) fn restrict(dir: &Path) -> Result<(), BackupError> {
    use std::process::{Command, Stdio};
    let failed = |why: &str| BackupError::Io(format!("option file: {why}"));
    let sid = current_user_sid().ok_or_else(|| failed("could not read the current user's SID"))?;
    let icacls = system_tool("icacls.exe").ok_or_else(|| failed("SystemRoot is not set"))?;
    let status = Command::new(icacls)
        .arg(dir)
        .args(["/inheritance:r", "/grant:r"])
        .arg(format!("*{sid}:(OI)(CI)F"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|_| failed("icacls could not run"))?;
    if status.success() {
        Ok(())
    } else {
        Err(failed("icacls could not restrict the directory"))
    }
}

/// The current user's SID from `whoami /user /fo csv /nh` (`"domain\user","S-1-5-..."`).
#[cfg(windows)]
pub(crate) fn current_user_sid() -> Option<String> {
    use std::process::{Command, Stdio};
    let out = Command::new(system_tool("whoami.exe")?)
        .args(["/user", "/fo", "csv", "/nh"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let sid = text.trim().rsplit(',').next()?.trim().trim_matches('"');
    let valid = sid.starts_with("S-1-") && sid[4..].chars().all(|c| c.is_ascii_digit() || c == '-');
    valid.then(|| sid.to_owned())
}

/// A Windows tool by its full path in `System32`, so no other program of that name is run.
/// `None` without `SystemRoot`: a bare name would be looked up in the working directory too.
#[cfg(windows)]
pub(crate) fn system_tool(name: &str) -> Option<PathBuf> {
    let root = std::env::var_os("SystemRoot").filter(|root| Path::new(root).is_absolute())?;
    Some(Path::new(&root).join("System32").join(name))
}

/// No private file can be made here, so the run fails closed.
#[cfg(not(any(unix, windows)))]
pub(crate) fn restrict(_dir: &Path) -> Result<(), BackupError> {
    Err(BackupError::Io(
        "option file: no private file on this platform".to_owned(),
    ))
}
