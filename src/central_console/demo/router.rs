//! Tenants of three engines in one application. The crate gives an application one engine; the demo
//! picks the crate's own connection step by the tenant the request resolved to.

use std::sync::Arc;

use laravel::http::{Middleware, Next, Request, Response};

use super::open::DemoState;
use super::roster::member;
use crate::central_console::directory::ConsoleEngine;
use crate::middleware::{TenantConnection, TenantContext, not_found};

/// Opens the tenant's database with the middleware of its engine. All share one pool budget.
#[derive(Clone)]
pub(super) struct EngineRouter {
    state: Arc<DemoState>,
    sqlite: TenantConnection,
    #[cfg(feature = "postgres")]
    postgres: crate::postgres::PostgresTenantConnection,
}

impl EngineRouter {
    pub(super) fn new(state: Arc<DemoState>, sqlite: TenantConnection) -> Self {
        Self {
            #[cfg(feature = "postgres")]
            postgres: crate::postgres::PostgresTenantConnection::new(
                state.pools.clone(),
                super::postgres::settings(state.connection),
            ),
            state,
            sqlite,
        }
    }
}

impl Middleware for EngineRouter {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let engine = request
            .extension::<TenantContext>()
            .and_then(|context| member(context.tenant().id.as_str()))
            .map(|member| member.engine);
        match engine {
            Some(ConsoleEngine::Sqlite) => self.sqlite.handle(request, next).await,
            Some(ConsoleEngine::MySql) => {
                let mysql = TenantConnection::new(self.state.pools.clone(), self.state.connection)
                    .with_engine(self.state.mysql_engine());
                mysql.handle(request, next).await
            }
            #[cfg(feature = "postgres")]
            Some(ConsoleEngine::Postgres) => self.postgres.handle(request, next).await,
            _ => Ok(not_found()),
        }
    }
}
