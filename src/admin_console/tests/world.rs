//! A made-up application with SQLite tenants in a temporary folder: a registry that is the
//! loader and the migration backend, and helpers that write tenants into it.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::db::{self, Values, col};

use super::{CENTRAL, central, world_create};
use crate::Secret;
use crate::backend::{BackendError, BoxFuture, TenancyBackend};
use crate::domain::Domain;
use crate::ops::admin::{TenantAdmin, TenantSummary};
use crate::ops::backup::TenantConnections;
use crate::plan::Target;
use crate::pool::ConnectionEngine;
use crate::queue::TenantLoader;
use crate::sqlite::{SqliteDirectory, TenantFile};
use crate::tenant::{DatabaseName, Tenant, TenantDatabase, TenantId, TenantStatus};

mod app;

/// The database name of every made-up tenant.
const DATABASE_NAME: &str = "app";
const MIGRATIONS: [&str; 3] = [
    "2026_01_10_000001_create_customers_table",
    "2026_02_02_000001_create_orders_table",
    "2026_03_15_000001_add_notes_to_orders_table",
];
/// Tables of an ordinary tenant.
pub(super) const SHOP: [&str; 6] = [
    "CREATE TABLE customers (id INTEGER PRIMARY KEY AUTOINCREMENT, name VARCHAR(120) NOT NULL, \
     email VARCHAR(190) NOT NULL, joined_at INTEGER)",
    "CREATE UNIQUE INDEX customers_email_unique ON customers (email)",
    "CREATE TABLE orders (id INTEGER PRIMARY KEY AUTOINCREMENT, \
     customer_id INTEGER NOT NULL REFERENCES customers (id), total INTEGER NOT NULL, \
     state VARCHAR(20) NOT NULL DEFAULT 'new', placed_at INTEGER)",
    "CREATE INDEX orders_customer_index ON orders (customer_id)",
    "INSERT INTO customers (name, email) VALUES ('Sample One', 'one@example.com'), \
     ('Sample Two', 'two@example.com'), ('Sample Three', 'three@example.com')",
    "INSERT INTO orders (customer_id, total) VALUES (1, 1200), (1, 450), (2, 980), (3, 75)",
];

/// The central database in `behind`.
pub(super) const CENTRAL_BEHIND: &str = "*central";

fn name(target: &Target) -> &str {
    match target {
        Target::Tenant(id) => id,
        Target::Central => CENTRAL_BEHIND,
    }
}

/// Where the made-up tenants live. Ids starting with `legacy` are unknown to the loader, those
/// starting with `moved` are stored on PostgreSQL, which this application does not serve, and ids in
/// `behind` have migrations left to run.
#[derive(Clone, Debug)]
pub(super) struct World {
    pub(super) base: PathBuf,
    behind: Arc<Mutex<Vec<String>>>,
    /// Whether the application registers a `TenantAdmin` of its own.
    admin: bool,
    /// Whether tenancy runs in front of the application's routes.
    http: bool,
}

impl World {
    pub(super) fn new(base: &Path, behind: &[&str]) -> Self {
        let base = base.join("tenants");
        std::fs::create_dir_all(&base).expect("the tenant folder");
        Self {
            base,
            behind: Arc::new(Mutex::new(
                behind.iter().map(|id| (*id).to_owned()).collect(),
            )),
            admin: true,
            http: true,
        }
    }

    /// The console then uses the crate's own `TenantAdmin` for SQLite tenants.
    pub(super) fn without_admin(mut self) -> Self {
        self.admin = false;
        self
    }

    /// The application then forgot `with_http`.
    pub(super) fn without_http(mut self) -> Self {
        self.http = false;
        self
    }

    /// Writes the registry rows. With `tables`, also the tenant's database file.
    pub(super) async fn tenant(
        &self,
        id: &str,
        name: &str,
        status: &str,
        domains: &[&str],
        tables: Option<&[&'static str]>,
    ) {
        let conn = central();
        let row = Values::new()
            .set("id", id)
            .set("name", name)
            .set("database", id.replace('-', "_"))
            .set("status", status);
        conn.table("tenants").insert(row).await.expect("a tenant");
        for domain in domains {
            let row = Values::new().set("domain", *domain).set("tenant_id", id);
            conn.table("domains").insert(row).await.expect("a domain");
        }
        let Some(tables) = tables else {
            return;
        };
        let directory = SqliteDirectory::new(&self.base).expect("a directory");
        let tenant = TenantId::new(id).expect("an id");
        directory.create_folder(&tenant).expect("a folder");
        let database = DatabaseName::new(DATABASE_NAME).expect("a name");
        let file = TenantFile::for_tenant(&directory, &tenant, &database).expect("a file path");
        let options = SqliteOptions::new()
            .filename(file.path())
            .create_if_missing(true);
        let connection = db::manager()
            .connect(ConnectionConfig::sqlite(options))
            .expect("connects");
        for statement in tables {
            connection
                .query(*statement)
                .statement()
                .await
                .expect("runs");
        }
        connection.disconnect();
    }
}

impl TenantLoader for World {
    fn load<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, BackendError>> {
        Box::pin(async move {
            if id.as_str().starts_with("legacy") {
                return Ok(None);
            }
            // A tenant the console created has the file its row names.
            let name =
                world_create::database(&self.base, id).unwrap_or_else(|| DATABASE_NAME.to_owned());
            let name = DatabaseName::new(name).map_err(|_| BackendError::new("a database name"))?;
            let mut database = TenantDatabase::new("localhost", name, "nobody", Secret::new(""));
            if id.as_str().starts_with("moved") {
                database = database.on_engine(ConnectionEngine::Postgres);
            }
            Ok(Some(Tenant {
                id: id.clone(),
                status: TenantStatus::Active,
                database,
            }))
        })
    }
}

impl TenancyBackend for World {
    fn tenant_for_domain<'a>(
        &'a self,
        _: &'a Domain,
    ) -> BoxFuture<'a, Result<Option<String>, BackendError>> {
        Box::pin(async { Ok(None) })
    }

    fn tenant_ids(&self) -> BoxFuture<'_, Result<Vec<String>, BackendError>> {
        Box::pin(async {
            let rows = central()
                .table("tenants")
                .select(["id"])
                .get::<(String,)>()
                .await
                .map_err(|_| BackendError::new("the registry"))?;
            Ok(rows.into_iter().map(|(id,)| id).collect())
        })
    }

    fn expected_migrations<'a>(
        &'a self,
        _: &'a Target,
    ) -> BoxFuture<'a, Result<Vec<String>, BackendError>> {
        Box::pin(async { Ok(MIGRATIONS.iter().map(|name| (*name).to_owned()).collect()) })
    }

    fn recorded_migrations<'a>(
        &'a self,
        target: &'a Target,
    ) -> BoxFuture<'a, Result<Vec<String>, BackendError>> {
        let behind = self.waiting().iter().any(|id| id == name(target));
        let run = match () {
            () if world_create::is_empty(&self.base, target) => 0,
            () if behind => 1,
            () => MIGRATIONS.len(),
        };
        Box::pin(async move {
            Ok(MIGRATIONS[..run]
                .iter()
                .map(|name| (*name).to_owned())
                .collect())
        })
    }

    fn pending_seeders<'a>(
        &'a self,
        _: &'a Target,
    ) -> BoxFuture<'a, Result<Vec<String>, BackendError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn apply_migrations<'a>(
        &'a self,
        target: &'a Target,
        _: &'a [String],
    ) -> BoxFuture<'a, Result<(), BackendError>> {
        if world_create::is_empty(&self.base, target) {
            return world_create::migrate(&self.base, target);
        }
        // Nothing is written to the file: the made-up record says they ran.
        self.waiting().retain(|id| id != name(target));
        Box::pin(async { Ok(()) })
    }
}

impl TenantConnections for World {
    fn connection<'a>(
        &'a self,
        tenant_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<TenantDatabase>, BackendError>> {
        Box::pin(async move {
            let id = TenantId::new(tenant_id).map_err(|_| BackendError::new("an id"))?;
            Ok(self.load(&id).await?.map(|tenant| tenant.database))
        })
    }
}

/// Enough of the port for the console: status changes write the row themselves.
impl TenantAdmin for World {
    fn central_database(&self) -> &str {
        CENTRAL
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<TenantSummary>, BackendError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn find<'a>(
        &'a self,
        id: &'a TenantId,
    ) -> BoxFuture<'a, Result<Option<TenantSummary>, BackendError>> {
        Box::pin(async move {
            let count = central()
                .table("tenants")
                .filter(col("id").eq(id.as_str()))
                .count()
                .await
                .map_err(|_| BackendError::new("the registry"))?;
            let database = DatabaseName::new(DATABASE_NAME)
                .map_err(|_| BackendError::new("a database name"))?;
            Ok((count > 0).then(|| TenantSummary {
                id: id.clone(),
                status: TenantStatus::Active,
                domains: Vec::new(),
                host: "localhost".to_owned(),
                database,
            }))
        })
    }

    fn drop_tenant<'a>(
        &'a self,
        _: &'a TenantId,
        _: &'a DatabaseName,
    ) -> BoxFuture<'a, Result<bool, BackendError>> {
        Box::pin(async { Err(BackendError::new("the made-up application drops nothing")) })
    }
}

impl World {
    /// The tenants with migrations left to run.
    fn waiting(&self) -> std::sync::MutexGuard<'_, Vec<String>> {
        self.behind.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
