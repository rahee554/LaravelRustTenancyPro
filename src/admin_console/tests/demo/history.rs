//! What has already happened in the demo: sizes measured on several days, error log entries,
//! backup files, one maintenance, one planned deletion and one audit row.

use std::path::Path;

use laravel::db::Values;

use super::super::central;
use crate::admin_console::now;
use crate::admin_console::sizes::Outcome;
use crate::admin_console::sizes::record::record;
use crate::admin_console::store::audit;
use crate::logging::Redactor;
use crate::ops::usage::Detail;

const DAY: i64 = 86_400;

/// Sizes of each tenant 35, 8, 1 and 0 days ago, each grown since the one before.
async fn sizes(tenants: &[String]) {
    let conn = central();
    for (n, id) in (0_u64..).zip(tenants) {
        let base = 96 * 1024 + (n * 37 % 23) * 40 * 1024;
        for (step, age) in (0_u64..).zip([35, 8, 1, 0]) {
            let bytes = base + base * step / 9;
            let detail = Detail {
                bytes,
                tables: 8,
                data_bytes: Some(bytes * 6 / 10),
                index_bytes: Some(bytes * 2 / 10),
                rows: Some(bytes / 512),
            };
            let measured = Outcome::Measured(detail, Some("sqlite"));
            record(&conn, id, &measured, now() - age * DAY)
                .await
                .expect("a measurement");
        }
    }
}

/// Tenant, kind, type, message, place, how long ago the last one was, and how often.
const ERRORS: [(&str, &str, &str, &str, &str, i64, i64); 5] = [
    (
        "harbor-bakery",
        "request",
        "database::QueryError",
        "no such column: orders.delivered_at",
        "GET /orders",
        900,
        14,
    ),
    (
        "northfield-dental",
        "migration",
        "BackendError",
        "running migrations failed (last started: `create_bookings_table`)",
        "tenant:migrate",
        5_400,
        1,
    ),
    (
        "cedar-row-studio",
        "job",
        "mail::TransportError",
        "the mail server refused the message",
        "SendReceipt",
        DAY,
        3,
    ),
    (
        "harbor-bakery",
        "backup",
        "BackupError",
        "no space left on the backup disk",
        "tenant:backup",
        6 * DAY,
        2,
    ),
    (
        "",
        "command",
        "config::ConfigError",
        "the mail host is not set",
        "schedule:run",
        12 * DAY,
        40,
    ),
];

async fn errors() {
    let conn = central();
    for (n, (tenant, kind, class, message, place, ago, hits)) in ERRORS.iter().enumerate() {
        let row = Values::new()
            .set("fingerprint", format!("{n:064}"))
            .set("tenant_id", *tenant)
            .set("kind", *kind)
            .set("error_type", *class)
            .set("message", *message)
            .set("place", *place)
            .set("first_at", now() - ago - 2 * DAY)
            .set("last_at", now() - ago)
            .set("hits", *hits)
            .set("solved_at", None::<i64>)
            .set("solved_by", None::<&str>);
        conn.table("tenancy_error_log")
            .insert(row)
            .await
            .expect("an error entry");
    }
}

/// Files that look like backups. They hold nothing.
fn backups(base: &Path) {
    for (id, ages) in [
        ("harbor-bakery", &[3_600, 90_000, 180_000][..]),
        ("northfield-dental", &[260_000][..]),
        ("cedar-row-studio", &[1_200][..]),
    ] {
        let folder = base.join(id).join("backups");
        std::fs::create_dir_all(&folder).expect("a folder");
        for age in ages {
            let file = format!("{id}-{}.sqlite", now() - age);
            std::fs::write(folder.join(&file), vec![0u8; 48 * 1024]).expect("a file");
            std::fs::write(folder.join(format!("{file}.manifest")), b"{}").expect("a manifest");
        }
    }
}

/// Writes all of it for the tenants that have a database file.
pub(super) async fn seed(base: &Path, tenants: &[String]) {
    sizes(tenants).await;
    errors().await;
    backups(base);
    let conn = central();
    let row = Values::new()
        .set("scope", "tenant:northfield-dental")
        .set("message", "Moving to a new disk. Back at noon.")
        .set("started_at", now() - 900);
    conn.table("tenancy_maintenance")
        .insert(row)
        .await
        .expect("maintenance");
    let row = Values::new()
        .set("tenant_id", "maple-lane-books")
        .set("purge_after", now() + 6 * DAY);
    conn.table("tenant_deletions")
        .insert(row)
        .await
        .expect("a deletion");
    let entry = audit::Entry {
        at: now() - 3_600,
        actor: "cli",
        ip: "",
        action: "operator.save",
        target: "demo-owner",
        outcome: audit::Outcome::Done,
        job_id: None,
        detail: "",
    };
    audit::append(&conn, &entry, &Redactor::default())
        .await
        .expect("an audit row");
}
