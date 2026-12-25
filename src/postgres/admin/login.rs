//! How tenant migrations log in: as the administrator, who owns the tables (ADR-0010), and only
//! into a tenant database on the administrator's server.

use laravel::config::database::ConnectionConfig;

use super::{PostgresAdminSettings, server};
use crate::backend::{BackendError, BackendResult};
use crate::module_backend::AdminLogin;
use crate::postgres::manager::check_target;
use crate::tenant::Tenant;

impl AdminLogin for PostgresAdminSettings {
    fn login(&self, tenant: &Tenant) -> BackendResult<ConnectionConfig> {
        let database = tenant.database.name.as_str();
        if database.eq_ignore_ascii_case(&self.central_database) {
            return Err(BackendError::new("refusing: that is the central database"));
        }
        check_target(&self.database_prefix, database)?;
        if !server::endpoint(self)?.serves(&tenant.database.host, None) {
            return Err(BackendError::new(
                "refusing: the tenant's database server is not the admin connection's server",
            ));
        }
        server::config_for(self, database)
    }
}
