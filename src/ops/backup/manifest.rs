//! The manifest beside a SQLite or PostgreSQL backup, or an archive of files: which tenant, engine and database it is of,
//! and the SHA-256 of the file.
//!
//! A MySQL dump names its database and ends with a completion line, so it needs none. The other two
//! formats say neither, so `<backup file>.manifest` does, as `key: value` lines. It is written
//! before the backup file gets its name: a backup without a manifest did not come from here, or
//! lost it on the way, and is refused without `--force`.
//!
//! It guards against a mix-up and against damage, not against an attacker: whoever can write in the
//! backup directory can write a matching pair. Keep the directory private.

use std::io::Read;
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};

use super::BackupError;

const HEADER: &str = "tenancy-pro-backup: 1";
/// Far above any manifest written here (id 64, name 64, digest 64 characters).
const MAX_BYTES: u64 = 4096;

/// What a backup file is of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Manifest {
    pub(crate) tenant: String,
    /// `sqlite`, `postgres`, or `files` for an archive of the tenant's files.
    pub(crate) engine: String,
    pub(crate) database: String,
    /// The PostgreSQL schema that was dumped.
    pub(crate) schema: Option<String>,
    pub(crate) bytes: u64,
    pub(crate) sha256: String,
}

/// `<backup file>.manifest`.
pub(crate) fn manifest_path(backup: &Path) -> PathBuf {
    let mut name = backup.as_os_str().to_owned();
    name.push(".manifest");
    PathBuf::from(name)
}

impl Manifest {
    pub(crate) fn text(&self) -> String {
        let schema = self
            .schema
            .iter()
            .map(|schema| format!("schema: {schema}\n"))
            .collect::<String>();
        format!(
            "{HEADER}\ntenant: {}\nengine: {}\ndatabase: {}\n{schema}bytes: {}\nsha256: {}\n",
            self.tenant, self.engine, self.database, self.bytes, self.sha256
        )
    }

    /// Exactly the lines [`text`](Self::text) writes, in that order; anything else is refused.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let mut lines = text.lines().peekable();
        if lines.next()? != HEADER {
            return None;
        }
        let mut value = |key: &str| {
            let line = lines.next_if(|line| line.starts_with(key))?;
            let value = line.strip_prefix(key)?.strip_prefix(": ")?;
            (!value.is_empty()).then(|| value.to_owned())
        };
        let manifest = Self {
            tenant: value("tenant")?,
            engine: value("engine")?,
            database: value("database")?,
            schema: value("schema"),
            bytes: value("bytes")?.parse().ok()?,
            sha256: value("sha256")?,
        };
        let digest = manifest.sha256.len() == 64
            && manifest
                .sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        (digest && lines.next().is_none()).then_some(manifest)
    }

    /// The manifest of `backup`, or `None` when there is none. One that cannot be read is an error:
    /// `--force` may stand in for a missing manifest, never for a wrong one.
    pub(crate) fn read(backup: &Path) -> Result<Option<Self>, BackupError> {
        let path = manifest_path(backup);
        let metadata = match std::fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            other => other.map_err(io_error)?,
        };
        let unreadable = BackupError::DamagedBackup("its manifest is not one of this package");
        if !metadata.is_file() || metadata.len() > MAX_BYTES {
            return Err(unreadable);
        }
        let mut text = String::new();
        std::fs::File::open(&path)
            .map_err(io_error)?
            .take(MAX_BYTES)
            .read_to_string(&mut text)
            .map_err(io_error)?;
        Self::parse(&text).map(Some).ok_or(unreadable)
    }
}

fn io_error(e: std::io::Error) -> BackupError {
    BackupError::Io(format!("manifest: {}", e.kind()))
}

/// Reads `from` to its end, handing every block to `each`, and returns the length and the SHA-256.
pub(crate) fn digest(
    from: &mut impl Read,
    mut each: impl FnMut(&[u8]) -> Result<(), BackupError>,
) -> Result<(u64, String), BackupError> {
    let mut hash = Sha256::new();
    let mut bytes = 0u64;
    let mut block = vec![0u8; 256 * 1024];
    loop {
        let n = match from.read(&mut block) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(BackupError::Io(e.kind().to_string())),
        };
        hash.update(&block[..n]);
        each(&block[..n])?;
        bytes += n as u64;
    }
    let hex = hash
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    Ok((bytes, hex))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(schema: Option<&str>) -> Manifest {
        let (bytes, sha256) = digest(&mut &b"abc"[..], |_| Ok(())).unwrap();
        Manifest {
            tenant: "acme".into(),
            engine: "sqlite".into(),
            database: "tenant_acme".into(),
            schema: schema.map(str::to_owned),
            bytes,
            sha256,
        }
    }

    #[test]
    fn the_digest_is_sha256() {
        let m = manifest(None);
        assert_eq!(m.bytes, 3);
        assert_eq!(
            m.sha256,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn a_manifest_reads_back_as_written_and_nothing_else_is_accepted() {
        for m in [manifest(None), manifest(Some("public"))] {
            assert_eq!(Manifest::parse(&m.text()), Some(m.clone()));
            let text = m.text();
            for broken in [
                String::new(),
                text.replace("tenancy-pro-backup: 1", "tenancy-pro-backup: 2"),
                text.replace("tenant: acme\n", ""),
                text.replace("tenant: acme", "tenant: "),
                text.replace("bytes: 3", "bytes: -3"),
                text.replace("sha256: b", "sha256: B"),
                format!("{text}tenant: other\n"),
            ] {
                assert_eq!(Manifest::parse(&broken), None, "{broken}");
            }
        }
    }
}
