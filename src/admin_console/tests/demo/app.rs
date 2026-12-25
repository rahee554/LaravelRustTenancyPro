//! The demo's application: the package's own backend over SQLite tenant files, the Admin Console
//! and the test page. Tenants are told apart by their domain.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use laravel::Application;
use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::container::Registrar;
use laravel::foundation::ServiceProvider;

use super::modules::modules;
use crate::central_console::{ConsoleOptions, TenancyConsoleProvider};
use crate::config::TenancyConfig;
use crate::middleware::InitializeTenancy;
use crate::resolver::{self, ResolverKind};
use crate::sqlite::SqliteDirectory;
use crate::storage::StorageSettings;
use crate::tenant_folder::TenantFolders;
use crate::{
    CentralDomains, ConnectionSettings, PoolBudget, PoolLimits, TenancyServiceProvider,
    TenantConnection, TenantRegistry,
};

use super::super::{APP_KEY, CENTRAL, Scratch, admin};

/// The header the crate names in `Vary`; the demo resolves by host only.
const HEADER: &str = "X-Tenant";

/// The modules and the folder of the tenants.
struct Demo(PathBuf);

impl ServiceProvider for Demo {
    fn register(&self, app: &mut Registrar) {
        app.instance(TenantFolders::new(self.0.clone()));
        modules().with_backend().register(app);
    }
}

/// How requests to a tenant's domain find and open its database.
fn tenancy(base: &Path) -> TenancyServiceProvider {
    let config = TenancyConfig::default();
    let pools = PoolBudget::new(PoolLimits::from_config(&config).expect("pool limits"));
    let files = SqliteDirectory::new(base).expect("a directory");
    let connect = TenantConnection::new(pools, ConnectionSettings::from_config(&config))
        .with_sqlite_directory(files);
    let demo = modules();
    let resolve = InitializeTenancy::from_config(
        resolver::build(ResolverKind::Domain, HEADER),
        demo.backend(),
        demo.loader(),
        HEADER,
        &config,
    )
    .with_registry(TenantRegistry::new(config.registry_config()));
    // Localhost is the console's; every other name below it may be a tenant's.
    let central = CentralDomains::parse(["localhost"]).expect("a domain");
    TenancyServiceProvider::new()
        .with_http(resolve, connect)
        .with_homepage(&central, StorageSettings::local())
}

/// The application over the tenant folders in `base`.
pub(super) fn application(scratch: &Scratch, base: &Path, env: &[(&str, &str)]) -> Application {
    let file = scratch.0.join("central.sqlite");
    let base = base.to_path_buf();
    let mut builder = Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("APP_KEY", APP_KEY);
    for (key, value) in env {
        builder = builder.with_env(*key, *value);
    }
    let base = Arc::new(base);
    builder
        .with_config(move |config, _| {
            let options = SqliteOptions::new().filename(&file).create_if_missing(true);
            let central = ConnectionConfig::sqlite(options);
            config.database.connections.insert(CENTRAL.into(), central);
            config.database.default = CENTRAL.into();
        })
        .with_providers(move |providers| {
            providers.add(tenancy(&base));
            providers.add(admin());
            providers.add(Demo(base.to_path_buf()));
            let options = ConsoleOptions::new().with_probe_tables().with_max_jobs(16);
            providers.add(TenancyConsoleProvider::new(options));
        })
        .create()
}
