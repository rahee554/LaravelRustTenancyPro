//! The journal: the table `tenant_moves`. Every write names the state and the run it expects, so a
//! run that was held up while another took over changes nothing.

use laravel::db::{self, Connection, Row, col};

use super::error::{MoveError, MoveResult};
use super::place::{IN_TENANTS, NEW, OLD, Place, PlaceRow};
use super::state::{Kept, MoveState};
use crate::ops::admin::lookup::connection;
use crate::tenant::TenantId;

pub(super) const MOVES: &str = "tenant_moves";

/// A run that has not reported for this long is taken to be dead.
pub(super) const DEAD_AFTER: i64 = 120;

/// One row of `tenant_moves`.
#[derive(Debug, Clone, Default)]
pub(crate) struct Move {
    /// The row's `token`.
    pub(crate) id: String,
    /// The tenant that moves, or that the copy becomes.
    pub(crate) tenant: String,
    /// The tenant a copy is made of.
    pub(crate) from_tenant: Option<String>,
    /// The domain of the copy.
    pub(crate) domain: Option<String>,
    pub(crate) state: MoveState,
    pub(crate) kept: Kept,
    pub(crate) run: String,
    pub(crate) beat_at: i64,
    pub(crate) proof: i32,
    pub(crate) old: Place,
    pub(crate) new: Place,
    /// Rows and a digest of the source, as `rows:hex`.
    pub(crate) evidence: Option<String>,
    pub(crate) notes: Option<String>,
    /// Also the start of the maintenance this move began.
    pub(crate) started_at: i64,
    pub(crate) switched_at: Option<i64>,
}

impl Move {
    pub(crate) fn is_copy(&self) -> bool {
        self.from_tenant.is_some()
    }

    /// The tenant whose database is read.
    pub(crate) fn source_tenant(&self) -> &str {
        self.from_tenant.as_deref().unwrap_or(&self.tenant)
    }

    /// The place that is kept beside the tenant's own.
    pub(crate) fn kept_place(&self) -> Option<&Place> {
        match self.kept {
            Kept::Nothing => None,
            Kept::Old => Some(&self.old),
            Kept::New => Some(&self.new),
        }
    }
}

pub(super) fn failed(what: &'static str) -> impl Fn(laravel::Error) -> MoveError {
    move |error| {
        let code = error
            .downcast_ref::<db::DatabaseError>()
            .and_then(db::DatabaseError::as_server_error)
            .map(|server| (server.code.clone(), server.mysql_errno));
        tracing::error!(?code, what, "the journal of tenant moves");
        MoveError::failed(format!("{what} failed"))
    }
}

pub(super) const READING: &str = "reading the journal of moves (the central table `tenant_moves`)";
pub(super) const WRITING: &str = "writing the journal of moves";

fn place(row: &Row, names: [&'static str; 7]) -> laravel::Result<Place> {
    let [engine, database, host, port, username, password, user_host] = names;
    Ok(Place {
        engine: row.try_get(engine)?,
        database: row.try_get(database)?,
        host: row.try_get(host)?,
        port: row.try_get(port)?,
        username: row.try_get(username)?,
        password: row.try_get(password)?,
        user_host: row.try_get(user_host)?,
    })
}

fn decode(row: &Row) -> MoveResult<Move> {
    let unusable = || MoveError::failed("the journal of moves holds a row that cannot be read");
    let read = |row: &Row| -> laravel::Result<_> {
        Ok((
            Move {
                id: row.try_get("token")?,
                tenant: row.try_get("tenant_id")?,
                from_tenant: row.try_get("from_tenant")?,
                domain: row.try_get("domain")?,
                run: row.try_get("run")?,
                beat_at: row.try_get("beat_at")?,
                old: place(row, OLD)?,
                new: place(row, NEW)?,
                evidence: row.try_get("evidence")?,
                notes: row.try_get("notes")?,
                started_at: row.try_get("started_at")?,
                switched_at: row.try_get("switched_at")?,
                ..Move::default()
            },
            row.try_get::<String>("state")?,
            row.try_get::<Option<String>>("kept")?,
            row.try_get::<i64>("proof")?,
        ))
    };
    let (mut found, state, kept, proof) = read(row).map_err(failed(READING))?;
    found.state = state.parse().map_err(|_| unusable())?;
    found.kept = Kept::parse(kept.as_deref()).map_err(|_| unusable())?;
    found.proof = i32::try_from(proof).map_err(|_| unusable())?;
    Ok(found)
}

pub(super) fn central(name: &str) -> MoveResult<Connection> {
    Ok(connection(name)?)
}

/// The last move of `tenant`.
pub(super) async fn latest(name: &str, tenant: &TenantId) -> MoveResult<Option<Move>> {
    let id = tenant.as_str();
    let conn = central(name)?;
    let row = db::query!(
        conn,
        "SELECT * FROM tenant_moves WHERE tenant_id = {id} ORDER BY id DESC LIMIT 1"
    )
    .use_write_connection()
    .select_one()
    .await
    .map_err(failed(READING))?;
    let found = row.as_ref().map(decode).transpose()?;
    // A collation may match another spelling.
    Ok(found.filter(|found| found.tenant == id))
}

pub(super) async fn by_id(name: &str, token: &str) -> MoveResult<Move> {
    let conn = central(name)?;
    let row = db::query!(conn, "SELECT * FROM tenant_moves WHERE token = {token}")
        .use_write_connection()
        .select_one()
        .await
        .map_err(failed(READING))?;
    row.as_ref()
        .map(decode)
        .transpose()?
        .ok_or_else(|| MoveError::failed("the move is no longer in the journal"))
}

/// The tenant's place as its record has it now. Refuses one that is unfinished or shares a
/// database.
pub(super) async fn place_of(
    conn: &Connection,
    tenant: &str,
) -> laravel::Result<MoveResult<Place>> {
    let own = || conn.table("tenants").filter(col("id").eq(tenant));
    let flags = own()
        .select(["id", "database_mode", "provisioning"])
        .use_write_connection()
        .first::<(String, Option<String>, bool)>()
        .await?;
    let row = own()
        .select(IN_TENANTS)
        .use_write_connection()
        .first::<PlaceRow>()
        .await?;
    Ok(match (flags, row) {
        (Some((id, mode, unfinished)), Some(row)) if id == tenant => {
            if unfinished {
                Err(MoveError::refused("the tenant's create is not finished"))
            } else if mode.as_deref() != Some("dedicated") {
                Err(MoveError::refused(
                    "the tenant has no database of its own (its mode is not `dedicated`)",
                ))
            } else {
                Ok(Place::from(row))
            }
        }
        _ => Err(MoveError::refused(format!("there is no tenant `{tenant}`"))),
    })
}

pub(super) async fn current_place(name: &str, tenant: &str) -> MoveResult<Place> {
    place_of(&central(name)?, tenant)
        .await
        .map_err(failed("reading the tenant's record"))?
}

pub(super) fn now() -> i64 {
    i64::try_from(crate::maintenance::now_unix_seconds()).unwrap_or(i64::MAX)
}
