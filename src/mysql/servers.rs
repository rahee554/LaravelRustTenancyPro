//! The production [`ServerStore`] and [`ServerProbe`] of the server registry, for MySQL and
//! MariaDB.
//!
//! **What is trusted.** Every connection to a registered server requires TLS, verifies the
//! certificate against the record's CA file only, and checks that it names the host
//! (`SslMode::VerifyFull`); a server without that is never talked to. The fingerprint is SHA-256
//! over the engine, the address, the CA file's bytes and the identity the server reports
//! (`@@server_uuid` on MySQL; host name, port, server id and data directory on MariaDB, which has
//! no server id of its own). The framework does not expose the peer certificate, so a new
//! certificate signed by the same CA for the same host does not change the fingerprint.
//!
//! **Records.** Each is sealed with HMAC-SHA256 under [`REGISTRY_KEY_ENV`], which is not in the
//! database, and the seal is checked before a connection. An admin connection reads the identity
//! again on itself before its first statement ([`confirm`]).

use std::sync::Arc;

use laravel::config::database::{ConnectionConfig, MySqlOptions, SslMode};
use laravel::db::{self, AssertSqlSafe, Connection, Row};

use crate::backend::BoxFuture;
use crate::database::endpoint::split_endpoint;
use crate::servers::{ServerEngine, ServerError, ServerRecord, ServerRegistry, ServerStore};
use crate::tenant::TenantId;

use super::row::{TenantRow, row_from};
use super::settings::MysqlSettings;

/// The registry over the central `database_servers` table.
pub(super) fn registry(settings: &MysqlSettings) -> ServerRegistry {
    let shared = Arc::new(MysqlServers {
        settings: settings.clone(),
    });
    ServerRegistry::new(shared.clone(), shared)
}

/// The connection to a registered server: one connection, verified TLS, the password from the
/// environment. Never registered under a name, so no request can pick it up.
pub(super) fn server_config(
    settings: &MysqlSettings,
    record: &ServerRecord,
) -> Result<ConnectionConfig, ServerError> {
    let (host, port) = split_endpoint(&record.address)
        .map_err(|_| ServerError::Invalid("the stored server address"))?;
    let password = record.password()?;
    let options = MySqlOptions::new()
        .host(host)
        .port(port)
        .username(record.username.as_str())
        .password(password.expose())
        .ssl_mode(SslMode::VerifyFull)
        .ssl_root_cert(&record.ca_file);
    let mut config = match record.engine {
        ServerEngine::MySql => ConnectionConfig::mysql(options),
        ServerEngine::MariaDb => ConnectionConfig::mariadb(options),
    };
    config.max_connections = 1;
    config.acquire_timeout = settings.connections.acquire_timeout;
    Ok(config)
}

struct MysqlServers {
    settings: MysqlSettings,
}

impl MysqlServers {
    fn central(&self) -> Result<Connection, ServerError> {
        db::connection(&self.settings.central_connection).map_err(|_| ServerError::Store)
    }
}

fn record_from(row: &Row) -> Result<ServerRecord, ServerError> {
    let text = |column: &str| {
        row.try_get::<String>(column)
            .map_err(|_| ServerError::Store)
    };
    let mut record = ServerRecord::new(
        &text("name")?,
        &text("engine")?,
        &text("address")?,
        &text("username")?,
        &text("password_env")?,
        &text("ca_file")?,
    )?;
    record.fingerprint = row
        .try_get::<Option<String>>("fingerprint")
        .map_err(|_| ServerError::Store)?;
    record.seal = row
        .try_get::<Option<String>>("seal")
        .map_err(|_| ServerError::Store)?;
    Ok(record)
}

impl ServerStore for MysqlServers {
    fn list(&self) -> BoxFuture<'_, Result<Vec<ServerRecord>, ServerError>> {
        Box::pin(async move {
            let rows = self
                .central()?
                .query(
                    "SELECT name, engine, address, username, password_env, ca_file, fingerprint, seal \
                     FROM database_servers ORDER BY name",
                )
                .use_write_connection()
                .select()
                .await
                .map_err(|_| ServerError::Store)?;
            rows.iter().map(record_from).collect()
        })
    }

    fn insert<'a>(&'a self, record: &'a ServerRecord) -> BoxFuture<'a, Result<(), ServerError>> {
        Box::pin(async move {
            self.central()?
                .query(
                    "INSERT INTO database_servers (name, engine, address, username, password_env, \
                     ca_file, seal, created_at, updated_at) \
                     VALUES (?, ?, ?, ?, ?, ?, ?, NOW(), NOW())",
                )
                .bind(record.name.as_str())
                .bind(record.engine.name())
                .bind(record.address.as_str())
                .bind(record.username.as_str())
                .bind(record.password_env.as_str())
                .bind(record.ca_file.as_str())
                .bind(record.seal.clone())
                .insert()
                .await
                .map(|_| ())
                .map_err(|e| {
                    if db::is_unique_violation(&e) {
                        ServerError::Exists
                    } else {
                        ServerError::Store
                    }
                })
        })
    }

    fn set_fingerprint<'a>(
        &'a self,
        name: &'a str,
        fingerprint: Option<&'a str>,
        seal: &'a str,
    ) -> BoxFuture<'a, Result<(), ServerError>> {
        Box::pin(async move {
            self.central()?
                .query(
                    "UPDATE database_servers SET fingerprint = ?, seal = ?, \
                     trusted_at = IF(? = 1, NOW(), NULL), updated_at = NOW() WHERE name = ?",
                )
                .bind(fingerprint.map(str::to_owned))
                .bind(seal)
                .bind(i64::from(fingerprint.is_some()))
                .bind(name)
                .update()
                .await
                .map(|_| ())
                .map_err(|_| ServerError::Store)
        })
    }

    /// One transaction that locks the server's row, which `tenant:create` locks too before it
    /// places a tenant there.
    fn remove<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), ServerError>> {
        Box::pin(async move {
            let select = format!("SELECT {} FROM tenants", TenantRow::COLUMNS);
            let held = self
                .central()?
                .transaction(async |tx| {
                    let row = tx
                        .query("SELECT address FROM database_servers WHERE name = ? FOR UPDATE")
                        .bind(name)
                        .select_one()
                        .await?;
                    let Some(row) = row else { return Ok(None) };
                    let address: String = row.try_get("address")?;
                    let mut held = Vec::new();
                    for row in &tx.query(AssertSqlSafe(select.as_str())).select().await? {
                        let row = row_from(row)?;
                        let there = row
                            .server(&self.settings)
                            .is_ok_and(|server| server.eq_ignore_ascii_case(&address));
                        if there {
                            held.push(row.id);
                        }
                    }
                    if held.is_empty() {
                        tx.query("DELETE FROM database_servers WHERE name = ?")
                            .bind(name)
                            .delete()
                            .await?;
                    }
                    Ok(Some(held))
                })
                .await
                .map_err(|_| ServerError::Store)?;
            match held {
                None => Err(ServerError::Unknown(name.to_owned())),
                Some(held) if held.is_empty() => Ok(()),
                Some(held) => Err(ServerError::HasTenants(
                    name.to_owned(),
                    held.into_iter()
                        .filter_map(|id| TenantId::new(id).ok())
                        .collect(),
                )),
            }
        })
    }
}

mod probe;
mod seal;
mod tenants;

pub(in crate::mysql) use probe::confirm;

pub(super) use tenants::verify_tenant;

#[cfg(test)]
use crate::{secret::Secret, servers::ServerProbe};
#[cfg(test)]
use probe::fingerprint_of;
#[cfg(test)]
use seal::seal_with;

#[cfg(test)]
mod tests;
