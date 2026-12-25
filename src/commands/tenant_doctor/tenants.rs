//! Each tenant's domains, engine and database.

use super::orphans;
use super::report::Report;
use super::wiring::Wiring;
use crate::backend::TenancyBackend;
use crate::domain::Domain;
use crate::identity::{MarkAction, MarkState, required};
use crate::ops::check_target;
use crate::plan::Target;
use crate::pool::ConnectionEngine;
use crate::tenant::{TenantId, TenantStatus};

pub(super) struct Row {
    pub(super) id: String,
    status: Option<TenantStatus>,
    /// `None` when no `TenantAdmin` can tell them.
    domains: Option<Vec<String>>,
}

/// Every tenant and, with an admin port that can list them, its database name. `TenantAdmin` fails
/// the whole list for one record it cannot read; the ids still come from the backend, so each tenant
/// is checked and only the broken one fails.
async fn rows(wiring: &Wiring) -> Option<Result<(Vec<Row>, Option<Vec<String>>), ()>> {
    let listed = match &wiring.admin {
        Some(admin) => admin.list().await.ok(),
        None => None,
    };
    if let Some(all) = listed {
        return Some(Ok({
            let databases = all.iter().map(|t| t.database.as_str().to_owned()).collect();
            let rows = all
                .into_iter()
                .map(|t| Row {
                    id: t.id.to_string(),
                    status: Some(t.status),
                    domains: Some(t.domains),
                })
                .collect();
            (rows, Some(databases))
        }));
    }
    let Some(backend) = &wiring.backend else {
        return wiring.admin.as_ref().map(|_| Err(()));
    };
    Some(backend.tenant_ids().await.map_err(drop).map(|ids| {
        let rows = ids
            .into_iter()
            .map(|id| Row {
                id,
                status: None,
                domains: None,
            })
            .collect();
        (rows, None)
    }))
}

pub(super) async fn check(report: &mut Report, wiring: &Wiring, only: Option<&str>) {
    let (mut rows, databases) = match rows(wiring).await {
        None => {
            report.skip("tenants", "not checked: no TenantAdmin or TenancyBackend");
            return;
        }
        Some(Err(())) => {
            report.fail(
                "tenants",
                "the tenants cannot be listed",
                "fix the central database findings first",
            );
            return;
        }
        Some(Ok(found)) => found,
    };
    if let Some(wanted) = only {
        rows.retain(|row| row.id == wanted);
        if rows.is_empty() {
            let named = TenantId::new(wanted)
                .map_or_else(|_| "that id".to_owned(), |id| format!("the id `{id}`"));
            report.fail(
                "tenants",
                format!("no tenant has {named}"),
                "see `tenant:list`",
            );
            return;
        }
    }
    if rows.is_empty() {
        report.ok("tenants", "there are no tenants yet");
    }
    if wiring.admin.is_some() && databases.is_none() {
        report.warn(
            "tenants",
            "TenantAdmin cannot list the tenants, so a tenant's record cannot be read; each is \
             checked by its id",
            "correct the row of the tenant that fails below",
        );
    }
    let mut sessions_checked = false;
    for row in &rows {
        let area = format!("tenant {}", row.id);
        if let Some(backend) = &wiring.backend {
            domains(report, &area, &**backend, row).await;
            if let Ok(engine) = engine(report, &area, wiring, row).await {
                mark(report, &area, &**backend, row).await;
                database(report, &area, &**backend, row, engine).await;
                if !sessions_checked {
                    sessions_checked = sessions(report, &**backend, row).await;
                }
            }
        }
        if let (Some(admin), Ok(id)) = (&wiring.admin, TenantId::new(row.id.as_str()))
            && matches!(admin.provisioning(&id).await, Ok(true))
        {
            report.warn(
                &area,
                "`tenant:create` did not finish",
                "run `tenant:create` again with the same arguments",
            );
        }
    }
    if only.is_none() {
        // Without every tenant's database name, a tenant's own database would look left over.
        if let Some(databases) = &databases {
            orphans::databases(report, wiring, databases).await;
        }
        orphans::folders(report, wiring, &rows).await;
    }
}

async fn domains(report: &mut Report, area: &str, backend: &dyn TenancyBackend, row: &Row) {
    let Some(domains) = &row.domains else {
        report.skip(area, "domains not checked: no TenantAdmin lists them");
        return;
    };
    if domains.is_empty() {
        report.warn(
            area,
            "no domain: a resolver that reads the host cannot reach it",
            "add a row to the central `domains` table",
        );
    }
    for text in domains {
        let resolves = match Domain::parse(text) {
            Ok(domain) => backend
                .tenant_for_domain(&domain)
                .await
                .is_ok_and(|owner| owner.as_deref() == Some(row.id.as_str())),
            Err(_) => false,
        };
        if !resolves {
            report.fail(
                area,
                format!(
                    "the domain `{}` does not resolve to it",
                    text.escape_debug()
                ),
                "store the domain lower case, as a bare host name, in `domains`",
            );
        }
    }
}

/// The engine the tenant is served on; `None` when it is not known, because the application
/// registered no engine or no `TenantConnections` (both are findings of their own). `Err`: the tenant
/// cannot be served, and the report says why.
async fn engine(
    report: &mut Report,
    area: &str,
    wiring: &Wiring,
    row: &Row,
) -> Result<Option<ConnectionEngine>, ()> {
    let (Some(connections), Some(engines)) = (&wiring.connections, wiring.engines()) else {
        return Ok(None);
    };
    match connections.connection(&row.id).await {
        Ok(None) => Ok(None),
        Ok(Some(db)) => match engines.resolve(&db) {
            Ok(engine) => Ok(Some(engine.kind())),
            Err(why) => {
                report.fail(
                    area,
                    why.to_string(),
                    "add that engine to the application's TenantEngines, or correct `db_engine` in \
                     its row of `tenants`",
                );
                Err(())
            }
        },
        Err(_) => {
            report.fail(
                area,
                "its record cannot be read",
                "correct its row of `tenants`: `db_engine` is NULL, mysql, mariadb, pgsql or \
                 sqlite, and the database, host, user and password are valid for it",
            );
            Err(())
        }
    }
}

/// The mark in the tenant's database ([`crate::identity`]). Another tenant's is always a finding,
/// no mark only while the setting is on. A database that does not answer is [`database`]'s finding.
async fn mark(report: &mut Report, area: &str, backend: &dyn TenancyBackend, row: &Row) {
    let Ok(id) = TenantId::new(row.id.as_str()) else {
        return;
    };
    match backend.database_mark(&id, MarkAction::Read).await {
        Ok(MarkState::Other(_)) => report.fail(
            area,
            "its database is marked as another tenant's",
            "correct the database in its row of `tenants`; `tenant:mark` names the other tenant",
        ),
        Ok(MarkState::Unfinished) => report.fail(
            area,
            "a restore of it did not finish, so its data can be incomplete",
            format!("run `tenant:restore {}` again", row.id),
        ),
        Ok(MarkState::Missing) if required() => report.fail(
            area,
            "its database has no mark, so requests and jobs are refused",
            format!(
                "if the database is its own, run `tenant:mark {} --apply`",
                row.id
            ),
        ),
        _ => {}
    }
}

async fn database(
    report: &mut Report,
    area: &str,
    backend: &dyn TenancyBackend,
    row: &Row,
    engine: Option<ConnectionEngine>,
) {
    let host = row
        .domains
        .as_ref()
        .and_then(|d| d.first())
        .map_or_else(|| "<host>".to_owned(), |d| d.escape_debug().to_string());
    let Ok(entry) = check_target(backend, Target::Tenant(row.id.clone())).await else {
        let (message, note) = match engine {
            Some(engine) if !engine.is_mysql_family() => (
                format!("its database on `{engine}` cannot be checked"),
                "; MysqlTenancy checks MySQL and MariaDB tenants only",
            ),
            _ => ("its database cannot be checked".to_owned(), ""),
        };
        report.fail(
            area,
            message,
            format!(
                "check that the database and its account exist; `tenancy:check --domain={host}` \
                 shows the driver's message{note}"
            ),
        );
        return;
    };
    let migrate = format!("run `tenant:migrate --domain={host}`");
    let pending = &entry.migrations.pending;
    if pending.is_empty() {
        report.ok(
            area,
            "its database answers and its migrations are up to date",
        );
    } else {
        let message = format!("pending migrations: {}", pending.join(", "));
        // A tenant that serves nothing is not broken by waiting migrations.
        if row.status.is_none_or(TenantStatus::is_servable) {
            report.fail(area, message, migrate);
        } else {
            report.warn(area, message, migrate);
        }
    }
    if !entry.migrations.orphaned.is_empty() {
        report.warn(
            area,
            format!(
                "applied migrations the code no longer has: {}",
                entry.migrations.orphaned.join(", ")
            ),
            "restore the migration files, or leave them if a module was disabled",
        );
    }
    if !entry.seeders.is_empty() {
        report.warn(
            area,
            format!("seeders not run: {}", entry.seeders.join(", ")),
            format!("run `tenant:seed --domain={host}`"),
        );
    }
}

/// Once: tenant databases need a `sessions` table with the `database` session driver. Returns
/// whether a tenant's migration names could be read.
async fn sessions(report: &mut Report, backend: &dyn TenancyBackend, row: &Row) -> bool {
    let target = Target::Tenant(row.id.clone());
    let Ok(names) = backend.expected_migrations(&target).await else {
        return false;
    };
    if !names.iter().any(|name| name.contains("sessions")) {
        report.warn(
            "wiring",
            "no tenant migration creates a `sessions` table",
            "add `laravel::session::table!();` to the core tenant migrations",
        );
    }
    true
}
