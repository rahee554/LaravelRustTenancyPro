//! The archive of a tenant's files: a plain POSIX tar file, so `tar xf` opens it, written and read
//! here without another crate.
//!
//! Only what this module writes is read back. Every header is decoded and written again from what was
//! understood, and the two must be the same bytes. So there is no second way to read an archive: no
//! link, no device, no sparse file, no global header, no size that two readers understand
//! differently. A long or non-ASCII name, and a size of 8 GiB or more, go into a `pax` record.

use std::io::Read;

use sha2::{Digest as _, Sha256};

use crate::ops::backup::BackupError;
use crate::ops::backup::offload::Cancel;

const BLOCK: usize = 512;
/// The largest number eleven octal digits hold.
const OCTAL_MAX: u64 = 0o77_777_777_777;
/// Far above a `pax` record of the longest name accepted.
const PAX_MAX: u64 = 8 * 1024;
/// Stands in the header of an entry whose name is in the `pax` record.
const LONG: &str = "files/@long";
/// Bytes read or written at once.
pub(super) const CHUNK: usize = 256 * 1024;
/// The end of an archive.
pub(super) const END: [u8; 2 * BLOCK] = [0; 2 * BLOCK];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Folder,
    File,
}

/// One entry. `path` starts with `files`, has `/` between its parts and none at its end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    pub(super) path: String,
    pub(super) kind: Kind,
    pub(super) size: u64,
    /// The permission bits, at most `0o777`.
    pub(super) mode: u32,
    /// Unix seconds.
    pub(super) mtime: u64,
}

/// Zeros that fill the last block of `size` bytes.
pub(super) fn padding(size: u64) -> &'static [u8] {
    let over = (size % BLOCK as u64) as usize;
    &END[..(BLOCK - over) % BLOCK]
}

fn put(block: &mut [u8; BLOCK], at: usize, text: &str) {
    block[at..at + text.len()].copy_from_slice(text.as_bytes());
}

fn header(name: &str, size: u64, mode: u32, mtime: u64, flag: u8) -> [u8; BLOCK] {
    let mut block = [0u8; BLOCK];
    put(&mut block, 0, name);
    put(&mut block, 100, &format!("{mode:07o}"));
    put(&mut block, 108, "0000000");
    put(&mut block, 116, "0000000");
    put(&mut block, 124, &format!("{size:011o}"));
    put(&mut block, 136, &format!("{mtime:011o}"));
    put(&mut block, 148, "        ");
    block[156] = flag;
    put(&mut block, 257, "ustar\u{0}00");
    put(&mut block, 329, "0000000");
    put(&mut block, 337, "0000000");
    let sum: u32 = block.iter().map(|b| u32::from(*b)).sum();
    put(&mut block, 148, &format!("{sum:06o}\u{0} "));
    block
}

/// `<length> <key>=<value>\n`, where the length counts itself.
fn record(key: &str, value: &str) -> String {
    let rest = key.len() + value.len() + 3;
    let mut length = rest + 1;
    while length != rest + length.to_string().len() {
        length = rest + length.to_string().len();
    }
    format!("{length} {key}={value}\n")
}

impl Entry {
    /// Everything that stands before the contents.
    pub(super) fn blocks(&self) -> Vec<u8> {
        let (name, flag) = match self.kind {
            Kind::Folder => (format!("{}/", self.path), b'5'),
            Kind::File => (self.path.clone(), b'0'),
        };
        let short = name.len() <= 100 && name.is_ascii();
        let small = self.size <= OCTAL_MAX;
        let mut out = Vec::with_capacity(BLOCK);
        if !short || !small {
            let mut records = String::new();
            if !short {
                records.push_str(&record("path", &name));
            }
            if !small {
                records.push_str(&record("size", &self.size.to_string()));
            }
            let length = records.len() as u64;
            out.extend(header("files/@pax", length, 0o600, 0, b'x'));
            out.extend(records.as_bytes());
            out.extend(padding(length));
        }
        let shown = if short { name.as_str() } else { LONG };
        let size = if small { self.size } else { 0 };
        let mtime = self.mtime.min(OCTAL_MAX);
        out.extend(header(shown, size, self.mode & 0o777, mtime, flag));
        out
    }
}

/// What happens with the parts of an archive while it is read.
pub(super) trait Visit {
    /// The next entry. Called before anything of its contents is read.
    fn entry(&mut self, entry: &Entry) -> Result<(), BackupError>;
    /// A piece of the current file.
    fn data(&mut self, bytes: &[u8]) -> Result<(), BackupError>;
    /// The current file is complete.
    fn file_done(&mut self) -> Result<(), BackupError>;
}

const FOREIGN: BackupError =
    BackupError::DamagedBackup("it is not an archive as this package writes it");
const CUT: BackupError = BackupError::DamagedBackup("the archive is cut short");

struct Source<'r, R> {
    from: &'r mut R,
    hash: Sha256,
    bytes: u64,
}

impl<R: Read> Source<'_, R> {
    fn fill(&mut self, into: &mut [u8]) -> Result<(), BackupError> {
        self.from.read_exact(into).map_err(|e| match e.kind() {
            std::io::ErrorKind::UnexpectedEof => CUT,
            kind => BackupError::Io(kind.to_string()),
        })?;
        self.hash.update(&*into);
        self.bytes += into.len() as u64;
        Ok(())
    }

    fn block(&mut self) -> Result<[u8; BLOCK], BackupError> {
        let mut block = [0u8; BLOCK];
        self.fill(&mut block).map(|()| block)
    }

    fn zeros(&mut self, size: u64) -> Result<(), BackupError> {
        let mut rest = [0u8; BLOCK];
        let rest = &mut rest[..padding(size).len()];
        self.fill(rest)?;
        rest.iter().all(|b| *b == 0).then_some(()).ok_or(FOREIGN)
    }
}

fn octal(field: &[u8]) -> Option<u64> {
    let digits = field.strip_suffix(&[0])?;
    let text = std::str::from_utf8(digits).ok()?;
    u64::from_str_radix(text, 8).ok()
}

/// The records of a `pax` header: the path and the size, when they are in it.
fn records(data: &[u8]) -> Option<(Option<String>, Option<u64>)> {
    let (mut path, mut size) = (None, None);
    let mut rest = std::str::from_utf8(data).ok()?;
    while !rest.is_empty() {
        let (length, _) = rest.split_once(' ')?;
        let one = rest.get(..length.parse().ok()?)?;
        rest = rest.get(one.len()..)?;
        // An empty record would never end.
        let (key, value) = one.get(length.len() + 1..)?.split_once('=')?;
        let value = value.strip_suffix('\n')?;
        match key {
            "path" => path = Some(value.to_owned()),
            "size" => size = Some(value.parse().ok()?),
            _ => return None,
        }
    }
    Some((path, size))
}

fn entry(from: &mut Source<'_, impl Read>, first: [u8; BLOCK]) -> Result<Entry, BackupError> {
    let mut seen = first.to_vec();
    let mut block = first;
    let (mut path, mut size) = (None, None);
    if block[156] == b'x' {
        let length = octal(&block[124..136]).ok_or(FOREIGN)?;
        if length == 0 || length > PAX_MAX {
            return Err(FOREIGN);
        }
        let mut data = vec![0u8; length as usize];
        from.fill(&mut data)?;
        from.zeros(length)?;
        (path, size) = records(&data).ok_or(FOREIGN)?;
        seen.extend(data);
        seen.extend(padding(length));
        block = from.block()?;
        seen.extend(block);
    }
    let read = || {
        let end = block[..100].iter().position(|b| *b == 0).unwrap_or(100);
        let name = match path {
            Some(path) => path,
            None => std::str::from_utf8(&block[..end]).ok()?.to_owned(),
        };
        let (kind, path) = match block[156] {
            b'0' => (Kind::File, name),
            b'5' => (Kind::Folder, name.strip_suffix('/')?.to_owned()),
            _ => return None,
        };
        Some(Entry {
            path,
            kind,
            size: match size {
                Some(size) => size,
                None => octal(&block[124..136])?,
            },
            mode: u32::try_from(octal(&block[100..108])?).ok()?,
            mtime: octal(&block[136..148])?,
        })
    };
    let entry = read().ok_or(FOREIGN)?;
    if entry.blocks() != seen || (entry.kind == Kind::Folder && entry.size != 0) {
        return Err(FOREIGN);
    }
    Ok(entry)
}

/// Reads a whole archive, to the end of the file, and returns its length and its SHA-256.
pub(super) fn read(
    from: &mut impl Read,
    cancel: &Cancel,
    visit: &mut impl Visit,
) -> Result<(u64, String), BackupError> {
    let mut from = Source {
        from,
        hash: Sha256::new(),
        bytes: 0,
    };
    let mut chunk = vec![0u8; CHUNK];
    let mut empty = true;
    loop {
        cancel.check()?;
        let block = from.block()?;
        if block == [0; BLOCK] {
            break;
        }
        empty = false;
        let entry = entry(&mut from, block)?;
        visit.entry(&entry)?;
        if entry.kind == Kind::Folder {
            continue;
        }
        let mut left = entry.size;
        while left > 0 {
            cancel.check()?;
            let part = &mut chunk[..usize::try_from(left).unwrap_or(CHUNK).min(CHUNK)];
            from.fill(part)?;
            visit.data(part)?;
            left -= part.len() as u64;
        }
        from.zeros(entry.size)?;
        visit.file_done()?;
    }
    // Every archive has the entry of the folder itself.
    if empty || from.block()? != [0; BLOCK] {
        return Err(FOREIGN);
    }
    // Nothing may follow the end.
    match from.from.read(&mut [0u8; 1]) {
        Ok(0) => {}
        Ok(_) => return Err(FOREIGN),
        Err(e) => return Err(BackupError::Io(e.kind().to_string())),
    }
    let hex = from.hash.finalize();
    let hex = hex.iter().map(|b| format!("{b:02x}")).collect::<String>();
    Ok((from.bytes, hex))
}
