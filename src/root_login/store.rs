//! `tenancy_root_logins`: one encrypted row for each kind of server. The table comes with the
//! Admin Console's migrations; a process without the console reads it too.

use laravel::db::Connection;

use super::Family;

const TABLE: &str = "tenancy_root_logins";

/// One row. Nothing in it is readable without the key but who stored it and when.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Stored {
    pub(crate) payload: String,
    pub(crate) updated_by: String,
    pub(crate) updated_at: i64,
}

impl Stored {
    /// A short hash of the stored text, which is encrypted: it says nothing about the login.
    pub(crate) fn mark(&self) -> String {
        super::connect::mark(&self.payload)
    }
}

const fn select(family: Family) -> &'static str {
    match family {
        Family::MySql => {
            "SELECT payload, updated_by, updated_at FROM tenancy_root_logins WHERE family = 'mysql'"
        }
        Family::Postgres => {
            "SELECT payload, updated_by, updated_at FROM tenancy_root_logins WHERE family = 'pgsql'"
        }
    }
}

/// Whether the table is there.
pub(crate) async fn ready(conn: &Connection) -> laravel::Result<bool> {
    conn.schema().has_table(TABLE).await
}

/// The stored login. `None` when there is none, also before the table was made. Read from the
/// writer: a replica may not have a login that was stored a moment ago.
pub(crate) async fn find(conn: &Connection, family: Family) -> laravel::Result<Option<Stored>> {
    if !ready(conn).await? {
        return Ok(None);
    }
    let row = conn
        .query(select(family))
        .use_write_connection()
        .select_one()
        .await?;
    row.map(|row| -> laravel::Result<Stored> {
        Ok(Stored {
            payload: row.try_get("payload")?,
            updated_by: row.try_get("updated_by")?,
            updated_at: row.try_get("updated_at")?,
        })
    })
    .transpose()
}

/// Stores `row` in place of an earlier one.
#[cfg(feature = "admin-console")]
pub(crate) async fn save(conn: &Connection, family: Family, row: &Stored) -> laravel::Result<()> {
    conn.transaction(async |_| {
        clear(conn, family).await?;
        let values = laravel::db::Values::new()
            .set("family", family.key())
            .set("payload", row.payload.as_str())
            .set("updated_by", row.updated_by.as_str())
            .set("updated_at", row.updated_at);
        conn.table(TABLE).insert(values).await?;
        Ok(())
    })
    .await
}

#[cfg(feature = "admin-console")]
pub(crate) async fn clear(conn: &Connection, family: Family) -> laravel::Result<()> {
    conn.table(TABLE)
        .filter(laravel::db::col("family").eq(family.key()))
        .delete()
        .await?;
    Ok(())
}
