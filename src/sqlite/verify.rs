//! Checks that an open SQLite connection is attached to the tenant file it was meant for.
//!
//! Adapted from laravel-rust-tenancy (MIT), references/laravel-rust-tenancy/src/database/sqlite.rs

use std::path::Path;

/// The statement that reports the file behind `main`. An in-memory database reports an empty
/// string, which never matches a tenant file.
pub const MAIN_FILE_SQL: &str = "SELECT file FROM pragma_database_list WHERE name = 'main'";

/// Whether `reported` (the `file` column of [`MAIN_FILE_SQL`]) is exactly `expected`, the canonical
/// path of the tenant file. Exact text comparison: no normalisation can make a different file match.
pub fn main_file_matches(reported: &str, expected: &Path) -> bool {
    !reported.is_empty() && expected.to_str() == Some(reported)
}
