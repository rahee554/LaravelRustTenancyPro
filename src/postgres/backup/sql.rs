//! The fixed statements a backup or restore sends to the tenant's database. The ones built from
//! names are in `swap`.
//!
//! In all of them `$1` is the tenant's schema and `$2` the one that holds the earlier data
//! ([`KEPT_SCHEMA`](super::KEPT_SCHEMA)).

/// Without it a name in a statement could resolve to an operator or function that a restored backup
/// brought along, which would then run with the login of this connection.
pub(super) const SEARCH_PATH: &str = "SET LOCAL search_path = pg_catalog, pg_temp";

/// A tenant that serves requests can hold a table lock; without a limit the statement would wait
/// for ever, and every request behind it.
pub(super) const LOCK_LIMIT: &str = "SET LOCAL lock_timeout = '60s'";

/// The transaction that holds the lock of a run sits idle while the tools work.
pub(super) const NO_IDLE_LIMIT: &str = "SET LOCAL idle_in_transaction_session_timeout = 0";

/// One backup or restore of this database at a time, on whatever server it runs. Not waited for.
/// Advisory locks belong to one database, so the two numbers need not name the tenant.
pub(super) const RUN_LOCK: &str =
    "SELECT pg_catalog.pg_try_advisory_xact_lock(1415606863, 1)::int::bigint AS taken";

/// The transactions that hold [`RUN_LOCK`] in this database.
macro_rules! run_lock {
    ($which:literal, $what:literal) => {
        concat!(
            "SELECT ",
            $what,
            " FROM pg_catalog.pg_locks l JOIN pg_catalog.pg_stat_activity a ON a.pid = l.pid \
             WHERE l.locktype = 'advisory' AND l.classid = 1415606863 AND l.objid = 1 \
             AND l.objsubid = 2 AND l.granted AND l.database = (SELECT d.oid \
               FROM pg_catalog.pg_database d WHERE d.datname = pg_catalog.current_database()) AND ",
            $which
        )
    };
}

/// Who took it: the transaction that asks.
pub(super) const HOLDER: &str = run_lock!(
    "l.pid = pg_catalog.pg_backend_pid()",
    "l.pid::bigint AS pid, (extract(epoch FROM a.backend_start) * 1000000)::bigint AS started, \
     l.virtualtransaction AS transaction"
);

/// Whether it still has it. `$1`, `$2` and `$3` are what [`HOLDER`] answered. The locks are read from
/// the server's memory, so the answer is of this moment and not of the start of the transaction.
pub(super) const STILL_HELD: &str = run_lock!(
    "l.pid = $1::text::int AND l.virtualtransaction = $3::text \
     AND (extract(epoch FROM a.backend_start) * 1000000)::bigint = $2::text::bigint",
    "count(*) AS held"
);

/// One change of the schemas at a time, also when the lock of a run was lost. Waited for.
pub(super) const STEP_LOCK: &str = "SELECT pg_catalog.pg_advisory_xact_lock(1415606863, 2)";

pub(super) const STILL_THERE: &str = "SELECT 1::bigint AS there";
pub(super) const THIS_TRANSACTION: &str = "SELECT pg_catalog.txid_current() AS id";
/// `$1` is what [`THIS_TRANSACTION`] answered.
pub(super) const COMMITTED: &str = "SELECT COALESCE(pg_catalog.txid_status($1::text::bigint) = \
    'committed', false)::int::bigint AS committed";

/// A predefined role (`pg_...`) gives power over every database of the server. `pg_database_owner`
/// does not: it is the owner of the current one.
pub(super) const LOGIN: &str = "SELECT r.rolsuper::int::bigint AS superuser, \
    (SELECT count(*) FROM pg_catalog.pg_roles p \
      WHERE pg_catalog.pg_has_role(r.oid, p.oid, 'MEMBER') \
        AND (p.rolsuper OR p.rolcreatedb OR p.rolcreaterole OR p.rolreplication OR p.rolbypassrls \
          OR (p.rolname LIKE 'pg\\_%' AND p.rolname <> 'pg_database_owner'))) AS powers, \
    (SELECT count(*) FROM pg_catalog.pg_database d \
      WHERE d.datname <> pg_catalog.current_database() \
        AND pg_catalog.pg_has_role(r.oid, d.datdba, 'MEMBER')) AS other_databases, \
    (SELECT count(*) FROM pg_catalog.pg_database d, \
        LATERAL pg_catalog.aclexplode(d.datacl) g \
      WHERE d.datname <> pg_catalog.current_database() AND g.grantee <> 0 \
        AND pg_catalog.pg_has_role(r.oid, g.grantee, 'MEMBER')) AS other_grants, \
    (SELECT count(*) FROM pg_catalog.pg_database d \
      WHERE d.datname = pg_catalog.current_database() AND d.datdba = r.oid) AS owns_database, \
    pg_catalog.has_database_privilege(r.oid, pg_catalog.current_database()::text, \
        'CREATE')::int::bigint \
      + (SELECT count(*) FROM pg_catalog.pg_namespace n \
        WHERE n.nspname NOT IN ($1::text, $2::text, 'information_schema') \
          AND n.nspname NOT LIKE 'pg\\_%' \
          AND pg_catalog.has_schema_privilege(r.oid, n.oid, 'CREATE')) AS creates, \
    pg_catalog.current_database()::text AS database \
    FROM pg_catalog.pg_roles r WHERE r.rolname = current_user";

/// Not a member of an extension: those have a dependency of type `e`.
macro_rules! own {
    ($class:literal, $object:literal) => {
        concat!(
            "NOT EXISTS (SELECT 1 FROM pg_catalog.pg_depend e WHERE e.objid = ",
            $object,
            " AND e.classid = ",
            $class,
            " AND e.deptype = 'e')"
        )
    };
}

/// How many objects of any kind (tables, types, functions, ...) are directly in the schemas `$which`
/// picks, without those of extensions.
macro_rules! objects {
    ($which:literal) => {
        concat!(
            "(SELECT count(*) FROM pg_catalog.pg_depend d JOIN pg_catalog.pg_namespace n \
             ON n.oid = d.refobjid WHERE d.refclassid = 'pg_catalog.pg_namespace'::regclass \
             AND d.deptype = 'n' AND d.classid <> 'pg_catalog.pg_extension'::regclass AND ",
            own!("d.classid", "d.objid"),
            " AND ",
            $which,
            ")"
        )
    };
}

pub(super) const STATE: &str = concat!(
    "SELECT (SELECT count(*) FROM pg_catalog.pg_namespace WHERE nspname = $2::text) AS interrupted, \
     COALESCE((SELECT pg_catalog.obj_description(oid, 'pg_namespace') \
        FROM pg_catalog.pg_namespace WHERE nspname = $2::text), '') AS mark, \
     (SELECT count(*) FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n \
        ON n.oid = c.relnamespace \
        WHERE n.nspname = $1::text AND c.relkind IN ('r','p','v','m','S','f') \
        AND c.relname <> 'tenancy_identity' AND ",
    own!("'pg_catalog.pg_class'::regclass", "c.oid"),
    ") AS relations, ",
    objects!("n.nspname = $1::text"),
    " AS objects, ",
    objects!(
        "n.nspname NOT IN ($1::text, $2::text, 'information_schema') \
         AND n.nspname NOT LIKE 'pg\\_%'"
    ),
    " AS elsewhere, \
     (SELECT count(*) FROM pg_catalog.pg_largeobject_metadata) AS large_objects, \
     ((SELECT count(*) FROM pg_catalog.pg_proc p JOIN pg_catalog.pg_namespace n \
        ON n.oid = p.pronamespace WHERE n.nspname = $1::text AND ",
    own!("'pg_catalog.pg_proc'::regclass", "p.oid"),
    ") + (SELECT count(*) FROM pg_catalog.pg_trigger t JOIN pg_catalog.pg_class c \
        ON c.oid = t.tgrelid JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
        WHERE n.nspname = $1::text AND NOT t.tgisinternal) \
     + (SELECT count(*) FROM pg_catalog.pg_rewrite w JOIN pg_catalog.pg_class c \
        ON c.oid = w.ev_class JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
        WHERE n.nspname = $1::text AND w.rulename <> '_RETURN')) AS routines, \
     (SELECT count(*) FROM pg_catalog.pg_proc p JOIN pg_catalog.pg_namespace n \
        ON n.oid = p.pronamespace WHERE n.nspname = $1::text AND p.prosecdef AND ",
    own!("'pg_catalog.pg_proc'::regclass", "p.oid"),
    ") AS definers, \
     (SELECT count(*) FROM pg_catalog.pg_type t JOIN pg_catalog.pg_namespace n \
        ON n.oid = t.typnamespace WHERE n.nspname = $1::text AND t.typtype = 'r' AND ",
    own!("'pg_catalog.pg_type'::regclass", "t.oid"),
    ") AS ranges"
);
