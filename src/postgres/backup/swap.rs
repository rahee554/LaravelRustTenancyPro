//! How a restore clears the tenant's existing objects without losing them: they are moved to another
//! schema of the same database, not dropped.
//!
//! 1. [`Swap::begin`]: everything in the tenant's schema moves to the new schema [`KEPT_SCHEMA`],
//!    whose comment names the run.
//! 2. `pg_restore` loads into the empty schema, in one transaction, as the tenant's login.
//! 3. [`Swap::finish`]: the kept schema is dropped. Or [`Swap::undo`]: the loaded objects are
//!    dropped and the kept ones move back. Both refuse a kept schema of another run, or none.
//!
//! Each is one transaction that takes effect only while its run holds the lock
//! ([`PgServer::run`](super::server::PgServer::run)). `pg_restore --clean` was not used: it drops only what the archive
//! holds, so tables made since the backup stay, and it fails as soon as one of them refers to a
//! table it wants to drop.
//!
//! The schema itself is neither renamed nor dropped, so its owner, its grants and its default
//! privileges stay, and extensions stay where they are: only a superuser may move most of them, and
//! dropping one would take the columns of its types with it.
//!
//! With a separate owner login, that login does 1 and 3. The tenant's role gets `CREATE` on its
//! schema only for the load and no access to the kept one, so an archive that ends the transaction
//! by itself still cannot touch the earlier data. In step 3 the owner takes the restored objects
//! over, which needs membership in the tenant's role for that transaction, and the role is back to
//! data access (ADR-0010). What it took over is checked in that same transaction, whatever schema it
//! is in: a function that runs with its owner's rights would now run with the owner's.

use super::sessions::{self, RUNS};
use crate::ops::backup::BackupError;
use crate::postgres::identifier::quoted_pg_identifier;
use crate::postgres::role::PgRole;
use crate::postgres::role_sql;

/// Holds the earlier data while a restore runs. If it is there later, a restore was cut off.
pub(crate) const KEPT_SCHEMA: &str = "tenancy_pro_before_restore";

/// The statements of one restore.
#[derive(Debug, Clone)]
pub(crate) struct Swap {
    schema: String,
    /// The tenant's role, when another login owns the tables.
    role: Option<PgRole>,
    /// Names this run: the mark on the kept schema, and the sessions of its tools.
    name: String,
}

/// Runs `statement` for every object directly in `schema`: tables, views, sequences, types,
/// functions and whatever else depends on the schema in the catalog. Not for members of an
/// extension, nor for what belongs to another object and goes with it (the sequence of a `serial`
/// column, the functions and the multirange type of a range type), which the server refuses to drop
/// by itself. `kind` and `name` are the server's own words for the object, quoted where needed, and
/// are read only when its turn comes: an earlier step can have changed or dropped it.
fn each_object(schema: &str, statement: &str) -> String {
    format!(
        "DO $tenancy_pro$ DECLARE o record; kind text; name text; BEGIN \
         FOR o IN SELECT d.classid, d.objid FROM pg_catalog.pg_depend d \
           JOIN pg_catalog.pg_namespace n ON n.oid = d.refobjid \
           WHERE d.refclassid = 'pg_catalog.pg_namespace'::regclass AND n.nspname = '{schema}' \
             AND d.deptype = 'n' AND d.classid <> 'pg_catalog.pg_extension'::regclass \
             AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_depend m \
               WHERE m.classid = d.classid AND m.objid = d.objid AND (m.deptype = 'e' \
                 OR (m.deptype = 'i' AND m.refclassid = 'pg_catalog.pg_type'::regclass) \
                 OR (m.deptype IN ('a', 'i') AND d.classid = 'pg_catalog.pg_class'::regclass \
                   AND EXISTS (SELECT 1 FROM pg_catalog.pg_class s \
                     WHERE s.oid = d.objid AND s.relkind = 'S')))) \
         LOOP \
           SELECT i.type, i.identity INTO kind, name FROM pg_catalog.pg_depend d, \
             LATERAL pg_catalog.pg_identify_object(d.classid, d.objid, 0) i \
             WHERE d.classid = o.classid AND d.objid = o.objid \
               AND d.refclassid = 'pg_catalog.pg_namespace'::regclass LIMIT 1; \
           CONTINUE WHEN NOT FOUND; \
           kind := CASE WHEN kind IN ('function', 'procedure', 'aggregate') THEN 'ROUTINE' \
             WHEN kind = 'composite type' THEN 'TYPE' \
             WHEN kind = 'statistics object' THEN 'STATISTICS' ELSE kind END; \
           EXECUTE pg_catalog.format({statement}); \
         END LOOP; END $tenancy_pro$"
    )
}

fn move_objects(from: &str, to: &str) -> String {
    each_object(
        from,
        &format!("'ALTER %s %s SET SCHEMA %I', kind, name, '{to}'"),
    )
}

fn drop_objects(schema: &str) -> String {
    each_object(schema, "'DROP %s %s CASCADE', kind, name")
}

/// Fails the transaction with `why` when `condition` finds a row.
fn refuse_if(condition: &str, why: &str) -> String {
    debug_assert!(!why.contains('\'') && !why.contains('%'));
    format!(
        "DO $tenancy_pro$ BEGIN IF EXISTS ({condition}) THEN RAISE EXCEPTION '{why}'; END IF; \
         END $tenancy_pro$"
    )
}

/// Refuses functions in the whole database that match `which`, without those of extensions.
fn refuse_functions(which: &str, why: &str) -> String {
    let condition = format!(
        "SELECT 1 FROM pg_catalog.pg_proc p JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
         WHERE n.nspname NOT IN ('pg_catalog', 'information_schema') AND {which} AND NOT EXISTS \
         (SELECT 1 FROM pg_catalog.pg_depend e WHERE e.objid = p.oid \
         AND e.classid = 'pg_catalog.pg_proc'::regclass AND e.deptype = 'e')"
    );
    refuse_if(&condition, why)
}

/// Refuses tables that were not all made by one transaction. `pg_restore` loads in one, so the others
/// are from the tool of a run that lost its lock.
fn refuse_other_loads(schema: &str) -> String {
    let condition = format!(
        "SELECT 1 FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n \
         ON n.oid = c.relnamespace WHERE n.nspname = '{schema}' \
         AND c.relkind IN ('r','p','v','m','S','f') AND NOT EXISTS \
         (SELECT 1 FROM pg_catalog.pg_depend e WHERE e.objid = c.oid \
         AND e.classid = 'pg_catalog.pg_class'::regclass AND e.deptype = 'e') \
         HAVING count(DISTINCT c.xmin::text) > 1"
    );
    refuse_if(
        &condition,
        "the schema holds tables of more than one load; another restore ran at the same time",
    )
}

/// Refuses stored code anywhere in the database.
fn refuse_routines() -> Vec<String> {
    let why = "the backup holds functions, triggers or rules; they are accepted only with \
               --allow-routines";
    let of_table = "JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                    WHERE n.nspname NOT IN ('pg_catalog', 'information_schema')";
    vec![
        refuse_functions("true", why),
        refuse_if(
            &format!(
                "SELECT 1 FROM pg_catalog.pg_trigger t JOIN pg_catalog.pg_class c \
                 ON c.oid = t.tgrelid {of_table} AND NOT t.tgisinternal"
            ),
            why,
        ),
        refuse_if(
            &format!(
                "SELECT 1 FROM pg_catalog.pg_rewrite w JOIN pg_catalog.pg_class c \
                 ON c.oid = w.ev_class {of_table} AND w.rulename <> '_RETURN'"
            ),
            why,
        ),
    ]
}

impl Swap {
    /// `owned_by_another`: a login other than `tenant_login` owns the tables and runs this. `name`
    /// is this run's own.
    pub(crate) fn new(
        schema: &str,
        tenant_login: &str,
        owned_by_another: bool,
        id: &str,
    ) -> Result<Self, BackupError> {
        debug_assert!(id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
        quoted_pg_identifier(schema).map_err(|e| BackupError::Refused(e.to_string()))?;
        let role = owned_by_another
            .then(|| PgRole::new(tenant_login))
            .transpose()
            .map_err(|_| BackupError::InvalidConnection("user"))?;
        Ok(Self {
            schema: schema.to_owned(),
            role,
            name: format!("{RUNS}{id}"),
        })
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// For the tenant's role, when another login owns the tables.
    fn for_role(&self, statement: impl FnOnce(String) -> String) -> Option<String> {
        self.role
            .as_ref()
            .map(|role| statement(format!("\"{}\"", role.as_str())))
    }

    /// Fails the transaction unless the kept schema is there and is this run's.
    fn only_ours(&self) -> String {
        refuse_if(
            &format!(
                "SELECT 1 WHERE (SELECT pg_catalog.obj_description(oid, 'pg_namespace') \
                 FROM pg_catalog.pg_namespace WHERE nspname = '{KEPT_SCHEMA}') \
                 IS DISTINCT FROM '{}'",
                self.name
            ),
            "the schema with the earlier data is gone or belongs to another run",
        )
    }

    pub(crate) fn begin(&self) -> Vec<String> {
        let schema = &self.schema;
        let mut out = vec![
            format!("CREATE SCHEMA \"{KEPT_SCHEMA}\""),
            format!("COMMENT ON SCHEMA \"{KEPT_SCHEMA}\" IS '{}'", self.name),
            move_objects(schema, KEPT_SCHEMA),
        ];
        out.extend(self.for_role(|r| format!("GRANT USAGE, CREATE ON SCHEMA \"{schema}\" TO {r}")));
        out
    }

    /// `routines`: stored code is accepted (`--allow-routines`), but never a function that would run
    /// with the owner login's rights. `mark` runs when the acting login owns what was restored, and
    /// before the tenant's role gets its rights.
    pub(crate) fn finish(
        &self,
        routines: bool,
        mark: Vec<String>,
    ) -> Result<Vec<String>, BackupError> {
        let schema = &self.schema;
        let mut out = vec![self.only_ours()];
        out.extend(self.for_role(|r| format!("GRANT {r} TO CURRENT_USER")));
        out.push(sessions::end(&format!(
            "LIKE '{RUNS}%' AND application_name <> '{}'",
            self.name
        )));
        out.push(refuse_other_loads(schema));
        // Now: the checks below look at the whole database, and the earlier data may hold code.
        out.push(format!("DROP SCHEMA \"{KEPT_SCHEMA}\" CASCADE"));
        if self.role.is_some() {
            out.extend(self.for_role(|r| format!("REVOKE CREATE ON SCHEMA \"{schema}\" FROM {r}")));
            out.extend(self.for_role(|r| format!("REASSIGN OWNED BY {r} TO CURRENT_USER")));
            out.extend(self.for_role(|r| format!("REVOKE {r} FROM CURRENT_USER")));
            out.push(refuse_functions(
                "p.prosecdef AND pg_catalog.pg_get_userbyid(p.proowner) = current_user",
                "the backup holds SECURITY DEFINER functions, which would run with the rights of \
                 the owner login; they are not accepted",
            ));
        }
        if !routines {
            out.extend(refuse_routines());
        }
        out.extend(mark);
        if let Some(role) = &self.role {
            // The archive can have given rights away, or taken more than a tenant's role has.
            for kind in ["ALL TABLES IN SCHEMA", "ALL SEQUENCES IN SCHEMA"] {
                let revoke = |r: String| {
                    format!("REVOKE ALL ON {kind} \"{schema}\" FROM PUBLIC, {r} CASCADE")
                };
                out.extend(self.for_role(revoke));
            }
            out.extend(self.for_role(|r| format!("REVOKE ALL ON SCHEMA \"{schema}\" FROM {r}")));
            let grants = role_sql::schema_grants(schema, role);
            out.extend(grants.map_err(|e| BackupError::Refused(e.to_string()))?);
        }
        Ok(out)
    }

    /// Ends what the tools of this run, or of `every` run, left running on the server. The second only
    /// for the holder of the lock.
    pub(crate) fn end_sessions(&self, every: bool) -> Vec<String> {
        let which = if every {
            format!("LIKE '{RUNS}%'")
        } else {
            format!("= '{}'", self.name)
        };
        let mut out: Vec<String> = Vec::new();
        out.extend(self.for_role(|r| format!("GRANT {r} TO CURRENT_USER")));
        out.push(sessions::end(&which));
        out.extend(self.for_role(|r| format!("REVOKE {r} FROM CURRENT_USER")));
        out
    }

    /// Ends this run's own restore. Fails as a whole without its kept schema, so it can never leave
    /// the tenant with nothing.
    pub(crate) fn undo(&self) -> Vec<String> {
        self.back([self.only_ours(), drop_objects(&self.schema)])
    }

    /// Moves back what an earlier run that was cut off left. Drops nothing: it fails when the
    /// tenant's schema holds anything.
    pub(crate) fn put_back(&self) -> Vec<String> {
        let holds = each_object(
            &self.schema,
            "'DO $x$ BEGIN RAISE EXCEPTION ''the schema is not empty''; END $x$'",
        );
        self.back([holds])
    }

    /// The same over what the tenant's schema holds now, which is dropped. The caller has made a
    /// backup of it.
    pub(crate) fn replace(&self) -> Vec<String> {
        self.back([drop_objects(&self.schema)])
    }

    fn back(&self, first: impl IntoIterator<Item = String>) -> Vec<String> {
        let schema = &self.schema;
        let mut out: Vec<String> = Vec::new();
        out.extend(self.for_role(|r| format!("GRANT {r} TO CURRENT_USER")));
        out.extend(first);
        out.push(move_objects(KEPT_SCHEMA, schema));
        // Not CASCADE: it fails when anything was not moved back.
        out.push(format!("DROP SCHEMA \"{KEPT_SCHEMA}\""));
        out.extend(self.for_role(|r| format!("REVOKE CREATE ON SCHEMA \"{schema}\" FROM {r}")));
        out.extend(self.for_role(|r| format!("REVOKE {r} FROM CURRENT_USER")));
        out
    }
}
