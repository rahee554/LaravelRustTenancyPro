//! The sizes part of a tenant's Database tab: the database now, within a time limit, against the
//! stored measurements.

use std::time::Duration;

use laravel::db::Connection;

use super::actions::{Look, form, hidden};
use super::parts::{self, Frame};
use super::size_words;
use crate::admin_console::format;
use crate::admin_console::html::Html;
use crate::admin_console::jobs;
use crate::admin_console::role::AdminRole;
use crate::admin_console::sizes::{self, Refused, change, settings};
use crate::admin_console::store::sizes::{self as store, Latest};
use crate::ops::usage::{Detail, RELATION_LIMIT, Relations, SPLIT_LIMIT};

const SHARED: &str = "This tenant's data is in the shared database. The size of that database \
                      cannot be split by tenant, so none is shown here.";

/// The database now; `Err` holds why it is not shown.
/// What the tab waits for the total: with the other limits it stays under the 30 s of a handler.
const TOTAL_LIMIT: Duration = Duration::from_secs(5);

type Live = Result<(Detail, Option<Relations>, Option<&'static str>), Refused>;

async fn live(id: &str) -> Live {
    let total = async {
        let found = sizes::reach(id).await?;
        let detail = found
            .meter
            .total(&found.id, &found.tenant.database)
            .await
            .map_err(|_| Refused::Failed("The database did not answer"))?;
        Ok::<_, Refused>((found, detail))
    };
    let (found, mut detail) = laravel::task::timeout(TOTAL_LIMIT, total)
        .await
        .unwrap_or(Err(Refused::Failed("The database did not answer in time")))?;
    let database = &found.tenant.database;
    found
        .meter
        .split(&found.id, database, &mut detail, SPLIT_LIMIT)
        .await;
    // Sizes per table may be missing where the total is not.
    let relations = found.meter.relations(&found.id, database);
    let relations = laravel::task::timeout(sizes::RELATIONS_LIMIT, relations)
        .await
        .ok()
        .and_then(Result::ok);
    Ok((detail, relations, found.engine))
}

/// The sizes of the tenant `id`, which exists. With `answered` false its database has just not
/// answered, and is not waited for a second time.
pub(crate) async fn section(
    frame: &Frame<'_>,
    conn: &Connection,
    id: &str,
    answered: bool,
) -> laravel::Result<Html> {
    let found = if answered {
        live(id).await
    } else {
        // Loading the tenant opens no tenant database, and tells a shared one apart.
        match laravel::task::timeout(TOTAL_LIMIT, sizes::reach(id)).await {
            Ok(Err(Refused::Shared)) => Err(Refused::Shared),
            _ => Err(Refused::Failed("The database did not answer")),
        }
    };
    let now = frame.arrival.now;
    let stored = store::find(conn, id).await?;
    // The stored mark counts only when the database could not be looked at now: the tenant may
    // have moved since.
    let marked = found.is_err() && stored.as_ref().is_some_and(Latest::is_shared);
    if matches!(found, Err(Refused::Shared)) || marked {
        return Ok(parts::paragraph(SHARED));
    }
    let today = change::day(now);
    let week = store::at_or_before(conn, id, today - 7).await?;
    let month = store::at_or_before(conn, id, today - 30).await?;

    let mut html = Html::default();
    if frame.role >= AdminRole::Operator {
        let fields = hidden("request", &jobs::request_key()?);
        let path = format!("/tenants/{id}/database/measure");
        html = html.part(form(frame, &path, fields, "Measure sizes", Look::Plain));
    }
    let measured = stored.as_ref().and_then(|row| row.taken_at);
    let measured = measured.map_or_else(|| "never".to_owned(), format::time);
    html = match &found {
        Ok((detail, _, engine)) => {
            let current = change::stored(detail.bytes);
            let last = stored.as_ref().and_then(Latest::point);
            html.part(facts(
                &[
                    ("Size now", size_words::size(Some(current), *engine)),
                    ("Data", part_of(detail.data_bytes, *engine)),
                    ("Indexes", part_of(detail.index_bytes, *engine)),
                    ("Tables", detail.tables.to_string()),
                    (
                        "Rows (estimate)",
                        detail
                            .rows
                            .map_or_else(|| "not known".to_owned(), |n| n.to_string()),
                    ),
                    ("Since the last measurement", change::words(current, last)),
                    ("Over 7 days", change::words(current, week)),
                    ("Over 30 days", change::words(current, month)),
                    ("Last stored measurement", measured),
                ],
                current,
            ))
        }
        Err(refused) => {
            let why = match refused {
                Refused::Failed(why) => *why,
                Refused::Shared => SHARED,
            };
            let kept = match stored.as_ref() {
                Some(row) if row.total.is_some() => format!(
                    "{why}. The last stored size is {}, measured {measured}.",
                    size_words::size(row.total, row.engine.as_deref())
                ),
                _ => format!("{why}. No size is stored yet."),
            };
            html.part(parts::paragraph(&kept))
        }
    };
    if change::over(
        match &found {
            Ok((detail, ..)) => Some(change::stored(detail.bytes)),
            Err(_) => stored.as_ref().and_then(|row| row.total),
        },
        settings::current().warn_mb,
    ) {
        html = html.raw("<p><strong>This database is over the warning limit.</strong></p>");
    }
    if let Ok((_, relations, engine)) = &found {
        html = match relations {
            Some(relations) => html.part(tables(relations, *engine)),
            None => html.part(parts::paragraph(
                "Sizes per table are not available on this database.",
            )),
        };
    }
    Ok(html)
}

fn part_of(bytes: Option<u64>, engine: Option<&str>) -> String {
    size_words::size(bytes.map(change::stored), engine)
}

fn facts(entries: &[(&'static str, String)], total: i64) -> Html {
    let mut list = Html::default().raw("<dl>");
    for (term, value) in entries {
        list = list
            .raw("<dt>")
            .raw(term)
            .raw("</dt><dd>")
            .text(value)
            .raw("</dd>");
    }
    let mut html = list.raw("</dl>");
    if total > 0 {
        html = html.part(parts::paragraph(
            "The total can be more than data and indexes: it also holds the engine's own \
             records, free space and, on SQLite, the write-ahead log.",
        ));
    }
    html
}

fn tables(relations: &Relations, engine: Option<&str>) -> Html {
    let whole = |a: Option<u64>, b: Option<u64>| {
        change::stored(a.unwrap_or(0).saturating_add(b.unwrap_or(0)))
    };
    let largest = relations
        .tables
        .iter()
        .map(|table| whole(table.bytes, table.index_bytes))
        .max()
        .unwrap_or(0);
    let mut rows = Html::default();
    for table in &relations.tables {
        rows = rows.part(parts::row([
            parts::text(&table.name),
            parts::text(&part_of(table.bytes, engine)),
            parts::text(&part_of(table.index_bytes, engine)),
            parts::text(
                &table
                    .rows
                    .map_or_else(|| "not known".to_owned(), |n| n.to_string()),
            ),
            size_words::bar(whole(table.bytes, table.index_bytes), largest),
        ]));
    }
    let mut html = parts::heading("Size by table").part(parts::table(
        "Size by table",
        &["Table", "Data", "Indexes", "Rows (estimate)", "Share"],
        rows,
    ));
    if relations.tables.len() >= RELATION_LIMIT {
        html = html.part(parts::paragraph(&format!(
            "Only the {RELATION_LIMIT} largest tables are listed."
        )));
    }
    html = html.part(parts::heading("Size by index"));
    let Some(indexes) = &relations.indexes else {
        return html.part(parts::paragraph(
            "MySQL and MariaDB do not tell a tenant's login the size of one index. The table \
             above shows each table's indexes together.",
        ));
    };
    let largest = indexes
        .iter()
        .map(|index| whole(index.bytes, None))
        .max()
        .unwrap_or(0);
    let mut rows = Html::default();
    for index in indexes {
        rows = rows.part(parts::row([
            parts::text(&index.name),
            parts::text(&index.table),
            parts::text(&part_of(index.bytes, engine)),
            size_words::bar(whole(index.bytes, None), largest),
        ]));
    }
    html.part(parts::table(
        "Size by index",
        &["Index", "Table", "Size", "Share"],
        rows,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_wait_of_the_tab_fits_in_a_request() {
        // The structure read before the sizes gives up after 5 s.
        let waits = Duration::from_secs(5) + TOTAL_LIMIT + SPLIT_LIMIT + sizes::RELATIONS_LIMIT;
        assert!(waits < Duration::from_secs(30), "{waits:?}");
    }
}
