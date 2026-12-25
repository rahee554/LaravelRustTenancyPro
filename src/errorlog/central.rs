//! The central database as the log may open it.
//!
//! On SQLite the first connections to a new file switch it to WAL, and two that do so at once fail
//! with "database is locked" without waiting. The writer runs beside whatever the application is
//! doing, such as its first `migrate`, so it never creates or converts the file: while the file is
//! missing or empty it holds no table either, and nothing is written. Only the file's size is asked
//! for: opening and closing the file here would drop the locks SQLite holds on it.

use std::path::PathBuf;

use laravel::config::database::Source;
use laravel::db::Connection;

pub(crate) fn central() -> laravel::Result<Connection> {
    let config = laravel::config();
    let name = &config.database.default;
    let file = config
        .database
        .connections
        .get(name)
        .and_then(|connection| file_of(&connection.source));
    if let Some(file) = file {
        // A relative path is below the application's folder, as the framework reads it.
        let file = config.app.base_path.join(file);
        if std::fs::metadata(file).map_or(true, |data| data.len() == 0) {
            return Err(laravel::Error::msg(
                "the central SQLite database is not set up yet",
            ));
        }
    }
    laravel::db::connection(name)
}

/// The file of a SQLite database; `None` for one in memory, read-only or of another kind.
fn file_of(source: &Source) -> Option<PathBuf> {
    match source {
        #[cfg(feature = "sqlite")]
        Source::Sqlite(options) => {
            let memory = options.in_memory || options.filename.as_os_str() == ":memory:";
            (!memory && !options.read_only).then(|| options.filename.clone())
        }
        Source::Url(url) => file_of_url(url),
        _ => None,
    }
}

fn file_of_url(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("sqlite:")?;
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let path = path.strip_prefix("//").unwrap_or(path);
    // An encoded path is not decoded here, so it is not judged.
    let judged = !path.is_empty()
        && path != ":memory:"
        && !path.contains('%')
        && !query.contains("mode=memory")
        && !query.contains("mode=ro");
    judged.then(|| PathBuf::from(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_writable_sqlite_file_is_looked_for() {
        let of = |url: &str| file_of_url(url);
        assert_eq!(
            of("sqlite://db/central.sqlite?mode=rwc"),
            Some("db/central.sqlite".into())
        );
        assert_eq!(of("sqlite:central.db"), Some("central.db".into()));
        for other in [
            "sqlite::memory:",
            "sqlite://x.db?mode=memory",
            "sqlite://x.db?mode=ro",
            "sqlite://a%20b.db",
            "postgres://app@localhost/app",
        ] {
            assert_eq!(of(other), None, "{other}");
        }
    }
}
