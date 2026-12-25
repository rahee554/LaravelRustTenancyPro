//! What a job kind is given for one item.

use crate::admin_console::store::jobs as store;
use crate::admin_console::text::safe_text;
use crate::admin_console::{audit_log, central};
use crate::logging::Redactor;
use crate::ops::backup::StopFlag;

use super::Options;

/// Longest message of an item, the column's size.
pub(crate) const MESSAGE_LIMIT: usize = 500;

#[derive(Debug)]
pub(crate) struct ItemContext {
    pub(crate) job_id: String,
    pub(crate) position: i32,
    /// The tenant id.
    pub(crate) target: String,
    /// The operator who started the job.
    pub(crate) actor: String,
    pub(crate) options: Options,
    /// Set when the operator cancels.
    pub(crate) stop: StopFlag,
}

impl ItemContext {
    /// Says what the item is doing now. A failure to store it is logged and nothing more.
    pub(crate) async fn progress(&self, text: &str) {
        let text = safe(text);
        let stored =
            async { store::progress(&central()?, &self.job_id, self.position, &text).await };
        if let Err(error) = stored.await {
            audit_log::log_failure("job progress", &error);
        }
    }
}

/// `text` fit to store and show: redacted, one line, cut to the column.
pub(crate) fn safe(text: &str) -> String {
    safe_text(text, &Redactor::default(), MESSAGE_LIMIT)
}
