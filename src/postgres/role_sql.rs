//! SQL text for per-tenant PostgreSQL roles (ADR-0010), built by pure functions.
//!
//! Every name is validated first ([`PgRole`], [`quoted_pg_identifier`]) and spliced between double
//! quotes; none can hold a quote, so nothing is escaped. No statement holds a password: `CREATE
//! ROLE` carries a SCRAM-SHA-256 verifier ([`ScramVerifier`]), and that statement is returned as a
//! [`Secret`] so it is redacted in `Debug` as well.
//!
//! The role gets `CONNECT` on its own database and, in one schema, `USAGE` plus table and sequence
//! privileges. Never `TEMPORARY`, `CREATE`, `TRUNCATE`, `REFERENCES`, `TRIGGER`, `ALL PRIVILEGES` or
//! `WITH GRANT OPTION`, and no server-wide attribute.

use std::num::NonZeroU32;

use super::identifier::{PgIdentifierError, quoted_pg_identifier};
use super::role::PgRole;
use super::scram::ScramVerifier;
use crate::secret::Secret;

/// Whether a role named `$1` exists. `pg_roles` is readable by every role.
pub(super) const ROLE_EXISTS: &str =
    "SELECT 1::bigint FROM pg_catalog.pg_roles WHERE rolname = $1::text";

/// The database a connection is on, to check a tenant connection before granting through it.
pub(super) const CURRENT_DATABASE: &str = "SELECT pg_catalog.current_database()::text";

/// Login only, with every server-wide power refused explicitly.
pub(super) const ROLE_ATTRIBUTES: &str =
    "LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOREPLICATION NOBYPASSRLS";

/// The table privileges the role gets: data access, no DDL-like rights.
pub(super) const TABLE_PRIVILEGES: &str = "SELECT, INSERT, UPDATE, DELETE";

/// The sequence privileges the role gets (`nextval`, `currval`).
pub(super) const SEQUENCE_PRIVILEGES: &str = "USAGE, SELECT";

/// `CREATE ROLE "role" WITH <attributes> [CONNECTION LIMIT n] PASSWORD '<verifier>'`. It fails
/// when the role exists, so a tenant never adopts a role it did not create.
pub(super) fn create_role(
    role: &PgRole,
    verifier: &ScramVerifier,
    connection_limit: Option<NonZeroU32>,
) -> Secret {
    let limit = connection_limit
        .map(|n| format!(" CONNECTION LIMIT {n}"))
        .unwrap_or_default();
    Secret::new(format!(
        "CREATE ROLE {} WITH {ROLE_ATTRIBUTES}{limit} PASSWORD '{}'",
        role.quoted(),
        verifier.as_str()
    ))
}

/// The comment on role `$1`: no row when there is no such role, empty when it has none.
pub(super) const ROLE_COMMENT: &str = "SELECT COALESCE(pg_catalog.shobj_description(oid, 'pg_authid'), '') \
     FROM pg_catalog.pg_roles WHERE rolname = $1::text";

/// `COMMENT ON ROLE`. `comment` must hold no quote: it is this crate's mark and a validated name.
pub(super) fn comment_role(role: &PgRole, comment: &str) -> String {
    format!("COMMENT ON ROLE {} IS '{comment}'", role.quoted())
}

/// Whether role `$1` may create objects in the schema named `$2`; false when no such schema exists
/// (a dropped `public`). Bound, never spliced. One privilege per call: given a list, PostgreSQL
/// answers true when any one of them is held.
pub(super) const SCHEMA_CREATE_HELD: &str = "SELECT COALESCE((SELECT \
     pg_catalog.has_schema_privilege($1::text::name, n.oid, 'CREATE') FROM pg_catalog.pg_namespace n \
     WHERE n.nspname = $2::text), false)::int::bigint";

/// Whether role `$1` may create temporary tables in database `$2` (an error if it is missing).
pub(super) const DATABASE_TEMPORARY_HELD: &str =
    "SELECT pg_catalog.has_database_privilege($1::text::name, $2::text, 'TEMPORARY')::int::bigint";

/// Whether role `$1` may create schemas in database `$2` (an error if it is missing).
pub(super) const DATABASE_CREATE_HELD: &str =
    "SELECT pg_catalog.has_database_privilege($1::text::name, $2::text, 'CREATE')::int::bigint";

/// A privilege the new role must not hold once the grants ran: the lookup, the object it is bound
/// to (`$2`) and a fixed description for the error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Forbidden {
    pub(super) sql: &'static str,
    pub(super) object: String,
    pub(super) what: &'static str,
}

/// The privileges checked after the grants (`role_provision`). A `REVOKE` the admin may not make
/// (PostgreSQL 14 and older, where `public` belongs to the bootstrap superuser, and the admin is
/// not a superuser) only warns (`01006`) and revokes nothing, so the outcome is read back from the
/// catalog. `public` is checked whatever the schema: a role that can create there can plant
/// objects the admin's migrations then resolve through the search path.
pub(super) fn forbidden(database: &str, schema: &str) -> Vec<Forbidden> {
    let mut checks = vec![Forbidden {
        sql: SCHEMA_CREATE_HELD,
        object: schema.to_owned(),
        what: "CREATE on its schema",
    }];
    if schema != "public" {
        checks.push(Forbidden {
            sql: SCHEMA_CREATE_HELD,
            object: "public".to_owned(),
            what: "CREATE on schema public",
        });
    }
    checks.push(Forbidden {
        sql: DATABASE_TEMPORARY_HELD,
        object: database.to_owned(),
        what: "TEMPORARY on its database",
    });
    checks.push(Forbidden {
        sql: DATABASE_CREATE_HELD,
        object: database.to_owned(),
        what: "CREATE on its database",
    });
    checks
}

/// Revokes `PUBLIC`'s `CREATE` on schema `public` when that schema exists (an application may have
/// dropped it). Fixed text: nothing is spliced.
pub(super) const REVOKE_PUBLIC_SCHEMA_CREATE: &str = "DO $tp_public$ BEGIN IF EXISTS \
     (SELECT 1 FROM pg_catalog.pg_namespace WHERE nspname = 'public') THEN \
     REVOKE CREATE ON SCHEMA public FROM PUBLIC; END IF; END $tp_public$";

/// `GRANT CONNECT ON DATABASE "db" TO "role"`. `PUBLIC`'s `CONNECT` and `TEMPORARY` on this
/// database were revoked when it was made, so the grant is the role's way into it. It is not the
/// role's only way onto the server: `PUBLIC` keeps `CONNECT` and `TEMPORARY` on every database
/// whose owner did not revoke them (`postgres` and the central database by default), so the role
/// can log in there unless the operator revokes them or `pg_hba.conf` refuses it (ADR-0010).
pub(super) fn grant_connect(database: &str, role: &PgRole) -> Result<String, PgIdentifierError> {
    Ok(format!(
        "GRANT CONNECT ON DATABASE {} TO {}",
        quoted_pg_identifier(database)?,
        role.quoted()
    ))
}

/// `REVOKE ALL ON DATABASE "db" FROM "role"`, the reverse of [`grant_connect`].
pub(super) fn revoke_database(database: &str, role: &PgRole) -> Result<String, PgIdentifierError> {
    Ok(format!(
        "REVOKE ALL ON DATABASE {} FROM {}",
        quoted_pg_identifier(database)?,
        role.quoted()
    ))
}

/// The grants run on the tenant database itself, in order. The first closes `CREATE` on the
/// schema to `PUBLIC` (PostgreSQL 14 and older grant it by default), and for any schema other than
/// `public` the second closes it on `public` too. Either may be a silent no-op, so
/// [`forbidden`] is checked afterwards. The default privileges cover tables and sequences the
/// admin role creates later (tenant migrations).
pub(super) fn schema_grants(schema: &str, role: &PgRole) -> Result<Vec<String>, PgIdentifierError> {
    let s = quoted_pg_identifier(schema)?;
    let r = role.quoted();
    let mut grants = vec![format!("REVOKE CREATE ON SCHEMA {s} FROM PUBLIC")];
    if schema != "public" {
        grants.push(REVOKE_PUBLIC_SCHEMA_CREATE.to_owned());
    }
    grants.extend([
        format!("GRANT USAGE ON SCHEMA {s} TO {r}"),
        format!("GRANT {TABLE_PRIVILEGES} ON ALL TABLES IN SCHEMA {s} TO {r}"),
        format!("GRANT {SEQUENCE_PRIVILEGES} ON ALL SEQUENCES IN SCHEMA {s} TO {r}"),
        format!("ALTER DEFAULT PRIVILEGES IN SCHEMA {s} GRANT {TABLE_PRIVILEGES} ON TABLES TO {r}"),
        format!(
            "ALTER DEFAULT PRIVILEGES IN SCHEMA {s} GRANT {SEQUENCE_PRIVILEGES} ON SEQUENCES TO {r}"
        ),
    ]);
    Ok(grants)
}

/// The reverse of [`schema_grants`] (except the `PUBLIC` revoke, which stays), run on the tenant
/// database before the role is dropped: PostgreSQL refuses to drop a role that still holds
/// privileges. Revoking as the grantor needs no membership in the role.
pub(super) fn schema_revokes(
    schema: &str,
    role: &PgRole,
) -> Result<Vec<String>, PgIdentifierError> {
    let s = quoted_pg_identifier(schema)?;
    let r = role.quoted();
    Ok(vec![
        format!("ALTER DEFAULT PRIVILEGES IN SCHEMA {s} REVOKE ALL ON SEQUENCES FROM {r}"),
        format!("ALTER DEFAULT PRIVILEGES IN SCHEMA {s} REVOKE ALL ON TABLES FROM {r}"),
        format!("REVOKE ALL ON ALL SEQUENCES IN SCHEMA {s} FROM {r}"),
        format!("REVOKE ALL ON ALL TABLES IN SCHEMA {s} FROM {r}"),
        format!("REVOKE ALL ON SCHEMA {s} FROM {r}"),
    ])
}

/// `DROP ROLE IF EXISTS "role"`, so a retried drop succeeds when the role is already gone.
pub(super) fn drop_role(role: &PgRole) -> String {
    format!("DROP ROLE IF EXISTS {}", role.quoted())
}

#[cfg(test)]
mod tests {
    use super::super::scram;
    use super::*;

    fn role() -> PgRole {
        PgRole::new("tr_tenant_1").unwrap()
    }

    const PASSWORD: &str = "Zq8k9LwvP9mN4rTqwe12Ab34Cd56Ef78Gh90IjKl";

    #[test]
    fn create_role_carries_a_verifier_never_the_password() {
        let verifier = scram::verifier(&Secret::new(PASSWORD)).unwrap();
        let statement = create_role(&role(), &verifier, None);
        let sql = statement.expose();
        assert!(
            sql.starts_with(
                "CREATE ROLE \"tr_tenant_1\" WITH LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE \
                 NOINHERIT NOREPLICATION NOBYPASSRLS PASSWORD 'SCRAM-SHA-256$4096:"
            ),
            "{sql}"
        );
        assert!(sql.ends_with('\''));
        assert!(!sql.contains(PASSWORD));
        assert_eq!(sql.matches('\'').count(), 2, "one literal: the verifier");
        assert!(!sql.contains("CONNECTION LIMIT"));
        assert!(
            !format!("{statement:?}").contains("SCRAM"),
            "redacted in Debug"
        );
        let capped = create_role(&role(), &verifier, NonZeroU32::new(5));
        assert!(
            capped
                .expose()
                .contains("NOBYPASSRLS CONNECTION LIMIT 5 PASSWORD 'SCRAM-SHA-256$")
        );
    }

    #[test]
    fn the_database_grant_is_connect_only() {
        assert_eq!(
            grant_connect("tenant_1", &role()).unwrap(),
            "GRANT CONNECT ON DATABASE \"tenant_1\" TO \"tr_tenant_1\""
        );
        assert_eq!(
            revoke_database("tenant_1", &role()).unwrap(),
            "REVOKE ALL ON DATABASE \"tenant_1\" FROM \"tr_tenant_1\""
        );
        for bad in ["a\"b", "postgres", "a b", ""] {
            assert!(grant_connect(bad, &role()).is_err(), "{bad:?}");
            assert!(revoke_database(bad, &role()).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn schema_grants_are_limited_to_data_access_in_one_schema() {
        let grants = schema_grants("public", &role()).unwrap();
        assert_eq!(
            grants,
            [
                "REVOKE CREATE ON SCHEMA \"public\" FROM PUBLIC",
                "GRANT USAGE ON SCHEMA \"public\" TO \"tr_tenant_1\"",
                "GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA \"public\" TO \"tr_tenant_1\"",
                "GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA \"public\" TO \"tr_tenant_1\"",
                "ALTER DEFAULT PRIVILEGES IN SCHEMA \"public\" GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO \"tr_tenant_1\"",
                "ALTER DEFAULT PRIVILEGES IN SCHEMA \"public\" GRANT USAGE, SELECT ON SEQUENCES TO \"tr_tenant_1\"",
            ]
        );
        for grant in &grants {
            for wider in [
                "ALL PRIVILEGES",
                "GRANT OPTION",
                "TEMPORARY",
                "TRUNCATE",
                "REFERENCES",
                "TRIGGER",
                "EXECUTE",
                "DATABASE",
                "CREATE ON SCHEMA \"public\" TO",
            ] {
                assert!(!grant.contains(wider), "{grant} has {wider}");
            }
        }
        assert!(schema_grants("a\"b", &role()).is_err());
    }

    #[test]
    fn revokes_undo_every_grant_but_the_public_one() {
        let revokes = schema_revokes("app", &role()).unwrap();
        assert_eq!(revokes.len(), 5);
        assert!(revokes.iter().all(|r| r.contains("FROM \"tr_tenant_1\"")));
        assert!(revokes.iter().all(|r| r.contains("SCHEMA \"app\"")));
        assert!(revokes.iter().all(|r| !r.contains("PUBLIC")));
        assert!(schema_revokes("a;b", &role()).is_err());
    }

    #[test]
    fn drop_role_is_idempotent_and_names_one_role() {
        assert_eq!(drop_role(&role()), "DROP ROLE IF EXISTS \"tr_tenant_1\"");
    }

    #[test]
    fn lookups_bind_their_values() {
        assert!(ROLE_EXISTS.contains("$1"));
        assert!(!CURRENT_DATABASE.contains('\''));
    }
}
