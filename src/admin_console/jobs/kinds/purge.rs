//! Delete what is due: `tenant:purge-due --execute` for one tenant, with a backup
//! of its database and files before the drop.
//! Every tenant has its own rows in the audit log, because the job's row names only the job.

use super::ItemContext;
use super::backup::named;
use crate::admin_console::danger::{
    self,
    purge::{Only, short},
};
use crate::admin_console::store::audit::{self, Entry, Outcome};
use crate::admin_console::store::deletions;
use crate::admin_console::tenant_port::{self, tenant_port};
use crate::admin_console::{audit_log, central, now, tenant_domains};
use crate::logging::Redactor;
use crate::ops::delete::{PurgeEntry, PurgeOutcome};
use crate::tenant::TenantId;

const CHANGED: &str = "Not deleted: its deletion was cancelled or moved since this was confirmed.";
const OTHER_DATABASE: &str = "Not deleted: its database is another one than was confirmed.";
const UNREADABLE: &str = "Not deleted: the tenant could not be read. The server's log says why.";
const NO_BACKUP: &str = "Not deleted: the backups are not set up correctly on this server. The \
                         server's log says why.";
const NO_AUDIT: &str = "Not deleted: the audit log could not be written.";

fn unreadable(error: laravel::Error) -> String {
    audit_log::log_failure("purge", &error);
    UNREADABLE.to_owned()
}

pub(super) async fn run(ctx: &ItemContext) -> Result<String, String> {
    if let Err(error) = record(ctx, Outcome::Started, "").await {
        audit_log::log_failure("audit", &error);
        return Err(NO_AUDIT.to_owned());
    }
    let result = purge(ctx).await;
    let (outcome, detail) = match &result {
        Ok(words) => (Outcome::Done, words),
        Err(why) => (Outcome::Failed, why),
    };
    // It has happened: a lost second row must not report it as not done.
    if let Err(error) = record(ctx, outcome, detail).await {
        audit_log::log_failure("audit", &error);
    }
    result
}

async fn record(ctx: &ItemContext, outcome: Outcome, detail: &str) -> laravel::Result<()> {
    let entry = Entry {
        at: now(),
        actor: &ctx.actor,
        ip: "",
        action: "tenant.purge",
        target: &ctx.target,
        outcome,
        job_id: Some(&ctx.job_id),
        detail,
    };
    audit::append(&central()?, &entry, &Redactor::default()).await
}

/// The time and the database ([`short`]) that the page showed for this tenant.
fn confirmed(ctx: &ItemContext) -> Option<(u64, String)> {
    let all = ctx.options.all("due");
    all.iter().find_map(|entry| {
        let (id, rest) = entry.split_once(':')?;
        let (at, database) = rest.split_once(':')?;
        (id == ctx.target).then(|| Some((at.parse().ok()?, database.to_owned())))?
    })
}

async fn purge(ctx: &ItemContext) -> Result<String, String> {
    let id = TenantId::new(&ctx.target).map_err(|_| UNREADABLE.to_owned())?;
    let Some((purge_after, database)) = confirmed(ctx) else {
        return Err(CHANGED.to_owned());
    };
    let port = tenant_port().await.map_err(unreadable)?;
    let port = port.ok_or_else(|| tenant_port::NONE.to_owned())?;
    let schedule = danger::deletion::schedule().await.map_err(unreadable)?;
    let only = Only {
        inner: &*schedule,
        id: &id,
        purge_after,
    };
    // Read before the drop: afterwards nothing says which addresses to forget.
    let domains = match port.admin().find(&id).await {
        Ok(Some(tenant)) if short(tenant.database.as_str()) != database => {
            return Err(OTHER_DATABASE.to_owned());
        }
        Ok(found) => found.map(|tenant| tenant.domains).unwrap_or_default(),
        Err(error) => return Err(unreadable(laravel::Error::msg(error.to_string()))),
    };
    if let Err(error) = crate::backups::usable().await {
        audit_log::log_failure("purge", &error);
        return Err(NO_BACKUP.to_owned());
    }
    ctx.progress("Backing up, then deleting.").await;
    let now = u64::try_from(now()).unwrap_or_default();
    let done = crate::backups::purge_due(port.admin(), &only, true, now, ctx.stop.clone()).await;
    let entry = done.map_err(unreadable)?.into_iter().next();
    let result = words(entry);
    if result.is_ok() {
        for domain in &domains {
            tenant_domains::forget(&id, domain).await;
        }
        // The tenant is gone: a reason that stays must not report that as not done.
        let cleared = match central() {
            Ok(conn) => deletions::clear(&conn, &ctx.target).await,
            Err(error) => Err(error),
        };
        if let Err(error) = cleared {
            audit_log::log_failure("purge", &error);
        }
    }
    match result {
        Ok(text) => Ok(named(&ctx.target, &text).await),
        Err(text) => Err(named(&ctx.target, &text).await),
    }
}

/// Only a tenant that is gone is a success.
fn words(entry: Option<PurgeEntry>) -> Result<String, String> {
    let Some(entry) = entry else {
        return Err(CHANGED.to_owned());
    };
    Err(match entry.outcome {
        PurgeOutcome::Purged(Some(note)) => return Ok(format!("Deleted. {note}")),
        PurgeOutcome::Purged(None) => return Ok("Deleted.".to_owned()),
        PurgeOutcome::SkippedActive => "Not deleted: the tenant is active again.".to_owned(),
        PurgeOutcome::SkippedMissing => "It no longer exists.".to_owned(),
        PurgeOutcome::SkippedCentral => "Not deleted: it uses the central database.".to_owned(),
        PurgeOutcome::HookFailed(why) => format!("Not deleted, the backup failed: {why}"),
        PurgeOutcome::DropFailed(why) => {
            audit_log::log_failure("purge", &laravel::Error::msg(why));
            "The drop failed. The server's log says why. The deletion stays scheduled.".to_owned()
        }
        _ => CHANGED.to_owned(),
    })
}
