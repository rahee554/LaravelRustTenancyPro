//! [`ServerRegistry`]: add, trust, check and remove, over a [`ServerStore`] and a [`ServerProbe`].

use std::sync::Arc;

use laravel::db::Connection;

use crate::backend::BoxFuture;

use super::{ServerError, ServerRecord};

/// Where the records are kept.
pub trait ServerStore: Send + Sync {
    /// Every record, sorted by name.
    fn list(&self) -> BoxFuture<'_, Result<Vec<ServerRecord>, ServerError>>;

    /// Stores a new record. Name and address are unique: a duplicate is [`ServerError::Exists`].
    fn insert<'a>(&'a self, record: &'a ServerRecord) -> BoxFuture<'a, Result<(), ServerError>>;

    /// Records `fingerprint` as the trusted identity of `name`, or none, with the record's new seal.
    fn set_fingerprint<'a>(
        &'a self,
        name: &'a str,
        fingerprint: Option<&'a str>,
        seal: &'a str,
    ) -> BoxFuture<'a, Result<(), ServerError>>;

    /// Removes `name`. Must refuse with [`ServerError::HasTenants`] while a tenant is stored on
    /// its address, and do both in one step, so a create cannot slip in between.
    fn remove<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), ServerError>>;
}

/// Reads the identity of a server over a verified connection.
pub trait ServerProbe: Send + Sync {
    /// The fingerprint seen now. Never a fallback: no verified connection is an error.
    fn fingerprint<'a>(
        &'a self,
        record: &'a ServerRecord,
    ) -> BoxFuture<'a, Result<String, ServerError>>;

    /// Refuses unless the server `connection` is connected to is the one `record` trusts. Uses that
    /// connection and no other, so it needs no admin login.
    fn confirm<'a>(
        &'a self,
        connection: &'a Connection,
        record: &'a ServerRecord,
    ) -> BoxFuture<'a, Result<(), ServerError>>;

    /// A keyed hash over every field of `record` except `seal`, with a key that is not in the
    /// database. No key is an error. Opens no connection.
    fn seal(&self, record: &ServerRecord) -> Result<String, ServerError>;
}

/// What [`ServerRegistry::trust`] recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trusted {
    /// The fingerprint now trusted.
    pub fingerprint: String,
    /// It replaced another one.
    pub replaced: bool,
}

/// The registry. Register it with `app.instance(..)` for the `tenancy:server-*` commands and
/// `tenant:create --server`; `MysqlTenancy` does.
#[derive(Clone)]
pub struct ServerRegistry {
    store: Arc<dyn ServerStore>,
    probe: Arc<dyn ServerProbe>,
}

impl ServerRegistry {
    /// A registry over `store` and `probe`.
    pub fn new(store: Arc<dyn ServerStore>, probe: Arc<dyn ServerProbe>) -> Self {
        Self { store, probe }
    }

    /// Every registered server.
    ///
    /// # Errors
    ///
    /// [`ServerError`] when the store fails.
    pub async fn list(&self) -> Result<Vec<ServerRecord>, ServerError> {
        self.store.list().await
    }

    async fn named(&self, name: &str) -> Result<ServerRecord, ServerError> {
        self.list()
            .await?
            .into_iter()
            .find(|r| r.name == name)
            .ok_or_else(|| ServerError::Unknown(name.escape_default().to_string()))
    }

    /// Refuses a record this key did not seal as it is now.
    fn sealed(&self, record: &ServerRecord) -> Result<(), ServerError> {
        let expected = self.probe.seal(record)?;
        let stored = record.seal.as_deref().unwrap_or_default();
        let differs = expected
            .bytes()
            .zip(stored.bytes())
            .fold(0u8, |all, (a, b)| all | (a ^ b));
        if stored.len() != expected.len() || differs != 0 {
            return Err(ServerError::Tampered(record.name.clone()));
        }
        Ok(())
    }

    /// Adds a server, not trusted. Nothing connects to it.
    ///
    /// # Errors
    ///
    /// [`ServerError::Exists`], or the store's error.
    pub async fn add(&self, record: &ServerRecord) -> Result<(), ServerError> {
        let mut record = record.clone();
        record.seal = Some(self.probe.seal(&record)?);
        self.store.insert(&record).await
    }

    /// Trusts the identity the server shows now. Replacing a different trusted identity needs
    /// `confirm` to equal the name exactly.
    ///
    /// # Errors
    ///
    /// [`ServerError::Changed`] without that confirmation, and whatever the probe refuses.
    pub async fn trust(&self, name: &str, confirm: Option<&str>) -> Result<Trusted, ServerError> {
        let mut record = self.named(name).await?;
        self.sealed(&record)?;
        let seen = self.probe.fingerprint(&record).await?;
        let replaced = match &record.fingerprint {
            Some(old) if *old != seen => {
                if confirm != Some(name) {
                    return Err(ServerError::Changed {
                        name: record.name.clone(),
                        trusted: old.clone(),
                        seen,
                    });
                }
                true
            }
            _ => false,
        };
        record.fingerprint = Some(seen.clone());
        let seal = self.probe.seal(&record)?;
        self.store
            .set_fingerprint(&record.name, Some(&seen), &seal)
            .await?;
        Ok(Trusted {
            fingerprint: seen,
            replaced,
        })
    }

    /// Takes the trust back. The server stays registered; its tenants are refused until it is
    /// trusted again. Nothing connects to it. `false`: it was not trusted.
    ///
    /// # Errors
    ///
    /// An unknown name, a record that was changed, or the store's error.
    pub async fn distrust(&self, name: &str) -> Result<bool, ServerError> {
        let mut record = self.named(name).await?;
        self.sealed(&record)?;
        if record.fingerprint.take().is_none() {
            return Ok(false);
        }
        let seal = self.probe.seal(&record)?;
        self.store
            .set_fingerprint(&record.name, None, &seal)
            .await?;
        Ok(true)
    }

    /// [`ServerProbe::confirm`].
    pub(crate) async fn confirm(
        &self,
        connection: &Connection,
        record: &ServerRecord,
    ) -> Result<(), ServerError> {
        self.probe.confirm(connection, record).await
    }

    async fn verify(&self, record: ServerRecord) -> Result<ServerRecord, ServerError> {
        self.sealed(&record)?;
        let Some(trusted) = record.fingerprint.clone() else {
            return Err(ServerError::Untrusted(record.name));
        };
        let seen = self.probe.fingerprint(&record).await?;
        if seen != trusted {
            return Err(ServerError::Changed {
                name: record.name,
                trusted,
                seen,
            });
        }
        Ok(record)
    }

    /// The server `name`, only when it is trusted and shows the trusted identity now.
    ///
    /// # Errors
    ///
    /// Unknown, untrusted, changed or unreachable servers are refused.
    pub async fn check(&self, name: &str) -> Result<ServerRecord, ServerError> {
        let record = self.named(name).await?;
        self.verify(record).await
    }

    /// Like [`check`](Self::check), by address. `Ok(None)`: nothing is registered there.
    ///
    /// # Errors
    ///
    /// As [`check`](Self::check).
    pub async fn usable(&self, address: &str) -> Result<Option<ServerRecord>, ServerError> {
        match self
            .list()
            .await?
            .into_iter()
            .find(|r| r.address == address)
        {
            Some(record) => self.verify(record).await.map(Some),
            None => Ok(None),
        }
    }

    /// The trusted entry at `address`, for a tenant connection. Opens no connection. Every record
    /// must carry its seal: a changed address would otherwise hide a server from this lookup.
    ///
    /// # Errors
    ///
    /// A record that was changed, an untrusted server at `address`, or the store's error.
    pub async fn pinned(&self, address: &str) -> Result<Option<ServerRecord>, ServerError> {
        let records = self.list().await?;
        for record in &records {
            self.sealed(record)?;
        }
        match records.into_iter().find(|r| r.address == address) {
            Some(record) if record.fingerprint.is_none() => {
                Err(ServerError::Untrusted(record.name))
            }
            found => Ok(found),
        }
    }

    /// Removes a server that holds no tenant. `confirm` must equal the name exactly.
    ///
    /// # Errors
    ///
    /// [`ServerError::HasTenants`], an unknown name, or a missing confirmation.
    pub async fn remove(&self, name: &str, confirm: Option<&str>) -> Result<(), ServerError> {
        if confirm != Some(name) {
            return Err(ServerError::Invalid(
                "removing needs --confirm=<name>, exactly the server's name",
            ));
        }
        let record = self.named(name).await?;
        self.store.remove(&record.name).await
    }
}
