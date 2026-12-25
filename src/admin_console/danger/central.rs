//! The pending migrations of the central database, as the application's backend knows them.

use super::seen;
use crate::admin_console::checker;
use crate::plan::Target;

/// The job's target. No tenant id has a star.
pub(crate) const TARGET: &str = "*central";

pub(crate) struct Plan {
    pub(crate) pending: Vec<String>,
    pub(crate) seen: String,
}

/// `None` when they cannot be read.
pub(crate) async fn plan() -> Option<Plan> {
    let pending = checker::migrations(&Target::Central).await?.pending;
    Some(Plan {
        seen: seen(pending.iter().map(String::as_str)),
        pending,
    })
}
