//! The way to the page of the tenant's deletion, for owners.

use super::actions::{Subject, careful_group};
use super::confirm;
use crate::admin_console::html::Html;
use crate::admin_console::params;
use crate::admin_console::role::AdminRole;

pub(super) fn part(subject: &Subject<'_>) -> laravel::Result<Html> {
    if subject.frame.role < AdminRole::Owner {
        return Ok(Html::default());
    }
    let path = format!("/tenants/{}/deletion", params::encode(&subject.tenant.id));
    let says = "Schedule the deletion of this tenant after some days, or cancel it.";
    let link = confirm::link(&path, "Schedule or cancel");
    Ok(careful_group("deletion", "Delete", says, link))
}
