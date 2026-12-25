//! What `tenant:create` does, for the command and the admin console: find the server, take a
//! pre-created database when there is one, and run the create steps of ADR-0008.

use laravel::container::resolve;

use crate::ops::admin::{AdminError, StepReport, TenantAdmin};
use crate::pending::{CreateRequest, Created, PendingPool, create_tenant_pooled_reported};
use crate::secret::Secret;
use crate::servers::ServerRegistry;

/// A tenant to create. Everything but the id and the domain may be left to the application.
pub(crate) struct Order<'a> {
    pub(crate) id: &'a str,
    pub(crate) domain: &'a str,
    /// The operator's own choice of name; `None` for a pre-created database or `tenant_<id>`.
    pub(crate) database: Option<&'a str>,
    pub(crate) host: Option<String>,
    /// A registered server, in place of `host`. It must be trusted and show its trusted identity.
    pub(crate) server: Option<&'a str>,
    /// `None` for the application's user, or a generated limited one.
    pub(crate) username: Option<String>,
    /// Empty without a `username`.
    pub(crate) password: Secret,
}

/// Why no tenant was created.
#[derive(Debug)]
pub(crate) enum NewTenantError {
    /// The server cannot be used. Nothing was written. The text holds no credential.
    Server(String),
    /// Refused, or failed at a step.
    Create(AdminError),
}

/// Creates the tenant, inactive, telling `report` each step as it begins.
pub(crate) async fn create(
    admin: &dyn TenantAdmin,
    order: Order<'_>,
    report: &dyn StepReport,
) -> Result<Created, NewTenantError> {
    // The server is checked here; the create steps then see it as the tenant's host.
    let host = match order.server {
        Some(name) => Some(server_address(name).await?),
        None => order.host,
    };
    // Only an application with a pool registers one (MySQL and MariaDB).
    let pool = resolve::<PendingPool>().await.ok();
    let request = CreateRequest {
        id: order.id,
        domain: order.domain,
        database: order.database,
        host,
        username: order.username,
        password: order.password,
    };
    create_tenant_pooled_reported(admin, pool.as_deref(), request, report)
        .await
        .map_err(NewTenantError::Create)
}

/// The address of the registered server `name`, after checking it.
async fn server_address(name: &str) -> Result<String, NewTenantError> {
    let registry = resolve::<ServerRegistry>().await.map_err(|_| {
        NewTenantError::Server("--server needs a registered ServerRegistry".to_owned())
    })?;
    let server = registry
        .check(name)
        .await
        .map_err(|e| NewTenantError::Server(e.to_string()))?;
    Ok(server.address)
}

/// How to go on after a step failed.
pub(crate) fn next_step(id: &str) -> String {
    format!(
        "Next: rerun the same `tenant:create {id} ...`; it resumes a row still marked \
         provisioning. To abandon it, run `{}`.",
        crate::ops::admin::give_up_command(id)
    )
}
