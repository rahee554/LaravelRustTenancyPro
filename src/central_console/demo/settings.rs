//! What the demo reads from the environment. The server passwords are used at the start, to make
//! the demo's own databases and logins, and are never printed.

use laravel::config::Env;
use sha2::{Digest as _, Sha256};

use super::roster::MAX_SQLITE;
use crate::secret::Secret;

/// A database server and the password of its administrator.
#[derive(Clone, Debug)]
pub(in crate::central_console) struct Server {
    pub(super) host: String,
    pub(super) port: u16,
    pub(super) admin: Secret,
}

/// The demo's settings. `Debug` prints no password.
#[derive(Clone, Debug)]
pub(in crate::central_console) struct DemoSettings {
    pub(super) sqlite: u32,
    pub(super) mysql: Option<Server>,
    pub(super) pgsql: Option<Server>,
}

impl DemoSettings {
    pub(in crate::central_console) fn from_env(env: &Env) -> Self {
        let sqlite = env.get::<u32>("TENANCY_TEST_TENANTS").unwrap_or(10);
        let server = |address: &str, password: &str, default: &str| {
            let admin = env.get::<String>(password).filter(|p| !p.is_empty())?;
            let address = env.get::<String>(address);
            Server::at(address.as_deref().unwrap_or(default), &admin)
        };
        Self {
            sqlite: sqlite.clamp(1, MAX_SQLITE),
            mysql: server("TP_MYSQL_ADDR", "TP_MYSQL_ROOT_PASSWORD", "127.0.0.1:33306"),
            pgsql: server("TP_PG_ADDR", "TP_PG_ADMIN_PASSWORD", "127.0.0.1:45432"),
        }
    }
}

impl Server {
    /// `host:port`; without a port that is a number there is no server.
    fn at(address: &str, admin: &str) -> Option<Self> {
        let (host, port) = address.rsplit_once(':')?;
        Some(Self {
            host: host.to_owned(),
            port: port.parse().ok()?,
            admin: Secret::new(admin),
        })
    }

    pub(super) fn address(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    /// The password of a demo login. Derived from the administrator's, so that every process of the
    /// application (the server, its queue worker, a command) knows it without storing it, and a
    /// second process never changes it under the first. Letters, digits and one underscore: safe
    /// in a string literal, and enough kinds of characters for the servers' password rules.
    pub(super) fn password_of(&self, login: &str) -> Secret {
        let mut hash = Sha256::new();
        hash.update(b"laravel-rust-tenancy-pro demo login\0");
        hash.update(login.as_bytes());
        hash.update(b"\0");
        hash.update(self.admin.expose().as_bytes());
        let hex: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        Secret::new(format!("Tp1_{}", &hex[..40]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_need_a_password_and_debug_never_shows_it() {
        let env = Env::from_iter([
            ("TP_MYSQL_ROOT_PASSWORD", "hunter2"),
            ("TENANCY_TEST_TENANTS", "9999"),
        ]);
        let settings = DemoSettings::from_env(&env);
        assert_eq!(settings.sqlite, MAX_SQLITE);
        assert!(settings.pgsql.is_none());
        let mysql = settings.mysql.clone().expect("a server");
        assert_eq!(mysql.address(), "127.0.0.1:33306");
        assert!(!format!("{settings:?}").contains("hunter2"));
    }

    #[test]
    fn logins_get_different_stable_passwords_without_quotes() {
        let server = Server::at("db:1", "root").expect("a server");
        let one = server.password_of("a");
        assert_eq!(one.expose(), server.password_of("a").expose());
        assert_ne!(one.expose(), server.password_of("b").expose());
        assert!(
            one.expose()
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
        );
        let other = Server::at("db:1", "other").expect("a server");
        assert_ne!(one.expose(), other.password_of("a").expose());
    }
}
