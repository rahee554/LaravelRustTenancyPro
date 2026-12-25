//! Creating and dropping a tenant's PostgreSQL login role (PG-ROLE-001, ADR-0010).
//!
//! Fail closed, as the MySQL per-tenant user (ADR-0005): a role of the generated name that already
//! exists is refused before anything is made; a failed `CREATE ROLE` is never followed by a drop
//! (after a lost connection the role may exist, and the error says so); after it succeeds, any
//! failed grant revokes what was granted and drops the role again, and the error says whether that
//! worked. The same undo runs when the catalog, read back after the grants,
//! shows the role can still create objects or temporary tables (a `REVOKE` the admin may not make
//! is only a warning). A drop removes only the stored role, and only when it is the role
//! generated for that database; any other stored name is refused before a statement is sent.

use laravel::db::{Connection, Driver};

use super::manager::{PostgresDatabaseManager, check_target};
use super::role::{PgRole, PgRoleSettings, ProvisionedRole, tenant_role_name, tenant_role_twin};
use super::role_admin::RoleAdmin;
use super::{role_sql, scram};
use crate::backend::{BackendError, BackendResult};
use crate::secret::Secret;

impl PostgresDatabaseManager {
    /// Creates `database`'s login role (`tr_<database>`), grants it `CONNECT` on that database
    /// and data access in one schema, and returns the role with its generated password. Off
    /// unless called; the database must already exist (made by [`create`](Self::create)).
    ///
    /// `tenant_db` is an admin connection to `database` itself, logged in as the role that owns
    /// the tenant's tables and runs its migrations: schema grants and default privileges can only
    /// be given there. It is checked to be on `database` before anything is sent.
    ///
    /// Store [`ProvisionedRole::role`] and [`ProvisionedRole::password`] as the tenant's database
    /// user and password. The admin role needs `CREATEROLE` on the server.
    ///
    /// # Errors
    ///
    /// [`BackendError`] when the name is refused, the manager has a
    /// [`with_connect_role`](Self::with_connect_role) (the two do not combine), the role already
    /// exists, `tenant_db` is not a PostgreSQL connection on `database`, a statement fails, or the
    /// role can still create objects in its schema or `public` or temporary tables after the
    /// grants (everything made is undone in the last three cases).
    pub async fn create_tenant_role(
        &self,
        database: &str,
        tenant_db: &Connection,
        settings: &PgRoleSettings,
    ) -> BackendResult<ProvisionedRole> {
        check_target(self.prefix(), database)?;
        if self.connect_role().is_some() {
            return Err(BackendError::new(
                "refusing: per-tenant roles cannot be combined with a shared connect role \
                 (with_connect_role), which keeps CONNECT and TEMPORARY on every tenant database",
            ));
        }
        let tenant_db = tenant_connection(tenant_db)?;
        create_tenant_role(self.admin(), &tenant_db, database, settings).await
    }

    /// Drops the role [`create_tenant_role`](Self::create_tenant_role) made for `database`.
    /// `stored_role` is the user stored with the tenant; it must be exactly the role generated
    /// for `database`, otherwise nothing is sent.
    ///
    /// Pass `tenant_db` (an admin connection to `database`) while the database still exists, so
    /// the role's privileges there are revoked first; pass `None` once the database has been
    /// dropped (its privileges went with it). Dropping a role that is already gone succeeds.
    ///
    /// # Errors
    ///
    /// [`BackendError`] when the stored name is not the generated role, `tenant_db` is on another
    /// database, or a statement fails (the error names the role left behind). It also returns an
    /// error when a revoke failed although the role was dropped; the error then says so, and the
    /// role is gone.
    pub async fn drop_tenant_role(
        &self,
        database: &str,
        stored_role: &str,
        tenant_db: Option<&Connection>,
        settings: &PgRoleSettings,
    ) -> BackendResult<()> {
        check_target(self.prefix(), database)?;
        let tenant_db = tenant_db.map(tenant_connection).transpose()?;
        drop_tenant_role(
            self.admin(),
            tenant_db.as_ref(),
            database,
            stored_role,
            settings,
        )
        .await
    }
}

/// The tenant database connection, checked to be PostgreSQL and kept outside any transaction
/// open on it, so a rollback there cannot undo a grant.
fn tenant_connection(connection: &Connection) -> BackendResult<Connection> {
    if connection.driver() != Driver::Postgres {
        return Err(BackendError::new(
            "the tenant database connection is not a PostgreSQL connection",
        ));
    }
    Ok(connection.clone().outside_transaction())
}

/// The create, over any [`RoleAdmin`]: `server` is the admin connection, `tenant_db` the admin
/// connection to the tenant database.
pub(super) async fn create_tenant_role(
    server: &impl RoleAdmin,
    tenant_db: &impl RoleAdmin,
    database: &str,
    settings: &PgRoleSettings,
) -> BackendResult<ProvisionedRole> {
    // Every statement is built before anything is sent, so a refused name sends nothing.
    let role = tenant_role_name(database).map_err(|e| refused(&e))?;
    create_role_named(server, tenant_db, database, role, None, settings).await
}

/// [`create_tenant_role`] for a given role name. `comment` is set on the role in the same
/// transaction as `CREATE ROLE` (`tenant:db-users`' mark).
pub(super) async fn create_role_named(
    server: &impl RoleAdmin,
    tenant_db: &impl RoleAdmin,
    database: &str,
    role: PgRole,
    comment: Option<&str>,
    settings: &PgRoleSettings,
) -> BackendResult<ProvisionedRole> {
    let connect = role_sql::grant_connect(database, &role).map_err(|e| refused(&e))?;
    let grants = role_sql::schema_grants(settings.schema(), &role).map_err(|e| refused(&e))?;
    ensure_on(tenant_db, database).await?;
    if server.role_exists(&role).await? {
        return Err(BackendError::new(format!(
            "refusing: the role `{role}` already exists; it may hold privileges from an earlier \
             tenant, so drop it by hand and retry"
        )));
    }
    let password = scram::new_password()?;
    let verifier = scram::verifier(&password)?;
    let mut statement = role_sql::create_role(&role, &verifier, settings.connection_limit());
    if let Some(comment) = comment {
        statement = Secret::new(format!(
            "{}; {}",
            statement.expose(),
            role_sql::comment_role(&role, comment)
        ));
    }
    server.create_role(statement).await?;
    if let Err(e) = server.execute(connect).await {
        let cause = format!("granting CONNECT to the tenant role failed: {e}");
        return Err(undo(server, tenant_db, database, &role, settings, &cause).await);
    }
    for grant in grants {
        if let Err(e) = tenant_db.execute(grant).await {
            let cause = format!("granting schema privileges to the tenant role failed: {e}");
            return Err(undo(server, tenant_db, database, &role, settings, &cause).await);
        }
    }
    if let Err(cause) = verify_withheld(tenant_db, database, &role, settings).await {
        return Err(undo(server, tenant_db, database, &role, settings, &cause).await);
    }
    Ok(ProvisionedRole { role, password })
}

/// Reads back, one privilege per lookup, that the new role holds none of [`role_sql::forbidden`].
/// A `REVOKE` the admin may not make only warns, so success of the statements proves nothing.
/// `Err` is a fixed cause (no server text past the framework's error, no credential).
pub(super) async fn verify_withheld(
    tenant_db: &impl RoleAdmin,
    database: &str,
    role: &PgRole,
    settings: &PgRoleSettings,
) -> Result<(), String> {
    for check in role_sql::forbidden(database, settings.schema()) {
        match tenant_db.holds(check.sql, role, &check.object).await {
            Ok(false) => {}
            Ok(true) => {
                return Err(format!(
                    "refusing: the tenant role still holds {} after the grants (PUBLIC keeps it \
                     and the admin could not revoke it, as on PostgreSQL 14 and older when the \
                     admin does not own the schema; see ADR-0010)",
                    check.what
                ));
            }
            Err(e) => return Err(format!("checking the tenant role's privileges failed: {e}")),
        }
    }
    Ok(())
}

/// Revokes and drops the role just made, and reports `cause` with the outcome.
async fn undo(
    server: &impl RoleAdmin,
    tenant_db: &impl RoleAdmin,
    database: &str,
    role: &PgRole,
    settings: &PgRoleSettings,
    cause: &str,
) -> BackendError {
    let left = match revoke_and_drop(server, Some(tenant_db), database, role, settings).await {
        Ok(()) => "the new role was dropped again".to_owned(),
        Err(e) => format!("the rollback reported: {e}"),
    };
    BackendError::new(format!("{cause} ({left})"))
}

/// The drop, over any [`RoleAdmin`]. `tenant_db` is `None` once the database is gone.
pub(super) async fn drop_tenant_role<A: RoleAdmin>(
    server: &A,
    tenant_db: Option<&A>,
    database: &str,
    stored_role: &str,
    settings: &PgRoleSettings,
) -> BackendResult<()> {
    let role = stored_generated_role(database, stored_role)?;
    if let Some(tenant_db) = tenant_db {
        ensure_on(tenant_db, database).await?;
    }
    if server.role_exists(&role).await? {
        revoke_and_drop(server, tenant_db, database, &role, settings).await?;
    }
    // The other name of a rotated tenant (`tenant:db-users`), only when it carries the mark.
    let other = twin_of(database, &role)?;
    let base = role_comment(database);
    let found = server.role_comment(&other).await?;
    if found.is_some_and(|c| c == base || super::comment_mark::has_proof(&c, &base)) {
        revoke_and_drop(server, tenant_db, database, &other, settings).await?;
    }
    Ok(())
}

/// The mark `tenant:db-users` puts on the roles it manages.
fn role_comment(database: &str) -> String {
    format!("laravel-rust-tenancy-pro:{database}")
}

/// The other of `database`'s two role names.
fn twin_of(database: &str, role: &PgRole) -> BackendResult<PgRole> {
    let first = tenant_role_name(database).map_err(|e| refused(&e))?;
    if *role == first {
        tenant_role_twin(database).map_err(|e| refused(&e))
    } else {
        Ok(first)
    }
}

/// The stored role, only when it is exactly one of the two roles generated for `database`. A stored name
/// that is not a valid role, or names any other role (another tenant's included), is refused.
pub(super) fn stored_generated_role(database: &str, stored: &str) -> BackendResult<PgRole> {
    let stored = PgRole::new(stored)
        .map_err(|_| BackendError::new("refusing: the stored tenant role name is invalid"))?;
    let generated = tenant_role_name(database).map_err(|e| refused(&e))?;
    if stored == generated {
        return Ok(generated);
    }
    let twin = tenant_role_twin(database).map_err(|e| refused(&e))?;
    if stored != twin {
        return Err(BackendError::new(
            "refusing: the stored role is not the role generated for this database",
        ));
    }
    Ok(twin)
}

/// Revokes the role's privileges in the tenant database (when it still exists) and on the
/// database, then `DROP ROLE IF EXISTS`. Every revoke is attempted and the drop is always
/// attempted, even after a revoke failed. If the drop succeeds, the first revoke error is
/// returned (the role is gone). If the drop fails, the error names the role and carries the drop
/// error and the first revoke error.
pub(super) async fn revoke_and_drop<A: RoleAdmin, T: RoleAdmin>(
    server: &A,
    tenant_db: Option<&T>,
    database: &str,
    role: &PgRole,
    settings: &PgRoleSettings,
) -> BackendResult<()> {
    let mut first_revoke: Option<BackendError> = None;
    if let Some(tenant_db) = tenant_db {
        let revokes = role_sql::schema_revokes(settings.schema(), role).map_err(|e| refused(&e))?;
        for revoke in revokes {
            if let Err(e) = tenant_db.execute(revoke).await {
                first_revoke.get_or_insert(e);
            }
        }
        let revoke = role_sql::revoke_database(database, role).map_err(|e| refused(&e))?;
        if let Err(e) = server.execute(revoke).await {
            first_revoke.get_or_insert(e);
        }
    }
    match server.execute(role_sql::drop_role(role)).await {
        Ok(()) => first_revoke.map_or(Ok(()), |e| {
            Err(BackendError::new(format!(
                "revoking the privileges of the tenant role `{role}` failed, but the role was \
                 dropped: {e}"
            )))
        }),
        Err(drop_error) => Err(BackendError::new(match first_revoke {
            Some(revoke_error) => format!(
                "dropping the tenant role `{role}` failed; it was left behind: {drop_error}; \
                 the first privilege revoke also failed: {revoke_error}"
            ),
            None => format!(
                "dropping the tenant role `{role}` failed; it was left behind: {drop_error}"
            ),
        })),
    }
}

/// Refuses a tenant connection that is not on `database`: grants through it would go to another
/// tenant's tables.
pub(super) async fn ensure_on(tenant_db: &impl RoleAdmin, database: &str) -> BackendResult<()> {
    if tenant_db.current_database().await? != database {
        return Err(BackendError::new(
            "refusing: the tenant database connection is on another database",
        ));
    }
    Ok(())
}

fn refused(cause: &dyn std::fmt::Display) -> BackendError {
    BackendError::new(format!("refusing the tenant role: {cause}"))
}
