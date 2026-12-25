//! Create a tenant (ADMIN-CONSOLE-010). The target is the new tenant's id.

use super::ItemContext;
use crate::admin_console::new_tenant;

pub(super) async fn run(ctx: &ItemContext) -> Result<String, String> {
    new_tenant::run::run(ctx).await
}
