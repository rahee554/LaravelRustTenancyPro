//! The single validator for database and schema identifiers that reach SQL text (SEC-001).
//!
//! MySQL cannot bind an identifier as a parameter, so a database name in `CREATE DATABASE`,
//! `DROP DATABASE`, `USE` or `GRANT ... ON` is spliced into the statement. Every such name must pass
//! [`validate_identifier`] first, and DDL builders should use [`quoted_identifier`], which validates
//! and adds backticks in one step. [`crate::DatabaseName`] uses the same function, so a value of
//! that type is always safe to splice.
//!
//! The rule is the PHP validator's (`DatabaseNameValidator.php:22`): `[A-Za-z0-9_]{1,64}`. It is a
//! strict allow list; there is no escaping path, so quotes, backticks, semicolons, whitespace,
//! control characters and non-ASCII text are all refused rather than escaped.
//!
//! On top of the PHP rule, the MySQL system schemas in [`RESERVED_SCHEMAS`] are refused in any
//! letter case, so a tenant row can never point a tenant at `mysql`, `sys`, `information_schema` or
//! `performance_schema`. The central database's name is not known here; see `docs/SECURITY.md`
//! (F-01, decision D-SEC-1) for how that case is handled.

use std::fmt;

/// MySQL's maximum identifier length for databases and tables.
pub const MAX_IDENTIFIER_LEN: usize = 64;

/// MySQL system schemas. No identifier may name one, compared ASCII case-insensitively because
/// `lower_case_table_names` 1 and 2 fold database names.
pub const RESERVED_SCHEMAS: [&str; 4] =
    ["mysql", "sys", "information_schema", "performance_schema"];

/// Why an identifier was refused. The message never repeats the rejected text, so an attacker
/// controlled value cannot inject lines or terminal escapes into a log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum IdentifierError {
    /// The identifier is empty.
    Empty,
    /// The identifier is longer than [`MAX_IDENTIFIER_LEN`] bytes. Carries the length.
    TooLong(usize),
    /// A byte outside `[A-Za-z0-9_]`. Carries the byte offset of the first one.
    InvalidCharacter {
        /// Byte offset of the first refused byte.
        at: usize,
    },
    /// The identifier names a MySQL system schema (see [`RESERVED_SCHEMAS`]).
    Reserved,
}

impl fmt::Display for IdentifierError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("database identifier is empty"),
            Self::TooLong(len) => write!(
                f,
                "database identifier is {len} bytes; at most {MAX_IDENTIFIER_LEN} are allowed"
            ),
            Self::InvalidCharacter { at } => write!(
                f,
                "database identifier has a character outside [A-Za-z0-9_] at byte {at}"
            ),
            Self::Reserved => f.write_str("database identifier names a MySQL system schema"),
        }
    }
}

impl std::error::Error for IdentifierError {}

/// Checks that `name` is `[A-Za-z0-9_]{1,64}` and is not one of [`RESERVED_SCHEMAS`] in any
/// letter case, and returns it unchanged.
///
/// # Errors
///
/// [`IdentifierError`] naming the first rule the input breaks.
pub fn validate_identifier(name: &str) -> Result<&str, IdentifierError> {
    if name.is_empty() {
        return Err(IdentifierError::Empty);
    }
    if name.len() > MAX_IDENTIFIER_LEN {
        return Err(IdentifierError::TooLong(name.len()));
    }
    if let Some(at) = name
        .bytes()
        .position(|b| !(b.is_ascii_alphanumeric() || b == b'_'))
    {
        return Err(IdentifierError::InvalidCharacter { at });
    }
    if RESERVED_SCHEMAS
        .iter()
        .any(|reserved| name.eq_ignore_ascii_case(reserved))
    {
        return Err(IdentifierError::Reserved);
    }
    Ok(name)
}

/// Validates `name` and wraps it in backticks for splicing into MySQL DDL. Backticks are
/// defence in depth: a validated name cannot contain one, and they keep reserved words such as
/// `order` usable as database names.
///
/// # Errors
///
/// [`IdentifierError`] from [`validate_identifier`].
pub fn quoted_identifier(name: &str) -> Result<String, IdentifierError> {
    validate_identifier(name).map(|name| format!("`{name}`"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tenant::{DatabaseName, TenantError};

    /// Every rejected class must fail both the function and `DatabaseName`, so the two can never
    /// drift apart.
    fn assert_rejected(input: &str, expected: IdentifierError) {
        assert_eq!(validate_identifier(input), Err(expected), "input {input:?}");
        assert_eq!(quoted_identifier(input), Err(expected), "input {input:?}");
        assert_eq!(
            DatabaseName::new(input),
            Err(TenantError::InvalidDatabaseName(input.to_owned())),
            "input {input:?}"
        );
    }

    #[test]
    fn accepts_the_allowed_alphabet_up_to_64_bytes() {
        for ok in ["a", "tenant_1", "Tenant_ABC_09", "_", "0", "order"] {
            assert_eq!(validate_identifier(ok), Ok(ok));
            assert!(DatabaseName::new(ok).is_ok());
        }
        let max = "a".repeat(64);
        assert_eq!(validate_identifier(&max), Ok(max.as_str()));
        assert!(DatabaseName::new(max).is_ok());
    }

    #[test]
    fn rejects_single_and_double_quotes() {
        assert_rejected("tenant'1", IdentifierError::InvalidCharacter { at: 6 });
        assert_rejected("' OR 1=1 --", IdentifierError::InvalidCharacter { at: 0 });
        assert_rejected("tenant\"1", IdentifierError::InvalidCharacter { at: 6 });
    }

    #[test]
    fn rejects_backtick() {
        assert_rejected("tenant`1", IdentifierError::InvalidCharacter { at: 6 });
        assert_rejected(
            "x`; DROP DATABASE mysql; -- ",
            IdentifierError::InvalidCharacter { at: 1 },
        );
    }

    #[test]
    fn rejects_semicolon() {
        assert_rejected("tenant;1", IdentifierError::InvalidCharacter { at: 6 });
        assert_rejected(";", IdentifierError::InvalidCharacter { at: 0 });
    }

    #[test]
    fn rejects_whitespace_and_control_characters() {
        for (input, at) in [
            (" tenant", 0),
            ("tenant ", 6),
            ("ten ant", 3),
            ("tenant\t", 6),
            ("tenant\n", 6),
            ("tenant\r\nx", 6),
            ("tenant\0", 6),
            ("tenant\u{a0}", 6),
        ] {
            assert_rejected(input, IdentifierError::InvalidCharacter { at });
        }
    }

    #[test]
    fn rejects_empty() {
        assert_rejected("", IdentifierError::Empty);
    }

    #[test]
    fn rejects_65_bytes() {
        let long = "a".repeat(65);
        assert_rejected(&long, IdentifierError::TooLong(65));
    }

    #[test]
    fn rejects_other_sql_and_path_metacharacters() {
        for (input, at) in [
            ("tenant-1", 6),
            ("tenant.mysql", 6),
            ("../tenant", 0),
            ("tenant/1", 6),
            ("tenant\\1", 6),
            ("tenant%", 6),
            ("tenant*", 6),
            ("t\u{e4}nant", 1),
            ("tenant$1", 6),
        ] {
            assert_rejected(input, IdentifierError::InvalidCharacter { at });
        }
    }

    #[test]
    fn length_is_counted_in_bytes_not_characters() {
        // 32 two-byte characters are 64 bytes but still refused for the character class; 33 are
        // refused for length first, so no multibyte input can slip under the limit.
        let wide = "\u{e4}".repeat(33);
        assert_rejected(&wide, IdentifierError::TooLong(66));
    }

    /// Each system schema is refused in lower, upper and mixed case.
    fn assert_reserved(name: &str) {
        let mixed: String = name
            .chars()
            .enumerate()
            .map(|(i, c)| {
                if i % 2 == 0 {
                    c.to_ascii_uppercase()
                } else {
                    c
                }
            })
            .collect();
        for input in [name.to_owned(), name.to_ascii_uppercase(), mixed] {
            assert_rejected(&input, IdentifierError::Reserved);
        }
    }

    #[test]
    fn rejects_system_schema_mysql() {
        assert_reserved("mysql");
    }

    #[test]
    fn rejects_system_schema_sys() {
        assert_reserved("sys");
    }

    #[test]
    fn rejects_system_schema_information_schema() {
        assert_reserved("information_schema");
    }

    #[test]
    fn rejects_system_schema_performance_schema() {
        assert_reserved("performance_schema");
    }

    #[test]
    fn names_that_only_contain_a_system_schema_are_allowed() {
        for ok in ["mysql_1", "tenant_mysql", "sys2", "system"] {
            assert_eq!(validate_identifier(ok), Ok(ok));
        }
    }

    #[test]
    fn quoted_identifier_wraps_in_backticks() {
        assert_eq!(quoted_identifier("tenant_1").as_deref(), Ok("`tenant_1`"));
    }

    #[test]
    fn error_messages_never_repeat_the_input() {
        let hostile = "evil\n[ERROR] forged log line\u{1b}[31m";
        let err = validate_identifier(hostile).unwrap_err();
        let text = format!("{err} {err:?}");
        assert!(!text.contains("forged"));
        assert!(!text.contains('\n'));
        assert!(!text.contains('\u{1b}'));
    }
}
