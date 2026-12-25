//! Removing the roles this package made for one database, and no others: a role counts only when
//! it carries the package's comment, with the proof of this create while the create is unfinished.

use super::mark::Claim;
use crate::backend::{BackendError, BackendResult};
use crate::db_users::marker;
use crate::postgres::role::{PgRole, PgRoleSettings, tenant_role_name, tenant_role_twin};
use crate::postgres::role_admin::RoleAdmin;
use crate::postgres::role_provision::revoke_and_drop;
use crate::tenant::DatabaseName;

/// Makes the admin a member of the marked roles of `database`, so `DROP DATABASE ... WITH (FORCE)`
/// may end their sessions: a role with `CREATEROLE` but no superuser cannot signal them
/// otherwise. The membership ends when the role is dropped. A refused grant is left to the drop to
/// report.
pub(super) async fn allow_signals<A: RoleAdmin>(
    server: &A,
    database: &DatabaseName,
    claim: Claim,
) -> BackendResult<()> {
    for role in marked(server, database, claim).await? {
        let grant = format!("GRANT {} TO CURRENT_USER", role.quoted());
        let _ = server.execute(grant).await;
    }
    Ok(())
}

/// The roles of `database` whose comment `claim` covers. A finished tenant also has the comment
/// without a proof, which `tenant:db-users` writes.
async fn marked<A: RoleAdmin>(
    server: &A,
    database: &DatabaseName,
    claim: Claim,
) -> BackendResult<Vec<PgRole>> {
    let invalid = |_| BackendError::new("refusing: the database name cannot make a role name");
    let names = [
        tenant_role_name(database.as_str()).map_err(invalid)?,
        tenant_role_twin(database.as_str()).map_err(invalid)?,
    ];
    let mark = marker(database);
    let mut found = Vec::new();
    for role in names {
        let failed = || BackendError::new(format!("the tenant role `{role}` could not be read"));
        let comment = server.role_comment(&role).await.map_err(|_| failed())?;
        let ours = comment.is_some_and(|found| {
            claim.covers(&found, &mark) || (claim == Claim::Finished && found == mark)
        });
        if ours {
            found.push(role);
        }
    }
    Ok(found)
}

/// Drops the marked roles of `database`. Give `inside`, a connection to the database, while it
/// exists, so their privileges there are revoked first.
pub(super) async fn remove_marked<A: RoleAdmin>(
    server: &A,
    inside: Option<&A>,
    database: &DatabaseName,
    claim: Claim,
    settings: &PgRoleSettings,
) -> BackendResult<()> {
    for role in marked(server, database, claim).await? {
        revoke_and_drop(server, inside, database.as_str(), &role, settings)
            .await
            .map_err(|_| {
                BackendError::new(format!("the tenant role `{role}` could not be removed"))
            })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::secret::Secret;

    /// Comments by role name, and the statements run.
    struct Server {
        comments: Vec<(&'static str, &'static str)>,
        run: Mutex<Vec<String>>,
    }

    impl RoleAdmin for Server {
        async fn role_exists(&self, _: &PgRole) -> BackendResult<bool> {
            Ok(true)
        }
        async fn current_database(&self) -> BackendResult<String> {
            Ok("tenant_a".into())
        }
        async fn create_role(&self, _: Secret) -> BackendResult<()> {
            Err(BackendError::new("not used"))
        }
        async fn execute(&self, sql: String) -> BackendResult<()> {
            self.run.lock().unwrap().push(sql);
            Ok(())
        }
        async fn holds(&self, _: &'static str, _: &PgRole, _: &str) -> BackendResult<bool> {
            Ok(false)
        }
        async fn role_comment(&self, role: &PgRole) -> BackendResult<Option<String>> {
            Ok(self
                .comments
                .iter()
                .find(|(name, _)| *name == role.as_str())
                .map(|(_, comment)| (*comment).to_owned()))
        }
    }

    #[laravel::test]
    async fn only_marked_roles_get_the_admin_as_a_member() {
        let server = Server {
            comments: vec![("tr_tenant_a", "laravel-rust-tenancy-pro:tenant_a")],
            run: Mutex::default(),
        };
        let database = DatabaseName::new("tenant_a").unwrap();
        allow_signals(&server, &database, Claim::Finished)
            .await
            .unwrap();
        assert_eq!(
            *server.run.lock().unwrap(),
            ["GRANT \"tr_tenant_a\" TO CURRENT_USER"]
        );
    }

    #[laravel::test]
    async fn an_unfinished_create_drops_only_its_own_role() {
        let server = Server {
            comments: vec![
                ("tr_tenant_a", "laravel-rust-tenancy-pro:tenant_a:7"),
                ("tq_tenant_a", "laravel-rust-tenancy-pro:tenant_a:8"),
            ],
            run: Mutex::default(),
        };
        let database = DatabaseName::new("tenant_a").unwrap();
        let settings = PgRoleSettings::default();
        let claim = Claim::Unfinished(Some(7));
        remove_marked(&server, None, &database, claim, &settings)
            .await
            .unwrap();
        assert_eq!(
            *server.run.lock().unwrap(),
            ["DROP ROLE IF EXISTS \"tr_tenant_a\""]
        );
    }

    #[laravel::test]
    async fn only_marked_roles_are_dropped() {
        let server = Server {
            comments: vec![
                ("tr_tenant_a", "laravel-rust-tenancy-pro:tenant_a"),
                ("tq_tenant_a", "made by someone else"),
            ],
            run: Mutex::default(),
        };
        let database = DatabaseName::new("tenant_a").unwrap();
        let settings = PgRoleSettings::default();
        remove_marked(&server, None, &database, Claim::Finished, &settings)
            .await
            .unwrap();
        assert_eq!(
            *server.run.lock().unwrap(),
            ["DROP ROLE IF EXISTS \"tr_tenant_a\""]
        );
    }
}
