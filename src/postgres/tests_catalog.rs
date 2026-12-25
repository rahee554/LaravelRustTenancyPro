//! The administrator's lookups name `pg_catalog`, so a function or table planted in a schema that
//! others may write to never answers for them.

use super::{role_sql, sql};

#[test]
fn every_lookup_names_the_catalog() {
    for statement in [
        role_sql::ROLE_EXISTS,
        role_sql::ROLE_COMMENT,
        role_sql::SCHEMA_CREATE_HELD,
        role_sql::REVOKE_PUBLIC_SCHEMA_CREATE,
        sql::DATABASE_EXISTS,
    ] {
        assert!(statement.contains("FROM pg_catalog."), "{statement}");
    }
    for statement in [
        role_sql::CURRENT_DATABASE,
        role_sql::DATABASE_TEMPORARY_HELD,
        role_sql::DATABASE_CREATE_HELD,
    ] {
        assert!(statement.starts_with("SELECT pg_catalog."), "{statement}");
    }
}
