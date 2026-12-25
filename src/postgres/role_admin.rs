//! The admin statements per-tenant roles need (ADR-0010), behind a small trait so the unit tests
//! record them without a server.
//!
//! Two connections play this part: the server admin connection (`CREATE ROLE`, `GRANT CONNECT`,
//! `DROP ROLE`) and an admin connection to the tenant database itself (schema grants), because
//! PostgreSQL grants on schemas and tables only inside the database that holds them.

use std::fmt;

use laravel::db::{AssertSqlSafe, Connection};

use super::retry::server_code;
use super::role::PgRole;
use super::role_sql;
use crate::backend::{BackendError, BackendResult};
use crate::secret::Secret;

/// What the role functions send to a server. [`Connection`] implements it; the tests use a
/// recorder.
pub(super) trait RoleAdmin {
    /// Whether a role of this name exists (bound, never spliced).
    async fn role_exists(&self, role: &PgRole) -> BackendResult<bool>;
    /// The database this connection is on.
    async fn current_database(&self) -> BackendResult<String>;
    /// Runs the `CREATE ROLE` statement at most once. `Err`: it failed, or its outcome is unknown
    /// because the connection was lost. The error never holds the statement's verifier.
    async fn create_role(&self, statement: Secret) -> BackendResult<()>;
    /// Runs one statement that holds no secret (`GRANT`, `REVOKE`, `DROP ROLE`).
    async fn execute(&self, sql: String) -> BackendResult<()>;
    /// Whether `role` holds the privilege `sql` (one of the `*_HELD` lookups in `role_sql`) reads
    /// on `object`. Both values are bound, never spliced.
    async fn holds(&self, sql: &'static str, role: &PgRole, object: &str) -> BackendResult<bool>;
    /// The role's comment (empty when it has none), or `None` when there is no such role. The
    /// recorders of the tests have no comments.
    async fn role_comment(&self, _role: &PgRole) -> BackendResult<Option<String>> {
        Ok(None)
    }
}

impl RoleAdmin for Connection {
    async fn role_exists(&self, role: &PgRole) -> BackendResult<bool> {
        self.query(role_sql::ROLE_EXISTS)
            .bind(role.as_str())
            .use_write_connection()
            .scalar::<i64>()
            .await
            .map(|found| found.is_some())
            .map_err(|e| fail("checking for an existing tenant role failed", e))
    }

    async fn current_database(&self) -> BackendResult<String> {
        self.query(role_sql::CURRENT_DATABASE)
            .use_write_connection()
            .scalar::<String>()
            .await
            .map_err(|e| fail("reading the tenant connection's database failed", e))?
            .ok_or_else(|| BackendError::new("the tenant connection reported no database"))
    }

    /// Unprepared (simple query protocol), so the statement is never cached as a prepared
    /// statement. In a transaction, because the framework runs any other statement again when its
    /// connection is lost (`laravel-rust-database-0.5.0/src/db/query.rs:1130-1143`): the second
    /// run would report "already exists" for the role the first one made and leave it behind. The
    /// framework error quotes the failing SQL, so it is scrubbed.
    async fn create_role(&self, statement: Secret) -> BackendResult<()> {
        self.transaction(async |tx| {
            tx.query(AssertSqlSafe(statement.expose().to_owned()))
                .unprepared()
                .await?;
            Ok(())
        })
        .await
        .map_err(|e| create_role_failed(server_code(&e), &e.to_string(), statement.expose()))
    }

    async fn execute(&self, sql: String) -> BackendResult<()> {
        self.query(AssertSqlSafe(sql))
            .unprepared()
            .await
            .map(|_| ())
            .map_err(|e| fail("a tenant role statement failed", e))
    }

    async fn holds(&self, sql: &'static str, role: &PgRole, object: &str) -> BackendResult<bool> {
        self.query(sql)
            .bind(role.as_str())
            .bind(object)
            .use_write_connection()
            .scalar::<i64>()
            .await
            .map(|held| held != Some(0))
            .map_err(|e| fail("reading the tenant role's privileges failed", e))
    }

    async fn role_comment(&self, role: &PgRole) -> BackendResult<Option<String>> {
        self.query(role_sql::ROLE_COMMENT)
            .bind(role.as_str())
            .use_write_connection()
            .scalar::<String>()
            .await
            .map_err(|e| fail("reading the tenant role's comment failed", e))
    }
}

/// The error of a failed `CREATE ROLE`, without the verifier in `statement`. With no answer from the
/// server (`code` is `None`) the commit may still have happened, so the error says so.
fn create_role_failed(code: Option<&str>, message: &str, statement: &str) -> BackendError {
    let cause = scrub(message, statement);
    let unknown = if code.is_none() {
        " (the server did not answer, so the role may exist; if it does, drop it before retrying)"
    } else {
        ""
    };
    BackendError::new(format!("creating the tenant role failed{unknown}: {cause}"))
}

/// `message` with every SCRAM verifier removed: each `SCRAM-SHA-256$...` token up to the next
/// quote or whitespace, and each base64 part of the verifier in `statement` wherever it appears.
pub(super) fn scrub(message: &str, statement: &str) -> String {
    const MARK: &str = "SCRAM-SHA-256$";
    let mut out = String::with_capacity(message.len());
    let mut rest = message;
    while let Some(at) = rest.find(MARK) {
        out.push_str(&rest[..at]);
        out.push_str("[redacted]");
        let tail = &rest[at..];
        let end = tail
            .find(|c: char| c == '\'' || c == '"' || c.is_whitespace())
            .unwrap_or(tail.len());
        rest = &tail[end..];
    }
    out.push_str(rest);
    for part in verifier_parts(statement) {
        out = out.replace(part, "[redacted]");
    }
    out
}

/// The salt, `StoredKey` and `ServerKey` of the verifier in `statement`, each at least 16
/// characters (shorter pieces, such as the iteration count, are not secret).
fn verifier_parts(statement: &str) -> Vec<&str> {
    let Some((_, after)) = statement.split_once("PASSWORD '") else {
        return Vec::new();
    };
    let verifier = after.split('\'').next().unwrap_or_default();
    verifier
        .split(['$', ':'])
        .filter(|part| part.len() >= 16)
        .collect()
}

fn fail(context: &str, cause: impl fmt::Display) -> BackendError {
    BackendError::new(format!("{context}: {cause}"))
}

#[cfg(all(test, feature = "sqlite"))]
mod replay_tests;
#[cfg(test)]
mod tests {
    use super::*;

    const STATEMENT: &str = "CREATE ROLE \"tr_a\" WITH LOGIN PASSWORD \
        'SCRAM-SHA-256$4096:c2FsdHNhbHRzYWx0c2FsdA==$U3RvcmVkS2V5U3RvcmVkS2V5:U2VydmVyS2V5U2VydmVyS2V5'";

    #[test]
    fn a_failed_create_role_says_when_the_role_may_exist() {
        let message = format!("connection reset running {STATEMENT}");
        let unknown = create_role_failed(None, &message, STATEMENT).to_string();
        assert!(unknown.contains("the role may exist"), "{unknown}");
        let refused = create_role_failed(Some("42710"), &message, STATEMENT).to_string();
        assert!(!refused.contains("may exist"), "{refused}");
        for text in [unknown, refused] {
            assert!(!text.contains("SCRAM-SHA-256$"), "{text}");
        }
    }

    #[test]
    fn scrub_removes_the_verifier_and_its_parts() {
        let message = format!("error near {STATEMENT}: role exists");
        let clean = scrub(&message, STATEMENT);
        assert!(!clean.contains("SCRAM-SHA-256$"), "{clean}");
        for part in [
            "c2FsdHNhbHRzYWx0c2FsdA==",
            "U3RvcmVkS2V5U3RvcmVkS2V5",
            "U2VydmVyS2V5U2VydmVyS2V5",
        ] {
            assert!(!clean.contains(part), "{clean}");
        }
        assert!(clean.contains("role exists"));
        let reformatted = "stored key U3RvcmVkS2V5U3RvcmVkS2V5 rejected";
        assert!(!scrub(reformatted, STATEMENT).contains("U3RvcmVkS2V5U3RvcmVkS2V5"));
        assert_eq!(scrub("plain error", STATEMENT), "plain error");
        assert_eq!(scrub("plain error", "no verifier"), "plain error");
    }
}
