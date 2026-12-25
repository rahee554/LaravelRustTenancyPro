//! Which tenants the MySQL backend works on: every stored engine with every default engine.

use laravel::Application;
use laravel::container::Registrar;

use super::*;
use crate::middleware::TenantEngines;
use crate::middleware::test_support::{every_configuration, every_stored, serial};

fn app(engines: Option<TenantEngines>) -> Application {
    Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_services(move |app: &mut Registrar| {
            if let Some(engines) = engines {
                app.instance(engines);
            }
        })
        .create()
}

// Holding the std lock across awaits is the point: it keeps the whole test serial.
#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn only_a_mysql_or_mariadb_tenant_is_accepted() {
    let _serial = serial();
    let registered = std::iter::once(None).chain(every_configuration().into_iter().map(Some));
    for engines in registered {
        let default = engines
            .as_ref()
            .map(|engines| engines.default_engine().kind());
        let app = app(engines);
        for stored in every_stored() {
            // Neither named nor registered: the backend's own server, as before.
            let on = stored.or(default).unwrap_or(ConnectionEngine::MySql);
            let answer = app.scope(async || ensure_mysql(stored).await).await;
            match on {
                ConnectionEngine::MySql | ConnectionEngine::MariaDb => {
                    assert!(answer.is_ok(), "{stored:?} {default:?}");
                }
                other => {
                    let text = answer.unwrap_err().to_string();
                    assert!(text.contains(&format!("`{other}`")), "{text}");
                }
            }
        }
    }
}

/// Every application configuration with every server engine a new tenant can be placed on.
#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn a_tenant_is_only_placed_on_a_configured_engine() {
    let _serial = serial();
    let registered = std::iter::once(None).chain(every_configuration().into_iter().map(Some));
    for engines in registered {
        let configured = |engine| engines.as_ref().is_none_or(|all| all.get(engine).is_some());
        let expected = [
            (ConnectionEngine::MySql, configured(ConnectionEngine::MySql)),
            (
                ConnectionEngine::MariaDb,
                configured(ConnectionEngine::MariaDb),
            ),
        ];
        let app = app(engines.clone());
        for (engine, allowed) in expected {
            let answer = app
                .scope(async || ensure_placeable(Some(engine)).await)
                .await;
            assert_eq!(answer.is_ok(), allowed, "{engine}");
        }
    }
}
