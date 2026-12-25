//! Tenant migrations use the SQL of the server the tenants live on. Registering a connection opens
//! nothing, so no server is needed.

use laravel::Application;
use laravel::config::database::{ConnectionConfig, MySqlOptions, Source};
use laravel::db::Driver;

use crate::config::TenancyConfig;
use crate::mysql::{MysqlSettings, MysqlTenancy, ServerDefaults};
use crate::seeding::ModuleSeeders;
use crate::{ConnectionSettings, ModuleCatalog, ModuleMigrations, Secret};

use super::*;

fn app() -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(|config, _| {
            for name in ["mysql", "mariadb"] {
                let url = format!("{name}://user:password@127.0.0.1:1/central");
                let connections = &mut config.database.connections;
                connections.insert(name.into(), ConnectionConfig::new(url));
            }
        })
        .create()
}

fn driver_with(central: &str, admin: &str) -> Driver {
    let server = ServerDefaults {
        host: "127.0.0.1".to_owned(),
        username: "user".to_owned(),
        password: Secret::new("password"),
    };
    let connections = ConnectionSettings::from_config(&TenancyConfig::default());
    let settings = MysqlSettings::new(central, "central", server, connections)
        .unwrap()
        .with_admin_connection(admin);
    let stack = MysqlTenancy::new(
        settings,
        ModuleCatalog::new([]).unwrap(),
        ModuleMigrations::new(),
        ModuleSeeders::new(),
    );
    let central = connection(central).unwrap();
    stack.backend().tenant_driver(&central)
}

#[laravel::test(app = app)]
async fn the_admin_connections_server_decides_the_sql_of_tenant_migrations() {
    assert_eq!(driver_with("mysql", "mysql"), Driver::MySql);
    assert_eq!(driver_with("mariadb", "mariadb"), Driver::MariaDb);
    // Tenants live on the admin connection's server, not on the central one's.
    assert_eq!(driver_with("mysql", "mariadb"), Driver::MariaDb);
    assert_eq!(driver_with("mariadb", "mysql"), Driver::MySql);
    // A process that has no admin connection still migrates, as the central connection says.
    assert_eq!(driver_with("mariadb", "not-registered"), Driver::MariaDb);
}

#[test]
fn the_driver_of_the_tenant_server_picks_the_sql_of_the_connection() {
    // Typed options, as `ConnectionSettings::connection_config` builds them.
    let config = || ConnectionConfig::mysql(MySqlOptions::new().host("127.0.0.1").port(1));
    let mariadb = with_sql_of(Driver::MariaDb, config());
    assert!(matches!(mariadb.source, Source::MariaDb(_)));
    let mysql = with_sql_of(Driver::MySql, config());
    assert!(matches!(mysql.source, Source::MySql(_)));
}
