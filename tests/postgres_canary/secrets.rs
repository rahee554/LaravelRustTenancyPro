//! Keeping passwords out of the canary's output: a throw-away password for the non-superuser
//! admin, a scan that every error text passes before it is printed, and a runner for the one
//! statement that holds a password.

use laravel::db::{AssertSqlSafe, Connection};

/// A throw-away password for the non-superuser admin: 32 hex digits from the standard library's
/// randomly keyed hasher, held in memory only and never printed.
pub fn random_password() -> String {
    use std::hash::{BuildHasher, Hasher};
    let part = |salt: u64| {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        hasher.write_u128(now.map(|d| d.as_nanos()).unwrap_or_default());
        hasher.write_u64(salt);
        hasher.finish()
    };
    format!("{:016x}{:016x}", part(1), part(2))
}

/// `text` when no secret appears in it; otherwise an error that names only `what`, so a leaked
/// password is never printed. Every error text goes through it before it reaches a message.
pub fn clean(what: &str, text: String, secrets: &[&str]) -> Result<String, String> {
    if secrets.iter().any(|s| !s.is_empty() && text.contains(s)) {
        return Err(format!("{what}: a password appeared in the error text"));
    }
    Ok(text)
}

/// `what: text` when no secret appears in `text`, else [`clean`]'s message: for errors that are
/// reported either way.
pub fn safe(what: &str, text: String, secrets: &[&str]) -> String {
    match clean(what, text, secrets) {
        Ok(text) => format!("{what}: {text}"),
        Err(message) => message,
    }
}

/// Runs `sql`, which holds `password`, unprepared. The framework quotes failing SQL in its errors,
/// so the error names only `what` and the error text with the password removed.
pub async fn run_holding(
    conn: &Connection,
    sql: String,
    password: &str,
    what: &str,
) -> Result<(), String> {
    conn.query(AssertSqlSafe(sql))
        .unprepared()
        .await
        .map(|_| ())
        .map_err(|e| format!("{what}: {}", e.to_string().replace(password, "[redacted]")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_are_fresh_and_scanned() {
        let (a, b) = (random_password(), random_password());
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
        let leaked = clean("x", format!("bad {a}"), &[&a]).unwrap_err();
        assert!(!leaked.contains(&a));
        assert_eq!(clean("x", "fine".into(), &[&a, ""]).unwrap(), "fine");
    }
}
