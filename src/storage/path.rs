//! Tenant storage path validation (ISO-STORAGE-001).
//!
//! Tenant code passes a path relative to its own disk root. [`validate_relative_path`] refuses
//! anything that could name a place outside that root, before any I/O happens. It is a strict
//! allow list of shapes, and it is stricter than the framework's own check on purpose: the
//! framework's local disk also confines paths (`laravel-rust-http-0.5.0/src/storage/local.rs`,
//! built on `cap_std`), and this check is a second, independent layer that also covers S3 keys.

use std::fmt;

/// Longest path, in bytes, a tenant may pass.
pub const MAX_PATH_LEN: usize = 1024;

/// Why a storage path was refused. The message never repeats the path, so a hostile value cannot
/// inject log lines or terminal escapes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum StoragePathError {
    /// The path is empty.
    Empty,
    /// The path is longer than [`MAX_PATH_LEN`] bytes.
    TooLong,
    /// The path contains NUL or another control character.
    ControlCharacter,
    /// The path starts with `/` or `\`, or contains `\`, or contains `:` (a drive prefix such as
    /// `C:` or an alternate data stream).
    Absolute,
    /// A segment is `.`, `..`, empty, or ends in a dot or space (Windows ignores those).
    Traversal,
    /// A segment is a Windows device name (`CON`, `NUL`, `COM1`, ... with or without an extension)
    /// or contains a character Windows refuses in names (`<` `>` `"` `|` `?` `*`).
    Reserved,
}

impl fmt::Display for StoragePathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Empty => "storage path is empty",
            Self::TooLong => "storage path is too long",
            Self::ControlCharacter => "storage path contains a control character",
            Self::Absolute => "storage path is absolute or names a drive",
            Self::Traversal => "storage path contains a traversal or empty segment",
            Self::Reserved => "storage path contains a reserved or unsafe name",
        })
    }
}

impl std::error::Error for StoragePathError {}

/// Checks that `path` is a plain relative path with `/` separators and returns it unchanged.
///
/// Refused: empty, over [`MAX_PATH_LEN`], control characters (including NUL), a leading `/`,
/// any `\` or `:`, and any segment that is empty, `.`, `..`, or ends in `.` or a space.
pub fn validate_relative_path(path: &str) -> Result<&str, StoragePathError> {
    if path.is_empty() {
        return Err(StoragePathError::Empty);
    }
    if path.len() > MAX_PATH_LEN {
        return Err(StoragePathError::TooLong);
    }
    if path.chars().any(char::is_control) {
        return Err(StoragePathError::ControlCharacter);
    }
    if path.starts_with('/') || path.contains(['\\', ':']) {
        return Err(StoragePathError::Absolute);
    }
    for segment in path.split('/') {
        if segment.is_empty() || segment.ends_with(['.', ' ']) {
            return Err(StoragePathError::Traversal);
        }
        if segment.contains(['<', '>', '"', '|', '?', '*']) || is_reserved_name(segment) {
            return Err(StoragePathError::Reserved);
        }
    }
    Ok(path)
}

/// Windows device names (`CON`, `NUL`, `COM1`, `COM¹`, ...) with or without an extension. On a
/// Windows host opening one reaches a device, not a file, so they are refused on every platform.
pub(crate) fn is_reserved_name(segment: &str) -> bool {
    let stem = segment
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    ["COM", "LPT"].iter().any(|prefix| {
        let mut rest = stem.strip_prefix(prefix).into_iter().flat_map(str::chars);
        matches!(
            (rest.next(), rest.next()),
            (Some('0'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}'), None)
        )
    })
}
