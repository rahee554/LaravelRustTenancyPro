//! [`CentralSiteSource`]: each tenant's homepage from its own row of the central `tenants` table,
//! on MySQL, MariaDB, PostgreSQL or SQLite.
//!
//! `has_homepage` is the switch. The page is the member `homepage` of the JSON column `data`, with a
//! revision that a save must name, so two editors cannot overwrite each other unseen. Nothing is
//! cached: a change is served by every server at its next request. Every statement names its
//! connection and is keyed on one tenant id.
//!
//! It is not a [`SiteSource`](super::SiteSource), because that trait cannot wait for a database.

use laravel::db::{self, Connection};
use serde_json::{Map, Value, json};

use super::{Draft, SiteProfile};
use crate::scope::TenantScope;

/// The member of `tenants.data`.
const MEMBER: &str = "homepage";

/// Homepages in the central registry.
#[derive(Debug, Clone)]
pub struct CentralSiteSource {
    connection: String,
}

/// One tenant's row, as far as its homepage goes.
#[derive(Debug)]
pub(crate) struct Record {
    /// `tenants.name`, when it is not blank.
    pub(crate) name: Option<String>,
    pub(crate) on: bool,
    pub(crate) status: String,
    /// Zero until a homepage was saved.
    pub(crate) revision: u64,
    /// The saved page, or the starting page made from the tenant's name.
    pub(crate) draft: Draft,
}

/// How a save ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Saved {
    Yes,
    /// Somebody saved since the revision the writer read. Nothing was written.
    Changed,
    NoTenant,
}

impl CentralSiteSource {
    /// Reads the framework connection registered as `central_connection`.
    pub fn new(central_connection: impl Into<String>) -> Self {
        Self {
            connection: central_connection.into(),
        }
    }

    /// The scope's tenant's homepage; `None` when it is off or what is stored is not a valid one.
    ///
    /// # Errors
    ///
    /// The central database's error.
    pub async fn profile(&self, scope: &TenantScope) -> laravel::Result<Option<SiteProfile>> {
        let record = self.read(scope.tenant_id().as_str()).await?;
        Ok(record
            .filter(|record| record.on)
            .and_then(|record| record.draft.check().ok()))
    }

    fn central(&self) -> laravel::Result<Connection> {
        db::connection(&self.connection)
    }

    /// The row of exactly this id.
    pub(crate) async fn read(&self, id: &str) -> laravel::Result<Option<Record>> {
        let central = self.central()?;
        let found = db::query!(
            central,
            "SELECT id, name, status, has_homepage, data FROM tenants WHERE id = {id}"
        )
        .use_write_connection()
        .select_one()
        .await?;
        let Some(row) = found else {
            return Ok(None);
        };
        // A collation may match another spelling.
        if row.try_get::<String>("id")? != id {
            return Ok(None);
        }
        let name = row.try_get::<Option<String>>("name")?;
        let (revision, saved) = stored(&object(row.try_get::<Option<Value>>("data")?)?)?;
        let name = name.filter(|name| !name.trim().is_empty());
        Ok(Some(Record {
            on: row.try_get::<bool>("has_homepage")?,
            status: row.try_get::<String>("status")?,
            revision,
            draft: saved.unwrap_or_else(|| Draft::starting(name.as_deref().unwrap_or(id))),
            name,
        }))
    }

    /// Stores the page if it is still at `revision`. The caller has checked the draft.
    pub(crate) async fn save(
        &self,
        id: &str,
        revision: u64,
        draft: &Draft,
    ) -> laravel::Result<Saved> {
        let central = self.central()?;
        central
            .transaction(async |tx| {
                // Locks the row, or takes SQLite's write lock, before it is read.
                db::query!(tx, "UPDATE tenants SET data = data WHERE id = {id}")
                    .statement()
                    .await?;
                let found = db::query!(tx, "SELECT data FROM tenants WHERE id = {id}")
                    .select_one()
                    .await?;
                let Some(row) = found else {
                    return Ok(Saved::NoTenant);
                };
                let mut data = object(row.try_get::<Option<Value>>("data")?)?;
                if stored(&data)?.0 != revision {
                    return Ok(Saved::Changed);
                }
                let member = json!({ "revision": revision + 1, "page": draft });
                data.insert(MEMBER.to_owned(), member);
                let text = serde_json::to_string(&Value::Object(data))?;
                db::query!(tx, "UPDATE tenants SET data = {text} WHERE id = {id}")
                    .statement()
                    .await?;
                Ok(Saved::Yes)
            })
            .await
    }

    /// Turns the homepage on or off. The saved page is not touched.
    pub(crate) async fn switch(&self, id: &str, on: bool) -> laravel::Result<()> {
        let central = self.central()?;
        db::query!(
            central,
            "UPDATE tenants SET has_homepage = {on} WHERE id = {id}"
        )
        .statement()
        .await?;
        Ok(())
    }
}

/// `data` as an object; SQL `NULL` is empty. Anything else is never overwritten.
fn object(column: Option<Value>) -> laravel::Result<Map<String, Value>> {
    match column {
        None | Some(Value::Null) => Ok(Map::new()),
        Some(Value::Object(object)) => Ok(object),
        Some(_) => Err(laravel::Error::msg("tenants.data isn't a JSON object")),
    }
}

/// The revision and page in `data`.
fn stored(data: &Map<String, Value>) -> laravel::Result<(u64, Option<Draft>)> {
    let Some(member) = data.get(MEMBER) else {
        return Ok((0, None));
    };
    let revision = member.get("revision").and_then(Value::as_u64);
    let page = member
        .get("page")
        .cloned()
        .map(serde_json::from_value::<Draft>);
    match (revision, page) {
        (Some(revision), Some(Ok(page))) => Ok((revision, Some(page))),
        _ => Err(laravel::Error::msg("the stored homepage isn't readable")),
    }
}
