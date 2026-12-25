//! "Measure sizes": one tenant, or all of them as one item with its own limit on how many run at
//! once. It only reads tenant databases.

use crate::admin_console::{audit_log, central, sizes};

use super::ItemContext;

pub(super) async fn run(ctx: &ItemContext) -> Result<String, String> {
    let whole = ctx.target == sizes::ALL;
    ctx.progress("Measuring.").await;
    let work = async {
        let conn = central()?;
        let ids = if whole {
            sizes::everyone(&conn).await?
        } else {
            vec![ctx.target.clone()]
        };
        sizes::run(&conn, ids, whole, &ctx.stop).await
    };
    let summary = work.await.map_err(|error| {
        audit_log::log_failure("measure sizes", &error);
        "The sizes could not be stored. Look at the server's log.".to_owned()
    })?;
    let words = summary.words();
    if ctx.stop.is_stopped() || !summary.failed.is_empty() {
        Err(words)
    } else {
        Ok(words)
    }
}
