//! Whether a file is an archive `pg_dump` wrote, and whether it holds the tenant's tables.

use std::fs::File;
use std::io::{Read as _, Seek as _};
use std::path::PathBuf;

use super::super::TenantBackups;
use super::io_error;
use crate::ops::backup::files::{Draft, Opened};
use crate::ops::backup::offload::Cancel;
use crate::ops::backup::partial::Partial;
use crate::ops::backup::process::claim_file;
use crate::ops::backup::{BackupError, ProcessRunner as _, ToolIo};
use crate::postgres::PgBackup;

/// The first bytes of every archive `pg_dump --format=custom` writes.
const MAGIC: &[u8; 5] = b"PGDMP";
const NOT_AN_ARCHIVE: BackupError =
    BackupError::DamagedBackup("it is not a pg_dump archive in the custom format");

/// Reads the whole archive once and compares it with its manifest.
pub(super) fn check_opened(opened: &mut Opened, cancel: &Cancel) -> Result<(), BackupError> {
    let mut start = Vec::with_capacity(MAGIC.len());
    opened.check_contents(|block| {
        cancel.check()?;
        let missing = MAGIC.len() - start.len();
        start.extend_from_slice(&block[..block.len().min(missing)]);
        Ok(())
    })?;
    if start == MAGIC {
        Ok(())
    } else {
        Err(NOT_AN_ARCHIVE)
    }
}

/// `pg_dump` reported success; the file must be an archive all the same.
fn check_start(file: &mut File) -> Result<(), BackupError> {
    let mut start = [0u8; MAGIC.len()];
    file.rewind().map_err(io_error)?;
    match file.read_exact(&mut start) {
        Ok(()) if &start == MAGIC => Ok(()),
        Err(e) if e.kind() != std::io::ErrorKind::UnexpectedEof => Err(io_error(e)),
        _ => Err(NOT_AN_ARCHIVE),
    }
}

/// Whether the list `pg_restore --list` prints names a table, view or sequence. A line is
/// `<number>; <oid> <oid> <kind> <schema> <name> <owner>`; one that starts with `;` is a comment.
fn lists_relations(list: &str) -> bool {
    list.lines()
        .filter(|line| !line.starts_with(';'))
        .filter_map(|line| line.split_once("; "))
        .filter_map(|(_, entry)| entry.splitn(3, ' ').nth(2))
        .any(|entry| {
            [
                "TABLE ",
                "VIEW ",
                "MATERIALIZED VIEW ",
                "FOREIGN TABLE ",
                "SEQUENCE ",
            ]
            .iter()
            .any(|kind| entry.starts_with(kind))
        })
}

impl TenantBackups<'_> {
    /// Lets `pg_restore` read the new archive, which must hold tables when the tenant has some
    /// (`relations`).
    pub(super) async fn check_archive_written(
        &self,
        pg: &PgBackup,
        draft: &mut Draft,
        relations: i64,
    ) -> Result<(), BackupError> {
        check_start(draft.file())?;
        let mut name = draft.path().as_os_str().to_owned();
        name.push(".list");
        let path = PathBuf::from(name);
        let claimed = claim_file(&path)?;
        let _guard = Partial::new(path);
        let mut list = claimed; // declared after the guard, so it is closed before it is removed
        draft.file().rewind().map_err(io_error)?;
        let io = ToolIo {
            stdin: Some(draft.file().try_clone().map_err(io_error)?),
            stdout: Some(list.try_clone().map_err(io_error)?),
        };
        let command = pg.list_command(self.settings);
        let out = self.stoppable().run(&command, io).await?;
        if !out.success {
            return Err(BackupError::ToolFailed {
                program: command.program,
                status: out.status,
                stderr: out.stderr,
            });
        }
        let mut bytes = Vec::new();
        list.rewind().map_err(io_error)?;
        list.read_to_end(&mut bytes).map_err(io_error)?;
        if relations > 0 && !lists_relations(&String::from_utf8_lossy(&bytes)) {
            return Err(BackupError::DamagedBackup(
                "pg_dump wrote an archive without any table, but the tenant has tables",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_entry_that_makes_a_relation_counts() {
        let head = ";\n; Archive created at 2026-12-25\n;     dbname: TABLE x\n;\n";
        assert!(!lists_relations(head));
        for entry in [
            "5; 2615 2200 SCHEMA - public owner",
            "221; 1255 16477 FUNCTION public TABLE() owner",
            "3; 3079 16385 EXTENSION - citext ",
        ] {
            assert!(!lists_relations(&format!("{head}{entry}\n")), "{entry}");
        }
        for entry in [
            "215; 1259 16386 TABLE public notes owner",
            "216; 1259 16390 MATERIALIZED VIEW public v owner",
            "214; 1259 16385 SEQUENCE public notes_id_seq owner",
        ] {
            assert!(lists_relations(&format!("{head}{entry}\r\n")), "{entry}");
        }
    }
}
