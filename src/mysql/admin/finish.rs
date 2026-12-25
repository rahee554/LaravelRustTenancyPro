//! The last create step of ADR-0008: the limited database user, its credentials and the end of the
//! provisioning state.
//!
//! ADR-0005 puts the user here, because the port has no later step and the user must exist before the
//! tenant is activated. It is dropped again when recording it is known to have failed.

use laravel::db::{AssertSqlSafe, Connection, Driver};

use crate::backend::{BackendError, BackendResult};
use crate::database_mode::DatabaseMode;
use crate::mysql::central::{connection, fail, fetch_row};
use crate::mysql::settings::MysqlSettings;
use crate::mysql::user::{ProvisionedUser, create_limited_user, drop_user};
use crate::tenant::{DatabaseName, TenantId};

use super::guard::RESERVED;
use super::plan::wants_user;
use super::steps::with_admin;
use super::target::target_of;

/// Step 4. Makes the limited user when opted in, stores its credentials with the row and clears the
/// provisioning marker, in one statement. The tenant stays `inactive`.
///
/// A dedicated tenant whose row says that no database is made is not finished: another run's
/// rollback has dropped the database since this run made or adopted it.
pub(super) async fn finish_create(settings: &MysqlSettings, id: &TenantId) -> BackendResult<()> {
    let conn = connection(&settings.central_connection)?;
    let row = fetch_row(&conn, id.as_str())
        .await?
        .ok_or_else(|| BackendError::new("the tenant row to finish does not exist"))?;
    let mode = row
        .mode()
        .map_err(|e| fail("tenant cannot be finished", e))?;
    let name = row.database.as_deref().map(DatabaseName::new).transpose();
    let name = name.map_err(|_| BackendError::new("the stored database name is invalid"))?;

    let mut made = None;
    if let (true, Some(name)) = (wants_user(settings, mode, row.username.as_deref()), &name) {
        let target = target_of(settings, &row).await?;
        let user = with_admin(settings, &target, async |admin| {
            create_limited_user(admin, name, &settings.db_users).await
        })
        .await?;
        made = Some((user, target));
    }
    let user = made.as_ref().map(|(user, _)| user);
    // The account host is stored with the account, so `tenant:drop` removes exactly that account
    // (security review M2). An operator-supplied user has no stored host and is never dropped.
    let (username, password, user_host) = match user {
        Some(u) => (
            Some(u.user.as_str().to_owned()),
            Some(u.password.expose().to_owned()),
            Some(u.host.as_str().to_owned()),
        ),
        None => (
            row.username.clone(),
            row.password.clone(),
            row.user_host.clone(),
        ),
    };
    // No marker has the value -1: a default-mode tenant has no database to miss.
    let missing = if mode == DatabaseMode::Dedicated {
        RESERVED
    } else {
        -1
    };
    let saved = conn
        .query(
            "UPDATE tenants SET db_username = ?, db_password = ?, db_user_host = ?, \
             provisioning = 0, updated_at = CURRENT_TIMESTAMP \
             WHERE id = ? AND provisioning <> ?",
        )
        .bind(username)
        .bind(password)
        .bind(user_host)
        .bind(id.as_str())
        .bind(missing)
        .update()
        .await
        .map_err(|e| fail("clearing the provisioning marker failed", e))
        .and_then(changed);
    // The update may have applied and only its reply been lost. Rolling back then would drop the
    // database and the login of a finished tenant.
    let saved = match saved {
        Ok(()) => Ok(()),
        Err(e) => match finished(&conn, id, row.database.as_deref()).await {
            Some(true) => Ok(()),
            Some(false) => Err(e),
            None => return Err(unknown(e, user)),
        },
    };
    match (saved, made) {
        (Ok(()), _) => Ok(()),
        (Err(e), Some((u, target))) => {
            let undone = with_admin(settings, &target, async |admin| {
                drop_user(admin, &u.user, &u.host).await
            })
            .await;
            Err(match undone {
                Ok(()) => e,
                Err(_) => BackendError::new(format!(
                    "{e}; the database user `{}` was left behind, drop it by hand",
                    u.user.as_str()
                )),
            })
        }
        (Err(e), None) => Err(e),
    }
}

/// The error when the update fitted no row, which is then not finished.
fn changed(rows: u64) -> BackendResult<()> {
    if rows > 0 {
        return Ok(());
    }
    Err(BackendError::new(
        "the tenant's database is gone: another run of this create undid it; run the create again",
    ))
}

/// Whether the writer shows the create of `id` on `database` as finished. `None`: it cannot be read.
/// The locking read waits for an update of ours that the server is still running after the client
/// lost its connection; without it, that update could store the login this step then drops.
async fn finished(conn: &Connection, id: &TenantId, database: Option<&str>) -> Option<bool> {
    // SQLite, the stand-in of the tests, has no such clause and no second writer.
    let lock = match conn.driver() {
        Driver::Sqlite => "",
        _ => " FOR UPDATE",
    };
    let sql = format!(
        "SELECT provisioning FROM tenants WHERE id = ? AND COALESCE(`database`, '') = ?{lock}"
    );
    conn.query(AssertSqlSafe(sql))
        .bind(id.as_str())
        .bind(database.unwrap_or_default())
        .use_write_connection()
        .scalar::<i64>()
        .await
        .ok()
        .map(|flag| flag == Some(0))
}

/// The error when neither the update nor the row says whether the create finished. The user is kept:
/// it may already be the login of a finished tenant.
fn unknown(cause: BackendError, user: Option<&ProvisionedUser>) -> BackendError {
    let kept = user.map_or_else(String::new, |u| {
        let name = u.user.as_str();
        format!(", so the database user `{name}` was kept; drop it by hand if the tenant is not")
    });
    BackendError::new(format!(
        "{cause}; whether the tenant is finished is unknown{kept}"
    ))
}

#[cfg(all(test, feature = "sqlite"))]
mod tests;
