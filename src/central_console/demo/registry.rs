//! The demo's tenant registry: a SQLite file of its own, behind the crate's normal traits. The
//! resolver, the queue worker, the commands and the console all read the tenants through it.

use std::fmt::Display;
use std::sync::Arc;

use laravel::db::{self, Connection, Migrations};
use laravel_database::db::migrations::MigrationsInternals as _;

use super::open::DemoState;
use super::roster::{CENTRAL_DATABASE, CONNECTION, Member, member};
use super::schema;
use crate::backend::{BackendError, BackendResult, BoxFuture, TenancyBackend};
use crate::central_console::directory::{ConsoleDirectory, ConsoleTenant};
use crate::domain::Domain;
use crate::ops::admin::{TenantAdmin, TenantSummary};
use crate::ops::backup::TenantConnections;
use crate::plan::Target;
use crate::queue::TenantLoader;
use crate::tenant::{DatabaseName, Tenant, TenantDatabase, TenantId, TenantStatus};

/// The registry; cloning it shares the demo's state.
#[derive(Clone)]
pub(super) struct DemoRegistry(pub(super) Arc<DemoState>);

fn failed(error: impl Display) -> BackendError {
    BackendError::new(error.to_string())
}

pub(super) fn central() -> laravel::Result<Connection> {
    db::connection(CONNECTION)
}

fn open() -> BackendResult<Connection> {
    central().map_err(failed)
}

impl DemoRegistry {
    /// The member and status of a registered tenant. A row that does not name the member's own
    /// database is refused, so the registry can never point the demo at another one.
    async fn row(&self, id: &str) -> BackendResult<Option<(Member, TenantStatus)>> {
        let conn = open()?;
        let row = db::query!(conn, "SELECT status, database FROM tenants WHERE id = {id}")
            .select_one()
            .await
            .map_err(failed)?;
        let Some(row) = row else { return Ok(None) };
        let member = member(id).ok_or_else(|| failed("not a tenant of the demo"))?;
        let name: Option<String> = row.try_get("database").map_err(failed)?;
        if name.as_deref() != Some(member.database.as_str()) {
            return Err(failed(
                "the registry names another database than the demo's",
            ));
        }
        let status: String = row.try_get("status").map_err(failed)?;
        Ok(Some((member, status.parse().map_err(failed)?)))
    }

    fn database(&self, member: &Member) -> BackendResult<TenantDatabase> {
        let database = self.0.database_of(member);
        database.ok_or_else(|| failed("this tenant's database server is not configured"))
    }

    /// The target's connection and what it should have. The connection is the caller's to close
    /// for a tenant; the registry's own stays open.
    async fn target(&self, target: &Target) -> BackendResult<(Connection, Migrations, bool)> {
        let Target::Tenant(id) = target else {
            return Ok((open()?, schema::central(), false));
        };
        let known = self.row(id).await?;
        let (member, _) = known.ok_or_else(|| failed("unknown tenant"))?;
        let conn = self.0.open(&member).map_err(failed)?;
        Ok((conn, schema::all(), true))
    }
}

fn names(set: &Migrations) -> Vec<String> {
    set.by_name()
        .keys()
        .map(|name| (*name).to_owned())
        .collect()
}

impl TenancyBackend for DemoRegistry {
    fn tenant_for_domain<'a>(
        &'a self,
        domain: &'a Domain,
    ) -> BoxFuture<'a, BackendResult<Option<String>>> {
        Box::pin(async move {
            let conn = open()?;
            let host = domain.as_str();
            db::query!(conn, "SELECT tenant_id FROM domains WHERE domain = {host}")
                .scalar::<String>()
                .await
                .map_err(failed)
        })
    }

    fn tenant_ids(&self) -> BoxFuture<'_, BackendResult<Vec<String>>> {
        Box::pin(async move {
            let conn = open()?;
            let rows = conn
                .query("SELECT id FROM tenants ORDER BY id")
                .select()
                .await;
            let rows = rows.map_err(failed)?;
            rows.iter()
                .map(|r| r.try_get("id").map_err(failed))
                .collect()
        })
    }

    fn expected_migrations<'a>(
        &'a self,
        target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async move {
            Ok(names(&match target {
                Target::Tenant(_) => schema::all(),
                _ => schema::central(),
            }))
        })
    }

    fn recorded_migrations<'a>(
        &'a self,
        target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async move {
            let (conn, set, close) = self.target(target).await?;
            let ran = schema::ran(&conn, &set).await;
            if close {
                conn.close().await;
            }
            ran.map_err(failed)
        })
    }

    fn pending_seeders<'a>(
        &'a self,
        _target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn apply_migrations<'a>(
        &'a self,
        target: &'a Target,
        pending: &'a [String],
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            let (conn, set, close) = self.target(target).await?;
            let known = names(&set);
            let done = if pending.iter().all(|name| known.contains(name)) {
                schema::run(&conn, &set).await.map(drop).map_err(failed)
            } else {
                Err(failed("a requested migration is not one of the demo's"))
            };
            if close {
                conn.close().await;
            }
            done
        })
    }
}

impl TenantLoader for DemoRegistry {
    fn load<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, BackendError>> {
        Box::pin(async move {
            let Some((member, status)) = self.row(id.as_str()).await? else {
                return Ok(None);
            };
            Ok(Some(Tenant {
                database: self.database(&member)?,
                id: member.id,
                status,
            }))
        })
    }
}

impl TenantConnections for DemoRegistry {
    fn connection<'a>(
        &'a self,
        tenant_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<TenantDatabase>, BackendError>> {
        Box::pin(async move {
            let row = self.row(tenant_id).await?;
            row.map(|(member, _)| self.database(&member)).transpose()
        })
    }
}

impl TenantAdmin for DemoRegistry {
    fn central_database(&self) -> &str {
        CENTRAL_DATABASE
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<TenantSummary>, BackendError>> {
        Box::pin(async move {
            let mut out = Vec::new();
            for id in self.tenant_ids().await? {
                if let Some((member, status)) = self.row(&id).await? {
                    out.push(TenantSummary {
                        host: self.database(&member)?.host,
                        domains: vec![member.host],
                        id: member.id,
                        status,
                        database: member.database,
                    });
                }
            }
            Ok(out)
        })
    }

    fn find<'a>(
        &'a self,
        id: &'a TenantId,
    ) -> BoxFuture<'a, Result<Option<TenantSummary>, BackendError>> {
        Box::pin(async move { Ok(self.list().await?.into_iter().find(|t| t.id == *id)) })
    }

    fn drop_tenant<'a>(
        &'a self,
        id: &'a TenantId,
        database: &'a DatabaseName,
    ) -> BoxFuture<'a, Result<bool, BackendError>> {
        Box::pin(async move {
            let Some((member, status)) = self.row(id.as_str()).await? else {
                return Ok(false);
            };
            if status.is_servable() {
                return Err(failed("the tenant is active"));
            }
            if member.database != *database {
                return Err(failed("the tenant record names another database"));
            }
            let dropped = super::drop::database(&self.0, &member).await;
            dropped.map_err(|e| failed(format!("dropping the database failed: {e}")))?;
            let conn = open()?;
            let id = id.as_str();
            let gone = db::query!(
                conn,
                "DELETE FROM tenants WHERE id = {id} AND status <> 'active'"
            )
            .delete()
            .await;
            Ok(gone.map_err(|e| failed(format!("removing the record failed: {e}")))? > 0)
        })
    }
}

impl ConsoleDirectory for DemoRegistry {
    fn tenants(&self) -> BoxFuture<'_, laravel::Result<Vec<ConsoleTenant>>> {
        Box::pin(async move {
            let rows = central()?
                .query("SELECT id, status FROM tenants ORDER BY id")
                .select()
                .await?;
            let mut out = Vec::with_capacity(rows.len());
            for row in &rows {
                let id: String = row.try_get("id")?;
                let Some(member) = member(&id) else { continue };
                out.push(ConsoleTenant {
                    host: member.host,
                    engine: member.engine,
                    status: row.try_get("status")?,
                    database: member.database.as_str().to_owned(),
                    id,
                });
            }
            Ok(out)
        })
    }
}
