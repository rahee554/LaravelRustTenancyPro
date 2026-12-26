//! How tenant migrations log in: as the administrator, who owns the tables (ADR-0010), and only
//! into a tenant database on the administrator's server.

use laravel::config::database::ConnectionConfig;

use super::{PostgresAdminSettings, server};
use crate::backend::{BackendError, BackendResult, BoxFuture};
use crate::module_backend::AdminLogin;
use crate::postgres::manager::check_target;
use crate::tenant::Tenant;

impl AdminLogin for PostgresAdminSettings {
    fn login<'a>(&'a self, tenant: &'a Tenant) -> BoxFuture<'a, BackendResult<ConnectionConfig>> {
        Box::pin(async move { config(&self.with_stored_login().await?, tenant) })
    }
}

fn config(settings: &PostgresAdminSettings, tenant: &Tenant) -> BackendResult<ConnectionConfig> {
    let database = tenant.database.name.as_str();
    if database.eq_ignore_ascii_case(&settings.central_database) {
        return Err(BackendError::new("refusing: that is the central database"));
    }
    check_target(&settings.database_prefix, database)?;
    if !server::endpoint(settings)?.serves(&tenant.database.host, None) {
        return Err(BackendError::new(
            "refusing: the tenant's database server is not the admin connection's server",
        ));
    }
    server::config_for(settings, database)
}
