//! Backup and restore of one tenant's PostgreSQL database: the settings, and the `pg_dump` and
//! `pg_restore` calls. The order of the steps is in `ops::tenant_backup`.
//!
//! - Only the tenant's own database and one schema of it ([`PgBackup::schema`]) are read or written.
//! - The tools log in as the tenant's own login, from its record. `pg_restore` runs whatever an
//!   archive holds with that login's rights, so the server itself keeps a crafted archive out of
//!   every other database. A login that is a superuser, has another power over the whole server,
//!   owns or was given rights on another database, or is another tenant's login too, is refused for
//!   a restore.
//! - The password goes to the tools in a private `PGPASSFILE` ([`PassFile`]), never in an argument,
//!   an environment variable or a log line.

use std::fmt;
use std::sync::Arc;

use super::PostgresConnectionSettings;
use super::endpoint::split_pg_endpoint;
use super::identifier::{PgIdentifierError, validate_pg_identifier, validate_pg_schema};
use crate::ops::backup::{BackupError, BackupSettings, ToolCommand, plain};
use crate::secret::Secret;
use crate::tenant::TenantDatabase;

mod framework;
mod pass_file;
mod server;
mod sessions;
mod sql;
mod swap;
pub(crate) use framework::FrameworkServer;
pub(crate) use pass_file::PassFile;
#[cfg(test)]
pub(crate) use server::PgServer;
pub(crate) use server::{PgHolder, PgLock, PgLogin, PgState, PgTarget};
pub(crate) use swap::{KEPT_SCHEMA, Swap};

/// How tenant databases on PostgreSQL are backed up and restored.
#[derive(Clone)]
pub struct PgBackup {
    connection: PostgresConnectionSettings,
    schema: String,
    owner: Option<(String, Secret)>,
    /// The dump program (`TENANCY_PRO_PG_DUMP`).
    pub dump_program: String,
    /// The restore program (`TENANCY_PRO_PG_RESTORE`).
    pub restore_program: String,
    server: Arc<dyn server::PgServer>,
}

/// No password: the owner's name only.
impl fmt::Debug for PgBackup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgBackup")
            .field("schema", &self.schema)
            .field("owner", &self.owner.as_ref().map(|(name, _)| name))
            .field("dump_program", &self.dump_program)
            .field("restore_program", &self.restore_program)
            .finish_non_exhaustive()
    }
}

impl PgBackup {
    /// `pg_dump` and `pg_restore` from the search path, schema `public`, no separate owner.
    /// `connection` gives the TLS mode, which the tools use too.
    pub fn new(connection: PostgresConnectionSettings) -> Self {
        Self {
            connection,
            schema: "public".to_owned(),
            owner: None,
            dump_program: "pg_dump".to_owned(),
            restore_program: "pg_restore".to_owned(),
            server: Arc::new(FrameworkServer),
        }
    }

    /// The schema that holds the tenant's tables, instead of `public`.
    ///
    /// # Errors
    ///
    /// [`PgIdentifierError`] when `schema` breaks PostgreSQL's identifier rules, or is
    /// `tenancy_pro_before_restore`, which a restore uses for the earlier data and then drops.
    pub fn with_schema(mut self, schema: impl Into<String>) -> Result<Self, PgIdentifierError> {
        let schema = schema.into();
        validate_pg_schema(&schema)?;
        if schema.eq_ignore_ascii_case(KEPT_SCHEMA) {
            return Err(PgIdentifierError::ReservedSchema);
        }
        self.schema = schema;
        Ok(self)
    }

    /// The login that owns the tenant tables and runs their migrations, on the tenant's server.
    /// Needed for a restore when tenants have their own role
    /// ([`create_tenant_role`](super::PostgresDatabaseManager::create_tenant_role)), which may not
    /// create or drop a table: this login makes room for the restored tables and takes them over
    /// afterwards. It never runs `pg_restore`. It must not be a superuser, and it must be able to
    /// grant itself the tenant's role, as the login that created the role can.
    ///
    /// Stored functions accepted with `--allow-routines` belong to this login afterwards, and
    /// triggers run with its rights when it next changes the tables: accept them only from a backup
    /// you made yourself.
    #[must_use]
    pub fn with_owner(mut self, username: impl Into<String>, password: Secret) -> Self {
        self.owner = Some((username.into(), password));
        self
    }

    /// The schema that is dumped and restored.
    pub fn schema(&self) -> &str {
        &self.schema
    }

    #[cfg(test)]
    pub(crate) fn with_server(mut self, server: Arc<dyn server::PgServer>) -> Self {
        self.server = server;
        self
    }

    pub(crate) fn server(&self) -> &dyn server::PgServer {
        &*self.server
    }

    /// The tenant's database, logged in to as the tenant record says.
    pub(crate) fn tenant_target(&self, db: &TenantDatabase) -> PgTarget {
        PgTarget {
            db: db.clone(),
            settings: self.connection,
        }
    }

    /// The tenant's database, logged in to as the owner. `None` without one.
    pub(crate) fn owner_target(&self, db: &TenantDatabase) -> Option<PgTarget> {
        let (username, password) = self.owner.as_ref()?;
        let mut db = db.clone();
        db.username = username.clone();
        db.password = password.clone();
        Some(PgTarget {
            db,
            settings: self.connection,
        })
    }

    /// Who takes the lock of a run and moves the tables: the owner, or the tenant's login when there
    /// is no other. The archive runs as the tenant's login, which can end sessions of its own.
    pub(crate) fn acting_target(&self, db: &TenantDatabase) -> PgTarget {
        self.owner_target(db)
            .filter(|owner| owner.db.username != db.username)
            .unwrap_or_else(|| self.tenant_target(db))
    }

    /// The `pg_restore --list` call: the archive comes from stdin, its contents go to stdout. It
    /// connects to nothing.
    pub(crate) fn list_command(&self, settings: &BackupSettings) -> ToolCommand {
        ToolCommand {
            program: self.restore_program.clone(),
            args: vec!["--list".to_owned()],
            env: Vec::new(),
            client_password: None,
            timeout: settings.timeout,
            stop: None,
        }
    }

    /// The `pg_dump` call; the archive goes to stdout.
    pub(crate) fn dump_command(
        &self,
        settings: &BackupSettings,
        db: &TenantDatabase,
        pass: &PassFile,
        name: &str,
    ) -> Result<ToolCommand, BackupError> {
        // The schema is a pattern here. Quoted, it stands for exactly this name.
        let own = [
            "--format=custom".to_owned(),
            format!("--schema=\"{}\"", self.schema),
            // The mark is about the database, not its data: a restore writes it itself.
            format!(
                "--exclude-table=\"{}\".\"{}\"",
                self.schema,
                crate::identity::MARK_TABLE
            ),
        ];
        self.command(&self.dump_program, &own, settings, db, pass, name)
    }

    /// The `pg_restore` call; the archive comes from stdin. One transaction, ended by the first
    /// error, and no `--create`: it stays in the database it logs in to.
    pub(crate) fn restore_command(
        &self,
        settings: &BackupSettings,
        db: &TenantDatabase,
        pass: &PassFile,
        name: &str,
    ) -> Result<ToolCommand, BackupError> {
        let own = [
            "--single-transaction".to_owned(),
            "--exit-on-error".to_owned(),
            format!("--schema={}", self.schema),
        ];
        self.command(&self.restore_program, &own, settings, db, pass, name)
    }

    fn command(
        &self,
        program: &str,
        own: &[String],
        settings: &BackupSettings,
        db: &TenantDatabase,
        pass: &PassFile,
        name: &str,
    ) -> Result<ToolCommand, BackupError> {
        debug_assert!(plain(name, "-"));
        let (host, port) = endpoint(db)?;
        let mut args = own.to_vec();
        args.extend(
            [
                "--no-owner",
                "--no-privileges",
                "--no-tablespaces",
                "--no-publications",
                "--no-subscriptions",
                "--no-security-labels",
                "--no-password",
            ]
            .map(str::to_owned),
        );
        args.extend([
            format!("--host={host}"),
            format!("--port={port}"),
            format!("--username={}", db.username),
            // In the connection string, where they win over anything the environment says.
            format!(
                "--dbname=dbname='{}' sslmode='{}' application_name='{name}' connect_timeout='15'",
                db.name.as_str(),
                self.connection.ssl_mode.as_str()
            ),
        ]);
        Ok(ToolCommand {
            program: program.to_owned(),
            args,
            env: vec![("PGPASSFILE".to_owned(), Secret::new(pass.path_text()?))],
            client_password: None,
            timeout: settings.timeout,
            stop: None,
        })
    }
}

/// Host and port, with everything that reaches an argument checked. A validated database name has no
/// quote, so it cannot leave its place in the connection string.
pub(crate) fn endpoint(db: &TenantDatabase) -> Result<(&str, u16), BackupError> {
    validate_pg_identifier(db.name.as_str())
        .map_err(|_| BackupError::InvalidConnection("database name"))?;
    let (host, port) =
        split_pg_endpoint(&db.host).map_err(|_| BackupError::InvalidConnection("host"))?;
    if !plain(host, ".-_:") || host.starts_with('-') {
        return Err(BackupError::InvalidConnection("host"));
    }
    let user = &db.username;
    if user.is_empty() || user.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(BackupError::InvalidConnection("user"));
    }
    Ok((host, port))
}

/// Whether both use one login of one server. Two spellings of one host are not recognised; the
/// server is asked too (`PgLogin::other_grants`). A host that cannot be read counts as the same.
pub(crate) fn same_login(a: &TenantDatabase, b: &TenantDatabase) -> bool {
    if a.username != b.username {
        return false;
    }
    match (split_pg_endpoint(&a.host), split_pg_endpoint(&b.host)) {
        (Ok((host_a, port_a)), Ok((host_b, port_b))) => {
            port_a == port_b && host_a.eq_ignore_ascii_case(host_b)
        }
        _ => true,
    }
}

#[cfg(test)]
mod tests;
