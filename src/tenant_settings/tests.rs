use std::collections::HashMap;
use std::future::Future;
use std::pin::pin;
use std::sync::Mutex;
use std::task::{Context, Poll, Waker};

use super::*;
use crate::scope::scope_for_tests;

fn block_on<F: Future>(fut: F) -> F::Output {
    let mut fut = pin!(fut);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(out) = fut.as_mut().poll(&mut cx) {
            return out;
        }
    }
}

#[derive(Default)]
struct MemBackend {
    rows: Mutex<HashMap<(String, String), String>>,
}

fn key(scope: &TenantScope, name: &str) -> (String, String) {
    (scope.tenant_id().to_string(), name.to_owned())
}

impl SettingsBackend for MemBackend {
    async fn get(&self, scope: &TenantScope, name: &str) -> Result<Option<String>, BackendError> {
        Ok(self.rows.lock().unwrap().get(&key(scope, name)).cloned())
    }

    async fn put(&self, scope: &TenantScope, name: &str, value: &str) -> Result<(), BackendError> {
        self.rows
            .lock()
            .unwrap()
            .insert(key(scope, name), value.to_owned());
        Ok(())
    }

    async fn forget(&self, scope: &TenantScope, name: &str) -> Result<bool, BackendError> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .remove(&key(scope, name))
            .is_some())
    }

    async fn forget_all(&self, scope: &TenantScope) -> Result<u64, BackendError> {
        let id = scope.tenant_id().to_string();
        let mut rows = self.rows.lock().unwrap();
        let before = rows.len();
        rows.retain(|(tenant, _), _| *tenant != id);
        Ok((before - rows.len()) as u64)
    }
}

#[test]
fn typed_values_round_trip() {
    let backend = MemBackend::default();
    let settings = TenantSettings::new(&backend);
    let scope = scope_for_tests("t1");
    block_on(settings.set_as(&scope, "n", &42_u32)).unwrap();
    block_on(settings.set_as(&scope, "b", &true)).unwrap();
    block_on(settings.set_as(&scope, "i", &-7_i64)).unwrap();
    assert_eq!(
        block_on(settings.get_as::<u32>(&scope, "n")).unwrap(),
        Some(42)
    );
    assert_eq!(
        block_on(settings.get_as::<bool>(&scope, "b")).unwrap(),
        Some(true)
    );
    assert_eq!(
        block_on(settings.get_as::<i64>(&scope, "i")).unwrap(),
        Some(-7)
    );
}

#[test]
fn decode_failure_does_not_leak_value() {
    let backend = MemBackend::default();
    let settings = TenantSettings::new(&backend);
    let scope = scope_for_tests("t1");
    block_on(settings.set(&scope, "n", "hunter2-secret")).unwrap();
    let err = block_on(settings.get_as::<u32>(&scope, "n")).unwrap_err();
    assert_eq!(
        err,
        SettingsError::Decode {
            name: "n".to_owned()
        }
    );
    let shown = format!("{err} {err:?}");
    assert!(!shown.contains("hunter2"), "{shown}");
}

#[test]
fn missing_is_none_and_default_applies() {
    let backend = MemBackend::default();
    let settings = TenantSettings::new(&backend);
    let scope = scope_for_tests("t1");
    assert_eq!(
        block_on(settings.get_as::<u32>(&scope, "absent")).unwrap(),
        None
    );
    assert_eq!(
        block_on(settings.get_as_or(&scope, "absent", 9_u32)).unwrap(),
        9
    );
    block_on(settings.set_as(&scope, "present", &3_u32)).unwrap();
    assert_eq!(
        block_on(settings.get_as_or(&scope, "present", 9_u32)).unwrap(),
        3
    );
}

#[test]
fn scopes_do_not_see_each_other() {
    let backend = MemBackend::default();
    let settings = TenantSettings::new(&backend);
    let a = scope_for_tests("a");
    let b = scope_for_tests("b");
    block_on(settings.set_as(&a, "n", &1_u32)).unwrap();
    block_on(settings.set_as(&b, "n", &2_u32)).unwrap();
    assert_eq!(block_on(settings.get_as::<u32>(&a, "n")).unwrap(), Some(1));
    assert_eq!(block_on(settings.get_as::<u32>(&b, "n")).unwrap(), Some(2));
    block_on(settings.forget(&a, "n")).unwrap();
    assert_eq!(block_on(settings.get_as::<u32>(&a, "n")).unwrap(), None);
    assert_eq!(block_on(settings.get_as::<u32>(&b, "n")).unwrap(), Some(2));
}

#[test]
fn set_as_validates_name_and_rendered_length() {
    let backend = MemBackend::default();
    let settings = TenantSettings::new(&backend);
    let scope = scope_for_tests("t1");
    let long_name = "a".repeat(MAX_NAME_LENGTH + 1);
    assert!(matches!(
        block_on(settings.set_as(&scope, &long_name, &1_u32)),
        Err(SettingsError::InvalidSetting { .. })
    ));
    let long_value = "v".repeat(MAX_VALUE_LENGTH + 1);
    assert!(matches!(
        block_on(settings.set_as(&scope, "ok", &long_value)),
        Err(SettingsError::InvalidSetting { .. })
    ));
}
