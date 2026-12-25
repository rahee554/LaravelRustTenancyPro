//! One row at a time, and the refusal that says where it failed.

use std::fmt;

use super::cell::Cell;
use super::encode::{ColumnPair, ZeroDates};
use super::family::ValueProblem;

/// A refused value: where it is and why, never what it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Refused {
    pub(crate) table: String,
    pub(crate) column: String,
    pub(crate) problem: ValueProblem,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            table,
            column,
            problem,
        } = self;
        write!(f, "table {table:?}, column {column:?}: {problem}")
    }
}

impl std::error::Error for Refused {}

/// Converts one row of `table`, given in the order of `pairs`: the canonical values and the
/// values to bind.
pub(crate) fn convert_row(
    table: &str,
    pairs: &[ColumnPair],
    raw: &[Cell],
    zero_dates: ZeroDates,
) -> Result<(Vec<Cell>, Vec<Cell>), Refused> {
    let refused = |column: &str, problem| Refused {
        table: table.to_owned(),
        column: column.to_owned(),
        problem,
    };
    if raw.len() != pairs.len() {
        return Err(refused("", ValueProblem::UnsupportedColumns));
    }
    let mut values = Vec::with_capacity(raw.len());
    let mut binds = Vec::with_capacity(raw.len());
    for (pair, cell) in pairs.iter().zip(raw) {
        let (value, bind) = pair
            .convert(cell, zero_dates)
            .map_err(|problem| refused(&pair.target.name, problem))?;
        values.push(value);
        binds.push(bind);
    }
    Ok((values, binds))
}
