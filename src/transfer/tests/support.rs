use crate::pool::ConnectionEngine;

use super::super::cell::Cell;
use super::super::encode::{ColumnPair, ZeroDates};
use super::super::family::{Column, Family, Length, Route, ValueProblem};

pub(super) const MY: ConnectionEngine = ConnectionEngine::MySql;
pub(super) const MARIA: ConnectionEngine = ConnectionEngine::MariaDb;
pub(super) const PG: ConnectionEngine = ConnectionEngine::Postgres;
pub(super) const LITE: ConnectionEngine = ConnectionEngine::Sqlite;
pub(super) const ENGINES: [ConnectionEngine; 4] = [MY, MARIA, PG, LITE];

pub(super) const BOOL: Family = Family::Boolean;
pub(super) const TINY: Family = int(1, false);
pub(super) const BIG: Family = int(8, false);
pub(super) const UBIG: Family = int(8, true);
pub(super) const DEC: Family = Family::Decimal { limit: None };
pub(super) const DOUBLE: Family = Family::Float { bytes: 8 };
pub(super) const SINGLE: Family = Family::Float { bytes: 4 };
pub(super) const DATE: Family = Family::Date;
pub(super) const TIME: Family = Family::Time { digits: 6 };
pub(super) const DT: Family = Family::DateTime { digits: 6 };
pub(super) const TS: Family = Family::Timestamp { digits: 6 };
pub(super) const JSON: Family = Family::Json;
pub(super) const UUID: Family = Family::Uuid;
pub(super) const ENUM: Family = Family::Enum;
pub(super) const TEXT: Family = Family::Text { max: None };
pub(super) const BIN: Family = Family::Binary {
    max: None,
    fixed: false,
};

pub(super) const fn int(bytes: u8, unsigned: bool) -> Family {
    Family::Integer { bytes, unsigned }
}

pub(super) const fn chars(max: u64) -> Family {
    Family::Text {
        max: Some(Length::Chars(max)),
    }
}

pub(super) fn column(name: &str, family: Family) -> Column {
    Column {
        name: name.to_owned(),
        family,
        nullable: true,
        generated: false,
    }
}

pub(super) fn pair(
    from: ConnectionEngine,
    source: Family,
    to: ConnectionEngine,
    target: Family,
) -> ColumnPair {
    ColumnPair::new(
        Route { from, to },
        &column("c", source),
        &column("c", target),
    )
    .expect("a supported pair")
}

pub(super) fn text(value: &str) -> Cell {
    Cell::Text(value.to_owned())
}

/// Converts, and checks that what was bound reads back with the same canonical value.
pub(super) fn run(pair: &ColumnPair, raw: &Cell) -> Result<(Cell, Cell), ValueProblem> {
    let (value, bind) = pair.convert(raw, ZeroDates::Refuse)?;
    let back = pair.read_back(&bind)?;
    assert!(
        same(&value, &back),
        "a round trip changed the canonical value"
    );
    Ok((value, bind))
}

/// Equality in which NaN equals NaN.
pub(super) fn same(a: &Cell, b: &Cell) -> bool {
    match (a, b) {
        (Cell::Real(a), Cell::Real(b)) => a.to_bits() == b.to_bits(),
        _ => a == b,
    }
}
