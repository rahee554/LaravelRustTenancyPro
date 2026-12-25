//! The [`TenancyBackend`] methods of [`ModuleBackend`].

use super::{ModuleBackend, Route, guard, names, refused, runner};
use crate::backend::{BackendResult, BoxFuture, TenancyBackend};
use crate::domain::Domain;
use crate::plan::Target;
use laravel_database::db::migrations::Migrator;

use super::check_requested;

impl TenancyBackend for ModuleBackend {
    fn tenant_for_domain<'a>(
        &'a self,
        domain: &'a Domain,
    ) -> BoxFuture<'a, BackendResult<Option<String>>> {
        Box::pin(async move {
            crate::ops::admin::lookup::tenant_for_domain(&self.central.name(), domain).await
        })
    }

    fn tenant_ids(&self) -> BoxFuture<'_, BackendResult<Vec<String>>> {
        Box::pin(async move { crate::ops::admin::lookup::tenant_ids(&self.central.name()).await })
    }

    fn expected_migrations<'a>(
        &'a self,
        target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async move {
            match self.route(target).await? {
                Route::Theirs(other) => other.expected_migrations(target).await,
                route => Ok(names(&self.set(&route).await?)),
            }
        })
    }

    fn recorded_migrations<'a>(
        &'a self,
        target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async move {
            let route = self.route(target).await?;
            if let Route::Theirs(other) = route {
                return other.recorded_migrations(target).await;
            }
            let set = self.set(&route).await?;
            let connection = self.open(route).await?;
            let ran = Migrator {
                connection: connection.clone(),
                migrations: &set,
            }
            .ran()
            .await;
            connection.close().await;
            let ran = ran.map_err(|_| refused("reading recorded migrations failed"))?;
            Ok(ran.into_iter().map(|r| r.name).collect())
        })
    }

    fn pending_seeders<'a>(
        &'a self,
        target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async move {
            match self.route(target).await? {
                Route::Theirs(other) => other.pending_seeders(target).await,
                Route::Central => Ok(Vec::new()),
                Route::Tenant(tenant) => self.pending_modules(&tenant.0.id).await,
            }
        })
    }

    fn apply_migrations<'a>(
        &'a self,
        target: &'a Target,
        pending: &'a [String],
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            let route = self.route(target).await?;
            if let Route::Theirs(other) = route {
                return other.apply_migrations(target, pending).await;
            }
            if pending.is_empty() {
                return Ok(());
            }
            if let Route::Tenant(tenant) = &route
                && tenant.0.provisioning
                && !guard::creating()
            {
                return Err(refused("refusing: the tenant's create is not finished"));
            }
            let set = self.set(&route).await?;
            check_requested(&names(&set), pending)?;
            runner::run_locked(self.config(route).await?, &set).await
        })
    }
}
