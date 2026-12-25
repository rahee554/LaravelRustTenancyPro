//! A table's digest: its row count and the sum modulo 2^256 of each row's SHA-256. What it does
//! and does not detect is written in the [module documentation](super).

use std::fmt;

use sha2::{Digest as _, Sha256};

use super::canonical::write_bytes;
use super::cell::Cell;
use super::family::Canon;

/// One value of a row: the column's name, its canonical family and its canonical value.
pub(crate) type Field<'a> = (&'a str, Canon, &'a Cell);

/// The rows of one table, in any order.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct TableDigest {
    pub(crate) rows: u64,
    /// Big endian.
    pub(crate) sum: [u8; 32],
}

/// The sum is left out: it could confirm a guess of a small table's values.
impl fmt::Debug for TableDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TableDigest")
            .field("rows", &self.rows)
            .finish_non_exhaustive()
    }
}

impl TableDigest {
    pub(crate) fn add(&mut self, row: &[Field<'_>]) {
        // By name, so the order the columns were read in does not matter.
        let mut order: Vec<&Field<'_>> = row.iter().collect();
        order.sort_by_key(|field| field.0);
        let mut bytes = Vec::new();
        for (name, canon, value) in order {
            bytes.extend_from_slice(&(name.len() as u64).to_be_bytes());
            bytes.extend_from_slice(name.as_bytes());
            write_bytes(*canon, value, &mut bytes);
        }
        let hash: [u8; 32] = Sha256::digest(&bytes).into();
        add_mod_2_256(&mut self.sum, &hash);
        self.rows += 1;
    }
}

pub(super) fn add_mod_2_256(sum: &mut [u8; 32], term: &[u8; 32]) {
    let mut carry = 0_u16;
    for (byte, add) in sum.iter_mut().zip(term).rev() {
        let total = u16::from(*byte) + u16::from(*add) + carry;
        *byte = total.to_le_bytes()[0];
        carry = total >> 8;
    }
}
