//! `SET` statements, as `mysqldump` writes them.
//!
//! `SET sql_mode` can switch on `NO_BACKSLASH_ESCAPES` or `ANSI_QUOTES`, which change how the
//! client reads quotes and would make this scanner read a different statement stream than the
//! server runs. So `sql_mode` may only be set to a list of modes that do not touch quoting
//! (or restored from the two user variables `mysqldump` saves it in, which can only be loaded
//! from `@@sql_mode`). Anything else, including `SET GLOBAL`, `@@session.x` and user variables
//! that feed other settings, is refused.
//!
//! The same goes for the client character set. A multibyte set whose trail bytes include `\` or a
//! quote (`gbk`, `sjis`, `cp932`, `big5`, ...) makes the server read a different statement stream
//! than this scanner, and so does a single-byte set that marks a byte above 0x7F as whitespace
//! (`latin1` and its relatives treat 0xA0 as a space, so `DO\xA0DROP\xA0DATABASE` is one word to
//! this scanner and three to the server). `SET NAMES` and `character_set_*` therefore accept only
//! the charsets in [`CHARSETS`]: `utf8` in its spellings, the set `mysqldump` writes by default,
//! where every byte above 0x7F is a letter. The variable name is compared without regard to case.
//! A user variable may only hold the system variable `mysqldump` saves in it, so it cannot smuggle
//! a value past the list.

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

/// Client character sets whose bytes below 0x80 are always ASCII characters and whose bytes above
/// 0x7F are never whitespace or punctuation to the server's lexer (MySQL's `ctype_utf8mb3` and
/// `ctype_utf8mb4` tables). `latin1` is not here: its table marks 0xA0 as a space.
const CHARSETS: [&str; 3] = ["utf8", "utf8mb3", "utf8mb4"];

/// The user variables `mysqldump` saves a setting in, and the system variable each one may hold.
const SAVED: [(&str, &str); 15] = [
    ("saved_sql_mode", "sql_mode"),
    ("old_sql_mode", "sql_mode"),
    ("saved_cs_client", "character_set_client"),
    ("old_character_set_client", "character_set_client"),
    ("saved_cs_results", "character_set_results"),
    ("old_character_set_results", "character_set_results"),
    ("saved_col_connection", "collation_connection"),
    ("old_collation_connection", "collation_connection"),
    ("saved_time_zone", "time_zone"),
    ("save_time_zone", "time_zone"),
    ("old_time_zone", "time_zone"),
    ("old_unique_checks", "unique_checks"),
    ("old_foreign_key_checks", "foreign_key_checks"),
    ("old_sql_notes", "sql_notes"),
    ("saved_cs_connection", "character_set_connection"),
];

enum Value {
    /// `@@name`
    System(String),
    /// `@name`
    User(String),
    Str {
        text: String,
        long: bool,
    },
    Word(String),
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
        Tok::Word(w) => {
            c.skip();
            Some(Value::Word(w.clone()))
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

fn saved_holds(var: &str) -> Option<&'static str> {
    SAVED
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(var))
        .map(|(_, system)| *system)
}

fn charset_ok(name: &str) -> bool {
    in_list(&CHARSETS, name)
}

/// A collation name starts with its charset (`utf8mb4_0900_ai_ci`, or just `binary`).
fn collation_ok(name: &str) -> bool {
    charset_ok(name.split('_').next().unwrap_or(""))
}

const CHARSET: Refuse = "a client character set that is not on the ASCII-safe list";

/// Checks the value given to one allowed system variable.
fn system_value(target: &str, v: &Value) -> Result<(), Refuse> {
    let text = match v {
        Value::Str { text, long: false } => Some(text.as_str()),
        Value::Word(w) => Some(w.as_str()),
        _ => None,
    };
    if let Value::User(n) = v {
        let holds = saved_holds(n);
        return holds
            .is_some_and(|h| h.eq_ignore_ascii_case(target))
            .then_some(())
            .ok_or(if target.eq_ignore_ascii_case("sql_mode") {
                MODE
            } else {
                BAD
            });
    }
    // Case-insensitive: `SET CHARACTER_SET_CLIENT = gbk` sets the same variable.
    let charset_var = target.to_ascii_lowercase().starts_with("character_set_");
    if target.eq_ignore_ascii_case("sql_mode") {
        return sql_mode_value(v);
    }
    match text {
        Some(t) if charset_var && !charset_ok(t) => Err(CHARSET),
        Some(t) if target.eq_ignore_ascii_case("collation_connection") && !collation_ok(t) => {
            Err(CHARSET)
        }
        Some(_) => Ok(()),
        None => Err(BAD),
    }
}

fn sql_mode_value(v: &Value) -> Result<(), Refuse> {
    match v {
        Value::System(n) if n.eq_ignore_ascii_case("sql_mode") => Ok(()),
        Value::Str { text, long } if safe_mode_list(text, *long) => Ok(()),
        _ => Err(MODE),
    }
}

/// `SET NAMES charset [COLLATE collation]`.
fn names(c: &mut Cur) -> Result<(), Refuse> {
    c.name().filter(|n| charset_ok(n)).ok_or(CHARSET)?;
    let collate_ok = !c.kw("collate") || c.name().is_some_and(|n| collation_ok(&n));
    (collate_ok && c.done()).then_some(()).ok_or(CHARSET)
}

/// Checks the tokens after `SET`.
pub(super) fn check(tokens: &[Tok]) -> Result<(), Refuse> {
    let mut c = Cur::new(tokens);
    if c.kw("names") {
        return names(&mut c);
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
            // `SET @saved = @@that_setting`, exactly the pairs `mysqldump` writes.
            let holds = saved_holds(&target).ok_or(BAD)?;
            let ok = matches!(&v, Value::System(n) if n.eq_ignore_ascii_case(holds));
            ok.then_some(())
                .ok_or(if holds == "sql_mode" { MODE } else { BAD })?;
        } else if !in_list(&VARIABLES, &target) {
            return Err(BAD);
        } else {
            system_value(&target, &v)?;
        }
        if !c.punct(b',') {
            break;
        }
    }
    c.done().then_some(()).ok_or(BAD)
}
