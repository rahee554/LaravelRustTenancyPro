//! Column type families, the pairs that may be copied, and why a value is refused.

use std::fmt;

use crate::pool::ConnectionEngine;

/// Why a value, a column pair or a name is refused. No variant holds the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ValueProblem {
    /// The two column types are not a pair that can be copied.
    UnsupportedColumns,
    /// The value is not of the column's type, such as text in an integer column.
    WrongType,
    /// `NULL` into a `NOT NULL` column.
    NullNotAllowed,
    /// A boolean that is neither 0 nor 1.
    NotBoolean,
    /// An integer outside the target column's range.
    OutOfRange,
    /// A decimal with more digits than a SQLite number keeps.
    TooManyDigits,
    /// More digits than the target column keeps; values are never rounded.
    Precision,
    /// Longer than the target column, or not the length of a fixed binary column.
    Length,
    /// A number that is not in the accepted form.
    InvalidNumber,
    /// `NaN` or an infinity that the target cannot hold.
    NotFinite,
    /// A float the target column would change.
    InexactFloat,
    /// A date whose month or day is zero.
    ZeroDate,
    /// Not a date in the accepted form.
    InvalidDate,
    /// Not a time in the accepted form, or outside the target's range.
    InvalidTime,
    /// A date and time with an offset other than UTC.
    NotUtc,
    /// PostgreSQL `infinity`, a BC date or a year above 9999, for another engine.
    PostgresOnlyDate,
    /// Text that is not JSON, or JSON nested too deeply.
    InvalidJson,
    /// A JSON number that MySQL would change.
    JsonNumber,
    /// A NUL character that PostgreSQL cannot store.
    NulCharacter,
    /// SQLite text that is not valid UTF-8.
    NotUtf8,
    /// Not a UUID.
    InvalidUuid,
    /// The empty string in an enum column.
    EmptyEnum,
    /// A table or column name that is empty, too long or holds NUL.
    InvalidName,
}

impl fmt::Display for ValueProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::UnsupportedColumns => "the column types cannot be copied into each other",
            Self::WrongType => "a value is not of the column's type",
            Self::NullNotAllowed => "NULL in a column that does not allow it",
            Self::NotBoolean => "a boolean that is neither 0 nor 1",
            Self::OutOfRange => "an integer outside the target column's range",
            Self::TooManyDigits => "a decimal with more digits than SQLite keeps",
            Self::Precision => "more digits than the target column keeps",
            Self::Length => "a value of a length the target column does not take",
            Self::InvalidNumber => "a number that is not in the accepted form",
            Self::NotFinite => "NaN or infinity, which the target cannot hold",
            Self::InexactFloat => "a float the target column would change",
            Self::ZeroDate => "a zero date",
            Self::InvalidDate => "an invalid date",
            Self::InvalidTime => "an invalid time, or one the target cannot hold",
            Self::NotUtc => "a date and time with an offset other than UTC",
            Self::PostgresOnlyDate => "a date that only PostgreSQL can hold",
            Self::InvalidJson => "text that is not JSON, or is nested too deeply",
            Self::JsonNumber => "a JSON number that MySQL would change",
            Self::NulCharacter => "a NUL character, which PostgreSQL cannot store",
            Self::NotUtf8 => "text that is not valid UTF-8",
            Self::InvalidUuid => "an invalid UUID",
            Self::EmptyEnum => "an empty enum value",
            Self::InvalidName => "a table or column name that cannot be quoted",
        })
    }
}

impl std::error::Error for ValueProblem {}

pub(crate) fn is_mysql(engine: ConnectionEngine) -> bool {
    matches!(engine, ConnectionEngine::MySql | ConnectionEngine::MariaDb)
}

/// The engines a row is read from and written to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Route {
    pub(crate) from: ConnectionEngine,
    pub(crate) to: ConnectionEngine,
}

impl Route {
    pub(crate) fn postgres_only(self) -> bool {
        self.from == ConnectionEngine::Postgres && self.to == ConnectionEngine::Postgres
    }

    pub(crate) fn sqlite_only(self) -> bool {
        self.from == ConnectionEngine::Sqlite && self.to == ConnectionEngine::Sqlite
    }

    /// MySQL and MariaDB count as one kind.
    pub(crate) fn same_kind(self) -> bool {
        self.from == self.to || (is_mysql(self.from) && is_mysql(self.to))
    }

    /// MySQL compares text without case under its default collations; the others do not. The
    /// report warns about it for every such move.
    pub(crate) fn lookups_become_case_sensitive(self) -> bool {
        is_mysql(self.from) && !is_mysql(self.to)
    }
}

/// The most a text column takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Length {
    Chars(u64),
    Bytes(u64),
}

/// A column's type as the catalog reports it. `tinyint(1)` is an [`Family::Integer`];
/// [`Family::Boolean`] is a real boolean type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Family {
    Boolean,
    /// `bytes` is 1, 2, 3, 4 or 8.
    Integer {
        bytes: u8,
        unsigned: bool,
    },
    /// `limit` is precision and scale; `None` is unconstrained.
    Decimal {
        limit: Option<(u32, u32)>,
    },
    /// `bytes` is 4 or 8.
    Float {
        bytes: u8,
    },
    Date,
    /// `digits` are the fractional second digits kept.
    Time {
        digits: u8,
    },
    /// A wall clock column.
    DateTime {
        digits: u8,
    },
    /// An instant (`timestamptz`, MySQL `timestamp`).
    Timestamp {
        digits: u8,
    },
    Json,
    /// `fixed` is a padded `binary(n)`.
    Binary {
        max: Option<u64>,
        fixed: bool,
    },
    Text {
        max: Option<Length>,
    },
    /// `char(n)`.
    Char {
        chars: u64,
    },
    Enum,
    Uuid,
}

/// One column of one side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Column {
    pub(crate) name: String,
    pub(crate) family: Family,
    pub(crate) nullable: bool,
    /// Computed by the database: not read, written or verified.
    pub(crate) generated: bool,
}

/// The canonical family of a column pair: how its values are compared and digested.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Canon {
    Bool,
    Integer,
    Decimal,
    Float,
    Date,
    Time,
    DateTime,
    Json,
    Uuid,
    Enum,
    Char,
    Text,
    Binary,
}

impl Canon {
    /// The canonical family of a pair, or a refusal: only the pairs listed here are copied.
    pub(crate) fn of_pair(
        route: Route,
        source: Family,
        target: Family,
    ) -> Result<Self, ValueProblem> {
        use Family as F;
        let sqlite = ConnectionEngine::Sqlite;
        Ok(match (source, target) {
            (F::Boolean, F::Boolean | F::Integer { .. }) | (F::Integer { .. }, F::Boolean) => {
                Self::Bool
            }
            (F::Integer { .. }, F::Integer { .. }) => Self::Integer,
            // An exact integer goes to any integer or decimal column that can hold it.
            (F::Integer { .. }, F::Decimal { .. }) | (F::Decimal { .. }, F::Integer { .. }) => {
                Self::Decimal
            }
            (F::Decimal { .. }, F::Decimal { .. }) => Self::Decimal,
            // Only SQLite keeps a decimal in a column with text affinity.
            (F::Decimal { .. }, F::Text { .. }) if route.to == sqlite => Self::Decimal,
            (F::Text { .. }, F::Decimal { .. }) if route.from == sqlite => Self::Decimal,
            (F::Float { .. }, F::Float { .. }) => Self::Float,
            (F::Date, F::Date) => Self::Date,
            (F::Time { .. }, F::Time { .. }) => Self::Time,
            (
                F::DateTime { .. } | F::Timestamp { .. },
                F::DateTime { .. } | F::Timestamp { .. },
            ) => Self::DateTime,
            (F::Json, F::Json | F::Text { .. }) | (F::Text { .. }, F::Json) => Self::Json,
            (F::Uuid, F::Uuid | F::Text { .. } | F::Char { .. })
            | (F::Text { .. } | F::Char { .. }, F::Uuid) => Self::Uuid,
            (F::Enum, F::Enum | F::Text { .. } | F::Char { .. })
            | (F::Text { .. } | F::Char { .. }, F::Enum) => Self::Enum,
            (F::Char { .. }, F::Char { .. } | F::Text { .. })
            | (F::Text { .. }, F::Char { .. }) => Self::Char,
            (F::Text { .. }, F::Text { .. }) => Self::Text,
            (F::Binary { .. }, F::Binary { .. }) => Self::Binary,
            _ => return Err(ValueProblem::UnsupportedColumns),
        })
    }
}
