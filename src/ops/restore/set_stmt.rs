//! `SET` statements, as `mysqldump` writes them.
//!
//! `SET sql_mode` can switch on `NO_BACKSLASH_ESCAPES` or `ANSI_QUOTES`, which change how the
//! client reads quotes and would make this scanner read a different statement stream than the
//! server runs. So `sql_mode` may only be set to a list of modes that do not touch quoting
//! (or restored from the two user variables `mysqldump` saves it in, which can only be loaded
//! from `@@sql_mode`). Anything else, including `SET GLOBAL`, `@@session.x` and user variables
//! that feed other settings, is refused.

use super::head::Cur;
use super::tok::{Refuse, Tok};

const BAD: Refuse = "a SET statement that mysqldump does not write";
const MODE: Refuse = "SET sql_mode with a mode that changes how quotes are read";

const VARIABLES: [&str; 9] = [
    "character_set_client",
    "character_set_results",
    "character_set_connection",
    "collation_connection",
    "time_zone",
    "unique_checks",
    "foreign_key_checks",
    "sql_notes",
    "sql_mode",
];

/// SQL modes that leave quoting alone (everything but `ANSI`, `ANSI_QUOTES`, `NO_BACKSLASH_ESCAPES`
/// and the modes that include them).
const SAFE_MODES: [&str; 19] = [
    "ONLY_FULL_GROUP_BY",
    "STRICT_TRANS_TABLES",
    "STRICT_ALL_TABLES",
    "NO_ZERO_IN_DATE",
    "NO_ZERO_DATE",
    "ERROR_FOR_DIVISION_BY_ZERO",
    "NO_AUTO_CREATE_USER",
    "NO_ENGINE_SUBSTITUTION",
    "NO_AUTO_VALUE_ON_ZERO",
    "ALLOW_INVALID_DATES",
    "HIGH_NOT_PRECEDENCE",
    "IGNORE_SPACE",
    "NO_UNSIGNED_SUBTRACTION",
    "PAD_CHAR_TO_FULL_LENGTH",
    "PIPES_AS_CONCAT",
    "REAL_AS_FLOAT",
    "TIME_TRUNCATE_FRACTIONAL",
    "NO_DIR_IN_CREATE",
    "TRADITIONAL",
];

const SAVED_MODE_VARS: [&str; 2] = ["saved_sql_mode", "old_sql_mode"];

enum Value {
    /// `@@name`
    System(String),
    /// `@name`
    User(String),
    Str {
        text: String,
        long: bool,
    },
    Word,
}

fn value(c: &mut Cur) -> Option<Value> {
    if c.punct(b'@') {
        let system = c.punct(b'@');
        let name = c.name()?;
        return Some(if system {
            Value::System(name)
        } else {
            Value::User(name)
        });
    }
    match c.peek()? {
        Tok::Str { text, long } => {
            let v = Value::Str {
                text: text.clone(),
                long: *long,
            };
            c.skip();
            Some(v)
        }
        Tok::Word(_) => {
            c.skip();
            Some(Value::Word)
        }
        _ => None,
    }
}

fn safe_mode_list(text: &str, long: bool) -> bool {
    !long
        && text
            .split(',')
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .all(|m| SAFE_MODES.iter().any(|s| s.eq_ignore_ascii_case(m)))
        && !text.contains(['\\', '\'', '"'])
}

fn in_list(list: &[&str], name: &str) -> bool {
    list.iter().any(|v| v.eq_ignore_ascii_case(name))
}

fn sql_mode_value(v: &Value) -> Result<(), Refuse> {
    match v {
        Value::System(n) if n.eq_ignore_ascii_case("sql_mode") => Ok(()),
        Value::User(n) if in_list(&SAVED_MODE_VARS, n) => Ok(()),
        Value::Str { text, long } if safe_mode_list(text, *long) => Ok(()),
        _ => Err(MODE),
    }
}

/// Checks the tokens after `SET`.
pub(super) fn check(tokens: &[Tok]) -> Result<(), Refuse> {
    let mut c = Cur::new(tokens);
    if c.kw("names") {
        let ok = c.name().is_some() && (!c.kw("collate") || c.name().is_some());
        return (ok && c.done()).then_some(()).ok_or(BAD);
    }
    loop {
        let user = c.punct(b'@');
        if user && c.peek() == Some(&Tok::Punct(b'@')) {
            return Err(BAD);
        }
        let target = c.name().ok_or(BAD)?;
        if !c.punct(b'=') {
            return Err(BAD);
        }
        let v = value(&mut c).ok_or(BAD)?;
        if user {
            if in_list(&SAVED_MODE_VARS, &target)
                && !matches!(&v, Value::System(n) if n.eq_ignore_ascii_case("sql_mode"))
            {
                return Err(MODE);
            }
        } else if !in_list(&VARIABLES, &target) {
            return Err(BAD);
        } else if target.eq_ignore_ascii_case("sql_mode") {
            sql_mode_value(&v)?;
        }
        if !c.punct(b',') {
            break;
        }
    }
    c.done().then_some(()).ok_or(BAD)
}
