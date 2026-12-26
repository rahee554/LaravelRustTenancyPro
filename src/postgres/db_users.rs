//! PostgreSQL for `tenant:db-users` ([`crate::db_users`]): two login roles per tenant
//! (`tr_<database>` and `tq_<database>`), because a PostgreSQL role has one password.
//!
//! A role this command makes, or takes over, carries the comment
//! `laravel-rust-tenancy-pro:<database>`. Passwords are generated here and sent only as SCRAM
//! verifiers (ADR-0010). Schema grants are given through the admin login connected to the tenant's
//! database, so it must be the login that runs the tenant migrations.

use laravel::config::database::{ConnectionConfig, Source};
use laravel::db::{self, Connection, Driver};

use super::connection::PostgresConnectionSettings;
use super::endpoint::split_pg_endpoint;
use super::manager::check_target;
use super::role::{PgRole, PgRoleSettings, tenant_role_name, tenant_role_twin};
use super::role_admin::RoleAdmin;
use super::role_provision::{create_role_named, revoke_and_drop};
use super::role_regrant::regrant;
use super::role_sql;
use crate::backend::{BackendError, BackendResult, BoxFuture};
use crate::database::endpoint::join_host_port;
use crate::db_users::{AccountTarget, DbAccounts, Found, Login, marker, try_login};
use crate::root_login::{self, Family};
use crate::secret::Secret;
use crate::tenant::{DatabaseName, Tenant, TenantDatabase, TenantStatus};

/// The PostgreSQL [`DbAccounts`]. Register it with
/// `app.instance(DbUsers::new(central, Arc::new(PostgresDbAccounts::new(..))))`.
#[derive(Debug)]
pub struct PostgresDbAccounts {
    admin: String,
    prefix: String,
    roles: PgRoleSettings,
    connections: PostgresConnectionSettings,
}

impl PostgresDbAccounts {
    /// `admin` is a registered PostgreSQL connection that may create roles (typed options, one
    /// server), `prefix` the tenant database prefix, `connections` what tenant connections use.
    pub fn new(
        admin: impl Into<String>,
        prefix: impl Into<String>,
        roles: PgRoleSettings,
        connections: PostgresConnectionSettings,
    ) -> Self {
        Self {
            admin: admin.into(),
            prefix: prefix.into(),
            roles,
            connections,
        }
    }

    /// These accounts with the admin login to use now (`src/root_login.rs`).
    async fn current(&self) -> BackendResult<Self> {
        let central = crate::request_path::central_name().await.map_err(|_| {
            BackendError::new("refusing: the central connection could not be looked up")
        })?;
        let admin = root_login::admin_connection(Family::Postgres, &central, &self.admin).await?;
        Ok(Self {
            admin,
            prefix: self.prefix.clone(),
            roles: self.roles.clone(),
            connections: self.connections,
        })
    }

    fn admin_config(&self) -> BackendResult<ConnectionConfig> {
        db::manager()
            .configuration(&self.admin)
            .map_err(|e| BackendError::new(format!("the admin connection is unavailable: {e}")))
    }

    /// The server admin connection, outside any transaction.
    fn server(&self) -> BackendResult<Connection> {
        let admin = db::connection(&super::hardened::admin_connection(&self.admin)?)
            .map_err(|e| BackendError::new(format!("the admin connection is unavailable: {e}")))?;
        if admin.driver() != Driver::Postgres {
            return Err(BackendError::new(
                "the admin connection is not a PostgreSQL connection",
            ));
        }
        Ok(admin.outside_transaction())
    }

    /// A new connection to `database` with the admin login. Close it after use.
    fn inside(&self, database: &DatabaseName) -> BackendResult<Connection> {
        let mut config = self.admin_config()?;
        let Source::Postgres(options) = config.source else {
            return Err(BackendError::new(
                "refusing: the admin connection needs typed PostgreSQL options, not a URL",
            ));
        };
        config.source = Source::Postgres(options.database(database.as_str()));
        db::manager().connect(config).map_err(|e| {
            BackendError::new(format!("opening the tenant database as admin failed: {e}"))
        })
    }

    /// The tenant's `host:port`, refused unless it is the admin connection's server.
    fn endpoint(&self, target: &AccountTarget) -> BackendResult<String> {
        let Source::Postgres(options) = self.admin_config()?.source else {
            return Err(BackendError::new(
                "refusing: the admin connection needs typed PostgreSQL options, not a URL",
            ));
        };
        let invalid =
            || BackendError::new("refusing: the tenant's database host or port is invalid");
        let (host, mut port) = match &target.host {
            Some(host) => split_pg_endpoint(host).map_err(|_| invalid())?,
            None => (options.host.as_str(), options.port),
        };
        if let Some(stored) = target.port {
            port = u16::try_from(stored)
                .ok()
                .filter(|p| *p != 0)
                .ok_or_else(invalid)?;
        }
        if !host.eq_ignore_ascii_case(&options.host) || port != options.port {
            return Err(BackendError::new(
                "refusing: the tenant's database server is not the admin connection's server",
            ));
        }
        join_host_port(host, port).map_err(|_| invalid())
    }
}

/// Whether `comment` is this database's mark, bare or with the proof of a create.
fn marked(comment: &str, database: &DatabaseName) -> bool {
    let base = marker(database);
    comment == base || super::comment_mark::has_proof(comment, &base)
}

fn role(account: &str) -> BackendResult<PgRole> {
    PgRole::new(account).map_err(|e| BackendError::new(format!("refusing the role name: {e}")))
}

impl DbAccounts for PostgresDbAccounts {
    fn names(&self, database: &DatabaseName) -> BackendResult<[String; 2]> {
        let refused = |e: super::PgIdentifierError| {
            BackendError::new(format!("refusing the database name: {e}"))
        };
        let first = tenant_role_name(database.as_str()).map_err(refused)?;
        let twin = tenant_role_twin(database.as_str()).map_err(refused)?;
        Ok([first.as_str().to_owned(), twin.as_str().to_owned()])
    }

    fn needs_user_host(&self) -> bool {
        false
    }

    fn new_user_host(&self) -> Option<String> {
        None
    }

    fn check<'a>(&'a self, target: &'a AccountTarget) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            let this = self.current().await?;
            target
                .check_engine(crate::pool::ConnectionEngine::Postgres)
                .await?;
            check_target(&this.prefix, target.database.as_str())?;
            this.server()?;
            this.endpoint(target).map(|_| ())
        })
    }

    fn find<'a>(
        &'a self,
        target: &'a AccountTarget,
        account: &'a str,
    ) -> BoxFuture<'a, BackendResult<Found>> {
        Box::pin(async move {
            let this = self.current().await?;
            let comment = this.server()?.role_comment(&role(account)?).await?;
            Ok(match comment {
                None => Found::Missing,
                Some(found) if marked(&found, &target.database) => Found::Ours,
                Some(_) => Found::Foreign,
            })
        })
    }

    fn login<'a>(
        &'a self,
        target: &'a AccountTarget,
        account: &'a str,
        password: &'a Secret,
    ) -> BoxFuture<'a, BackendResult<Login>> {
        Box::pin(async move {
            let this = self.current().await?;
            let tenant = Tenant {
                id: target.id.clone(),
                status: TenantStatus::Active,
                database: TenantDatabase::new(
                    this.endpoint(target)?,
                    target.database.clone(),
                    account,
                    password.clone(),
                ),
            };
            let config = this
                .connections
                .connection_config(&tenant, 1)
                .map_err(|e| BackendError::new(format!("refusing: {e}")))?;
            try_login(config).await
        })
    }

    fn create<'a>(
        &'a self,
        target: &'a AccountTarget,
        account: &'a str,
    ) -> BoxFuture<'a, BackendResult<Secret>> {
        Box::pin(async move {
            let this = self.current().await?;
            let database = target.database.as_str();
            let name = role(account)?;
            let server = this.server()?;
            let inside = this.inside(&target.database)?;
            let comment = marker(&target.database);
            let made = create_role_named(
                &server,
                &inside,
                database,
                name,
                Some(&comment),
                &this.roles,
            )
            .await;
            inside.close().await;
            made.map(|made| made.password)
        })
    }

    fn adopt<'a>(
        &'a self,
        target: &'a AccountTarget,
        account: &'a str,
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            let this = self.current().await?;
            let statement = role_sql::comment_role(&role(account)?, &marker(&target.database));
            this.server()?.execute(statement).await
        })
    }

    fn grant<'a>(
        &'a self,
        target: &'a AccountTarget,
        account: &'a str,
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            let this = self.current().await?;
            let database = target.database.as_str();
            let name = role(account)?;
            let server = this.server()?;
            let inside = this.inside(&target.database)?;
            let done = regrant(&server, &inside, database, &name, &this.roles).await;
            inside.close().await;
            done
        })
    }

    fn drop_account<'a>(
        &'a self,
        target: &'a AccountTarget,
        account: &'a str,
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            let this = self.current().await?;
            let name = role(account)?;
            let server = this.server()?;
            match server.role_comment(&name).await? {
                None => return Ok(()),
                Some(found) if marked(&found, &target.database) => {}
                Some(_) => {
                    return Err(BackendError::new(
                        "refusing: that role was not made by this command",
                    ));
                }
            }
            let inside = this.inside(&target.database)?;
            let done = revoke_and_drop(
                &server,
                Some(&inside),
                target.database.as_str(),
                &name,
                &this.roles,
            )
            .await;
            inside.close().await;
            done
        })
    }
}
