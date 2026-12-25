//! Which engine a tenant is backed up with, from what the application registered.

use crate::middleware::{TenantEngines, registered_engines};
use crate::ops::backup::BackupError;
use crate::ops::tenant_backup::{BackupEngine, ChooseEngine};
use crate::optional::optional;
use crate::tenant::TenantDatabase;

/// The engines the application registered. [`ChooseEngine::engine_for`] is the one place where a
/// tenant's database gets its engine.
#[derive(Clone, Debug)]
pub(crate) struct Engines {
    /// The engines requests and jobs use; `None` when only a [`BackupEngine`] is registered.
    served: Option<TenantEngines>,
    /// The engine the application named for backups.
    backup: Option<BackupEngine>,
}

/// What the container holds.
///
/// # Errors
///
/// See [`Engines::agreed`]; also when a registered [`BackupEngine`] cannot be built.
pub(super) async fn registered() -> laravel::Result<Engines> {
    let served = registered_engines()
        .await
        .map_err(|e| laravel::Error::msg(e.to_string()))?;
    let backup = optional::<BackupEngine>().await?;
    Engines::agreed(served, backup.map(|engine| (*engine).clone())).map_err(laravel::Error::msg)
}

impl Engines {
    /// For a caller that knows the engine of its tenant.
    #[cfg(feature = "central-console")]
    pub(super) fn only(engine: BackupEngine) -> Self {
        Self {
            served: None,
            backup: Some(engine),
        }
    }

    /// There is no engine of the crate's own (ADR-0009): with a guessed one a purge could take a
    /// backup of nothing and drop the tenant after it. A [`BackupEngine`] for a kind the
    /// application serves must be the same databases; one for a kind it does not serve is a
    /// contradiction.
    fn agreed(
        served: Option<TenantEngines>,
        backup: Option<BackupEngine>,
    ) -> Result<Self, &'static str> {
        if served.is_none() && backup.is_none() {
            return Err(
                "no engine of the tenant databases is registered, and there is no default. \
                 Register the application's TenantEngine, for example \
                 `app.instance(TenantEngine::MySql)` (the service provider's with_http does it), \
                 or a BackupEngine, for example `app.instance(BackupEngine::Postgres(pg))`",
            );
        }
        if let (Some(engines), Some(backup)) = (&served, &backup) {
            let known = engines.kinds().into_iter().any(|kind| {
                backup.is_for(kind)
                    && engines
                        .get(kind)
                        .is_some_and(|served| same(&BackupEngine::from(served), backup))
            });
            if !known {
                return Err(
                    "the registered BackupEngine and TenantEngine are not known to be the same \
                     tenant databases, so nothing is backed up or restored. Register one of them, \
                     or both for the same engine and the same directory",
                );
            }
        }
        Ok(Self { served, backup })
    }

    /// The engine stored with the tenant; a record without one is on the application's default
    /// engine (ADR-0012).
    fn choose(&self, database: &TenantDatabase) -> Result<BackupEngine, BackupError> {
        let Some(engines) = &self.served else {
            return match &self.backup {
                Some(backup) => backup.engine_for(database),
                None => Err(BackupError::Refused("no engine is registered".to_owned())),
            };
        };
        let served = engines
            .resolve(database)
            .map_err(|e| BackupError::Refused(e.to_string()))?;
        match &self.backup {
            Some(backup) if backup.is_for(served.kind()) => Ok(backup.clone()),
            _ => Ok(BackupEngine::from(served)),
        }
    }
}

impl ChooseEngine for Engines {
    fn engine_for(&self, database: &TenantDatabase) -> Result<BackupEngine, BackupError> {
        #[allow(unused_mut)] // changed for PostgreSQL only
        let mut engine = self.choose(database)?;
        #[cfg(feature = "postgres")]
        if let BackupEngine::Postgres(pg) = &mut engine {
            super::settings::postgres_tools(pg);
        }
        Ok(engine)
    }
}

/// Whether both are known to open the same databases. For SQLite that is the directory and its
/// layout. A PostgreSQL [`BackupEngine`] adds the owner login and the schema to the engine's
/// servers. What cannot be compared counts as different.
fn same(served: &BackupEngine, backup: &BackupEngine) -> bool {
    match (served, backup) {
        (BackupEngine::MySql, BackupEngine::MySql) => true,
        #[cfg(feature = "sqlite")]
        (BackupEngine::Sqlite(a), BackupEngine::Sqlite(b)) => a.identity() == b.identity(),
        #[cfg(feature = "postgres")]
        (BackupEngine::Postgres(_), BackupEngine::Postgres(_)) => true,
        #[allow(unreachable_patterns)] // when MySQL is the only engine
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::middleware::TenantEngine;
    use crate::pool::ConnectionEngine;
    use crate::secret::Secret;
    use crate::tenant::DatabaseName;

    fn agreed(
        served: Option<&TenantEngine>,
        backup: Option<&BackupEngine>,
    ) -> Result<BackupEngine, String> {
        let served = served.cloned().map(TenantEngines::new);
        Engines::agreed(served, backup.cloned())
            .map_err(str::to_owned)?
            .choose(&database(None))
            .map_err(|e| e.to_string())
    }

    fn database(engine: Option<ConnectionEngine>) -> TenantDatabase {
        let name = DatabaseName::new("tenant_a").unwrap();
        let mut db = TenantDatabase::new("h", name, "u", Secret::new("p"));
        db.engine = engine;
        db
    }

    /// Every stored engine with each registration of MySQL: only the MySQL family is backed up,
    /// and a record with another engine is never read as the default.
    #[test]
    fn the_stored_engine_decides_and_an_unconfigured_one_is_refused() {
        let served = || Some(TenantEngines::new(TenantEngine::MySql));
        for (served, backup) in [
            (served(), None),
            (None, Some(BackupEngine::MySql)),
            (served(), Some(BackupEngine::MySql)),
        ] {
            let engines = Engines::agreed(served, backup).unwrap();
            for stored in
                std::iter::once(None).chain(ConnectionEngine::ALL.iter().map(|e| Some(*e)))
            {
                let chosen = engines.choose(&database(stored));
                let ok = stored.is_none_or(|e| match e {
                    ConnectionEngine::MySql => true,
                    // Served as `mariadb` only when that engine is configured.
                    ConnectionEngine::MariaDb => engines.served.is_none(),
                    _ => false,
                });
                assert_eq!(chosen.is_ok(), ok, "{stored:?}");
            }
        }
    }

    #[test]
    fn no_engine_is_an_error_and_never_mysql() {
        let why = agreed(None, None).unwrap_err();
        assert!(
            why.contains("TenantEngine::MySql") && why.contains("BackupEngine::Postgres"),
            "{why}"
        );
    }

    #[test]
    fn mysql_and_mariadb_are_dumped_the_same_way() {
        for served in [TenantEngine::MySql, TenantEngine::MariaDb] {
            for registered in [None, Some(BackupEngine::MySql)] {
                let chosen = agreed(Some(&served), registered.as_ref()).unwrap();
                assert_eq!(chosen.name(), "mysql");
            }
        }
        let alone = agreed(None, Some(&BackupEngine::MySql)).unwrap();
        assert_eq!(alone.name(), "mysql");
    }

    #[cfg(feature = "sqlite")]
    #[test]
    fn sqlite_engines_agree_only_on_the_same_directory_and_layout() {
        use crate::sqlite::SqliteDirectory;
        let base = std::env::temp_dir().join(format!("tp-choose-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (a, b) = (base.join("a"), base.join("b"));
        for dir in [&a, &b] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let served = TenantEngine::sqlite(SqliteDirectory::new(&a).unwrap());
        let backup = |dir| BackupEngine::Sqlite(std::sync::Arc::new(dir));
        let same = backup(SqliteDirectory::new(&a).unwrap());
        assert_eq!(agreed(Some(&served), Some(&same)).unwrap().name(), "sqlite");
        for other in [
            backup(SqliteDirectory::new(&b).unwrap()),
            backup(SqliteDirectory::flat(&a).unwrap()),
            BackupEngine::MySql,
        ] {
            assert!(agreed(Some(&served), Some(&other)).is_err(), "{other:?}");
        }
        assert!(agreed(Some(&TenantEngine::MySql), Some(&same)).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(feature = "postgres")]
    #[test]
    fn postgres_backups_of_tenants_served_from_mysql_are_a_contradiction() {
        use crate::middleware::ConnectionSettings;
        use crate::postgres::{PgBackup, PostgresConnectionSettings};
        let second = std::time::Duration::from_secs(1);
        let connection = PostgresConnectionSettings::new(ConnectionSettings {
            acquire_timeout: second.into(),
            idle_timeout: second.into(),
        });
        let pg = BackupEngine::Postgres(PgBackup::new(connection));
        assert_eq!(agreed(None, Some(&pg)).unwrap().name(), "postgres");
        for served in [TenantEngine::MySql, TenantEngine::MariaDb] {
            let why = agreed(Some(&served), Some(&pg)).unwrap_err();
            assert!(why.contains("Register one of them"), "{why}");
        }
    }
}

#[cfg(test)]
mod registration_tests {
    use laravel::container::Registrar;

    use super::registered;
    use crate::ops::tenant_backup::BackupEngine;

    async fn outcome(services: impl FnOnce(&mut Registrar) + Send + 'static) -> Result<(), String> {
        laravel::Application::configure()
            .replace_env(laravel::config::Env::default())
            .with_services(services)
            .create()
            .scope(async || registered().await.map(drop).map_err(|e| e.to_string()))
            .await
    }

    #[laravel::test]
    async fn an_engine_that_cannot_be_built_is_not_one_that_is_missing() {
        let none = outcome(|_| {}).await.unwrap_err();
        assert!(none.contains("no engine"), "{none}");
        outcome(|app| {
            app.instance(BackupEngine::MySql);
        })
        .await
        .unwrap();
        let broken = outcome(|app| {
            app.instance(crate::middleware::TenantEngine::MySql);
            app.singleton::<BackupEngine, _, _>(|_| async {
                Err(laravel::Error::msg("the owner password is not set"))
            });
        })
        .await
        .unwrap_err();
        assert!(broken.contains("the owner password is not set"), "{broken}");
    }
}
