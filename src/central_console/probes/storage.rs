//! `TenantDisk` on the tenant's own folder: write, read back, the file really is in this tenant's
//! folder, a path into another tenant's folder and absolute paths are refused, and delete.

use std::time::Instant;

use laravel::http::{Json, Request};
use serde_json::{Value, json};

use super::Probe;
use crate::central_console::fixtures::NOT_ASKED;
use crate::central_console::state::{marker, query, state};
use crate::central_console::stats::{Checks, brief, round};
use crate::storage::{StorageSettings, TenantStorageError, tenant_disk};

/// `POST /probe/storage?peer=`.
pub(super) async fn show(request: Request) -> laravel::Result<Json<Value>> {
    let probe = Probe::of(&request)?;
    if state().await?.options.fixtures().is_none() {
        // A file in the tenant's folder is a write too.
        return Ok(probe.skipped(NOT_ASKED));
    }
    let peer = query(&request, "peer").unwrap_or("another").to_owned();
    let mut checks = Checks::default();
    let mut steps = serde_json::Map::new();
    let started = Instant::now();
    let mut lap = |name: &str| {
        let at = round(started.elapsed().as_secs_f64() * 1000.0);
        steps.insert(name.to_owned(), json!(at));
    };
    let settings = StorageSettings::local();
    let disk = tenant_disk(&laravel::storage::manager(), probe.context, &settings)
        .map_err(|e| laravel::Error::msg(e.to_string()))?;
    lap("opened");

    let content = marker(&probe.id);
    let path = format!("tenancy-pro-console/{content}.txt");
    let written = disk.put(&path, content.clone()).await;
    checks.add(
        "written",
        written.is_ok(),
        written.err().map_or_else(|| "one file".to_owned(), brief),
    );
    lap("written");
    let read = disk.get(&path).await;
    checks.add(
        "read_back",
        read.is_ok_and(|bytes| bytes.as_ref() == content.as_bytes()),
        "the same contents came back",
    );
    lap("read");

    let root = settings.local_root(&probe.scope).unwrap_or_default();
    // An absolute root replaces the base when joined.
    let place = laravel::config().app.base_path.join(&root).join(&path);
    checks.add(
        "in_own_folder",
        place.is_file(),
        "the file is in this tenant's own folder on disk",
    );
    for (name, attempt) in [
        (
            "other_folder_refused",
            format!("../../{peer}/files/tenancy-pro-console/{content}.txt"),
        ),
        ("absolute_path_refused", "/etc/hosts".to_owned()),
        ("drive_path_refused", "C:/Windows/win.ini".to_owned()),
    ] {
        let refused = matches!(disk.get(&attempt).await, Err(TenantStorageError::Path(_)));
        checks.add(name, refused, "refused before any file was opened");
    }
    lap("refusals");
    let deleted = disk.delete(&path).await.is_ok();
    let gone = !disk.exists(&path).await.unwrap_or(true);
    checks.add("deleted", deleted && gone, "the test file is gone again");
    lap("deleted");
    Ok(probe.answer(checks, json!({ "cumulative_ms": steps })))
}
