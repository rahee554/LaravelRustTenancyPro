//! Ends the `pg_dump` and `pg_restore` sessions of runs on the server. A tool that was killed, or whose
//! run lost its lock, can go on there for a while, keep its locks, and even commit what it loaded.

/// What the names of all runs start with ([`Swap::name`](super::Swap::name)).
pub(super) const RUNS: &str = "tenancy-pro-";

/// Ends the sessions in this database whose `application_name` matches `which`, and waits until they
/// are gone, so that nothing of theirs is committed later. Fails after ten seconds.
pub(super) fn end(which: &str) -> String {
    format!(
        "DO $tenancy_pro$ BEGIN FOR i IN 1..100 LOOP \
           PERFORM pg_catalog.pg_stat_clear_snapshot(); \
           PERFORM pg_catalog.pg_terminate_backend(pid) FROM pg_catalog.pg_stat_activity \
             WHERE application_name {which} AND datname = pg_catalog.current_database() \
             AND pid <> pg_catalog.pg_backend_pid(); \
           IF NOT FOUND THEN RETURN; END IF; \
           PERFORM pg_catalog.pg_sleep(0.1); \
         END LOOP; \
         RAISE EXCEPTION 'a pg_dump or pg_restore of an earlier run cannot be ended'; \
         END $tenancy_pro$"
    )
}
