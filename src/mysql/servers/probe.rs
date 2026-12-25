//! What a registered server is asked, and what its answers are reduced to.

use std::fmt::Write as _;

use laravel::db::{self, Connection};
use sha2::{Digest, Sha256};

use crate::backend::BoxFuture;
use crate::secret::Secret;
use crate::servers::{ServerEngine, ServerError, ServerProbe, ServerRecord};

use super::seal::{REGISTRY_KEY_ENV, seal_with};
use super::{MysqlServers, server_config};

pub(super) fn fingerprint_of(record: &ServerRecord, ca: &[u8], identity: &str) -> String {
    let mut hash = Sha256::new();
    let ca = Sha256::digest(ca);
    for part in [
        record.engine.name().as_bytes(),
        record.address.as_bytes(),
        &ca[..],
        identity.as_bytes(),
    ] {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    let mut out = String::from("sha256:");
    for byte in hash.finalize().iter() {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

async fn text_of(conn: &Connection, sql: &'static str) -> Option<String> {
    conn.query(sql)
        .use_write_connection()
        .scalar::<String>()
        .await
        .ok()
        .flatten()
}

/// The fingerprint of the server `conn` is connected to.
async fn identify(conn: &Connection, record: &ServerRecord) -> Result<String, ServerError> {
    let ca =
        std::fs::read(&record.ca_file).map_err(|_| ServerError::CaFile(record.name.clone()))?;
    let unreachable = || ServerError::Unreachable(record.name.clone());
    let version = text_of(conn, "SELECT VERSION()")
        .await
        .ok_or_else(unreachable)?;
    if version.contains("MariaDB") != (record.engine == ServerEngine::MariaDb) {
        return Err(ServerError::WrongEngine(record.name.clone()));
    }
    let identity = text_of(
        conn,
        match record.engine {
            ServerEngine::MySql => "SELECT @@server_uuid",
            ServerEngine::MariaDb => {
                "SELECT CONCAT_WS('/', @@hostname, @@port, @@server_id, @@datadir)"
            }
        },
    )
    .await
    .filter(|i| !i.is_empty())
    .ok_or_else(unreachable)?;
    Ok(fingerprint_of(record, &ca, &identity))
}

/// Refuses unless the server `conn` is connected to is the trusted one. Call it on the connection
/// the statements will use: the address may answer with another server than a moment ago.
pub(in crate::mysql) async fn confirm(
    conn: &Connection,
    record: &ServerRecord,
) -> Result<(), ServerError> {
    let seen = identify(conn, record).await?;
    match &record.fingerprint {
        Some(trusted) if *trusted == seen => Ok(()),
        Some(trusted) => Err(ServerError::Changed {
            name: record.name.clone(),
            trusted: trusted.clone(),
            seen,
        }),
        None => Err(ServerError::Untrusted(record.name.clone())),
    }
}

impl ServerProbe for MysqlServers {
    fn fingerprint<'a>(
        &'a self,
        record: &'a ServerRecord,
    ) -> BoxFuture<'a, Result<String, ServerError>> {
        Box::pin(async move {
            let config = server_config(&self.settings, record)?;
            let conn = db::manager()
                .connect(config)
                .map_err(|_| ServerError::Unreachable(record.name.clone()))?;
            let seen = identify(&conn, record).await;
            conn.close().await;
            seen
        })
    }

    fn confirm<'a>(
        &'a self,
        connection: &'a Connection,
        record: &'a ServerRecord,
    ) -> BoxFuture<'a, Result<(), ServerError>> {
        Box::pin(confirm(connection, record))
    }

    fn seal(&self, record: &ServerRecord) -> Result<String, ServerError> {
        let key = std::env::var(REGISTRY_KEY_ENV).map_err(|_| ServerError::NoKey)?;
        seal_with(&Secret::new(key), record)
    }
}
