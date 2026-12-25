//! Per-tenant database users (ISO-DBUSER-001, ADR-0005): create, limit, drop.
//!
//! Fail closed: once `CREATE USER` has succeeded, every later failure (no password returned, a
//! password shorter than [`MIN_GENERATED_PASSWORD`], the `GRANT`) drops the new account again, and
//! the error says whether that worked. A `CREATE USER` the server rejects makes nothing (MySQL 8
//! account statements are atomic).
//!
//! The framework runs a query again on a new connection when the connection is lost, except inside a
//! transaction. A second `CREATE USER` would report "already exists" for the account the first one
//! made, so it runs in a transaction. If its reply is lost, the account may exist with a password
//! nobody has; the next create refuses it and asks for it to be dropped by hand.

use laravel::db::{self, AssertSqlSafe, Connection, DatabaseError, Driver};

use crate::backend::{BackendError, BackendResult};
use crate::secret::Secret;
use crate::tenant::DatabaseName;

use super::account::{DbHost, DbUser, tenant_user_name};
use super::central::fail;
use super::settings::DbUserSettings;
use super::sql;

/// The shortest server-generated password accepted: MySQL's default
/// `generated_random_password_length`. A server configured lower is refused.
pub(super) const MIN_GENERATED_PASSWORD: usize = 20;

/// The fixed refusal on MariaDB, which has no `CREATE USER ... IDENTIFIED BY RANDOM PASSWORD`. It
/// is returned before any write in tenant create: `reserve` checks it before the tenant row, the
/// database or any migration; `create_limited_user` checks it again as a backstop (owner decision:
/// option C). It carries no secret and no SQL text.
pub(super) const MARIADB_REFUSAL: &str = "per-tenant DB users need MySQL 8.0.18+";

/// A user created for one tenant database. The password is a [`Secret`], redacted in `Debug`.
#[derive(Debug, Clone)]
pub struct ProvisionedUser {
    /// The account name.
    pub user: DbUser,
    /// The account host.
    pub host: DbHost,
    /// The generated password. Store it with the tenant record; never log it.
    pub password: Secret,
}

/// The existence check behind the M2 refusal. It matches the user name only, never the host, so an
/// account of that name at any host counts.
pub(super) const USER_EXISTS_SQL: &str = "SELECT 1 FROM mysql.user WHERE User = ? LIMIT 1";

/// The admin statements [`create_limited_user`], [`drop_user`] and `tenant:drop` run. The admin
/// [`Connection`] implements it; the unit tests use a recorder, so the statements and the rollback
/// order are tested without a server.
pub(super) trait AccountAdmin {
    /// Whether the server is MariaDB. Runs a read-only probe, never a statement that changes data.
    async fn is_mariadb(&self) -> BackendResult<bool>;
    /// Whether an account with this user name exists on any host.
    async fn user_exists(&self, user: &DbUser) -> BackendResult<bool>;
    /// Runs a `CREATE USER ... IDENTIFIED BY RANDOM PASSWORD`, at most once. `Err`: the statement
    /// failed (the account exists only if the server's reply was lost). `Ok(None)`: the account
    /// exists but no password could be read back.
    async fn create_user(&self, sql: String) -> BackendResult<Option<Secret>>;
    /// Runs one admin statement (`GRANT`, `DROP USER`, `DROP DATABASE`).
    async fn execute(&self, sql: String) -> BackendResult<()>;
    /// The hosts where `user` carries `tenant:db-users`' mark for `database`, so `tenant:drop`
    /// removes them too. None by default.
    async fn owned_hosts(
        &self,
        _user: &DbUser,
        _database: &DatabaseName,
    ) -> BackendResult<Vec<DbHost>> {
        Ok(Vec::new())
    }
}

impl AccountAdmin for Connection {
    /// The driver says MariaDB, or the server reports it. A MySQL driver can reach a MariaDB server,
    /// so the version text is checked as well. A failed probe is an error, never a guess.
    async fn is_mariadb(&self) -> BackendResult<bool> {
        if self.driver() == Driver::MariaDb {
            return Ok(true);
        }
        let version = self
            .query("SELECT VERSION()")
            .use_write_connection()
            .scalar::<String>()
            .await
            .map_err(|e| fail("checking the database server version failed", e))?;
        // An empty result is not MySQL: the server did not say, so the answer is an error.
        let version = version
            .ok_or_else(|| BackendError::new("the database server did not report its version"))?;
        Ok(version.contains("MariaDB"))
    }

    /// Needs `SELECT` on `mysql.user` for the admin connection (security review M2).
    async fn user_exists(&self, user: &DbUser) -> BackendResult<bool> {
        self.query(USER_EXISTS_SQL)
            .bind(user.as_str())
            .use_write_connection()
            .scalar::<i64>()
            .await
            .map(|found| found.is_some())
            .map_err(|e| {
                fail("checking for an existing database user failed (the admin connection needs SELECT on mysql.user)", e)
            })
    }

    async fn create_user(&self, sql: String) -> BackendResult<Option<Secret>> {
        // In a transaction only so the framework never replays it (see the module docs).
        let row = self
            .transaction(async |tx| tx.query(AssertSqlSafe(sql.as_str())).select_one().await)
            .await
            .map_err(|e| fail("creating the tenant database user failed", e))?;
        // MySQL returns `user`, `host`, `generated password` (and, from 8.0.27, `auth_factor`).
        Ok(row
            .and_then(|row| row.try_get::<String>("generated password").ok())
            .map(Secret::new))
    }

    async fn execute(&self, sql: String) -> BackendResult<()> {
        self.query(AssertSqlSafe(sql))
            .statement()
            .await
            .map(|_| ())
            .map_err(|e| fail("an admin statement failed", e))
    }

    /// MariaDB and MySQL before 8.0.21 have no account comments, so no account of theirs is marked.
    async fn owned_hosts(
        &self,
        user: &DbUser,
        database: &DatabaseName,
    ) -> BackendResult<Vec<DbHost>> {
        if self.is_mariadb().await? {
            return Ok(Vec::new());
        }
        marked_hosts(self, user, database)
            .await
            .map(|(_, hosts)| hosts)
    }
}

/// How many accounts are named `user`, and the hosts of those `tenant:db-users` marked for
/// `database` (`information_schema.USER_ATTRIBUTES`, MySQL 8.0.21). A server without that table
/// has no marked account.
pub(super) async fn marked_hosts(
    admin: &Connection,
    user: &DbUser,
    database: &DatabaseName,
) -> BackendResult<(usize, Vec<DbHost>)> {
    let read = |e: laravel::Error| fail("reading the database accounts failed", e);
    let rows = admin
        .query(
            "SELECT CAST(HOST AS CHAR) AS host, \
             CAST(COALESCE(ATTRIBUTE->>'$.comment', '') AS CHAR) AS note \
             FROM information_schema.USER_ATTRIBUTES WHERE USER = ?",
        )
        .bind(user.as_str())
        .use_write_connection()
        .select()
        .await;
    let rows = match rows {
        Ok(rows) => rows,
        // ER_UNKNOWN_TABLE: before MySQL 8.0.21.
        Err(e)
            if e.downcast_ref::<DatabaseError>()
                .and_then(DatabaseError::as_server_error)
                .is_some_and(|s| s.mysql_errno == Some(1109)) =>
        {
            return Ok((0, Vec::new()));
        }
        Err(e) => return Err(read(e)),
    };
    let marker = crate::db_users::marker(database);
    let mut hosts = Vec::new();
    for row in &rows {
        if row.try_get::<String>("note").map_err(read)? == marker {
            let host: String = row.try_get("host").map_err(read)?;
            hosts.push(
                DbHost::new(host)
                    .map_err(|e| fail("a database account has an unexpected host", e))?,
            );
        }
    }
    Ok((rows.len(), hosts))
}

/// An unregistered connection built from a registered one's own configuration. Using a fresh
/// connection keeps DDL out of any transaction open on the registered connection, because queries
/// on one connection join its open transaction (framework `Connection::transaction`).
pub(super) fn detached(name: &str) -> BackendResult<Connection> {
    let manager = db::manager();
    let config = manager
        .configuration(name)
        .map_err(|e| fail("admin database connection is unavailable", e))?;
    manager
        .connect(config)
        .map_err(|e| fail("opening the admin database connection failed", e))
}

/// Creates the tenant's user and grants it `ALL PRIVILEGES` on its own database only.
///
/// Refuses when an account of that name exists on any host: an orphan `u_<db>` left by an earlier
/// tenant may hold grants on a database of the same name, and its password is unknown, so a new
/// tenant never adopts it (security review M2). A retry after a rolled-back create succeeds,
/// because the rollback drops the account.
///
/// The password is generated by the server (`IDENTIFIED BY RANDOM PASSWORD`, a CSPRNG) and read
/// from the statement's result, so it is never in SQL text, argv or logs.
pub(super) async fn create_limited_user(
    admin: &impl AccountAdmin,
    database: &DatabaseName,
    settings: &DbUserSettings,
) -> BackendResult<ProvisionedUser> {
    refuse_mariadb(admin).await?;
    let user = tenant_user_name(database);
    let host = settings.host.clone();
    if admin.user_exists(&user).await? {
        return Err(BackendError::new(format!(
            "refusing: the database user `{name}` already exists on some host; drop every \
             `{name}`@host account by hand (it may hold grants from an earlier tenant) and retry",
            name = user.as_str()
        )));
    }
    let create = sql::create_user_random_password(&user, &host, settings.max_user_connections);
    let password = match admin.create_user(create).await? {
        Some(p) if p.expose().chars().count() >= MIN_GENERATED_PASSWORD => p,
        Some(_) => {
            let cause = format!(
                "the server generated a password shorter than {MIN_GENERATED_PASSWORD} \
                 characters; raise generated_random_password_length"
            );
            return Err(undo(admin, &user, &host, &cause).await);
        }
        None => {
            let cause = "the server did not return the new user's generated password";
            return Err(undo(admin, &user, &host, cause).await);
        }
    };
    let grant = sql::grant_own_database(database, &user, &host);
    if let Err(e) = admin.execute(grant).await {
        let cause = format!("granting the tenant database user failed: {e}");
        return Err(undo(admin, &user, &host, &cause).await);
    }
    Ok(ProvisionedUser {
        user,
        host,
        password,
    })
}

/// The MariaDB refusal (ADR-0005 amendment). A failed probe is an error, so the refusal never
/// depends on a guess. Called by `reserve` before any write and by `create_limited_user` too.
pub(super) async fn refuse_mariadb(admin: &impl AccountAdmin) -> BackendResult<()> {
    if admin.is_mariadb().await? {
        return Err(BackendError::new(MARIADB_REFUSAL));
    }
    Ok(())
}

/// Drops the account just made and reports `cause` with the outcome of that drop.
async fn undo(
    admin: &impl AccountAdmin,
    user: &DbUser,
    host: &DbHost,
    cause: &str,
) -> BackendError {
    let left = match drop_user(admin, user, host).await {
        Ok(()) => "the new user was dropped again".to_owned(),
        Err(_) => format!(
            "the new user `{}` was left behind and must be dropped by hand",
            user.as_str()
        ),
    };
    BackendError::new(format!("{cause} ({left})"))
}

/// `DROP USER IF EXISTS`.
pub(super) async fn drop_user(
    admin: &impl AccountAdmin,
    user: &DbUser,
    host: &DbHost,
) -> BackendResult<()> {
    admin
        .execute(sql::drop_user(user, host))
        .await
        .map_err(|e| fail("dropping the tenant database user failed", e))
}

#[cfg(all(test, feature = "sqlite"))]
mod replay_tests;
#[cfg(test)]
mod tests;
