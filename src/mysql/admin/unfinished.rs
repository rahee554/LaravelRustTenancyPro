//! The rollback's `DROP DATABASE`, only while the create it belongs to is unfinished.
//!
//! Two runs of one `tenant:create` may overlap: a second one resumes the row while the first still
//! works. When the first then fails, its rollback must not drop the database the second has just
//! finished. So the row is locked in a central transaction, checked, and held through the drop. The
//! drop itself runs on the detached admin connection, because it commits whatever is open on its
//! own connection and would end the lock.

use laravel::db::{AssertSqlSafe, Driver};

use crate::backend::{BackendError, BackendResult};
use crate::tenant::DatabaseName;

use crate::mysql::central::{connection, fail};
use crate::mysql::settings::MysqlSettings;

use super::guard::RESERVED;

/// Runs `drop` while the row that names `database` is locked and provisioning. The row then stops
/// recording the database as made, so a later resume never adopts one of the same name that
/// someone else made in between (L8).
pub(super) async fn drop_while_unfinished(
    settings: &MysqlSettings,
    database: &DatabaseName,
    drop: impl AsyncFnOnce() -> BackendResult<()>,
) -> BackendResult<()> {
    let central = connection(&settings.central_connection)?;
    // SQLite, the stand-in of the tests, has no such clause.
    let lock = match central.driver() {
        Driver::Sqlite => "",
        _ => " FOR UPDATE",
    };
    let select = format!("SELECT provisioning FROM tenants WHERE `database` = ?{lock}");
    central
        .transaction(async |tx| {
            let flag = tx
                .query(AssertSqlSafe(select))
                .bind(database.as_str())
                .scalar::<i64>()
                .await?;
            if flag.is_none_or(|flag| flag == 0) {
                return Err(BackendError::new(
                    "refusing: the tenant of this database is finished or gone; nothing was dropped",
                )
                .into());
            }
            drop().await?;
            tx.query(
                "UPDATE tenants SET provisioning = ?, updated_at = CURRENT_TIMESTAMP \
                 WHERE `database` = ?",
            )
            .bind(RESERVED)
            .bind(database.as_str())
            .update()
            .await
            .map_err(|e| fail("the database was dropped but the row still records it", e))?;
            Ok(())
        })
        .await
        .map_err(|e| BackendError::new(e.to_string()))
}

#[cfg(all(test, feature = "sqlite"))]
mod tests;
