//! Questions a move asks of the tenant's databases and records, each on a connection of its own.

use laravel::config::database::ConnectionConfig;
use laravel::db::{self, Connection, Migrations, Values, col};

use super::error::{MoveError, MoveResult};
use super::journal::now;
use super::place::Place;
use crate::commands::TenantModuleStore;
use crate::identity::{IdentityError, MarkState, read_mark, required, write_mark};
use crate::laravel::ModuleMigrations;
use crate::module_backend::names;
use crate::modules::{ModuleCatalog, TenantModules};
use crate::ops::admin::lookup::connection;
use crate::pool::ConnectionEngine;
use crate::tenant::TenantId;
use crate::transfer::run::Digests;
use crate::transfer::session::Session;

const MIGRATIONS: &str = "migrations";

fn failed(what: &'static str) -> impl Fn(laravel::Error) -> MoveError {
    move |_| MoveError::failed(format!("{what} failed"))
}

/// The migrations a database can have: those of the tenant's modules, and per other module of the
/// catalog the ones that only it adds. A disabled module leaves its tables and its data behind.
pub(super) struct Sets {
    others: Vec<(String, Vec<String>)>,
    keys: Vec<String>,
    catalog: ModuleCatalog,
    modules: ModuleMigrations,
}

fn build(
    catalog: &ModuleCatalog,
    modules: &ModuleMigrations,
    keys: &[String],
) -> Option<Migrations> {
    let selection = TenantModules::from_selection(catalog, keys.iter().map(String::as_str)).ok()?;
    modules.for_tenant(catalog, &selection).ok()
}

/// The migration sets of `tenant`, from the registered module store.
pub(super) async fn sets(tenant: &TenantId) -> MoveResult<Sets> {
    let missing = |_| MoveError::refused("no module store and migrations are registered");
    let store = laravel::resolve::<dyn TenantModuleStore>()
        .await
        .map_err(missing)?;
    let modules = laravel::resolve::<ModuleMigrations>()
        .await
        .map_err(missing)?;
    let keys = store
        .stored(tenant)
        .await?
        .ok_or_else(|| MoveError::refused(format!("there is no tenant `{tenant}`")))?;
    let catalog = store.catalog().clone();
    let enabled = build(&catalog, &modules, &keys).ok_or_else(|| {
        MoveError::refused("the tenant's modules do not match the application's catalog")
    })?;
    let own = names(&enabled);
    let mut others = Vec::new();
    for key in catalog.keys() {
        let mut more = keys.clone();
        more.push(key.to_owned());
        if keys.iter().any(|k| k == key) {
            continue;
        }
        if let Some(set) = build(&catalog, &modules, &more) {
            let extra: Vec<String> = names(&set)
                .into_iter()
                .filter(|n| !own.contains(n))
                .collect();
            others.push((key.to_owned(), extra));
        }
    }
    Ok(Sets {
        others,
        keys,
        modules: (*modules).clone(),
        catalog,
    })
}

impl Sets {
    /// The set that makes a database with exactly the migrations `ran`.
    pub(super) fn matching(self, ran: &[String]) -> MoveResult<Migrations> {
        let mut keys = self.keys;
        for (key, extra) in self.others {
            if extra.iter().any(|name| ran.contains(name)) {
                keys.push(key);
            }
        }
        let set = build(&self.catalog, &self.modules, &keys).ok_or_else(|| {
            MoveError::refused("the migrations of the tenant's database match no set of modules")
        })?;
        let expected = names(&set);
        if let Some(name) = expected.iter().find(|name| !ran.contains(name)) {
            return Err(MoveError::refused(format!(
                "the migration `{name}` has not run for this tenant; run tenant:migrate first"
            )));
        }
        if let Some(name) = ran.iter().find(|name| !expected.contains(name)) {
            return Err(MoveError::refused(format!(
                "the tenant's database has run the migration `{name}`, which this application \
                 does not have"
            )));
        }
        Ok(set)
    }
}

/// The migrations the database of `session` has run.
pub(super) async fn migrations_run(session: &mut Session) -> MoveResult<Vec<String>> {
    let rows: Vec<(String,)> = session
        .tx
        .query("SELECT migration FROM migrations")
        .select_as()
        .await
        .map_err(failed("reading the tenant's migrations"))?;
    Ok(rows.into_iter().map(|(name,)| name).collect())
}

fn connect(config: ConnectionConfig) -> MoveResult<Connection> {
    db::manager()
        .connect(config.max_connections(1))
        .map_err(failed("opening the tenant's database"))
}

fn unmarked(error: IdentityError) -> MoveError {
    match error {
        IdentityError::Unavailable => MoveError::failed(error.to_string()),
        _ => MoveError::refused(error.to_string()),
    }
}

/// Refuses a database with another tenant's mark, and, while `TENANCY_PRO_DATABASE_IDENTITY` is
/// on, one without a mark: a request would refuse it too.
async fn own_mark(conn: &Connection, tenant: &TenantId, required: bool) -> MoveResult {
    match read_mark(conn, tenant).await.map_err(unmarked)? {
        MarkState::Own => Ok(()),
        MarkState::Missing if !required => Ok(()),
        MarkState::Missing => Err(unmarked(IdentityError::Missing)),
        MarkState::Unfinished => Err(unmarked(IdentityError::Unfinished)),
        _ => Err(unmarked(IdentityError::OtherTenant)),
    }
}

/// Before anything is made: the current database is the tenant's by its mark.
pub(super) async fn belongs_to(config: ConnectionConfig, tenant: &TenantId) -> MoveResult {
    let conn = connect(config)?;
    let done = own_mark(&conn, tenant, required()).await;
    conn.close().await;
    done
}

/// Writes down in the new database whose it is, whatever the setting says, and reads it back.
pub(super) async fn mark(config: ConnectionConfig, tenant: &TenantId) -> MoveResult {
    let conn = connect(config)?;
    let done = write_mark(&conn, tenant).await.map_err(unmarked);
    conn.close().await;
    done
}

/// Whether a request of `tenant` could use the database: it opens, knows its migrations and has no
/// other tenant's mark.
pub(super) async fn answers(config: ConnectionConfig, tenant: &TenantId) -> MoveResult {
    let conn = connect(config)?;
    let marked = own_mark(&conn, tenant, required()).await;
    let found = conn.table(MIGRATIONS).use_write_connection().count().await;
    conn.close().await;
    marked?;
    match found.map_err(failed("reading the database with the tenant's login"))? {
        0 => Err(MoveError::failed("the tenant's database is empty")),
        _ => Ok(()),
    }
}

/// Through the tenant's own login: the database is marked as the tenant's, every table has the rows
/// that were copied, a row can be written and read, and is gone after a rollback.
pub(super) async fn probe_as_tenant(
    engine: ConnectionEngine,
    config: ConnectionConfig,
    tenant: &TenantId,
    copied: &Digests,
) -> MoveResult {
    let conn = connect(config)?;
    let done = match own_mark(&conn, tenant, true).await {
        Ok(()) => probe(engine, &conn, copied).await,
        Err(why) => Err(why),
    };
    conn.close().await;
    done
}

async fn probe(engine: ConnectionEngine, conn: &Connection, copied: &Digests) -> MoveResult {
    let reading = failed("reading the new database with the tenant's login");
    for (table, digest) in copied {
        let rows = conn.table(table.as_str()).count().await.map_err(&reading)?;
        if rows != digest.rows {
            return Err(MoveError::refused(format!(
                "the tenant's login sees {rows} rows in table {table:?}, and {} were copied",
                digest.rows
            )));
        }
    }
    let name = format!("move_probe_{}", now());
    let own = || {
        conn.table(MIGRATIONS)
            .filter(col("migration").eq(name.as_str()))
    };
    let written = conn
        .transaction(async |_| {
            let row = Values::new()
                .set("migration", name.as_str())
                .set("batch", 0);
            conn.table(MIGRATIONS).insert(row).await?;
            let seen = own().count().await?;
            // An error, so that nothing stays.
            Err::<(), _>(laravel::Error::msg(format!("seen {seen}")))
        })
        .await;
    if !written.is_err_and(|error| error.to_string() == "seen 1") {
        return Err(MoveError::failed(format!(
            "writing to the new `{engine}` database with the tenant's login failed"
        )));
    }
    match own().count().await.map_err(&reading)? {
        0 => Ok(()),
        _ => Err(MoveError::failed(
            "the new database did not undo a transaction",
        )),
    }
}

/// Refuses when any tenant's record names the database at `place`.
pub(super) async fn not_in_use(central: &str, place: &Place) -> MoveResult {
    let used = connection(central)?
        .table("tenants")
        .filter(col("database").eq(place.name()?.as_str()))
        .use_write_connection()
        .count()
        .await
        .map_err(failed("asking whether the database is in use"))?;
    if used == 0 {
        return Ok(());
    }
    Err(MoveError::refused(
        "a tenant's record names that database, so it is not removed",
    ))
}
