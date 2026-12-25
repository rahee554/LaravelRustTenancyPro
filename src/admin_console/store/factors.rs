//! `tenancy_admin_factors`: one one-time code secret per operator, encrypted with `APP_KEY`
//! together with the operator's name, so a secret copied to another row is refused.

use laravel::db::{Connection, Values, col};

use super::{operators, sessions, sign_ins};
use crate::secret::Secret;

const TABLE: &str = "tenancy_admin_factors";

/// An operator's factor, with the secret decrypted.
#[derive(Debug)]
pub(crate) struct Factor {
    pub(crate) secret: Secret,
    /// The last time step a code was accepted for.
    pub(crate) last_step: i64,
}

/// Saves or replaces the factor. `step` is the time step of the code that proved the enrolment,
/// so that code cannot be used again. The operator's links and sessions end with it.
pub(crate) async fn save(
    conn: &Connection,
    operator: &str,
    secret: &Secret,
    step: i64,
    now: i64,
) -> laravel::Result<()> {
    operators::check_name(operator)?;
    // A name cannot hold a line break, so the first one ends it.
    let bound = Secret::new(format!("{operator}\n{}", secret.expose()));
    let sealed = laravel::crypt::encrypt_string(bound.expose())?;
    conn.transaction(async |_| {
        // Links before the factor, the order in which a sign-in locks them.
        end_access(conn, operator).await?;
        delete(conn, operator).await?;
        let row = Values::new()
            .set("operator", operator)
            .set("secret", sealed.as_str())
            .set("last_step", step)
            .set("created_at", now);
        conn.table(TABLE).insert(row).await?;
        Ok(())
    })
    .await
}

/// The operator's factor. A secret that cannot be decrypted is an error.
pub(crate) async fn find(conn: &Connection, operator: &str) -> laravel::Result<Option<Factor>> {
    if !operators::valid_name(operator) {
        return Ok(None);
    }
    let row = conn
        .table(TABLE)
        .select(["secret", "last_step"])
        .filter(col("operator").eq(operator))
        .use_write_connection()
        .first::<(String, i64)>()
        .await?;
    let Some((sealed, last_step)) = row else {
        return Ok(None);
    };
    let bound = Secret::new(laravel::crypt::decrypt_string(&sealed)?);
    let secret = bound
        .expose()
        .split_once('\n')
        .filter(|(name, _)| *name == operator)
        .map(|(_, secret)| Secret::new(secret))
        .ok_or_else(|| laravel::Error::msg("a one-time code secret is another operator's"))?;
    Ok(Some(Factor { secret, last_step }))
}

/// Claims a time step: true only the first time, and only for a step after the last one. Two
/// requests with the same code cannot both get true.
pub(crate) async fn claim_step(
    conn: &Connection,
    operator: &str,
    step: i64,
) -> laravel::Result<bool> {
    if !operators::valid_name(operator) {
        return Ok(false);
    }
    let changed = conn
        .table(TABLE)
        .filter(col("operator").eq(operator))
        .filter(col("last_step").lt(step))
        .update(Values::new().set("last_step", step))
        .await?;
    Ok(changed == 1)
}

/// Removes the factor and ends the operator's links and sessions. Returns whether there was one.
pub(crate) async fn remove(conn: &Connection, operator: &str) -> laravel::Result<bool> {
    if !operators::valid_name(operator) {
        return Ok(false);
    }
    conn.transaction(async |_| {
        end_access(conn, operator).await?;
        delete(conn, operator).await
    })
    .await
}

async fn delete(conn: &Connection, operator: &str) -> laravel::Result<bool> {
    let removed = conn
        .table(TABLE)
        .filter(col("operator").eq(operator))
        .delete()
        .await?;
    Ok(removed > 0)
}

/// Links first, so that a link used in the meantime has already made its session.
async fn end_access(conn: &Connection, operator: &str) -> laravel::Result<()> {
    sign_ins::cancel(conn, operator).await?;
    sessions::end_operator(conn, operator).await?;
    Ok(())
}
