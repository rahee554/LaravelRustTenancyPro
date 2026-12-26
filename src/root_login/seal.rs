//! Encryption of a stored login.
//!
//! **Key.** [`KEY_ENV`] when it is set (`base64:` and 32 random bytes), else the application's
//! `APP_KEY`. Nothing is stored without a 256-bit key that looks random. The framework's
//! [`Encrypter`] does the work: AES-256 in GCM mode with the dedicated key, the application's
//! cipher with `APP_KEY`; both detect a change.
//!
//! **What it protects against.** Whoever gets the database, a dump or a backup of it, but not the
//! key, cannot read the login, and cannot point it at a server of their own: the host is inside the
//! encrypted text. The text also names the kind of server, so an entry copied to the other row is
//! refused.
//!
//! **What it does not.** Whoever has both the database and the key can decrypt it, and so can
//! anything that runs as the application. Putting an older entry of the same row back is not
//! detected. Memory is not wiped after use.

use laravel::crypt::{Cipher, Encrypter};
use serde::{Deserialize, Serialize};

use super::{Family, Fields, RootLogin};
use crate::backend::{BackendError, BackendResult};
use crate::secret::Secret;

/// The dedicated key, in the form of `APP_KEY`.
pub(crate) const KEY_ENV: &str = "TENANCY_PRO_ROOT_KEY";

/// The first field of the encrypted text: this use, and no other use of the same key.
const PURPOSE: &str = "tenancy-pro.root-login.1";

const NO_KEY: &str = "No strong key is set, so nothing can be stored. Set TENANCY_PRO_ROOT_KEY, or \
     APP_KEY, to `base64:` followed by 32 random bytes (`key:generate --show` prints one), and \
     restart.";

/// What is encrypted. No `Debug`: it holds the password.
#[derive(Serialize, Deserialize)]
struct Plain {
    purpose: String,
    family: String,
    engine: String,
    host: String,
    port: u16,
    username: String,
    password: String,
    tls: String,
    ca_file: String,
}

/// 256 bits that do not look like a repeated or typed pattern. 32 random bytes hold fewer than 12
/// different values about never.
fn is_strong(key: &[u8]) -> bool {
    let mut seen = [false; 256];
    for byte in key {
        seen[usize::from(*byte)] = true;
    }
    key.len() >= 32 && seen.iter().filter(|found| **found).count() >= 12
}

/// The encrypter of `dedicated`, or of the application when there is none.
fn encrypter(dedicated: Option<&str>) -> BackendResult<Encrypter> {
    // The framework's own error is left out: nothing about a key belongs in a message.
    let made = match dedicated {
        Some(key) => Encrypter::new(key, Cipher::Aes256Gcm),
        None => Encrypter::from_config(&laravel::config().app),
    };
    made.ok()
        .filter(|made| is_strong(made.key()))
        .ok_or_else(|| BackendError::new(NO_KEY))
}

fn current() -> BackendResult<Encrypter> {
    match std::env::var(KEY_ENV) {
        Ok(key) if !key.trim().is_empty() => encrypter(Some(key.trim())),
        Ok(_) | Err(std::env::VarError::NotPresent) => encrypter(None),
        Err(std::env::VarError::NotUnicode(_)) => Err(BackendError::new(NO_KEY)),
    }
}

/// Whether a login can be stored here; the error says what is missing.
pub(crate) fn usable() -> BackendResult<()> {
    current().map(|_| ())
}

pub(crate) fn seal(login: &RootLogin) -> BackendResult<String> {
    seal_with(&current()?, login)
}

/// The login in `payload`, when it was stored for `family` with this server's key.
pub(crate) fn open(family: Family, payload: &str) -> BackendResult<RootLogin> {
    current()
        .ok()
        .and_then(|key| open_with(&key, family, payload))
        .ok_or_else(|| {
            BackendError::new(format!(
                "refusing: the stored {} admin login cannot be read with this server's key. Put \
                 the earlier {KEY_ENV} or APP_KEY back, or replace or remove the login in the \
                 Admin Console (Databases, Root logins)",
                family.label()
            ))
        })
}

fn seal_with(key: &Encrypter, login: &RootLogin) -> BackendResult<String> {
    let failed = || BackendError::new("the login could not be encrypted");
    let plain = Plain {
        purpose: PURPOSE.to_owned(),
        family: login.family.key().to_owned(),
        engine: login.engine.as_str().to_owned(),
        host: login.host.clone(),
        port: login.port,
        username: login.username.clone(),
        password: login.password.expose().to_owned(),
        tls: login.tls.as_str().to_owned(),
        ca_file: login.ca_file.clone(),
    };
    let text = serde_json::to_string(&plain).map_err(|_| failed())?;
    key.encrypt_string(&text).map_err(|_| failed())
}

fn open_with(key: &Encrypter, family: Family, payload: &str) -> Option<RootLogin> {
    let text = key.decrypt_string(payload).ok()?;
    let plain: Plain = serde_json::from_str(&text).ok()?;
    if plain.purpose != PURPOSE || plain.family != family.key() {
        return None;
    }
    let fields = Fields {
        host: &plain.host,
        port: plain.port,
        username: &plain.username,
        password: Secret::new(plain.password),
        tls: &plain.tls,
        ca_file: &plain.ca_file,
    };
    RootLogin::new(family, plain.engine.parse().ok()?, fields).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::ConnectionEngine;

    fn login(family: Family, engine: ConnectionEngine) -> RootLogin {
        let fields = Fields {
            host: "db.internal",
            port: 3307,
            username: "root-user-x",
            password: Secret::new("hunter2 \"root\" \u{fc}"),
            tls: "require",
            ca_file: "",
        };
        RootLogin::new(family, engine, fields).unwrap()
    }

    fn key() -> Encrypter {
        encrypter(Some(&Encrypter::generate_key(Cipher::Aes256Gcm))).unwrap()
    }

    #[test]
    fn a_login_comes_back_whole_and_its_stored_form_shows_nothing() {
        let (key, login) = (key(), login(Family::MySql, ConnectionEngine::MariaDb));
        let payload = seal_with(&key, &login).unwrap();
        for part in ["hunter2", "root-user-x", "db.internal"] {
            assert!(!payload.contains(part), "{part}");
        }
        assert!(open_with(&key, Family::MySql, &payload) == Some(login));
    }

    #[test]
    fn another_key_another_row_and_a_changed_text_are_refused() {
        let ours = key();
        let stored = login(Family::MySql, ConnectionEngine::MySql);
        let payload = seal_with(&ours, &stored).unwrap();
        assert!(open_with(&key(), Family::MySql, &payload).is_none());
        assert!(open_with(&ours, Family::Postgres, &payload).is_none());
        let mut changed = payload.clone();
        changed.truncate(payload.len() - 8);
        for bad in [changed.as_str(), "", "plain text"] {
            assert!(open_with(&ours, Family::MySql, bad).is_none());
        }
        // Something else encrypted with the same key.
        let other = ours.encrypt_string("{\"purpose\":\"other\"}").unwrap();
        assert!(open_with(&ours, Family::MySql, &other).is_none());
    }

    #[test]
    fn only_a_long_and_varied_key_is_strong() {
        let zeros = [0u8; 32];
        for weak in [&zeros[..], b"short", b"abababababababababababababababab"] {
            assert!(!is_strong(weak));
        }
        assert!(is_strong(key().key()));
        for bad in ["", "base64:not base64", "abababababababababababababababab"] {
            let refused = encrypter(Some(bad)).err().unwrap().to_string();
            assert!(refused.contains("No strong key"), "{refused}");
        }
    }
}
