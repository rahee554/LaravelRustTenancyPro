//! What `tenant:create` will do, decided before anything is written.

use crate::backend::{BackendError, BackendResult};
use crate::database::endpoint::split_endpoint;
use crate::database_mode::DatabaseMode;
use crate::ops::admin::NewTenant;
use crate::secret::Secret;

use crate::mysql::settings::MysqlSettings;

use super::endpoint::{ServerEndpoint, ensure_same_server};

/// The decisions for one create. Credentials supplied by the operator are kept as given.
#[derive(Debug)]
pub(super) struct CreatePlan {
    pub mode: DatabaseMode,
    pub host: Option<String>,
    pub username: Option<String>,
    pub password: Option<Secret>,
}

/// Whether `finish_create` should make a limited user (ADR-0005): opted in, dedicated mode, and the
/// operator did not bring their own user.
pub(super) fn wants_user(
    settings: &MysqlSettings,
    mode: DatabaseMode,
    stored_user: Option<&str>,
) -> bool {
    mode == DatabaseMode::Dedicated && settings.db_users.enabled && stored_user.is_none()
}

/// Validates the request against the settings. Every refusal happens here, before any write.
///
/// `admin` is the admin connection's server (`None` when it cannot be determined). A dedicated
/// tenant must live on that server, because the database and account statements run there (H1).
/// A default-mode tenant has no database of its own, so `admin` is not consulted.
pub(super) fn plan_create(
    settings: &MysqlSettings,
    new: &NewTenant,
    admin: Option<&ServerEndpoint>,
) -> BackendResult<CreatePlan> {
    settings
        .policy
        .allows(settings.new_tenant_mode)
        .map_err(|e| BackendError::new(format!("refusing to create the tenant: {e}")))?;
    if settings.central_domains.is_central(&new.domain) {
        return Err(BackendError::new(
            "refusing: that domain is a central domain",
        ));
    }
    let host = match &new.host {
        Some(host) => {
            split_endpoint(host)
                .map_err(|_| BackendError::new("refusing: the database host is invalid"))?;
            Some(host.clone())
        }
        None => None,
    };
    let username = new.username.clone().filter(|u| !u.is_empty());
    let has_password = !new.password.expose().is_empty();
    if username.is_some() != has_password {
        return Err(BackendError::new(
            "refusing: give a database user and password together, or neither",
        ));
    }
    let mode = settings.new_tenant_mode;
    let dedicated = mode == DatabaseMode::Dedicated;
    if !dedicated && (host.is_some() || username.is_some()) {
        return Err(BackendError::new(
            "refusing: a default-mode tenant has no database of its own, so it takes no host or user",
        ));
    }
    if dedicated {
        let admin = admin.ok_or_else(|| {
            BackendError::new("refusing: the admin database connection's server is unknown")
        })?;
        ensure_same_server(admin, host.as_deref().unwrap_or(&settings.server.host))?;
    }
    Ok(CreatePlan {
        mode,
        host,
        password: has_password.then(|| new.password.clone()),
        username,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database_mode::{DatabaseModePolicy, DefaultConnection};
    use crate::domain::{CentralDomains, Domain};
    use crate::mysql::settings::{DbUserSettings, test_settings};
    use crate::tenant::{DatabaseName, TenantId};

    fn new_tenant() -> NewTenant {
        NewTenant {
            id: TenantId::new("acme").unwrap(),
            domain: Domain::parse("acme.test").unwrap(),
            database: DatabaseName::new("tenant_acme").unwrap(),
            host: None,
            username: None,
            password: Secret::new(""),
        }
    }

    fn default_policy() -> DatabaseModePolicy {
        DatabaseModePolicy::with_default(DefaultConnection::new("mysql").unwrap())
    }

    /// The admin connection of `test_settings()`: the same server as the tenant default.
    fn admin() -> ServerEndpoint {
        ServerEndpoint::parse("db.internal").unwrap()
    }

    fn plan(s: &MysqlSettings, t: &NewTenant) -> BackendResult<CreatePlan> {
        plan_create(s, t, Some(&admin()))
    }

    #[test]
    fn plain_create_makes_a_database_and_no_user() {
        let plan = plan(&test_settings(), &new_tenant()).unwrap();
        assert!(!wants_user(
            &test_settings(),
            plan.mode,
            plan.username.as_deref()
        ));
        assert_eq!(plan.mode, DatabaseMode::Dedicated);
        assert!(plan.password.is_none() && plan.username.is_none());
    }

    #[test]
    fn opt_in_makes_a_limited_user() {
        let s = test_settings().with_db_users(DbUserSettings {
            enabled: true,
            ..Default::default()
        });
        let plan = plan(&s, &new_tenant()).unwrap();
        assert!(wants_user(&s, plan.mode, plan.username.as_deref()));
    }

    #[test]
    fn an_operator_supplied_user_wins_over_provisioning() {
        let s = test_settings().with_db_users(DbUserSettings {
            enabled: true,
            ..Default::default()
        });
        let mut t = new_tenant();
        t.username = Some("ops_user".into());
        t.password = Secret::new("ops-pw");
        let plan = plan(&s, &t).unwrap();
        assert!(!wants_user(&s, plan.mode, plan.username.as_deref()));
        assert_eq!(plan.username.as_deref(), Some("ops_user"));
        assert!(!format!("{plan:?}").contains("ops-pw"));
    }

    /// Security review M6: a user without a password, or a password without a user, is refused.
    #[test]
    fn half_a_credential_pair_is_refused_before_any_write() {
        let mut t = new_tenant();
        t.username = Some("u".into());
        assert!(plan(&test_settings(), &t).is_err());
        let mut t = new_tenant();
        t.password = Secret::new("p");
        assert!(plan(&test_settings(), &t).is_err());
    }

    #[test]
    fn invalid_host_is_refused() {
        let mut t = new_tenant();
        t.host = Some("db:99999".into());
        assert!(plan(&test_settings(), &t).is_err());
        t.host = Some("DB.internal:3306".into());
        assert_eq!(
            plan(&test_settings(), &t).unwrap().host.as_deref(),
            Some("DB.internal:3306")
        );
    }

    /// Security review H1: the database would be created on the admin server and migrated on the
    /// tenant's. Refused before any write, for an explicit host and for a mismatched default.
    #[test]
    fn a_dedicated_tenant_off_the_admin_server_is_refused() {
        let mut t = new_tenant();
        t.host = Some("other-db".into());
        let err = plan(&test_settings(), &t).unwrap_err().to_string();
        assert!(
            err.contains("not supported yet") && err.contains("other-db"),
            "{err}"
        );
        t.host = Some("db.internal:3307".into());
        assert!(plan(&test_settings(), &t).is_err(), "same host, other port");
        let elsewhere = ServerEndpoint::parse("central-db").unwrap();
        let err = plan_create(&test_settings(), &new_tenant(), Some(&elsewhere)).unwrap_err();
        assert!(err.to_string().contains("`db.internal`"), "{err}");
        let err = plan_create(&test_settings(), &new_tenant(), None).unwrap_err();
        assert!(err.to_string().contains("unknown"), "{err}");
    }

    /// Security review L9.
    #[test]
    fn a_central_domain_is_refused() {
        let central = CentralDomains::parse(["Admin.Example.com"]).unwrap();
        let s = test_settings().with_central_domains(central);
        let mut t = new_tenant();
        t.domain = Domain::parse("admin.example.com").unwrap();
        let err = plan(&s, &t).unwrap_err();
        assert!(err.to_string().contains("central domain"), "{err}");
        assert!(plan(&s, &new_tenant()).is_ok());
    }

    #[test]
    fn default_mode_is_refused_until_the_operator_enables_it() {
        let s =
            test_settings().with_modes(DatabaseModePolicy::dedicated_only(), DatabaseMode::Default);
        let err = plan(&s, &new_tenant()).unwrap_err();
        assert!(err.to_string().contains("not enabled"), "{err}");
    }

    #[test]
    fn default_mode_creates_no_database_and_no_user() {
        let s = test_settings()
            .with_modes(default_policy(), DatabaseMode::Default)
            .with_db_users(DbUserSettings {
                enabled: true,
                ..Default::default()
            });
        let plan_ = plan_create(&s, &new_tenant(), None).unwrap();
        assert!(!wants_user(&s, plan_.mode, plan_.username.as_deref()));
        assert_eq!(plan_.mode, DatabaseMode::Default);
        let mut t = new_tenant();
        t.host = Some("elsewhere".into());
        assert!(plan(&s, &t).is_err());
    }
}
