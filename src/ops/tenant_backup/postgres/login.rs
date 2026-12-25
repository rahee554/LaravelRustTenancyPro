//! Which login may run an archive: only one that can reach nothing but its own tenant.

use super::super::{Job, TenantBackups};
use super::{check_database, refused};
use crate::ops::backup::BackupError;
use crate::postgres::PgBackup;
use crate::postgres::backup::{PgLogin, same_login};

/// `has_owner`: another login owns the tenant's tables ([`PgBackup::with_owner`]).
fn check_login(login: &PgLogin, has_owner: bool) -> Result<(), BackupError> {
    let why = if login.superuser {
        "is a superuser"
    } else if login.powers {
        "may create databases or roles, bypass row security or replicate, or is one of the server's \
         predefined roles (pg_monitor, pg_signal_backend, ...), itself or through a role it is a \
         member of"
    } else if login.other_databases > 0 {
        "owns other databases too"
    } else if login.other_grants > 0 {
        "was given rights on other databases too"
    } else if has_owner && (login.owns_database || login.creates) {
        return Err(refused(
            "a separate owner login is set (PgBackup::with_owner), but the tenant's login owns its \
             database, or may create schemas in it or objects in another schema, so a crafted backup \
             could leave something for the owner login to run; restore refused",
        ));
    } else {
        return Ok(());
    };
    Err(refused(format!(
        "the tenant's login {why}, so a crafted backup could reach other tenants through it; \
         restore refused. Give each tenant a login of its own that can use only its database"
    )))
}

impl TenantBackups<'_> {
    /// Refuses a restore through a login that another tenant uses, or that can do more than its own
    /// tenant needs. Changes nothing.
    pub(super) async fn check_logins(
        &self,
        pg: &PgBackup,
        job: Job<'_>,
    ) -> Result<(), BackupError> {
        for id in self.backend.tenant_ids().await? {
            if id == job.tenant.as_str() {
                continue;
            }
            // A lookup that fails could hide a shared login.
            let other = self.connections.connection(&id).await?;
            if other.is_some_and(|other| same_login(&other, job.db)) {
                return Err(refused(
                    "another tenant uses the same database login, so a crafted backup could reach \
                     that tenant (or lock it out by changing the password); restore refused. Give \
                     each tenant a login of its own",
                ));
            }
        }
        let acting = pg.acting_target(job.db);
        let has_owner = acting.db.username != job.db.username;
        let own = pg.tenant_target(job.db);
        let login = pg.server().login(&own, pg.schema()).await?;
        check_database(&login, job.db)?;
        check_login(&login, has_owner)?;
        if has_owner {
            let login = pg.server().login(&acting, pg.schema()).await?;
            check_database(&login, job.db)?;
            if login.superuser {
                return Err(refused(
                    "the owner login (PgBackup::with_owner) is a superuser; restore refused. Use \
                     the login that owns the tenant tables",
                ));
            }
        }
        Ok(())
    }
}
