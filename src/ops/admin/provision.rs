//! `tenant:create`: the create order of ADR-0008 and its rollback.
//!
//! Order: validate and refuse (no writes), `reserve` the row (inactive, provisioning), create the
//! database, migrate it, clear the provisioning marker. A failure after `reserve` rolls back in
//! reverse: a database is dropped only if this call created it (its `create_database` succeeded;
//! a failed create never drops), and the row is released only if this call reserved it. A row left in the provisioning state by an interrupted run is resumed by
//! the same command, never reported as a duplicate; it adopts an existing database only when the
//! row records that its own run made it. The password never reaches an error text.

use std::fmt;

use super::{AdminError, NewTenant, TenantAdmin, is_central};
use crate::backend::BackendError;
use crate::domain::Domain;
use crate::secret::Secret;
use crate::tenant::{DatabaseName, TenantId};

/// The step of `tenant:create` that failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreateStep {
    /// Inserting the provisioning row.
    Reserve,
    /// Creating the database.
    CreateDatabase,
    /// Running the tenant migrations.
    Migrate,
    /// Clearing the provisioning marker.
    Finish,
}

impl fmt::Display for CreateStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Reserve => "reserve",
            Self::CreateDatabase => "create-database",
            Self::Migrate => "migrate",
            Self::Finish => "finish",
        })
    }
}

fn redact(err: BackendError, password: &Secret) -> String {
    let text = err.to_string();
    match password.expose() {
        "" => text,
        secret => text.replace(secret, "[redacted]"),
    }
}

/// Undoes this call's own work. Returns what could not be removed.
async fn roll_back(
    admin: &dyn TenantAdmin,
    new: &NewTenant,
    made_db: bool,
    reserved: bool,
) -> Vec<String> {
    let mut left = Vec::new();
    let db_left = made_db && admin.drop_database(&new.database).await.is_err();
    if db_left {
        left.push(format!("database {}", new.database.as_str()));
    }
    // The row stays while its database could not be dropped, so `tenant:drop` can still reach it.
    if reserved && (db_left || admin.release(&new.id).await.is_err()) {
        left.push(format!("row for tenant {} (provisioning)", new.id));
    }
    left
}

/// The leftover a resumed run reports when it stops: the provisioning row it did not reserve.
fn kept_row(new: &NewTenant) -> Vec<String> {
    vec![format!("row for tenant {} (provisioning)", new.id)]
}

/// Rollback after `create_database` failed. The database counts as made only once that call
/// succeeds, so it is never dropped here: the failure may be "it already exists" (MySQL 1007),
/// someone else's database created after the existence check. When the database is known not to
/// exist, nothing was made and the row is rolled back as usual. Otherwise (it exists, or the check
/// fails) both stay, the row for `tenant:drop`, and both are reported.
async fn after_create_failed(
    admin: &dyn TenantAdmin,
    new: &NewTenant,
    reserved: bool,
) -> Vec<String> {
    if let Ok(false) = admin.database_exists(&new.database).await {
        return roll_back(admin, new, false, reserved).await;
    }
    let mut left = vec![format!(
        "database {} (exists or unknown; not dropped: this create cannot prove it made it)",
        new.database.as_str()
    )];
    left.extend(kept_row(new));
    left
}

async fn run_steps(
    admin: &dyn TenantAdmin,
    new: &NewTenant,
    reserved: bool,
) -> Result<(), AdminError> {
    let fail = |step, e: BackendError, left| AdminError::CreateFailed {
        step,
        cause: redact(e, &new.password),
        leftovers: left,
    };
    let mut made_db = false;
    let exists = match admin.database_exists(&new.database).await {
        Ok(v) => v,
        Err(e) => {
            let left = roll_back(admin, new, false, reserved).await;
            return Err(fail(CreateStep::CreateDatabase, e, left));
        }
    };
    if exists && reserved {
        // A database this call did not make: never touched, never dropped.
        let left = roll_back(admin, new, false, reserved).await;
        let e = BackendError::new("the database already exists");
        return Err(fail(CreateStep::CreateDatabase, e, left));
    }
    if exists && !reserved {
        // Resuming: adopt only a database this tenant's own earlier run made (review L8). Any
        // other is never migrated or dropped; the provisioning row stays for `tenant:drop`.
        let owned = match admin.owns_database(&new.id, &new.database).await {
            Ok(owned) => owned,
            Err(e) => return Err(fail(CreateStep::CreateDatabase, e, kept_row(new))),
        };
        if !owned {
            let e = BackendError::new(
                "the database exists, but this tenant's create did not make it; refusing to adopt it",
            );
            return Err(fail(CreateStep::CreateDatabase, e, kept_row(new)));
        }
    }
    if !exists {
        if let Err(e) = admin.create_database(new).await {
            // Never dropped: this call made the database only if `create_database` succeeded.
            let left = after_create_failed(admin, new, reserved).await;
            return Err(fail(CreateStep::CreateDatabase, e, left));
        }
        made_db = true;
    }
    if let Err(e) = admin.migrate_database(new).await {
        let left = roll_back(admin, new, made_db, reserved).await;
        return Err(fail(CreateStep::Migrate, e, left));
    }
    if let Err(e) = admin.finish_create(&new.id).await {
        let left = roll_back(admin, new, made_db, reserved).await;
        return Err(fail(CreateStep::Finish, e, left));
    }
    Ok(())
}

/// `tenant:create`: validates every input, refuses duplicates and the central database, then
/// provisions the tenant in the ADR-0008 order. Returns the validated id.
///
/// After the last step succeeds (a fresh or a resumed run) it sends
/// [`TenantCreated`](crate::lifecycle::TenantCreated) with the id and status `inactive` through
/// `lifecycle::fire` (`laravel` feature only). It does not touch the request cache: the
/// [`TenantRegistry`](crate::registry::TenantRegistry) lives in the application's resolution
/// middleware, so the caller must call `registry().forget_host(domain).await` on it after this
/// returns `Ok`, or the new host may stay in the negative cache until it expires.
pub async fn create_tenant(
    admin: &dyn TenantAdmin,
    id: &str,
    domain: &str,
    database: &str,
    host: Option<String>,
    username: Option<String>,
    password: Secret,
) -> Result<TenantId, AdminError> {
    let id = TenantId::new(id)?;
    let domain = Domain::parse(domain).map_err(AdminError::Domain)?;
    let database = DatabaseName::new(database)?;
    if is_central(admin, &database) {
        return Err(AdminError::DatabaseInUse(database.as_str().to_owned()));
    }
    if admin.is_central_domain(&domain) {
        return Err(AdminError::CentralDomain(domain.into_string()));
    }
    // A user and its password come together, or neither (review M6). An empty user is no user.
    let username = username.filter(|u| !u.is_empty());
    if username.is_some() == password.expose().is_empty() {
        return Err(AdminError::Credentials);
    }
    let existing = admin.find(&id).await?;
    let mut resume = false;
    if let Some(row) = &existing {
        let same = row
            .database
            .as_str()
            .eq_ignore_ascii_case(database.as_str())
            && row
                .domains
                .iter()
                .any(|d| d.trim().eq_ignore_ascii_case(domain.as_str()));
        if !(same && admin.provisioning(&id).await?) {
            return Err(AdminError::Exists(id.to_string()));
        }
        resume = true;
    }
    for other in admin.list().await? {
        if other.id == id {
            continue;
        }
        if other
            .domains
            .iter()
            .any(|d| d.trim().eq_ignore_ascii_case(domain.as_str()))
        {
            return Err(AdminError::DomainTaken(domain.into_string()));
        }
        if other
            .database
            .as_str()
            .eq_ignore_ascii_case(database.as_str())
        {
            return Err(AdminError::DatabaseInUse(database.as_str().to_owned()));
        }
    }
    let new = NewTenant {
        id: id.clone(),
        domain,
        database,
        host,
        username,
        password,
    };
    if !resume {
        admin
            .reserve(&new)
            .await
            .map_err(|e| AdminError::CreateFailed {
                step: CreateStep::Reserve,
                cause: redact(e, &new.password),
                leftovers: Vec::new(),
            })?;
    }
    run_steps(admin, &new, !resume).await?;
    #[cfg(feature = "laravel")]
    let _ = crate::lifecycle::fire(crate::lifecycle::TenantCreated::new(
        &id,
        crate::tenant::TenantStatus::Inactive,
    ))
    .await;
    Ok(id)
}
