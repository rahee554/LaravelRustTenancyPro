//! The text and JSON forms of a [`UsageReport`]. Every size is in bytes, never rounded.

use serde_json::{Value, json};

use super::{FolderUsage, TenantUsage, UsageReport};
use crate::pool::ConnectionEngine;

impl UsageReport {
    /// Whether any database size is the server's estimate.
    pub fn estimated(&self) -> bool {
        self.tenants.iter().any(TenantUsage::estimated)
    }

    /// Console lines: one per tenant, then the totals.
    pub fn lines(&self) -> Vec<String> {
        let mut out: Vec<String> = self.tenants.iter().map(line).collect();
        let sum = self.totals();
        out.push(format!(
            "Total ({} tenants): database {} bytes, {} tables; files {} ({} bytes); \
             backups {} ({} bytes)",
            sum.tenants,
            sum.database_bytes,
            sum.tables,
            sum.files,
            sum.file_bytes,
            sum.backup_files,
            sum.backup_bytes
        ));
        if sum.failed > 0 {
            out.push(format!(
                "{} tenant(s) could not be measured in full; the totals leave those parts out.",
                sum.failed
            ));
        }
        if self.estimated() {
            out.push(
                "The sizes of MySQL and MariaDB databases are estimates from \
                 information_schema.tables, which the server may cache."
                    .to_owned(),
            );
        }
        out
    }

    /// The report as one JSON object. A part that failed is `null` and listed in `errors`.
    pub fn json(&self) -> Value {
        let tenants: Vec<Value> = self.tenants.iter().map(entry).collect();
        let sum = self.totals();
        json!({
            "database_sizes_are_estimates": self.estimated(),
            "tenants": tenants,
            "totals": {
                "tenants": sum.tenants,
                "failed": sum.failed,
                "database_bytes": sum.database_bytes,
                "tables": sum.tables,
                "files": sum.files,
                "file_bytes": sum.file_bytes,
                "backup_files": sum.backup_files,
                "backup_bytes": sum.backup_bytes,
            },
        })
    }
}

fn folder_text(label: &str, part: &Result<FolderUsage, String>) -> String {
    match part {
        Ok(f) => format!("{label} {} ({} bytes)", f.files, f.bytes),
        Err(why) => format!("{label} failed: {why}"),
    }
}

fn line(t: &TenantUsage) -> String {
    let database = match &t.database {
        Ok(db) => format!("database {} bytes, {} tables", db.bytes, db.tables),
        Err(why) => format!("database failed: {why}"),
    };
    let engine = t.engine.map_or_else(String::new, |e| format!(" ({e})"));
    format!(
        "{}{engine}: {database}; {}; {}",
        t.tenant,
        folder_text("files", &t.files),
        folder_text("backups", &t.backups)
    )
}

fn folder_value(part: &Result<FolderUsage, String>) -> Option<Value> {
    part.as_ref()
        .ok()
        .map(|f| json!({ "files": f.files, "bytes": f.bytes }))
}

fn entry(t: &TenantUsage) -> Value {
    let errors: Vec<Value> = [
        ("database", t.database.as_ref().err()),
        ("files", t.files.as_ref().err()),
        ("backups", t.backups.as_ref().err()),
    ]
    .into_iter()
    .filter_map(|(part, why)| why.map(|why| json!({ "part": part, "message": why })))
    .collect();
    let database = t
        .database
        .as_ref()
        .ok()
        .map(|db| json!({ "bytes": db.bytes, "tables": db.tables }));
    json!({
        "tenant": t.tenant,
        "engine": t.engine.map(ConnectionEngine::as_str),
        "database": database,
        "files": folder_value(&t.files),
        "backups": folder_value(&t.backups),
        "errors": errors,
    })
}
