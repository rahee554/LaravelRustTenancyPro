//! Whether a registered connection configuration opens exactly the database an expected one does
//! (security re-review L2). Used by [`TenantEngine::serves`](super::TenantEngine::serves) before
//! a caller reuses a registration it did not make.
//!
//! Framework facts (`laravel-rust-core-0.5.0/src/config/database.rs`): `ConnectionConfig` has
//! public `source`, `init_sql`, `write`, `read`, `password_provider`, `time_precision`, `sticky`
//! and `max_lifetime` fields (`:194-228`); `MySqlOptions` has public `host`, `port`, `socket`,
//! `username`, `password`, `database`, `ssl_mode`, `ssl_root_cert`, `ssl_client_cert`,
//! `ssl_client_key`, `enable_cleartext_plugin`, `charset` and `statement_cache_capacity`
//! (`:815-844`); `SqliteOptions` has public `filename`, `in_memory`, `create_if_missing`,
//! `read_only`, `shared_cache`, `journal_mode`, `synchronous`, `foreign_keys`, `busy_timeout` and
//! `statement_cache_capacity` (`:1064-1085`); `PostgresOptions` has the public fields compared below
//! (`:652-683`). None of them implements `PartialEq`, so the fields
//! are compared one by one. Nothing here formats a field.

use laravel::config::database::{ConnectionConfig, Source};

/// `registered` and `expected` open the same database the same way. Anything that can send a
/// query elsewhere or change what runs on it disqualifies `registered`: a `write` or `read`
/// endpoint (it may point at another tenant's server), trusted `init_sql`, or a password provider.
/// Pool size, acquire and idle timeouts do not change the target and are not compared; every other
/// field (TLS, charset, journal mode, precision, lifetime, and so on) must be equal.
pub(super) fn same_target(registered: &ConnectionConfig, expected: &ConnectionConfig) -> bool {
    plain(registered)
        && plain(expected)
        && registered.time_precision == expected.time_precision
        && registered.sticky == expected.sticky
        && registered.max_lifetime == expected.max_lifetime
        && same_source(&registered.source, &expected.source)
}

/// No redirection or extra SQL: the source alone decides where every query goes.
fn plain(config: &ConnectionConfig) -> bool {
    config.write.is_none()
        && config.read.is_none()
        && config.init_sql.is_empty()
        && config.password_provider.is_none()
}

fn same_source(registered: &Source, expected: &Source) -> bool {
    match (registered, expected) {
        (Source::MySql(have), Source::MySql(want))
        | (Source::MariaDb(have), Source::MariaDb(want)) => {
            have.host == want.host
                && have.port == want.port
                && have.socket == want.socket
                && have.username == want.username
                && have.password == want.password
                && have.database.is_some()
                && have.database == want.database
                && have.ssl_mode == want.ssl_mode
                && have.ssl_root_cert == want.ssl_root_cert
                && have.ssl_client_cert == want.ssl_client_cert
                && have.ssl_client_key == want.ssl_client_key
                && have.enable_cleartext_plugin == want.enable_cleartext_plugin
                && have.charset == want.charset
                && have.statement_cache_capacity == want.statement_cache_capacity
        }
        #[cfg(feature = "sqlite")]
        (Source::Sqlite(have), Source::Sqlite(want)) => {
            !have.in_memory
                && !want.in_memory
                && have.filename == want.filename
                && have.create_if_missing == want.create_if_missing
                && !have.create_if_missing
                && have.read_only == want.read_only
                && !have.read_only
                && have.shared_cache == want.shared_cache
                && have.journal_mode == want.journal_mode
                && have.synchronous == want.synchronous
                && have.foreign_keys == want.foreign_keys
                && have.busy_timeout == want.busy_timeout
                && have.statement_cache_capacity == want.statement_cache_capacity
        }
        #[cfg(feature = "postgres")]
        (Source::Postgres(have), Source::Postgres(want)) => {
            have.host == want.host
                && have.port == want.port
                && have.socket == want.socket
                && have.username == want.username
                && have.password == want.password
                && have.database.is_some()
                && have.database == want.database
                && have.ssl_mode == want.ssl_mode
                && have.ssl_root_cert == want.ssl_root_cert
                && have.ssl_client_cert == want.ssl_client_cert
                && have.ssl_client_key == want.ssl_client_key
                && have.application_name == want.application_name
                && have.options == want.options
                && have.statement_cache_capacity == want.statement_cache_capacity
        }
        // A URL, another engine, or a pair of different engines.
        _ => false,
    }
}
