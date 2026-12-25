//! A store and probe in memory, for the registry and command tests.

use std::sync::{Arc, Mutex};

use crate::backend::BoxFuture;
use crate::tenant::TenantId;

use super::{ServerError, ServerProbe, ServerRecord, ServerRegistry, ServerStore};

#[derive(Default)]
pub(crate) struct Fake {
    pub(crate) records: Mutex<Vec<ServerRecord>>,
    /// Addresses of stored tenants.
    pub(crate) tenants: Mutex<Vec<(TenantId, String)>>,
    /// What the probe sees; `None` is unreachable.
    pub(crate) seen: Mutex<Option<String>>,
}

impl Fake {
    pub(crate) fn registry(self: &Arc<Self>) -> ServerRegistry {
        ServerRegistry::new(self.clone(), self.clone())
    }

    /// Stores `record` as the registry would have, sealed.
    pub(crate) fn push(&self, mut record: ServerRecord) {
        record.seal = Some(ServerProbe::seal(self, &record).unwrap());
        self.records.lock().unwrap().push(record);
    }

    pub(crate) fn see(&self, fingerprint: Option<&str>) {
        *self.seen.lock().unwrap() = fingerprint.map(str::to_owned);
    }
}

impl ServerStore for Fake {
    fn list(&self) -> BoxFuture<'_, Result<Vec<ServerRecord>, ServerError>> {
        Box::pin(async move { Ok(self.records.lock().unwrap().clone()) })
    }

    fn insert<'a>(&'a self, record: &'a ServerRecord) -> BoxFuture<'a, Result<(), ServerError>> {
        Box::pin(async move {
            let mut records = self.records.lock().unwrap();
            if records
                .iter()
                .any(|r| r.name == record.name || r.address == record.address)
            {
                return Err(ServerError::Exists);
            }
            records.push(record.clone());
            Ok(())
        })
    }

    fn set_fingerprint<'a>(
        &'a self,
        name: &'a str,
        fingerprint: Option<&'a str>,
        seal: &'a str,
    ) -> BoxFuture<'a, Result<(), ServerError>> {
        Box::pin(async move {
            for record in self.records.lock().unwrap().iter_mut() {
                if record.name == name {
                    record.fingerprint = fingerprint.map(str::to_owned);
                    record.seal = Some(seal.to_owned());
                }
            }
            Ok(())
        })
    }

    fn remove<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), ServerError>> {
        Box::pin(async move {
            let mut records = self.records.lock().unwrap();
            let held: Vec<TenantId> = match records.iter().find(|r| r.name == name) {
                Some(record) => self
                    .tenants
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|(_, address)| *address == record.address)
                    .map(|(id, _)| id.clone())
                    .collect(),
                None => return Err(ServerError::Unknown(name.to_owned())),
            };
            if !held.is_empty() {
                return Err(ServerError::HasTenants(name.to_owned(), held));
            }
            records.retain(|r| r.name != name);
            Ok(())
        })
    }
}

impl ServerProbe for Fake {
    fn fingerprint<'a>(
        &'a self,
        record: &'a ServerRecord,
    ) -> BoxFuture<'a, Result<String, ServerError>> {
        Box::pin(async move {
            self.seen
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| ServerError::Unreachable(record.name.clone()))
        })
    }

    /// Whatever the connection is, the server on it is the one the test says is seen.
    fn confirm<'a>(
        &'a self,
        _: &'a laravel::db::Connection,
        record: &'a ServerRecord,
    ) -> BoxFuture<'a, Result<(), ServerError>> {
        Box::pin(async move {
            let seen = self.fingerprint(record).await?;
            match &record.fingerprint {
                Some(trusted) if *trusted == seen => Ok(()),
                _ => Err(ServerError::Untrusted(record.name.clone())),
            }
        })
    }

    fn seal(&self, record: &ServerRecord) -> Result<String, ServerError> {
        Ok(format!(
            "{}|{}|{}|{}|{}|{}|{:?}",
            record.name,
            record.engine.name(),
            record.address,
            record.username,
            record.password_env,
            record.ca_file,
            record.fingerprint
        ))
    }
}

pub(crate) fn record(name: &str, address: &str) -> ServerRecord {
    ServerRecord::new(
        name,
        "mariadb",
        address,
        "admin-user-x",
        "TENANCY_PRO_SERVER_EU_PASSWORD",
        "ca.crt",
    )
    .unwrap()
}
