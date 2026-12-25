//! The module rules: rows `module:<key>` of the console's table of owner defaults, on the
//! application's default connection, where the console's tables are. One more row holds their
//! revision, so that of two writers who read the same rules only one saves.
//!
//! The rules written in the code (the module file) are the ground: a row stands only for a module
//! whose rule was changed here, so choosing the code's rule again removes it.

use std::collections::{BTreeMap, BTreeSet};

use laravel::db::{self, Connection, Values, col};

use super::sql::failed;
use crate::backend::BackendResult;
use crate::module_rules::{Rules, Start};
use crate::modules::ModuleCatalog;

const DEFAULTS: &str = "tenancy_admin_defaults";
const PREFIX: &str = "module:";
const REVISION: &str = "modules.revision";

async fn table() -> laravel::Result<Option<Connection>> {
    let conn = db::connection(&laravel::config().database.default)?;
    let there = conn.schema().has_table(DEFAULTS).await?;
    Ok(there.then_some(conn))
}

async fn rows(conn: &Connection) -> laravel::Result<Vec<(String, String)>> {
    conn.table(DEFAULTS)
        .select(["name", "value"])
        .use_write_connection()
        .get::<(String, String)>()
        .await
}

/// The rules of the code with the changed ones over them. Only the code's while the table is not
/// there (an application without the console).
pub(crate) async fn read(catalog: &ModuleCatalog) -> BackendResult<Rules> {
    let own = catalog.own_rules().cloned().unwrap_or_default();
    let read = async {
        let Some(conn) = table().await? else {
            return Ok(own);
        };
        let mut rules: BTreeMap<String, Start> = own
            .iter()
            .map(|(module, rule)| (module.to_owned(), rule))
            .collect();
        for (name, word) in rows(&conn).await? {
            if let (Some(module), Some(rule)) = (name.strip_prefix(PREFIX), Start::parse(&word)) {
                rules.insert(module.to_owned(), rule);
            }
        }
        Ok::<_, laravel::Error>(Rules::new(rules))
    };
    read.await
        .map_err(|error| failed("reading the module rules", &error))
}

/// How often the rules were saved.
pub(crate) async fn revision() -> BackendResult<u64> {
    let read = async {
        let Some(conn) = table().await? else {
            return Ok(0);
        };
        let row = conn
            .table(DEFAULTS)
            .select(["value"])
            .filter(col("name").eq(REVISION))
            .use_write_connection()
            .first::<(String,)>()
            .await?;
        Ok::<_, laravel::Error>(row.and_then(|(n,)| n.parse().ok()).unwrap_or(0))
    };
    read.await
        .map_err(|error| failed("reading the module rules", &error))
}

/// Replaces every module rule; other defaults stay. `false`, and nothing written, when the
/// rules are no longer at revision `expected`.
pub(crate) async fn save(
    catalog: &ModuleCatalog,
    rules: &Rules,
    by: &str,
    expected: u64,
) -> BackendResult<bool> {
    let own = catalog.own_rules().cloned().unwrap_or_default();
    let named: BTreeSet<&str> = catalog
        .keys()
        .chain(rules.iter().map(|(module, _)| module))
        .collect();
    let changed: Vec<(&str, Start)> = named
        .into_iter()
        .map(|module| (module, rules.start(module)))
        .filter(|(module, rule)| *rule != own.start(module))
        .collect();
    let saved = async {
        let conn = table().await?.ok_or_else(|| {
            laravel::Error::msg(
                "the table of the console's defaults is missing: add TenancyAdminProvider \
                 (feature `admin-console`) and run migrate",
            )
        })?;
        let now = laravel::now().timestamp().as_second();
        let row = |name: String, value: String| {
            Values::new()
                .set("name", name)
                .set("value", value)
                .set("actor", by)
                .set("updated_at", now)
        };
        // Outside the transaction: two first writers must not deadlock on it.
        conn.table(DEFAULTS)
            .insert_or_ignore(row(REVISION.to_owned(), "0".to_owned()))
            .await?;
        conn.transaction(async |_| {
            // Compare and set, first: it locks the row, so the second writer waits and misses.
            let next = expected.saturating_add(1).to_string();
            let moved = conn
                .table(DEFAULTS)
                .filter(col("name").eq(REVISION))
                .filter(col("value").eq(expected.to_string()))
                .update(Values::new().set("value", next).set("actor", by))
                .await?;
            if moved != 1 {
                return Ok(false);
            }
            let old: Vec<String> = self::rows(&conn)
                .await?
                .into_iter()
                .map(|(name, _)| name)
                .filter(|name| name.starts_with(PREFIX))
                .collect();
            if !old.is_empty() {
                conn.table(DEFAULTS)
                    .filter(col("name").is_in(old))
                    .delete()
                    .await?;
            }
            for (module, rule) in &changed {
                let name = format!("{PREFIX}{module}");
                conn.table(DEFAULTS)
                    .insert(row(name, rule.as_str().to_owned()))
                    .await?;
            }
            Ok::<_, laravel::Error>(true)
        })
        .await
    };
    saved
        .await
        .map_err(|error| failed("saving the module rules", &error))
}
