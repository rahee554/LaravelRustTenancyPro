//! Secret settings with the framework's real encrypter, over a map in memory.

use std::collections::HashMap;
use std::sync::Mutex;

use laravel::crypt::{Cipher, Encrypter};

use super::*;
use crate::backend::BackendError;
use crate::scope::scope_for_tests;

const PASSWORD: &str = "hunter2-mail-password";

#[derive(Default)]
struct Rows(Mutex<HashMap<(String, String), String>>);

impl Rows {
    fn key(scope: &TenantScope, name: &str) -> (String, String) {
        (scope.tenant_id().to_string(), name.to_owned())
    }

    fn raw(&self, scope: &TenantScope, name: &str) -> Option<String> {
        self.0.lock().unwrap().get(&Self::key(scope, name)).cloned()
    }

    /// Writes past every check, as someone with the database open would.
    fn plant(&self, scope: &TenantScope, name: &str, value: &str) {
        let key = Self::key(scope, name);
        self.0.lock().unwrap().insert(key, value.to_owned());
    }
}

impl SettingsBackend for Rows {
    async fn get(&self, scope: &TenantScope, name: &str) -> Result<Option<String>, BackendError> {
        Ok(self.raw(scope, name))
    }

    async fn put(&self, scope: &TenantScope, name: &str, value: &str) -> Result<(), BackendError> {
        self.plant(scope, name, value);
        Ok(())
    }

    async fn forget(&self, scope: &TenantScope, name: &str) -> Result<bool, BackendError> {
        let key = Self::key(scope, name);
        Ok(self.0.lock().unwrap().remove(&key).is_some())
    }

    async fn forget_all(&self, _scope: &TenantScope) -> Result<u64, BackendError> {
        Ok(0)
    }
}

fn cipher(byte: u8) -> Encrypter {
    Encrypter::new([byte; 32], Cipher::Aes256Cbc).expect("a 32 byte key")
}

#[laravel::test]
async fn a_secret_is_encrypted_at_rest_and_never_printed() {
    let (rows, key) = (Rows::default(), cipher(1));
    let settings = TenantSettings::new(&rows);
    let scope = scope_for_tests("acme");
    for value in [PASSWORD, "", "caf\u{e9} 12:34"] {
        let secret = Secret::new(value);
        settings
            .set_secret(&scope, "mail.password", &secret, &key)
            .await
            .unwrap();
        let stored = rows.raw(&scope, "mail.password").unwrap();
        assert!(stored.starts_with(SECRET_PREFIX), "{stored}");
        assert!(!stored.contains(PASSWORD), "{stored}");
        let read = settings
            .get_secret(&scope, "mail.password", &key)
            .await
            .unwrap();
        assert_eq!(read, Some(secret));
        assert!(!format!("{read:?}").contains(PASSWORD));
    }
    let absent = settings.get_secret(&scope, "absent", &key).await;
    assert_eq!(absent, Ok(None));
}

/// Every source and every destination: a stored value opens only where it was written. The ids
/// and names include pairs whose concatenation is the same (`a` + `bx` and `ab` + `x`).
#[laravel::test]
async fn a_copied_value_opens_only_for_its_own_tenant_and_name() {
    let (tenants, names) = (["a", "ab", "b"], ["x", "bx", "y"]);
    let (rows, key) = (Rows::default(), cipher(1));
    let settings = TenantSettings::new(&rows);
    for from_tenant in tenants {
        for from_name in names {
            let from = scope_for_tests(from_tenant);
            let secret = Secret::new(PASSWORD);
            settings
                .set_secret(&from, from_name, &secret, &key)
                .await
                .unwrap();
            let stored = rows.raw(&from, from_name).unwrap();
            for to_tenant in tenants {
                for to_name in names {
                    let to = scope_for_tests(to_tenant);
                    rows.plant(&to, to_name, &stored);
                    let read = settings.get_secret(&to, to_name, &key).await;
                    if (from_tenant, from_name) == (to_tenant, to_name) {
                        assert_eq!(read, Ok(Some(Secret::new(PASSWORD))));
                    } else {
                        assert!(
                            matches!(read, Err(SettingsError::Secret { .. })),
                            "{from_tenant}/{from_name} -> {to_tenant}/{to_name}: {read:?}"
                        );
                    }
                }
            }
        }
    }
}

/// Every character of a stored value, changed in turn. The result is an error, or the very same
/// secret when the change does not touch what was encrypted. Never another value, never `None`.
#[laravel::test]
async fn a_damaged_value_or_a_wrong_key_is_an_error() {
    let (rows, key) = (Rows::default(), cipher(1));
    let settings = TenantSettings::new(&rows);
    let scope = scope_for_tests("acme");
    let secret = Secret::new(PASSWORD);
    settings
        .set_secret(&scope, "p", &secret, &key)
        .await
        .unwrap();
    let stored = rows.raw(&scope, "p").unwrap();

    for index in 0..stored.len() {
        let mut damaged = stored.clone().into_bytes();
        damaged[index] = if damaged[index] == b'A' { b'B' } else { b'A' };
        rows.plant(&scope, "p", &String::from_utf8(damaged).unwrap());
        match settings.get_secret(&scope, "p", &key).await {
            Ok(read) => assert_eq!(read, Some(secret.clone()), "byte {index}"),
            Err(error) => {
                let shown = format!("{error} {error:?}");
                assert!(!shown.contains(PASSWORD), "byte {index}: {shown}");
            }
        }
    }
    for bad in ["", "enc:v1:", PASSWORD, &stored[..stored.len() - 4]] {
        rows.plant(&scope, "p", bad);
        let read = settings.get_secret(&scope, "p", &key).await;
        assert!(read.is_err(), "{bad:?}: {read:?}");
    }
    rows.plant(&scope, "p", &stored);
    let other = settings.get_secret(&scope, "p", &cipher(2)).await;
    assert!(
        matches!(other, Err(SettingsError::Secret { .. })),
        "{other:?}"
    );
}

#[laravel::test]
async fn plain_calls_refuse_secrets_and_stored_values_can_be_encrypted() {
    let (rows, key) = (Rows::default(), cipher(1));
    let settings = TenantSettings::new(&rows);
    let scope = scope_for_tests("acme");

    assert_eq!(settings.encrypt_stored(&scope, "p", &key).await, Ok(false));
    settings.set(&scope, "p", PASSWORD).await.unwrap();
    assert_eq!(settings.encrypt_stored(&scope, "p", &key).await, Ok(true));
    let first = rows.raw(&scope, "p").unwrap();
    assert!(!first.contains(PASSWORD));
    assert_eq!(settings.encrypt_stored(&scope, "p", &key).await, Ok(true));
    let read = settings.get_secret(&scope, "p", &key).await;
    assert_eq!(read, Ok(Some(Secret::new(PASSWORD))));

    let plain = settings.get(&scope, "p").await;
    assert_eq!(
        plain,
        Err(SettingsError::Encrypted {
            name: "p".to_owned()
        })
    );
    assert!(settings.get_as::<String>(&scope, "p").await.is_err());
    assert!(settings.set(&scope, "q", &first).await.is_err());

    let kept = rows.raw(&scope, "p");
    assert!(
        settings
            .encrypt_stored(&scope, "p", &cipher(2))
            .await
            .is_err()
    );
    assert_eq!(rows.raw(&scope, "p"), kept, "left as it was");

    let long = Secret::new("v".repeat(super::super::MAX_VALUE_LENGTH));
    assert!(matches!(
        settings.set_secret(&scope, "long", &long, &key).await,
        Err(SettingsError::InvalidSetting { .. })
    ));
    assert_eq!(rows.raw(&scope, "long"), None);
}
