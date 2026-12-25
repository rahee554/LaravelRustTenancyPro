//! Migrate, then add the default data, as one job.

use super::{ItemContext, migrate, seed};

pub(super) async fn run(ctx: &ItemContext) -> Result<String, String> {
    let migrated = migrate::run(ctx).await?;
    if ctx.stop.is_stopped() {
        return Err(format!("{migrated} Cancelled before the default data."));
    }
    match seed::run(ctx).await {
        Ok(seeded) => Ok(format!("{migrated} {seeded}")),
        Err(why) => Err(format!("{migrated} {why}")),
    }
}
