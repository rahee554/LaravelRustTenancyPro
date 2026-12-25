//! The isolation check: writes a marker in this tenant's database and shows that the request
//! cannot see or reach any other tenant.

use laravel::db;
use laravel::http::{Json, Request};
use serde_json::{Value, json};

use super::Probe;
use super::database::{central_tables, expected_database, open_database};
use super::peer;
use crate::central_console::fixtures::{self, CANARIES, trim};
use crate::central_console::state::{marker, query, scoped_connection_name, unix_now};
use crate::central_console::stats::Checks;

/// Most foreign markers one request looks for.
const MAX_MARKERS: usize = 100;

/// `POST /probe/isolation?tenant=<other>&probe=<markers>`, with a forged `X-Tenant`.
pub(super) async fn show(request: Request) -> laravel::Result<Json<Value>> {
    let probe = match Probe::with_tables(&request).await? {
        Ok(probe) => probe,
        Err(skipped) => return Ok(skipped),
    };
    let id = probe.id.as_str();
    let mut checks = Checks::default();
    let conn = db::default_connection()?;

    let connection = scoped_connection_name();
    checks.add(
        "scoped_connection",
        connection == format!("tenant:{id}"),
        format!("default connection in scope: {connection}"),
    );
    let open = open_database(&conn).await?;
    let name = probe.context.tenant().database.name.as_str();
    checks.add(
        "own_database_open",
        probe
            .engine
            .is_some_and(|e| expected_database(e, name).eq_ignore_ascii_case(&open)),
        format!("open database: {open}"),
    );
    let owner = fixtures::owner().await?;
    checks.add(
        "database_names_this_tenant",
        owner.as_deref() == Some(id),
        format!(
            "the database says it belongs to `{}`",
            owner.as_deref().unwrap_or("nobody")
        ),
    );

    let token = marker(id);
    let created = unix_now().to_string();
    db::query!("INSERT INTO tenancy_pro_console_canaries (tenant_id, token, created_at) VALUES ({id}, {token}, {created})")
        .statement()
        .await?;
    let back = db::query!("SELECT COUNT(*) FROM tenancy_pro_console_canaries WHERE token = {token} AND tenant_id = {id}")
        .scalar::<i64>()
        .await?
        .unwrap_or(0);
    checks.add(
        "marker_written_and_read",
        back == 1,
        format!("read back {back} row(s)"),
    );

    let foreign =
        db::query!("SELECT COUNT(*) FROM tenancy_pro_console_canaries WHERE tenant_id <> {id}")
            .scalar::<i64>()
            .await?
            .unwrap_or(0);
    checks.add(
        "no_foreign_rows",
        foreign == 0,
        format!("{foreign} row(s) of another tenant"),
    );
    let central = central_tables(&conn).await?;
    checks.add(
        "no_central_tables",
        central == 0,
        format!("{central} central table(s) visible"),
    );

    let sent = |name: &str| query(&request, name).map(str::to_owned);
    for (name, label, value) in [
        ("forged_query_ignored", "?tenant=", sent("tenant")),
        (
            "forged_header_ignored",
            "X-Tenant:",
            request.header("x-tenant").map(str::to_owned),
        ),
    ] {
        if let Some(value) = value {
            let stayed = owner.as_deref() == Some(id) && value != id;
            checks.add(
                name,
                stayed,
                format!("sent {label} {value}; stayed on {id}"),
            );
        }
    }

    let markers: Vec<String> = sent("probe")
        .unwrap_or_default()
        .split(',')
        .filter(|m| !m.is_empty() && !m.starts_with(&format!("{id}-")))
        .take(MAX_MARKERS)
        .map(str::to_owned)
        .collect();
    let mut leaked = 0;
    for other in &markers {
        leaked +=
            db::query!("SELECT COUNT(*) FROM tenancy_pro_console_canaries WHERE token = {other}")
                .scalar::<i64>()
                .await?
                .unwrap_or(0);
    }
    if !markers.is_empty() {
        checks.add(
            "foreign_markers_invisible",
            leaked == 0,
            format!(
                "{leaked} of {} markers of other tenants found",
                markers.len()
            ),
        );
    }

    if let Some(peer) = sent("tenant").filter(|p| p != id) {
        peer::add_check(&mut checks, &probe, &conn, &peer).await;
    }
    trim(CANARIES).await?;
    Ok(probe.answer(checks, json!({ "token": token })))
}
