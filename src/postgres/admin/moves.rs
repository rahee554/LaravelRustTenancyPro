//! A PostgreSQL server as the source and target of a move ([`crate::moves`]). The new database is
//! made as `tenant:create` makes one (ADR-0015): closed, marked, opened, and then a role of its own
//! that is checked to be alone.

use std::sync::Arc;

use laravel::config::database::ConnectionConfig;

use super::create::comment_on;
use super::mark::{self, Claim, DatabaseState};
use super::{PostgresAdminSettings, isolate, roles, server};
use crate::backend::{BackendError, BackendResult, BoxFuture};
use crate::db_users::marker;
use crate::moves::place::Place;
use crate::moves::server::{MoveServer, NewDatabase};
use crate::pool::ConnectionEngine;
use crate::postgres::comment_mark::with_proof;
use crate::postgres::manager::check_target;
use crate::postgres::role::{tenant_role_name, tenant_role_twin};
use crate::postgres::role_admin::RoleAdmin as _;
use crate::postgres::role_provision::create_role_named;
use crate::secret::Secret;
use crate::tenant::{DatabaseName, TenantDatabase, TenantId};

pub(super) struct PostgresMoveServer {
    pub(super) settings: Arc<PostgresAdminSettings>,
}

fn refused(text: &str) -> BackendError {
    BackendError::new(text)
}

fn no_role(_: crate::postgres::PgIdentifierError) -> BackendError {
    refused("refusing: the database name cannot make a role name")
}

impl PostgresMoveServer {
    fn allowed(&self, name: &DatabaseName) -> BackendResult<()> {
        let central = &self.settings.central_database;
        if name.as_str().eq_ignore_ascii_case(central) {
            return Err(refused("refusing: that is the central database"));
        }
        check_target(&self.settings.database_prefix, name.as_str())
    }

    async fn make(&self, new: &NewDatabase) -> BackendResult<()> {
        self.allowed(&new.name)?;
        let name = new.name.as_str();
        let comment = comment_on(name, &new.tenant, new.proof)?;
        let manager = server::manager(&self.settings)?;
        manager.create_closed(name, Some(new.proof)).await?;
        server::server(&self.settings)?
            .execute(comment)
            .await
            .map_err(|_| refused("marking the new database failed"))?;
        manager.open(name).await
    }

    async fn role(&self, new: &NewDatabase) -> BackendResult<Place> {
        let settings = &self.settings;
        self.allowed(&new.name)?;
        let name = new.name.as_str();
        let first = tenant_role_name(name).map_err(no_role)?;
        let twin = tenant_role_twin(name).map_err(no_role)?;
        let conn = server::server(settings)?;
        let inside = server::inside(settings, name)?;
        let mark = with_proof(&marker(&new.name), new.proof);
        let made = create_role_named(
            &conn,
            &inside,
            name,
            first.clone(),
            Some(&mark),
            &settings.roles,
        )
        .await;
        inside.close().await;
        let made = made.map_err(|_| {
            refused("creating the tenant role with limited rights failed (see ADR-0010)")
        })?;
        isolate::require_central_name(&settings.central_connection, &settings.central_database)
            .await?;
        isolate::verify(
            &conn,
            &isolate::Subject {
                database: name,
                role: &first,
                twin: &twin,
                prefix: &settings.database_prefix,
                central: &settings.central_database,
            },
        )
        .await?;
        Ok(Place {
            username: Some(made.role.as_str().to_owned()),
            password: Some(made.password.expose().to_owned()),
            ..self.planned(new)?
        })
    }

    /// Drops the database and its roles, only when they carry this package's mark for `tenant`.
    async fn remove(
        &self,
        tenant: &TenantId,
        name: &DatabaseName,
        claim: Claim,
    ) -> BackendResult<()> {
        self.allowed(name)?;
        let settings = &self.settings;
        let conn = server::server(settings)?;
        match mark::state_for(&conn, name.as_str(), tenant.as_str(), claim).await? {
            DatabaseState::Unmarked => {
                return Err(refused(
                    "refusing: the database does not carry this tenant's mark, so it is not dropped",
                ));
            }
            DatabaseState::Ours | DatabaseState::Unsealed => {
                roles::allow_signals(&conn, name, claim).await?;
                server::manager(settings)?.drop(name.as_str()).await?;
            }
            DatabaseState::Missing => {}
        }
        roles::remove_marked(&conn, None, name, claim, &settings.roles).await
    }
}

impl MoveServer for PostgresMoveServer {
    fn current(&self) -> BoxFuture<'_, BackendResult<Option<Arc<dyn MoveServer>>>> {
        Box::pin(async move {
            let settings = Arc::new(self.settings.with_stored_login().await?);
            Ok(Some(Arc::new(Self { settings }) as Arc<dyn MoveServer>))
        })
    }

    fn engine(&self) -> BackendResult<ConnectionEngine> {
        Ok(ConnectionEngine::Postgres)
    }

    fn prefix(&self) -> &str {
        &self.settings.database_prefix
    }

    fn planned(&self, new: &NewDatabase) -> BackendResult<Place> {
        Ok(Place {
            engine: Some(ConnectionEngine::Postgres.as_str().to_owned()),
            database: Some(new.name.as_str().to_owned()),
            host: Some(server::endpoint(&self.settings)?.stored()?),
            ..Place::default()
        })
    }

    fn ready<'a>(&'a self, new: &'a NewDatabase) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            self.allowed(&new.name)?;
            server::endpoint(&self.settings)?;
            let name = new.name.as_str();
            if server::manager(&self.settings)?.exists(name).await? {
                return Err(refused("refusing: the new database exists already"));
            }
            let conn = server::server(&self.settings)?;
            for role in [tenant_role_name(name), tenant_role_twin(name)] {
                if conn.role_exists(&role.map_err(no_role)?).await? {
                    return Err(refused("refusing: the new role exists already"));
                }
            }
            Ok(())
        })
    }

    fn create<'a>(&'a self, new: &'a NewDatabase) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(self.make(new))
    }

    fn filling(&self, new: &NewDatabase) -> BackendResult<ConnectionConfig> {
        self.allowed(&new.name)?;
        server::config_for(&self.settings, new.name.as_str())
    }

    fn login<'a>(&'a self, new: &'a NewDatabase) -> BoxFuture<'a, BackendResult<Place>> {
        Box::pin(self.role(new))
    }

    fn drop_new<'a>(&'a self, new: &'a NewDatabase) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(self.remove(&new.tenant, &new.name, Claim::Unfinished(Some(new.proof))))
    }

    fn holds(&self, place: &Place) -> bool {
        let (Ok(endpoint), Some(host)) = (server::endpoint(&self.settings), &place.host) else {
            return false;
        };
        endpoint.serves(host, place.port)
    }

    fn open(&self, place: &Place) -> BackendResult<TenantDatabase> {
        let (Some(user), Some(password)) = (&place.username, &place.password) else {
            return Err(refused("refusing: the tenant's record holds no login"));
        };
        Ok(TenantDatabase {
            host: server::endpoint(&self.settings)?.stored()?,
            name: place.name()?,
            username: user.clone(),
            password: Secret::new(password.as_str()),
            engine: Some(ConnectionEngine::Postgres),
        })
    }

    /// The administrator owns the tables, so it can lock them.
    fn reading(&self, place: &Place) -> BackendResult<Option<ConnectionConfig>> {
        let name = place.name()?;
        self.allowed(&name)?;
        server::config_for(&self.settings, name.as_str()).map(Some)
    }

    fn drop_kept<'a>(
        &'a self,
        tenant: &'a TenantId,
        place: &'a Place,
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            if !self.holds(place) {
                return Err(refused("refusing: that database is on another server"));
            }
            self.remove(tenant, &place.name()?, Claim::Finished).await
        })
    }
}
