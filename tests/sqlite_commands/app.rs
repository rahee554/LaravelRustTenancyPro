//! A made-up shop on SQLite files, in a scratch folder that goes when the test ends.

use std::path::PathBuf;

use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel_rust_tenancy_pro::middleware::TenantEngine;
use laravel_rust_tenancy_pro::module_store::TenancyModules;
use laravel_rust_tenancy_pro::sqlite::SqliteDirectory;
use laravel_rust_tenancy_pro::{
    CORE, CentralDomains, ModuleCatalog, ModuleMigrations, ModuleSeeders, ModuleSpec,
    TenancyServiceProvider,
};

laravel::db::migrations!(fn core_migrations = "tests/fixtures/tenant_migrations");
laravel::db::migrations!(fn inventory_migrations = "tests/fixtures/inventory_migrations");

pub struct Shop {
    base: PathBuf,
}

impl Drop for Shop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

impl Shop {
    pub fn new(name: &str) -> Self {
        let base = std::env::temp_dir().join(format!("tp-sqlite-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("storage/tenants")).expect("a scratch folder");
        let base = base.canonicalize().expect("a real path");
        Self { base }
    }

    /// Gives the folder what `tenancy:install` looks for.
    #[allow(dead_code)]
    pub fn is_an_application(&self) {
        std::fs::write(self.base.join("Cargo.toml"), "[package]\n").expect("a manifest");
        std::fs::create_dir_all(self.base.join("src")).expect("a source folder");
    }

    /// The application, with the modules `inventory` and the package's backend.
    pub fn application(&self) -> laravel::Application {
        self.application_with("central")
    }

    /// The same with `default` as the application's own connection. The tenants stay on `central`.
    pub fn application_with(&self, default: &'static str) -> laravel::Application {
        let options = SqliteOptions::new()
            .filename(self.base.join("central.sqlite"))
            .create_if_missing(true);
        let directory =
            SqliteDirectory::new(&self.base.join("storage/tenants")).expect("a directory");
        let base = self.base.clone();
        laravel::Application::configure()
            .for_testing(env!("CARGO_MANIFEST_DIR"))
            .with_env("SESSION_DRIVER", "database")
            .with_config(move |config, _| {
                config.app.base_path = base;
                let central = ConnectionConfig::sqlite(options);
                config
                    .database
                    .connections
                    .insert("central".into(), central);
                let other = SqliteOptions::new()
                    .filename(config.app.base_path.join("other.sqlite"))
                    .create_if_missing(true);
                let other = ConnectionConfig::sqlite(other);
                config.database.connections.insert("other".into(), other);
                config.database.default = default.into();
            })
            .with_providers(|providers| {
                providers.add(TenancyServiceProvider::new());
            })
            .with_services(move |app| {
                app.instance(TenantEngine::sqlite(directory));
                let catalog = ModuleCatalog::new([ModuleSpec::new("inventory").expect("a key")])
                    .expect("a catalog");
                let migrations = ModuleMigrations::new()
                    .register(CORE, core_migrations)
                    .register("inventory", inventory_migrations);
                TenancyModules::new(catalog, migrations, ModuleSeeders::new())
                    .on("central")
                    .with_backend()
                    .with_central_domains(CentralDomains::parse(["central.test"]).expect("a host"))
                    .register(app);
            })
            .create()
    }

    /// The database file of the tenant `id`.
    pub fn file(&self, id: &str) -> PathBuf {
        self.folder(id)
            .join("database")
            .join(format!("tenant_{id}.sqlite"))
    }

    pub fn folder(&self, id: &str) -> PathBuf {
        self.base.join("storage/tenants").join(id)
    }

    /// The names of the backups of `id`, oldest first.
    pub fn backups(&self, id: &str) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(self.folder(id).join("backups")) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".sqlite"))
            .collect();
        names.sort();
        names
    }

    /// Holds the lock that a backup or restore of `id` holds while it runs.
    pub fn work_on(&self, id: &str) -> std::fs::File {
        let dir = self.folder(id).join("backups");
        std::fs::create_dir_all(&dir).expect("a folder");
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(false);
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 0);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
            options.mode(0o600);
            let private = std::fs::Permissions::from_mode(0o700);
            std::fs::set_permissions(&dir, private).expect("a private folder");
        }
        let file = options
            .open(dir.join(format!(".{id}.lock")))
            .expect("the lock");
        file.try_lock().expect("nobody has it");
        file
    }

    /// A statement on the central database, past the package.
    pub fn central(&self, sql: &str) {
        rusqlite::Connection::open(self.base.join("central.sqlite"))
            .and_then(|conn| conn.execute_batch(sql))
            .expect("a central statement");
    }
}
