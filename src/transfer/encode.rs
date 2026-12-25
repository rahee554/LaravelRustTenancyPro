//! From a source value to what is digested and what is bound on the target.

use crate::pool::ConnectionEngine;

use super::canonical::canonical;
use super::cell::Cell;
use super::family::{Canon, Column, Family, Length, Route, ValueProblem, is_mysql};
use super::json::{Json, Numbers};
use super::{decimal, time};

/// `--zero-dates`: refuse them (the default), or write `NULL` where the column allows it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum ZeroDates {
    #[default]
    Refuse,
    Null,
}

/// One column that is copied.
#[derive(Debug, Clone)]
pub(crate) struct ColumnPair {
    pub(crate) route: Route,
    pub(crate) canon: Canon,
    pub(crate) source: Family,
    pub(crate) target: Column,
}

impl ColumnPair {
    /// Preflight: whether these two columns can be copied at all.
    pub(crate) fn new(
        route: Route,
        source: &Column,
        target: &Column,
    ) -> Result<Self, ValueProblem> {
        if source.generated || target.generated {
            return Err(ValueProblem::UnsupportedColumns);
        }
        Ok(Self {
            route,
            canon: Canon::of_pair(route, source.family, target.family)?,
            source: source.family,
            target: target.clone(),
        })
    }

    /// The canonical value and the value to bind for one source value.
    pub(crate) fn convert(
        &self,
        raw: &Cell,
        zero_dates: ZeroDates,
    ) -> Result<(Cell, Cell), ValueProblem> {
        if self.keeps(raw) {
            return Ok((stored_number(raw)?, raw.clone()));
        }
        // Text in an integer column (SQLite) stays refused when the target is a decimal.
        if matches!(self.source, Family::Integer { .. }) && matches!(raw, Cell::Text(_)) {
            return Err(ValueProblem::WrongType);
        }
        let value = match canonical(self.canon, raw) {
            Err(ValueProblem::ZeroDate)
                if zero_dates == ZeroDates::Null && self.target.nullable =>
            {
                Cell::Null
            }
            other => other?,
        };
        if value == Cell::Null {
            return if self.target.nullable {
                Ok((Cell::Null, Cell::Null))
            } else {
                Err(ValueProblem::NullNotAllowed)
            };
        }
        let bind = self.bind(&value, raw)?;
        Ok((value, bind))
    }

    /// The canonical value of a value read back from the target, for the digest.
    pub(crate) fn read_back(&self, raw: &Cell) -> Result<Cell, ValueProblem> {
        if self.keeps(raw) {
            return stored_number(raw);
        }
        canonical(self.canon, raw)
    }

    /// A same-engine SQLite copy keeps every integer and `REAL`, whatever the declared type.
    fn keeps(&self, raw: &Cell) -> bool {
        self.route.sqlite_only() && matches!(raw, Cell::Int(_) | Cell::Real(_))
    }

    fn bind(&self, value: &Cell, raw: &Cell) -> Result<Cell, ValueProblem> {
        let to = self.route.to;
        let bind = match (self.canon, value) {
            (Canon::Bool, Cell::Int(value)) => {
                if self.target.family == Family::Boolean && to == ConnectionEngine::Postgres {
                    Cell::Bool(*value == 1)
                } else {
                    Cell::Int(*value)
                }
            }
            (Canon::Integer, Cell::Int(number)) => self.integer(i128::from(*number), value)?,
            (Canon::Integer, Cell::UInt(number)) => self.integer(i128::from(*number), value)?,
            (Canon::Decimal, Cell::Text(text)) => self.decimal(text)?,
            (Canon::Float, Cell::Real(number)) => {
                if !number.is_finite() && to != ConnectionEngine::Postgres {
                    return Err(ValueProblem::NotFinite);
                }
                let narrow = matches!(self.target.family, Family::Float { bytes: 4 });
                if narrow && !number.is_nan() && f64::from(*number as f32) != *number {
                    return Err(ValueProblem::InexactFloat);
                }
                Cell::Real(*number)
            }
            (Canon::Date | Canon::Time | Canon::DateTime, Cell::Text(text)) => {
                self.temporal(text, raw)?
            }
            (Canon::Json, _) => self.json(raw)?,
            (Canon::Uuid | Canon::Enum | Canon::Char | Canon::Text, Cell::Text(text)) => {
                self.text(text.clone())?
            }
            (Canon::Binary, Cell::Bytes(bytes)) => {
                if let Family::Binary {
                    max: Some(max),
                    fixed,
                } = self.target.family
                {
                    let length = bytes.len() as u64;
                    if length > max || (fixed && length != max) {
                        return Err(ValueProblem::Length);
                    }
                }
                Cell::Bytes(bytes.clone())
            }
            _ => return Err(ValueProblem::WrongType),
        };
        Ok(bind)
    }

    fn integer(&self, number: i128, value: &Cell) -> Result<Cell, ValueProblem> {
        let signed_64 = i128::from(i64::MIN)..=i128::from(i64::MAX);
        // SQLite holds any signed 64-bit integer whatever the column is declared as.
        let range = match (self.route.to, self.target.family) {
            (ConnectionEngine::Sqlite, _) => signed_64.clone(),
            (_, Family::Integer { bytes, unsigned }) if (1..=8).contains(&bytes) => {
                let bits = u32::from(bytes) * 8;
                if unsigned {
                    0..=(1_i128 << bits) - 1
                } else {
                    -(1_i128 << (bits - 1))..=(1_i128 << (bits - 1)) - 1
                }
            }
            _ => return Err(ValueProblem::UnsupportedColumns),
        };
        if !range.contains(&number) || (!is_mysql(self.route.to) && !signed_64.contains(&number)) {
            return Err(ValueProblem::OutOfRange);
        }
        Ok(value.clone())
    }

    fn decimal(&self, text: &str) -> Result<Cell, ValueProblem> {
        if decimal::is_special(text) && !self.route.postgres_only() {
            return Err(ValueProblem::NotFinite);
        }
        match self.target.family {
            Family::Integer { .. } => {
                if text.contains('.') {
                    return Err(ValueProblem::Precision);
                }
                let number: i128 = text.parse().map_err(|_| ValueProblem::OutOfRange)?;
                let value = i64::try_from(number)
                    .map(Cell::Int)
                    .or_else(|_| u64::try_from(number).map(Cell::UInt))
                    .map_err(|_| ValueProblem::OutOfRange)?;
                self.integer(number, &value)
            }
            Family::Decimal { .. } if self.route.to == ConnectionEngine::Sqlite => {
                decimal::to_sqlite(text)
            }
            Family::Decimal {
                limit: Some((precision, scale)),
            } if !decimal::is_special(text) && !decimal::fits(text, precision, scale) => {
                Err(ValueProblem::Precision)
            }
            _ => self.text(text.to_owned()),
        }
    }

    fn temporal(&self, text: &str, raw: &Cell) -> Result<Cell, ValueProblem> {
        let route = self.route;
        if self.canon == Canon::Time {
            if !time::is_time_of_day(text) && !route.same_kind() {
                return Err(ValueProblem::InvalidTime);
            }
        } else if time::is_postgres_only(text) && !route.postgres_only() {
            return Err(ValueProblem::PostgresOnlyDate);
        }
        // A same-engine SQLite copy keeps what is stored.
        if route.sqlite_only() {
            return Ok(raw.clone());
        }
        if route.to == ConnectionEngine::Sqlite {
            return Ok(Cell::Text(match self.canon {
                Canon::Time => time::sqlite_time(text),
                Canon::DateTime => time::sqlite_date_time(text)?,
                _ => text.to_owned(),
            }));
        }
        if let Family::Time { digits } | Family::DateTime { digits } | Family::Timestamp { digits } =
            self.target.family
            && time::fraction_digits(text) > usize::from(digits)
        {
            return Err(ValueProblem::Precision);
        }
        let instant = matches!(self.target.family, Family::Timestamp { .. })
            && route.to == ConnectionEngine::Postgres
            && !text.ends_with("infinity");
        Ok(Cell::Text(match (instant, text.strip_suffix(" BC")) {
            (false, _) => text.to_owned(),
            (true, Some(rest)) => format!("{rest}+00 BC"),
            (true, None) => format!("{text}+00"),
        }))
    }

    fn json(&self, raw: &Cell) -> Result<Cell, ValueProblem> {
        let json = match raw {
            Cell::Text(text) => Json::parse(text)?,
            Cell::Int(value) => Json::Number(value.to_string()),
            _ => return Err(ValueProblem::WrongType),
        };
        if self.route.to == ConnectionEngine::Postgres
            && self.target.family == Family::Json
            && json.holds_nul()
        {
            return Err(ValueProblem::NulCharacter);
        }
        // MariaDB keeps JSON as text; only MySQL rewrites the numbers.
        if self.route.to == ConnectionEngine::MySql
            && self.target.family == Family::Json
            && !json.fits_mysql()
        {
            return Err(ValueProblem::JsonNumber);
        }
        self.text(json.render(Numbers::AsSpelled)?)
    }

    /// The checks every bound text passes: PostgreSQL's NUL and the column's length.
    fn text(&self, text: String) -> Result<Cell, ValueProblem> {
        if self.route.to == ConnectionEngine::Postgres && text.contains('\0') {
            return Err(ValueProblem::NulCharacter);
        }
        let too_long = match self.target.family {
            Family::Text {
                max: Some(Length::Chars(max)),
            }
            | Family::Char { chars: max } => text.chars().count() as u64 > max,
            Family::Text {
                max: Some(Length::Bytes(max)),
            } => text.len() as u64 > max,
            _ => false,
        };
        if too_long {
            Err(ValueProblem::Length)
        } else {
            Ok(Cell::Text(text))
        }
    }
}

/// A number of a same-engine SQLite copy: its own canonical form, bit for bit. `-0.0` counts as
/// `0.0` (it is still bound as it is), infinities are kept, and SQLite stores `NaN` as `NULL`, so
/// one is never read.
fn stored_number(raw: &Cell) -> Result<Cell, ValueProblem> {
    match raw {
        Cell::Real(value) if value.is_nan() => Err(ValueProblem::NotFinite),
        Cell::Real(value) if *value == 0.0 => Ok(Cell::Real(0.0)),
        other => Ok(other.clone()),
    }
}
