//! The life of a marked tenant on real SQLite files, through the package's own backend, admin and
//! commands: create, seed, migrate, fresh, backup, restore and drop, and what each does when the
//! central record of one tenant names the database of another.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use laravel::Application;
use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::container::Registrar;
use laravel::db::{self, Migrations};
use laravel::testing::MakesConsoleRequests;
use laravel_database::db::migrations::Migrator;

use crate::backend::TenancyBackend;
use crate::laravel::ModuleMigrations;
use crate::middleware::TenantEngine;
use crate::module_store::TenancyModules;
use crate::modules::{CORE, ModuleCatalog};
use crate::ops::admin::{TenantAdmin, create_tenant};
use crate::secret::Secret;
use crate::seeding::{ModuleSeeders, SeedFuture, SeedTarget, SeederFn};
use crate::sqlite::SqliteDirectory;
use crate::sqlite::admin::SqliteTenantAdmin;
use crate::tenant_folder::TenantFolders;
use crate::test_migrations::core_migrations;

mod restore;

struct Site {
    base: PathBuf,
    app: Application,
}

impl Drop for Site {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn seeder() -> SeederFn {
    Arc::new(|target: SeedTarget| -> SeedFuture {
        Box::pin(async move {
            db::connection(target.connection())
                .expect("the tenant's connection")
                .query("CREATE TABLE seeded (x INTEGER)")
                .statement()
                .await
                .map_err(|error| crate::backend::BackendError::new(error.to_string()))?;
            Ok(())
        })
    })
}

impl Site {
    /// `acme` and `beta`, created by the package's own steps, and suspended.
    async fn new(identity: &'static str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let base = std::env::temp_dir().join(format!("tp_identity_{}_{n}", std::process::id()));
        std::fs::create_dir_all(base.join("tenants")).expect("a scratch folder");
        let site = Self {
            app: app(base.clone(), identity),
            base,
        };
        site.app
            .scope(async || {
                let mut set = Migrations::default();
                set.add(crate::migrations::central_migrations());
                let connection = db::connection("central").expect("central");
                Migrator {
                    connection,
                    migrations: &set,
                }
                .migrate(|_| {})
                .await
                .expect("central migrations");
                let admin = laravel::resolve::<dyn TenantAdmin>().await.expect("admin");
                for id in ["acme", "beta"] {
                    let (domain, database) = (format!("{id}.example.com"), format!("tenant_{id}"));
                    let none = Secret::new("");
                    create_tenant(&*admin, id, &domain, &database, None, None, none)
                        .await
                        .expect("created");
                }
            })
            .await;
        site.central("UPDATE tenants SET status = 'suspended'");
        site
    }

    fn file(&self, id: &str) -> PathBuf {
        self.directory()
            .join(id)
            .join("database")
            .join(format!("tenant_{id}.sqlite"))
    }

    fn directory(&self) -> PathBuf {
        self.base.join("tenants")
    }

    fn central(&self, sql: &str) {
        raw(self.base.join("central.sqlite"), sql);
    }

    fn mark(&self, id: &str) -> Option<String> {
        rusqlite::Connection::open(self.file(id))
            .and_then(|c| {
                c.query_row("SELECT tenant_id FROM tenancy_identity", [], |row| {
                    row.get(0)
                })
            })
            .ok()
    }

    /// Runs `command`. The tenants are active for [`SEED`], which needs that, and suspended for the
    /// others, some of which need that. So no answer may be about the status, or about a missing option.
    async fn run(&self, command: &str) -> laravel::testing::TestCommandResult {
        if command == SEED {
            self.central("UPDATE tenants SET status = 'active'");
        }
        let done = self.app.command(command).await;
        self.central("UPDATE tenants SET status = 'suspended'");
        for other in ["Suspended", "pass --production", "no waiting period"] {
            done.assert_output_missing(other)
                .assert_error_output_missing(other);
        }
        done
    }

    fn sql(&self, id: &str, sql: &str) {
        raw(self.file(id), sql);
    }
}

fn raw(path: PathBuf, sql: &str) {
    rusqlite::Connection::open(path)
        .and_then(|c| c.execute_batch(sql))
        .expect("raw SQL");
}

fn app(base: PathBuf, identity: &'static str) -> Application {
    let options = SqliteOptions::new()
        .filename(base.join("central.sqlite"))
        .create_if_missing(true);
    let directory = || SqliteDirectory::new(&base.join("tenants")).expect("a directory");
    let (engine, files) = (TenantEngine::sqlite(directory()), Arc::new(directory()));
    let folders = TenantFolders::new(base.join("folders"));
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("SESSION_DRIVER", "database")
        .with_env("TENANCY_PRO_DATABASE_IDENTITY", identity)
        .with_config(move |config, _| {
            let central = ConnectionConfig::sqlite(options);
            config
                .database
                .connections
                .insert("central".into(), central);
            config.database.default = "central".into();
        })
        .with_providers(|providers| {
            providers.add(crate::TenancyServiceProvider::new());
        })
        .with_services(move |app: &mut Registrar| {
            app.instance(engine);
            app.instance(folders);
            TenancyModules::new(
                ModuleCatalog::new([]).expect("core only"),
                ModuleMigrations::new().register(CORE, core_migrations),
                ModuleSeeders::new().register(CORE, seeder()),
            )
            .with_backend()
            .register(app);
            app.singleton_as::<dyn TenantAdmin, _, _>(move |_| {
                let files = files.clone();
                async move {
                    let backend = laravel::resolve::<dyn TenancyBackend>().await?;
                    let admin = SqliteTenantAdmin::new(files, backend);
                    Ok(Arc::new(admin) as Arc<dyn TenantAdmin>)
                }
            });
        })
        .create()
}

const SEED: &str = "tenant:seed --domain=acme.example.com --module=core";
const MIGRATE: &str = "tenant:migrate --domain=acme.example.com";
const FRESH: &str = "tenant:migrate-fresh acme --confirm=acme --force --production";
const FRESH_ONLY: &str =
    "tenant:migrate-fresh acme --confirm=acme --force --production --no-backup";
/// With the backup it makes first, which has its own check, and without.
const DROP: &str = "tenant:drop acme --confirm=acme --now";
const DROP_ONLY: &str = "tenant:drop acme --confirm=acme --now --no-backup";

#[laravel::test]
async fn a_new_tenant_is_marked_with_the_setting_on_or_off() {
    for identity in ["true", "false"] {
        let site = Site::new(identity).await;
        assert_eq!(site.mark("acme").as_deref(), Some("acme"));
        assert_eq!(site.mark("beta").as_deref(), Some("beta"));
        for command in [MIGRATE, SEED, "tenant:backup acme"] {
            site.run(command).await.assert_successful();
        }
        site.app.command(FRESH).await.assert_successful();
        assert_eq!(site.mark("acme").as_deref(), Some("acme"), "after fresh");
        site.app
            .command("tenant:doctor")
            .await
            .assert_output_missing("has no mark");
    }
}

/// The commands that must not touch another tenant's data.
#[laravel::test]
async fn a_database_of_another_tenant_is_refused_by_every_command() {
    let site = Site::new("true").await;
    site.sql("acme", "UPDATE tenancy_identity SET tenant_id = 'beta'");
    site.sql("acme", "CREATE TABLE precious (x)");
    let before = std::fs::read(site.file("acme")).unwrap();
    for command in [
        MIGRATE,
        SEED,
        FRESH,
        FRESH_ONLY,
        "tenant:backup acme",
        "tenant:mark acme --apply",
        DROP,
        DROP_ONLY,
    ] {
        site.run(command).await.assert_failed();
        assert_eq!(
            std::fs::read(site.file("acme")).unwrap(),
            before,
            "{command}"
        );
    }
    site.app
        .command("tenant:doctor acme")
        .await
        .assert_failed()
        .assert_output_contains("another tenant's");
    // The setting only decides about databases without a mark for these.
    let off = app(site.base.clone(), "false");
    for command in [
        FRESH,
        FRESH_ONLY,
        "tenant:backup acme",
        "tenant:mark acme --apply",
        DROP,
        DROP_ONLY,
    ] {
        let refused = off.command(command).await;
        refused.assert_failed();
        if command.starts_with("tenant:mark") {
            refused.assert_output_contains("marked as the tenant `beta`");
        } else {
            refused.assert_error_output_contains("another tenant's");
        }
        assert_eq!(
            std::fs::read(site.file("acme")).unwrap(),
            before,
            "{command}"
        );
    }
    off.command(MIGRATE).await.assert_successful();
}

#[laravel::test]
async fn a_tenant_from_before_the_mark_is_refused_until_tenant_mark_ran() {
    let site = Site::new("true").await;
    site.sql("acme", "DROP TABLE tenancy_identity");
    for command in [
        SEED,
        FRESH,
        FRESH_ONLY,
        "tenant:backup acme",
        DROP,
        DROP_ONLY,
    ] {
        site.run(command).await.assert_failed();
    }
    site.app
        .command("tenant:doctor acme")
        .await
        .assert_failed()
        .assert_output_contains("tenant:mark acme --apply");
    site.app
        .command("tenant:mark --all")
        .await
        .assert_successful()
        .assert_output_contains("acme: would be marked");
    assert_eq!(site.mark("acme"), None, "a dry run writes nothing");
    site.app
        .command("tenant:mark --all --apply")
        .await
        .assert_successful()
        .assert_output_contains("acme: marked");
    assert_eq!(site.mark("acme").as_deref(), Some("acme"));
    site.run(SEED).await.assert_successful();
    site.app.command(DROP).await.assert_successful();
    assert!(!site.file("acme").exists());
}
