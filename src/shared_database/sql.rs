//! The SQL of shared-database mode, all of it for PostgreSQL. Table and login names are validated
//! before they are spliced; every other value is bound.

use crate::postgres::{PgIdentifierError, quoted_pg_identifier, validate_pg_role};

/// The row condition of both policies, and the default of the tenant column. After a transaction
/// that set it the setting is an empty text, not `NULL`, so both mean "no tenant": the condition
/// is then `NULL` and no row matches.
const TENANT: &str = "NULLIF(pg_catalog.current_setting('tenancy_pro.tenant_id', true), '')";

/// The row condition as [`PROBLEMS`] compares it: PostgreSQL's own text of it, without parentheses
/// and without casts to `text` (it adds one when the column is a `varchar`).
pub(super) const CONDITION: &str =
    "tenant_id = NULLIFcurrent_setting'tenancy_pro.tenant_id', true, ''";

/// Sets the tenant `$1` for this transaction only, when the login cannot bypass row security and
/// the setting is still `$2` (empty at the start of a transaction, the same tenant inside one).
/// Answers `bypass`, `other` or `ok:<tenant>`. The login is looked at each time, so nothing that
/// was checked earlier has to be trusted. `CASE` runs `set_config` only in its last branch.
pub(super) const ENTER: &str = "SELECT CASE \
    WHEN COALESCE((SELECT pg_catalog.bool_or(rolsuper OR rolbypassrls) FROM pg_catalog.pg_roles \
        WHERE rolname IN (current_user, session_user)), true) THEN 'bypass' \
    WHEN COALESCE(pg_catalog.current_setting('tenancy_pro.tenant_id', true), '') <> $2::text THEN 'other' \
    ELSE 'ok:' || pg_catalog.set_config('tenancy_pro.tenant_id', $1::text, true) END";

/// The known ways in which the current login can reach rows without a tenant: `(problem, object)`
/// rows, none when nothing is found. `$1` is [`CONDITION`]. Objects of an extension are not looked
/// at: they are the operator's choice.
pub(super) const PROBLEMS: &str = "\
WITH me AS (
    SELECT oid, rolname::text AS name,
        rolsuper OR rolbypassrls OR rolcreaterole OR rolreplication AS strong
    FROM pg_catalog.pg_roles WHERE rolname = current_user
), reach AS (
    SELECT c.oid, pg_catalog.quote_ident(n.nspname) || '.' || pg_catalog.quote_ident(c.relname) AS name,
        c.relkind IN ('r', 'p') AND c.relrowsecurity AND c.relforcerowsecurity AND EXISTS (
            SELECT 1 FROM pg_catalog.pg_policy p
            WHERE p.polrelid = c.oid AND NOT p.polpermissive AND p.polcmd = '*' AND p.polroles OPERATOR(pg_catalog.=) '{0}'::pg_catalog.oid[]
            AND pg_catalog.replace(pg_catalog.translate(pg_catalog.pg_get_expr(p.polqual, p.polrelid), '()', ''), '::text', '') = $1::text
            AND pg_catalog.replace(pg_catalog.translate(pg_catalog.pg_get_expr(p.polwithcheck, p.polrelid), '()', ''), '::text', '') = $1::text
        ) AS protected
    FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
    WHERE c.relkind IN ('r', 'p', 'v', 'm', 'f')
        AND n.nspname <> 'information_schema' AND n.nspname !~ '^pg_'
        AND (pg_catalog.has_table_privilege(c.oid, 'SELECT, INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER')
            OR pg_catalog.has_any_column_privilege(c.oid, 'SELECT, INSERT, UPDATE, REFERENCES'))
        AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_depend d WHERE d.objid = c.oid
            AND d.classid = 'pg_catalog.pg_class'::regclass AND d.deptype = 'e')
)
SELECT 'login'::text AS problem, name AS object FROM me WHERE strong
UNION ALL SELECT 'session', session_user::text WHERE session_user <> current_user
UNION ALL SELECT 'member', name FROM me
    WHERE EXISTS (SELECT 1 FROM pg_catalog.pg_auth_members m WHERE m.member = me.oid)
UNION ALL SELECT 'owner', c.relname::text FROM pg_catalog.pg_class c JOIN me ON c.relowner = me.oid
    WHERE c.relkind IN ('r', 'p', 'v', 'm', 'f', 'S')
UNION ALL SELECT 'temporary', pg_catalog.current_database()::text
    WHERE pg_catalog.has_database_privilege(pg_catalog.current_database(), 'TEMPORARY')
UNION ALL SELECT 'create', pg_catalog.current_database()::text
    WHERE pg_catalog.has_database_privilege(pg_catalog.current_database(), 'CREATE')
UNION ALL SELECT 'create', nspname::text FROM pg_catalog.pg_namespace
    WHERE nspname !~ '^pg_' AND pg_catalog.has_schema_privilege(oid, 'CREATE')
UNION ALL SELECT CASE WHEN pg_catalog.has_table_privilege(oid, 'INSERT, UPDATE, DELETE')
        OR pg_catalog.has_any_column_privilege(oid, 'INSERT, UPDATE') THEN 'writable' ELSE 'unprotected' END, name
    FROM reach WHERE NOT protected
UNION ALL SELECT 'excess', name FROM reach
    WHERE pg_catalog.has_table_privilege(oid, 'TRUNCATE, REFERENCES, TRIGGER')
        OR pg_catalog.has_any_column_privilege(oid, 'REFERENCES')
UNION ALL SELECT 'reference', r.name || ' (' || k.conname || ')' FROM reach r
    JOIN pg_catalog.pg_constraint k ON k.conrelid = r.oid AND k.contype = 'f'
    JOIN pg_catalog.pg_attribute a
        ON a.attrelid = k.conrelid AND a.attname = 'tenant_id' AND NOT a.attisdropped
    JOIN pg_catalog.pg_attribute b
        ON b.attrelid = k.confrelid AND b.attname = 'tenant_id' AND NOT b.attisdropped
    WHERE r.protected AND NOT EXISTS (SELECT 1 FROM pg_catalog.generate_subscripts(k.conkey, 1) i
        WHERE k.conkey[i] = a.attnum AND k.confkey[i] = b.attnum)
UNION ALL SELECT 'function', p.oid::regprocedure::text FROM pg_catalog.pg_proc p
    JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
    WHERE p.prosecdef AND pg_catalog.has_function_privilege(p.oid, 'EXECUTE')
        AND n.nspname <> 'information_schema' AND n.nspname !~ '^pg_'
        AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_depend d WHERE d.objid = p.oid
            AND d.classid = 'pg_catalog.pg_proc'::regclass AND d.deptype = 'e')
ORDER BY 1, 2";

/// What a problem of [`PROBLEMS`] means. An unknown one is still a problem.
pub(super) fn explain(problem: &str, object: &str) -> String {
    let text = match problem {
        "login" => "the login must not be a superuser or have BYPASSRLS, CREATEROLE or REPLICATION",
        "session" => "connect as the restricted login itself, not as another one with SET ROLE",
        "member" => "the login must not be a member of another role",
        "owner" => "the login must not own it, because an owner can turn row security off",
        "temporary" => {
            "revoke TEMPORARY: a temporary table stays on the pooled connection for the next tenant"
        }
        "create" => "revoke CREATE from the login and from PUBLIC",
        "writable" => "the login can change it, but it has no tenant policy",
        "unprotected" => "the login can read it, but it has no tenant policy",
        "excess" => "revoke TRUNCATE, REFERENCES and TRIGGER: row security does not cover them",
        "reference" => {
            "the foreign key must include tenant_id on both sides, or it can point at another tenant's row"
        }
        "function" => {
            "revoke EXECUTE from the login and from PUBLIC: it is SECURITY DEFINER, so it runs with the rights of its owner"
        }
        _ => "unknown problem",
    };
    format!("{object}: {text}")
}

/// The statements that put `table` under row security and give `login` exactly the rights it needs.
/// They may run again on a protected table.
///
/// Two policies with one condition: PostgreSQL shows a row when any permissive policy and every
/// restrictive one agrees, so a permissive policy that somebody adds later cannot widen access.
pub(super) fn protect(table: &str, login: &str) -> Result<Vec<String>, PgIdentifierError> {
    let table = quoted_pg_identifier(table)?;
    let login = validate_pg_role(login)?;
    let policy = |name: &str, kind: &str| {
        format!(
            "CREATE POLICY {name} ON {table} AS {kind} FOR ALL TO PUBLIC \
             USING (tenant_id = {TENANT}) WITH CHECK (tenant_id = {TENANT})"
        )
    };
    Ok(vec![
        format!(
            "ALTER TABLE {table} ALTER COLUMN tenant_id SET NOT NULL, \
             ALTER COLUMN tenant_id SET DEFAULT {TENANT}"
        ),
        format!("ALTER TABLE {table} ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY"),
        format!("DROP POLICY IF EXISTS tenancy_pro_rows ON {table}"),
        format!("DROP POLICY IF EXISTS tenancy_pro_tenant ON {table}"),
        policy("tenancy_pro_rows", "PERMISSIVE"),
        policy("tenancy_pro_tenant", "RESTRICTIVE"),
        format!("REVOKE ALL ON {table} FROM PUBLIC, \"{login}\""),
        format!("GRANT SELECT, INSERT, UPDATE, DELETE ON {table} TO \"{login}\""),
        // The sequences of `serial` columns. USAGE gives `nextval`, but not the last value.
        format!(
            "DO $tenancy_protect$ DECLARE s regclass; BEGIN \
             FOR s IN SELECT d.objid::regclass FROM pg_catalog.pg_depend d \
             JOIN pg_catalog.pg_class c ON c.oid = d.objid AND c.relkind = 'S' \
             WHERE d.classid = 'pg_catalog.pg_class'::regclass \
             AND d.refclassid = 'pg_catalog.pg_class'::regclass \
             AND d.refobjid = '{table}'::regclass AND d.deptype = 'a' LOOP \
             EXECUTE pg_catalog.format('REVOKE ALL ON SEQUENCE %s FROM PUBLIC, %I', s, '{login}'); \
             EXECUTE pg_catalog.format('GRANT USAGE ON SEQUENCE %s TO %I', s, '{login}'); \
             END LOOP; END $tenancy_protect$"
        ),
    ])
}
