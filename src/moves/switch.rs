//! The central transactions of a move: its first row, and the switch of the tenant's record.

use laravel::db::{self, Connection, Values, col};

use super::error::{MoveError, MoveResult};
use super::journal::{MOVES, Move, WRITING, central, failed, now, place_of};
use super::journal_steps::{entered, write_step};
use super::place::{IN_TENANTS, NEW, OLD, Place};
use super::state::MoveState;

/// Runs `work` in one central transaction. A refusal rolls everything back.
async fn whole<T, Fut>(
    name: &str,
    what: &'static str,
    work: impl FnOnce(Connection) -> Fut,
) -> MoveResult<T>
where
    Fut: Future<Output = laravel::Result<MoveResult<T>>>,
{
    let conn = central(name)?;
    // Runs on the transaction: it is polled in there.
    let work = work(conn.clone());
    let refusal = std::sync::Mutex::new(None);
    let done = conn
        .transaction(async |_| match work.await? {
            Ok(done) => Ok(done),
            Err(why) => {
                if let Ok(mut slot) = refusal.lock() {
                    *slot = Some(why);
                }
                Err(laravel::Error::msg("refused"))
            }
        })
        .await;
    let refusal = refusal.into_inner().ok().flatten();
    match (done, refusal) {
        (Ok(done), _) => Ok(done),
        (Err(_), Some(why)) => Err(why),
        (Err(error), None) => Err(failed(what)(error)),
    }
}

/// Holds the tenant's row until the transaction ends. A write that changes nothing does it on
/// every engine; SQLite locks no row for a read.
async fn hold(conn: &Connection, tenant: &str) -> laravel::Result<()> {
    conn.table("tenants")
        .filter(col("id").eq(tenant))
        .update(Values::new().set("provisioning", db::raw!("provisioning")))
        .await
        .map(|_| ())
}

/// Writes `m` down, unless the tenant has an unfinished move or a kept database, or its record is
/// no longer what `m.old` says.
pub(super) async fn open(name: &str, m: &Move) -> MoveResult {
    whole(name, WRITING, |conn| async move {
        let conn = &conn;
        hold(conn, m.source_tenant()).await?;
        match place_of(conn, m.source_tenant()).await? {
            Ok(now) if now == m.old => {}
            Ok(_) => {
                return Ok(Err(MoveError::refused(
                    "the tenant's record changed while it was checked; run the command again",
                )));
            }
            Err(why) => return Ok(Err(why)),
        }
        let before = conn
            .table(MOVES)
            .select(["state", "kept"])
            .filter(col("tenant_id").eq(m.tenant.as_str()))
            .order_by(col("id").desc())
            .use_write_connection()
            .first::<(String, Option<String>)>()
            .await?;
        if let Some((state, kept)) = before {
            let ended = state.parse::<MoveState>().is_ok_and(MoveState::has_ended);
            if !ended || (kept.is_some() && state != MoveState::Discarded.as_str()) {
                return Ok(Err(MoveError::refused(
                    "another move of this tenant began meanwhile, or its old database is still kept",
                )));
            }
        }
        if m.is_copy()
            && let Some(why) = taken(conn, m).await?
        {
            return Ok(Err(why));
        }
        let row = Values::new()
            .set("token", m.id.as_str())
            .set("tenant_id", m.tenant.as_str())
            .set("from_tenant", m.from_tenant.clone())
            .set("domain", m.domain.clone())
            .set("state", m.state.as_str())
            .set("active", 1)
            .set("run", m.run.as_str())
            .set("beat_at", now())
            .set("proof", i64::from(m.proof))
            .set("notes", m.notes.clone())
            .set("started_at", m.started_at)
            .set("changed_at", now());
        let row = m.new.write(m.old.write(row, OLD), NEW);
        conn.table(MOVES).insert(row).await?;
        Ok(Ok(()))
    })
    .await
}

/// Why a copy cannot have its id or its domain.
async fn taken(conn: &Connection, m: &Move) -> laravel::Result<Option<MoveError>> {
    let id = conn
        .table("tenants")
        .filter(col("id").eq(m.tenant.as_str()))
        .use_write_connection()
        .count()
        .await?;
    let domain = conn
        .table("domains")
        .filter(col("domain").eq(m.domain.clone().unwrap_or_default()))
        .use_write_connection()
        .count()
        .await?;
    Ok(if id > 0 {
        Some(MoveError::refused("a tenant with the new id exists"))
    } else if domain > 0 {
        Some(MoveError::refused("a tenant with the new domain exists"))
    } else {
        None
    })
}

/// Changes the tenant's record from `from` to `to`, only when every column is still `from`'s.
async fn point(
    conn: &Connection,
    tenant: &str,
    from: &Place,
    to: &Place,
) -> laravel::Result<MoveResult> {
    hold(conn, tenant).await?;
    match place_of(conn, tenant).await? {
        Ok(now) if now == *from => {}
        Ok(_) => {
            return Ok(Err(MoveError::refused(
                "the tenant's record does not name the database that was copied",
            )));
        }
        Err(why) => return Ok(Err(why)),
    }
    let values = Values::new().set("updated_at", db::raw!("CURRENT_TIMESTAMP"));
    let changed = conn
        .table("tenants")
        .filter(col("id").eq(tenant))
        .filter(col("database").eq(from.database.clone()))
        .update(to.write(values, IN_TENANTS))
        .await?;
    Ok(if changed == 1 {
        Ok(())
    } else {
        Err(MoveError::refused(
            "the tenant's record could not be changed",
        ))
    })
}

/// The switch: the tenant's record and the journal change together, or neither does.
pub(super) async fn switch(name: &str, m: &mut Move) -> MoveResult {
    if m.state != MoveState::Verified {
        return Err(MoveError::refused("the new database is not verified"));
    }
    let m_now: &Move = m;
    whole(name, "changing the tenant's record", |conn| async move {
        let (conn, m) = (&conn, m_now);
        let pointed = if m.is_copy() {
            insert_copy(conn, m).await?
        } else {
            point(conn, &m.tenant, &m.old, &m.new).await?
        };
        if pointed.is_err() {
            return Ok(pointed);
        }
        conn.table(MOVES)
            .filter(col("token").eq(m.id.as_str()))
            .update(Values::new().set("switched_at", now()))
            .await?;
        write_step(conn, m, MoveState::Switched).await
    })
    .await?;
    m.switched_at = Some(now());
    entered(m, MoveState::Switched);
    Ok(())
}

pub(super) async fn switch_back(name: &str, m: &mut Move) -> MoveResult {
    if m.state != MoveState::Returning {
        return Err(MoveError::refused("the move is not on its way back"));
    }
    let m_now: &Move = m;
    whole(name, "changing the tenant's record", |conn| async move {
        let (conn, m) = (&conn, m_now);
        let pointed = point(conn, &m.tenant, &m.new, &m.old).await?;
        if pointed.is_err() {
            return Ok(pointed);
        }
        conn.table(MOVES)
            .filter(col("token").eq(m.id.as_str()))
            .update(Values::new().set("switched_at", now()))
            .await?;
        write_step(conn, m, MoveState::BackSwitched).await
    })
    .await?;
    m.switched_at = Some(now());
    entered(m, MoveState::BackSwitched);
    Ok(())
}

/// The copy's record, its domain, type, modules and seed ledger. It is inactive, like a new tenant.
async fn insert_copy(conn: &Connection, m: &Move) -> laravel::Result<MoveResult> {
    if let Some(why) = taken(conn, m).await? {
        return Ok(Err(why));
    }
    let (new, from) = (m.tenant.as_str(), m.source_tenant());
    db::query!(
        conn,
        "INSERT INTO tenants (id, name, data, settings, pwa_config, seo_config, has_homepage, \
         pwa_enabled, seo_enabled, status, provisioning, database_mode, created_at, updated_at) \
         SELECT {new}, name, data, settings, pwa_config, seo_config, has_homepage, pwa_enabled, \
         seo_enabled, 'inactive', provisioning, database_mode, CURRENT_TIMESTAMP, \
         CURRENT_TIMESTAMP FROM tenants WHERE id = {from}"
    )
    .insert()
    .await?;
    let made = conn
        .table("tenants")
        .filter(col("id").eq(new))
        .update(m.new.write(Values::new(), IN_TENANTS))
        .await?;
    if made != 1 {
        return Ok(Err(MoveError::refused("the tenant to copy is gone")));
    }
    let domain = Values::new()
        .set("domain", m.domain.clone())
        .set("tenant_id", new)
        .set("created_at", db::raw!("CURRENT_TIMESTAMP"))
        .set("updated_at", db::raw!("CURRENT_TIMESTAMP"));
    conn.table("domains").insert(domain).await?;
    db::query!(
        conn,
        "INSERT INTO tenant_modules (tenant_id, module_key, enabled_at, enabled_by) \
         SELECT {new}, module_key, enabled_at, enabled_by FROM tenant_modules \
         WHERE tenant_id = {from}"
    )
    .insert()
    .await?;
    // Its type, and the modules of the type that were turned off for the original.
    db::query!(
        conn,
        "INSERT INTO tenant_types (tenant_id, type_key, set_at, set_by) \
         SELECT {new}, type_key, set_at, set_by FROM tenant_types WHERE tenant_id = {from}"
    )
    .insert()
    .await?;
    db::query!(
        conn,
        "INSERT INTO tenant_module_exceptions (tenant_id, module_key, set_at, set_by) \
         SELECT {new}, module_key, set_at, set_by FROM tenant_module_exceptions \
         WHERE tenant_id = {from}"
    )
    .insert()
    .await?;
    db::query!(
        conn,
        "INSERT INTO tenant_seed_ledger (tenant_id, module_key, seeded_at) \
         SELECT {new}, module_key, seeded_at FROM tenant_seed_ledger WHERE tenant_id = {from}"
    )
    .insert()
    .await?;
    Ok(Ok(()))
}
