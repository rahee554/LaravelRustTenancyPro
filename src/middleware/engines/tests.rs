//! Every configuration of engines this build can have, with every engine a record can name.

use laravel::container::Registrar;

use super::*;
use crate::config::TenancyConfig;
use crate::middleware::ConnectionSettings;
use crate::middleware::test_support::{
    engine_of, every_configuration, every_stored, kind_of, serial, tenant_on,
};

/// The rule, written down on its own: the named engine or else the default, if it is configured.
fn wanted(
    engines: &TenantEngines,
    stored: Option<ConnectionEngine>,
) -> Result<ConnectionEngine, EngineError> {
    let kinds = engines.kinds();
    match stored {
        None => Ok(kinds[0]),
        Some(kind) if kinds.contains(&kind) => Ok(kind),
        Some(kind) => Err(EngineError::NotConfigured(kind)),
    }
}

#[test]
fn every_configuration_with_every_stored_engine_opens_the_named_engine_or_nothing() {
    let _serial = serial();
    let settings = ConnectionSettings::from_config(&TenancyConfig::default());
    let configurations = every_configuration();
    let built = ConnectionEngine::ALL
        .iter()
        .filter(|kind| engine_of(**kind).is_some())
        .count();
    assert_eq!(configurations.len(), built << (built - 1));
    for engines in &configurations {
        for stored in every_stored() {
            let tenant = tenant_on("eng-every", stored);
            let resolved = engines.resolve(&tenant.database);
            assert_eq!(
                resolved.map(TenantEngine::kind),
                wanted(engines, stored),
                "{:?} {stored:?}",
                engines.kinds()
            );
            // The connection is on that engine, and no other configured engine opens the tenant
            // once its record names one.
            for engine in engines.kinds().iter().filter_map(|kind| engines.get(*kind)) {
                let config = engine.connection_config(&settings, &tenant, 1);
                let opens = stored.is_none_or(|kind| kind == engine.kind());
                assert_eq!(config.is_ok(), opens, "{:?} {stored:?}", engine.kind());
                if let Ok(config) = config {
                    assert_eq!(kind_of(&config), Some(engine.kind()));
                    assert!(engine.serves(&config, &tenant));
                }
            }
        }
    }
}

#[test]
fn a_second_engine_of_one_kind_is_refused() {
    for engines in every_configuration() {
        for kind in ConnectionEngine::ALL {
            let Some(engine) = engine_of(*kind) else {
                continue;
            };
            let taken = engines.kinds().contains(kind);
            let added = engines.clone().with(engine).map(|set| set.kinds().len());
            let expected = if taken {
                Err(EngineError::Duplicate(*kind))
            } else {
                Ok(engines.kinds().len() + 1)
            };
            assert_eq!(added, expected);
        }
    }
}

fn app(several: Option<TenantEngines>, single: Option<TenantEngine>) -> laravel::Application {
    laravel::Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_services(move |app: &mut Registrar| {
            if let Some(several) = several {
                app.instance(several);
            }
            if let Some(single) = single {
                app.instance(single);
            }
        })
        .create()
}

#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn the_container_gives_its_engines_and_refuses_two_defaults() {
    let _serial = serial();
    let found = async |several, single| {
        app(several, single)
            .scope(async || registered_engines().await)
            .await
            .map(|engines| engines.map(|engines| engines.kinds()))
    };
    assert_eq!(found(None, None).await, Ok(None));
    let both = TenantEngines::new(TenantEngine::MySql)
        .with(TenantEngine::MariaDb)
        .unwrap();
    let kinds = vec![ConnectionEngine::MySql, ConnectionEngine::MariaDb];
    assert_eq!(
        found(Some(both.clone()), None).await,
        Ok(Some(kinds.clone()))
    );
    // The provider's own pair: the set and its default.
    let default = Some(TenantEngine::MySql);
    assert_eq!(found(Some(both.clone()), default).await, Ok(Some(kinds)));
    assert_eq!(
        found(None, Some(TenantEngine::MariaDb)).await,
        Ok(Some(vec![ConnectionEngine::MariaDb]))
    );
    assert_eq!(
        found(Some(both), Some(TenantEngine::MariaDb)).await,
        Err(EngineError::Conflict)
    );
}

#[cfg(feature = "postgres")]
#[test]
fn a_postgres_engine_uses_port_5432_and_its_own_tls_mode() {
    use laravel::config::database::{Source, SslMode};

    use crate::postgres::PostgresConnectionSettings;

    let settings = ConnectionSettings::from_config(&TenancyConfig::default());
    let strict = PostgresConnectionSettings::new(settings).with_ssl_mode(SslMode::VerifyFull);
    let engine = TenantEngine::postgres(strict);
    let tenant = tenant_on("eng-pg", Some(ConnectionEngine::Postgres));
    let config = engine.connection_config(&settings, &tenant, 2).unwrap();
    let Source::Postgres(options) = &config.source else {
        panic!("a PostgreSQL source");
    };
    assert_eq!(
        (options.port, options.ssl_mode),
        (5432, SslMode::VerifyFull)
    );
    // A weaker TLS mode is not the same engine, and its connection is not taken over.
    let weaker = TenantEngine::postgres(strict.with_ssl_mode(SslMode::Disable));
    assert!(!engine.same_as(&weaker) && !weaker.serves(&config, &tenant));
    assert!(engine.same_as(&engine.clone()));
}

/// A registration whose builder fails is an error, also when the other one could answer.
#[laravel::test]
async fn an_engine_that_cannot_be_built_is_not_one_that_is_missing() {
    for (single_fails, name) in [(true, "TenantEngine"), (false, "TenantEngines")] {
        let found = laravel::Application::configure()
            .replace_env(laravel::config::Env::default())
            .with_services(move |app: &mut Registrar| {
                if single_fails {
                    app.instance(TenantEngines::new(TenantEngine::MySql));
                    app.singleton::<TenantEngine, _, _>(move |_| async move {
                        Err(laravel::Error::msg("not set"))
                    });
                } else {
                    app.instance(TenantEngine::MySql);
                    app.singleton::<TenantEngines, _, _>(move |_| async move {
                        Err(laravel::Error::msg("not set"))
                    });
                }
            })
            .create()
            .scope(async || registered_engines().await.map(drop))
            .await;
        assert_eq!(found, Err(EngineError::Unavailable(name)));
    }
}

/// Every configuration: none opens anything for a tenant of the shared database.
#[test]
fn no_engine_opens_a_tenant_of_the_shared_database() {
    let _serial = serial();
    let settings = ConnectionSettings::from_config(&TenancyConfig::default());
    let id = crate::tenant::TenantId::new("shared-one").unwrap();
    let tenant = crate::tenant::Tenant::shared(id, crate::tenant::TenantStatus::Active);
    for engines in &every_configuration() {
        let engine = engines.resolve(&tenant.database).unwrap();
        assert!(engine.connection_config(&settings, &tenant, 1).is_err());
    }
}
