//! `tenancy_error_log`, always on the central connection by name.

use laravel::db::{Connection, Values, col};

use super::queue::Pending;

pub(crate) const TABLE: &str = "tenancy_error_log";
/// Rows per page.
pub(crate) const PAGE_SIZE: u64 = 50;

pub(crate) use super::central::central;

/// Adds the failure to its entry, or a new entry within the limits. A solved one opens again.
pub(crate) async fn write(
    conn: &Connection,
    pending: &Pending,
    per_tenant: u64,
    max_rows: u64,
) -> laravel::Result<()> {
    if again(conn, pending).await? {
        return Ok(());
    }
    let event = &pending.event;
    let row = Values::new()
        .set("fingerprint", pending.fingerprint.as_str())
        .set("tenant_id", event.tenant.as_str())
        .set("kind", event.kind.as_str())
        .set("error_type", event.error_type.as_str())
        .set("message", event.message.as_str())
        .set("place", event.place.as_str())
        .set("first_at", event.at)
        .set("last_at", event.at)
        .set("hits", pending.hits)
        .set("solved_at", None::<i64>)
        .set("solved_by", None::<&str>);
    if let Err(error) = conn.table(TABLE).insert(row).await {
        // Another process may have added it in between.
        return if again(conn, pending).await? {
            Ok(())
        } else {
            Err(error)
        };
    }
    limit(conn, &event.tenant, per_tenant, max_rows).await
}

async fn again(conn: &Connection, pending: &Pending) -> laravel::Result<bool> {
    let same = || {
        conn.table(TABLE)
            .filter(col("fingerprint").eq(pending.fingerprint.as_str()))
    };
    if same().increment("hits", pending.hits).await? == 0 {
        return Ok(false);
    }
    let seen = Values::new()
        .set("last_at", pending.event.at)
        .set("solved_at", None::<i64>)
        .set("solved_by", None::<&str>);
    same().update(seen).await?;
    Ok(true)
}

/// Whether the table is there: `false` before `migrate` ran.
#[cfg_attr(not(feature = "admin-console"), allow(dead_code))]
pub(crate) async fn ready(conn: &Connection) -> laravel::Result<bool> {
    conn.schema().has_table(TABLE).await
}

/// One tenant keeps at most `per_tenant` entries. Over `max_rows`, whoever has the most loses its
/// oldest, so a noisy tenant cannot push out the others, until 5 % below the limit, so that every
/// new entry after it does not count the whole table again.
async fn limit(
    conn: &Connection,
    tenant: &str,
    per_tenant: u64,
    max_rows: u64,
) -> laravel::Result<()> {
    let own = conn
        .table(TABLE)
        .filter(col("tenant_id").eq(tenant))
        .count()
        .await?;
    if own > per_tenant {
        oldest_away(conn, tenant, own - per_tenant).await?;
    }
    let all = conn.table(TABLE).count().await?;
    if all > max_rows {
        let owners = conn
            .table(TABLE)
            .select(["tenant_id"])
            .get::<(String,)>()
            .await?;
        let mut counts = std::collections::BTreeMap::<String, u64>::new();
        for (owner,) in owners {
            *counts.entry(owner).or_default() += 1;
        }
        let excess = all - (max_rows - max_rows / 20);
        let mut take = std::collections::BTreeMap::<String, u64>::new();
        // A lowered limit is reached over several writes, each touching at most 20 owners.
        for _ in 0..excess.min(500) {
            let Some((noisiest, count)) = counts.iter_mut().max_by_key(|(_, count)| **count) else {
                break;
            };
            if take.len() == 20 && !take.contains_key(noisiest) {
                break;
            }
            *count = count.saturating_sub(1);
            *take.entry(noisiest.clone()).or_default() += 1;
        }
        for (owner, many) in take {
            oldest_away(conn, &owner, many).await?;
        }
    }
    Ok(())
}

async fn oldest_away(conn: &Connection, tenant: &str, many: u64) -> laravel::Result<()> {
    let ids: Vec<i64> = conn
        .table(TABLE)
        .select(["id"])
        .filter(col("tenant_id").eq(tenant))
        .order_by(col("last_at").asc())
        .order_by(col("id").asc())
        .limit(many.min(500))
        .get::<(i64,)>()
        .await?
        .into_iter()
        .map(|(id,)| id)
        .collect();
    if !ids.is_empty() {
        conn.table(TABLE)
            .filter(col("id").is_in(ids))
            .delete()
            .await?;
    }
    Ok(())
}

/// Removes entries not seen for `days`.
pub(crate) async fn expire(conn: &Connection, now: i64, days: i64) -> laravel::Result<()> {
    conn.table(TABLE)
        .filter(col("last_at").lt(now.saturating_sub(days.saturating_mul(86_400))))
        .delete()
        .await?;
    Ok(())
}

/// What a page asks for.
#[cfg_attr(not(feature = "admin-console"), allow(dead_code))]
#[derive(Debug, Default)]
pub(crate) struct Filter {
    /// `Some("")` is central.
    pub(crate) tenant: Option<String>,
    pub(crate) kind: Option<&'static str>,
    pub(crate) solved: Option<bool>,
    pub(crate) since: Option<i64>,
}

/// A stored entry.
#[cfg_attr(not(feature = "admin-console"), allow(dead_code))]
#[derive(Debug)]
pub(crate) struct Entry {
    pub(crate) id: i64,
    pub(crate) tenant: String,
    pub(crate) kind: String,
    pub(crate) error_type: String,
    pub(crate) message: String,
    pub(crate) place: String,
    pub(crate) first_at: i64,
    pub(crate) last_at: i64,
    pub(crate) hits: i64,
    pub(crate) solved_at: Option<i64>,
    pub(crate) solved_by: Option<String>,
}

type Columns = (
    i64,
    String,
    String,
    String,
    String,
    String,
    i64,
    i64,
    i64,
    Option<i64>,
    Option<String>,
);

const COLUMNS: [&str; 11] = [
    "id",
    "tenant_id",
    "kind",
    "error_type",
    "message",
    "place",
    "first_at",
    "last_at",
    "hits",
    "solved_at",
    "solved_by",
];

fn entry(columns: Columns) -> Entry {
    let (
        id,
        tenant,
        kind,
        error_type,
        message,
        place,
        first_at,
        last_at,
        hits,
        solved_at,
        solved_by,
    ) = columns;
    Entry {
        id,
        tenant,
        kind,
        error_type,
        message,
        place,
        first_at,
        last_at,
        hits,
        solved_at,
        solved_by,
    }
}

/// One page, newest first, and how many match.
#[cfg_attr(not(feature = "admin-console"), allow(dead_code))]
pub(crate) async fn page(
    conn: &Connection,
    filter: &Filter,
    page: u64,
) -> laravel::Result<(Vec<Entry>, u64)> {
    let query = || {
        conn.table(TABLE)
            .when_some(filter.tenant.clone(), |query, tenant| {
                query.filter(col("tenant_id").eq(tenant))
            })
            .when_some(filter.kind, |query, kind| {
                query.filter(col("kind").eq(kind))
            })
            .when_some(filter.solved, |query, solved| {
                if solved {
                    query.filter(col("solved_at").is_not_null())
                } else {
                    query.filter(col("solved_at").is_null())
                }
            })
            .when_some(filter.since, |query, since| {
                query.filter(col("last_at").gt(since))
            })
    };
    let total = query().count().await?;
    let rows = query()
        .select(COLUMNS)
        .order_by(col("last_at").desc())
        .order_by(col("id").desc())
        .for_page(page, PAGE_SIZE)
        .get::<Columns>()
        .await?;
    Ok((rows.into_iter().map(entry).collect(), total))
}

#[cfg_attr(not(feature = "admin-console"), allow(dead_code))]
pub(crate) async fn find(conn: &Connection, id: i64) -> laravel::Result<Option<Entry>> {
    Ok(conn
        .table(TABLE)
        .select(COLUMNS)
        .filter(col("id").eq(id))
        .first::<Columns>()
        .await?
        .map(entry))
}

/// Marks as solved by someone at a time, or with `None` opens it again.
#[cfg_attr(not(feature = "admin-console"), allow(dead_code))]
pub(crate) async fn solve(
    conn: &Connection,
    id: i64,
    by: Option<(&str, i64)>,
) -> laravel::Result<()> {
    let actor: Option<String> = by.map(|(actor, _)| actor.chars().take(64).collect());
    let values = Values::new()
        .set("solved_at", by.map(|(_, at)| at))
        .set("solved_by", actor.as_deref());
    conn.table(TABLE)
        .filter(col("id").eq(id))
        .update(values)
        .await?;
    Ok(())
}
