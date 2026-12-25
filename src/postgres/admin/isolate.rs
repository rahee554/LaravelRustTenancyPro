//! Asks the server, after the grants, whether the new tenant is really alone: the last gate before
//! a tenant may be activated.

use laravel::db::{Connection, Driver};

use crate::backend::{BackendError, BackendResult};
use crate::ops::admin::rows::{connection, failed};
use crate::postgres::role::PgRole;

/// How many of `CONNECT` and `TEMPORARY` `PUBLIC` holds on database `$1`.
const PUBLIC_HOLDS: &str = "SELECT pg_catalog.count(*) FROM pg_catalog.pg_database d \
     CROSS JOIN LATERAL pg_catalog.aclexplode(COALESCE(d.datacl, \
     pg_catalog.acldefault('d', d.datdba))) a WHERE d.datname = $1::text \
     AND a.grantee = 0::pg_catalog.oid AND a.privilege_type IN ('CONNECT', 'TEMPORARY')";

/// Another tenant's role that may connect to database `$1` (`$2` and `$3` are its own roles).
const OTHER_ROLE: &str = "SELECT r.rolname::text FROM pg_catalog.pg_roles r \
     CROSS JOIN pg_catalog.pg_database d WHERE d.datname = $1::text \
     AND pg_catalog.left(r.rolname::text, 3) IN ('tr_', 'tq_') \
     AND r.rolname::text NOT IN ($2::text, $3::text) \
     AND pg_catalog.has_database_privilege(r.oid, d.oid, 'CONNECT') ORDER BY 1 LIMIT 1";

/// Another tenant database (not `$2`, under prefix `$3`) that role `$1` may connect to.
const OTHER_DATABASE: &str = "SELECT d.datname::text FROM pg_catalog.pg_database d \
     WHERE d.datallowconn AND d.datname::text <> $2::text \
     AND pg_catalog.left(d.datname::text, pg_catalog.length($3::text)) = $3::text \
     AND pg_catalog.has_database_privilege($1::text::name, d.oid, 'CONNECT') ORDER BY 1 LIMIT 1";

/// The central database `$2`, when it is on this server and role `$1` may connect to it.
const CENTRAL_OPEN: &str = "SELECT d.datname::text FROM pg_catalog.pg_database d \
     WHERE d.datname = $2::text \
     AND pg_catalog.has_database_privilege($1::text::name, d.oid, 'CONNECT')";

/// Whether role `$1` may create in schema `public` of the database the admin is connected to. A
/// role that can do so may plant functions there for the administrator to run.
const ADMIN_PUBLIC: &str = "SELECT pg_catalog.has_schema_privilege($1::text::name, n.oid, \
     'CREATE')::int::bigint FROM pg_catalog.pg_namespace n WHERE n.nspname = 'public'";

/// The database a connection is really on.
const CURRENT_DATABASE: &str = "SELECT pg_catalog.current_database()::text";

fn same_central(found: Option<&str>, configured: &str) -> BackendResult<()> {
    if found == Some(configured) {
        return Ok(());
    }
    Err(BackendError::new(
        "refusing: the central connection is on another database than the configured central \
         database name",
    ))
}

/// When the central tables are on PostgreSQL, the name the check protects must be their database.
pub(super) async fn require_central_name(central: &str, configured: &str) -> BackendResult<()> {
    let central = connection(central)?;
    if central.driver() != Driver::Postgres {
        return Ok(());
    }
    let found = central
        .query(CURRENT_DATABASE)
        .use_write_connection()
        .scalar::<String>()
        .await
        .map_err(failed("reading the central database's name"))?;
    same_central(found.as_deref(), configured)
}

/// What the check looks at.
pub(super) struct Subject<'a> {
    pub(super) database: &'a str,
    pub(super) role: &'a PgRole,
    pub(super) twin: &'a PgRole,
    pub(super) prefix: &'a str,
    pub(super) central: &'a str,
}

/// What the server answered.
#[derive(Debug, Default)]
pub(super) struct Findings {
    pub(super) public: i64,
    pub(super) other_role: Option<String>,
    pub(super) other_database: Option<String>,
    pub(super) central: Option<String>,
    pub(super) admin_public: Option<i64>,
}

impl Findings {
    /// The first hole, in words that say how to close it. Names only, no credential.
    pub(super) fn verdict(&self) -> BackendResult<()> {
        let hole = if self.public != 0 {
            "PUBLIC may still connect to the tenant database".to_owned()
        } else if self.admin_public.is_some_and(|held| held != 0) {
            "the tenant role may create objects in schema public of the admin connection's \
             database; run REVOKE CREATE ON SCHEMA public FROM PUBLIC there"
                .to_owned()
        } else if let Some(role) = &self.other_role {
            format!("the role `{role}` of another tenant may connect to the tenant database")
        } else if let Some(database) = &self.other_database {
            format!(
                "the tenant role may connect to the database `{database}`; run REVOKE CONNECT, \
                 TEMPORARY ON DATABASE \"{database}\" FROM PUBLIC"
            )
        } else if let Some(central) = &self.central {
            format!(
                "the tenant role may connect to the central database; run REVOKE CONNECT, \
                 TEMPORARY ON DATABASE \"{central}\" FROM PUBLIC and grant CONNECT to the \
                 application's role"
            )
        } else {
            return Ok(());
        };
        Err(BackendError::new(format!("refusing: {hole}")))
    }
}

pub(super) async fn verify(server: &Connection, subject: &Subject<'_>) -> BackendResult<()> {
    let failed = |_| BackendError::new("checking the tenant's isolation failed");
    let admin_public = server
        .query(ADMIN_PUBLIC)
        .bind(subject.role.as_str())
        .use_write_connection()
        .scalar::<i64>()
        .await
        .map_err(failed)?;
    let public = server
        .query(PUBLIC_HOLDS)
        .bind(subject.database)
        .use_write_connection()
        .scalar::<i64>()
        .await
        .map_err(failed)?;
    let other_role = server
        .query(OTHER_ROLE)
        .bind(subject.database)
        .bind(subject.role.as_str())
        .bind(subject.twin.as_str())
        .use_write_connection()
        .scalar::<String>()
        .await
        .map_err(failed)?;
    let other_database = server
        .query(OTHER_DATABASE)
        .bind(subject.role.as_str())
        .bind(subject.database)
        .bind(subject.prefix)
        .use_write_connection()
        .scalar::<String>()
        .await
        .map_err(failed)?;
    let central = server
        .query(CENTRAL_OPEN)
        .bind(subject.role.as_str())
        .bind(subject.central)
        .use_write_connection()
        .scalar::<String>()
        .await
        .map_err(failed)?;
    Findings {
        public: public.unwrap_or(1),
        other_role,
        other_database,
        central,
        admin_public,
    }
    .verdict()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_finding_refuses_and_none_passes() {
        assert!(Findings::default().verdict().is_ok());
        let cases = [
            Findings {
                public: 1,
                ..Findings::default()
            },
            Findings {
                other_role: Some("tr_b".into()),
                ..Findings::default()
            },
            Findings {
                other_database: Some("tenant_b".into()),
                ..Findings::default()
            },
            Findings {
                central: Some("central_db".into()),
                ..Findings::default()
            },
            Findings {
                admin_public: Some(1),
                ..Findings::default()
            },
        ];
        for case in cases {
            assert!(case.verdict().is_err(), "{case:?}");
        }
    }

    #[test]
    fn statements_bind_their_values_and_name_the_catalog() {
        for sql in [
            PUBLIC_HOLDS,
            OTHER_ROLE,
            OTHER_DATABASE,
            CENTRAL_OPEN,
            ADMIN_PUBLIC,
        ] {
            assert!(sql.contains("$1"), "{sql}");
            assert!(sql.contains("FROM pg_catalog."), "{sql}");
        }
    }

    #[test]
    fn only_the_real_central_database_name_is_accepted() {
        assert!(same_central(Some("central_db"), "central_db").is_ok());
        for found in [None, Some("other"), Some("Central_db")] {
            assert!(same_central(found, "central_db").is_err(), "{found:?}");
        }
    }
}
