//! The mark ([`crate::identity`]) of a database that is about to be dropped, read with the admin
//! login: the tenant's own may be gone after a drop that stopped half way.

use laravel::db::{AssertSqlSafe, Connection, DatabaseError};

use crate::backend::BackendResult;
use crate::identity::restoring::{MARKED, UNFINISHED};
use crate::identity::{MARK_TABLE, MarkState, admission, required};
use crate::mysql::central::fail;
use crate::tenant::{DatabaseName, TenantId};

/// No such table, no such database.
const NOT_THERE: [u16; 2] = [1146, 1049];

/// Refuses a database with the mark of another tenant, or, with the setting on, one without a mark.
/// A database that is gone passes, so that a drop can be finished. `unfinished`: the tenant's own
/// create made the database and may have stopped before it wrote the mark, so none is needed. A
/// database whose restore did not finish is still the tenant's.
pub(super) async fn refuse_other(
    admin: &Connection,
    id: &TenantId,
    database: &DatabaseName,
    unfinished: bool,
) -> BackendResult<()> {
    let exists = admin
        .query("SELECT 1 FROM information_schema.SCHEMATA WHERE SCHEMA_NAME = ?")
        .bind(database.as_str())
        .scalar::<i64>()
        .await
        .map_err(|e| fail("checking for the tenant database failed", e))?;
    if exists.is_none() {
        return Ok(());
    }
    let sql = format!(
        "SELECT tenant_id FROM `{}`.{MARK_TABLE} WHERE id IN ({MARKED}, {UNFINISHED}) \
         ORDER BY id LIMIT 1",
        database.as_str()
    );
    let found = admin.query(AssertSqlSafe(sql)).scalar::<String>().await;
    let state = match found {
        Ok(Some(found)) if found == id.as_str() => MarkState::Own,
        Ok(Some(found)) => MarkState::Other(TenantId::new(found).ok()),
        Ok(None) => MarkState::Missing,
        Err(error) if is_not_there(&error) => MarkState::Missing,
        // An admin login that may drop a database but not read it cannot tell.
        Err(_) if !required() => return Ok(()),
        Err(error) => {
            return Err(fail(
                "reading the mark of the tenant database failed",
                error,
            ));
        }
    };
    if unfinished && state == MarkState::Missing {
        return Ok(());
    }
    admission::allowed(&state)
}

fn is_not_there(error: &laravel::Error) -> bool {
    error
        .downcast_ref::<DatabaseError>()
        .and_then(DatabaseError::as_server_error)
        .and_then(|server| server.mysql_errno)
        .is_some_and(|code| NOT_THERE.contains(&code))
}
