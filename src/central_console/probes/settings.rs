//! `TenantSettings` over a table in the tenant's own database: a value comes back, a bad name and
//! a line break in a value are refused, and the settings of no other tenant are there.

use laravel::db::{self, Driver};
use laravel::http::{Json, Request};
use serde_json::{Value, json};

use super::Probe;
use crate::backend::BackendError;
use crate::central_console::state::marker;
use crate::central_console::stats::Checks;
use crate::scope::TenantScope;
use crate::tenant_settings::{SettingsBackend, SettingsError, TenantSettings};

const NAME: &str = "console.value";

struct ProbeSettings;

fn failed(error: laravel::Error) -> BackendError {
    BackendError::new(error.to_string())
}

/// The saved value of a name, from the settings probe table.
pub(super) async fn value_of(id: &str, name: &str) -> laravel::Result<Option<String>> {
    db::query!(
        "SELECT value FROM tenancy_pro_console_settings WHERE tenant_id = {id} AND name = {name}"
    )
    .scalar::<String>()
    .await
}

/// Saves a value, in the place of an earlier one.
pub(super) async fn put(id: &str, name: &str, value: &str) -> laravel::Result<()> {
    let conn = db::default_connection()?;
    let saved = if matches!(conn.driver(), Driver::MySql | Driver::MariaDb) {
        db::query!(conn, "INSERT INTO tenancy_pro_console_settings (tenant_id, name, value) VALUES ({id}, {name}, {value}) ON DUPLICATE KEY UPDATE value = {value}")
            .statement()
            .await
    } else {
        db::query!(conn, "INSERT INTO tenancy_pro_console_settings (tenant_id, name, value) VALUES ({id}, {name}, {value}) ON CONFLICT (tenant_id, name) DO UPDATE SET value = excluded.value")
            .statement()
            .await
    };
    saved.map(drop)
}

impl SettingsBackend for ProbeSettings {
    async fn get(&self, scope: &TenantScope, name: &str) -> Result<Option<String>, BackendError> {
        value_of(scope.tenant_id().as_str(), name)
            .await
            .map_err(failed)
    }

    async fn put(&self, scope: &TenantScope, name: &str, value: &str) -> Result<(), BackendError> {
        put(scope.tenant_id().as_str(), name, value)
            .await
            .map_err(failed)
    }

    async fn forget(&self, scope: &TenantScope, name: &str) -> Result<bool, BackendError> {
        let id = scope.tenant_id().as_str();
        db::query!(
            "DELETE FROM tenancy_pro_console_settings WHERE tenant_id = {id} AND name = {name}"
        )
        .delete()
        .await
        .map(|rows| rows > 0)
        .map_err(failed)
    }

    async fn forget_all(&self, scope: &TenantScope) -> Result<u64, BackendError> {
        let id = scope.tenant_id().as_str();
        db::query!("DELETE FROM tenancy_pro_console_settings WHERE tenant_id = {id}")
            .delete()
            .await
            .map_err(failed)
    }
}

/// `POST /probe/settings`.
pub(super) async fn show(request: Request) -> laravel::Result<Json<Value>> {
    let probe = match Probe::with_tables(&request).await? {
        Ok(probe) => probe,
        Err(skipped) => return Ok(skipped),
    };
    let fail = |e: SettingsError| laravel::Error::msg(e.to_string());
    let (id, scope) = (probe.id.as_str(), &probe.scope);
    let settings = TenantSettings::new(&ProbeSettings);
    let mut checks = Checks::default();

    let app = format!("App {id}");
    settings.set_app_name(scope, &app).await.map_err(fail)?;
    let read = settings.app_name(scope, "default").await.map_err(fail)?;
    checks.add("app_name", read == app, format!("app name: {read}"));

    settings.set(scope, NAME, &marker(id)).await.map_err(fail)?;
    let back = settings.get(scope, NAME).await.map_err(fail)?;
    checks.add(
        "own_value",
        back.as_deref()
            .is_some_and(|v| v.starts_with(&format!("{id}-"))),
        back.unwrap_or_else(|| "nothing came back".to_owned()),
    );
    let empty = settings.set(scope, "", "x").await;
    checks.add(
        "empty_name_refused",
        matches!(empty, Err(SettingsError::InvalidSetting { .. })),
        "a setting without a name",
    );
    let header = settings.set_app_name(scope, "bad\r\nname").await;
    checks.add(
        "line_break_refused",
        header.is_err(),
        "a name that would add a mail header",
    );
    let foreign =
        db::query!("SELECT COUNT(*) FROM tenancy_pro_console_settings WHERE tenant_id <> {id}")
            .scalar::<i64>()
            .await?
            .unwrap_or(0);
    checks.add(
        "no_foreign_rows",
        foreign == 0,
        format!("{foreign} row(s) of another tenant"),
    );
    Ok(probe.answer(checks, json!({})))
}
