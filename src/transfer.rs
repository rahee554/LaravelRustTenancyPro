//! Exact values for copying a tenant and converting it between engines (ADR-0012, B3 and B4).
//!
//! No database is opened here. A value read from the source becomes a [`cell::Cell`], then two
//! things: its **canonical** form, which is digested, and the cell that is bound on the target. A
//! value the target cannot hold exactly is a [`ValueProblem`], which never carries the value.
//! Anything B4 does not name is refused.
//!
//! # Numbers
//!
//! | From, to | Value | Result |
//! |---|---|---|
//! | SQLite, SQLite | any integer or `REAL`, whatever the declared type | kept bit for bit |
//! | SQLite, SQLite | `-0.0` | bound as it is, counted as `0.0` |
//! | SQLite, SQLite | infinity | kept |
//! | SQLite, SQLite | `NaN` | SQLite stores it as `NULL`, so it is never read |
//! | any, a double column | finite `REAL` | exact as binary64, no digit limit; `-0.0` becomes `0.0` |
//! | any, a 4-byte float column | a value 4 bytes would change | refused |
//! | any, PostgreSQL float | infinity or `NaN` | kept |
//! | any, MySQL, MariaDB, SQLite (from another engine) float | infinity or `NaN` | refused |
//! | any, an integer or decimal column | an exact integer it can hold | kept, any number of digits |
//! | SQLite `REAL`, `DECIMAL` or `NUMERIC` | shortest decimal form fits precision and scale | that decimal |
//! | SQLite `REAL`, `DECIMAL` or `NUMERIC` | it does not fit, or is not finite | refused |
//! | another engine, SQLite numeric column | a signed 64-bit integer | stored as an integer |
//! | another engine, SQLite numeric column | otherwise, at most 15 significant digits | stored as the `REAL` that reads back as it |
//! | another engine, SQLite numeric column | otherwise | refused: the `REAL` would lose digits |
//!
//! # What the digest proves
//!
//! A table's digest is its row count and the sum modulo 2^256 of the SHA-256 of each row's
//! canonical bytes. The row encoding is length prefixed, so two different rows never have the
//! same bytes.
//!
//! - It does not depend on row order, and a row that appears twice is added twice.
//! - If exactly one row differs, the two sums differ unless that pair of rows is a SHA-256
//!   collision. So one changed cell is always seen.
//! - If several rows differ by accident, the sums match with a probability of about 2^-256, when
//!   SHA-256 behaves as a random function.
//! - It is **not** collision resistant against someone who chooses rows. An additive hash of
//!   multisets can be attacked with the generalized birthday method (Wagner 2002) at far below
//!   the 2^128 work SHA-256 itself would need: roughly 2^32 for a 256-bit sum and enough rows to
//!   choose from. It detects accidents, not an attacker who can write to the target.

#![cfg_attr(
    not(any(feature = "sqlite", feature = "mysql", feature = "postgres")),
    allow(dead_code)
)]

mod canonical;
pub(crate) mod catalog;
mod cell;
mod decimal;
mod digest;
mod encode;
pub(crate) mod error;
mod family;
mod json;
mod keys;
mod next_id;
mod plan;
mod quote;
mod read;
mod row;
pub(crate) mod run;
pub(crate) mod session;
mod time;
pub(crate) mod verify;
mod write;

#[cfg(test)]
mod tests;

pub(crate) use encode::ZeroDates;
pub(crate) use error::TransferError;
pub(crate) use family::Route;
pub use family::ValueProblem;
pub use run::TransferProgress;
