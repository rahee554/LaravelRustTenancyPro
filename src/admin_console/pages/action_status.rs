//! Suspend an active tenant, or activate one that is not active.

use super::actions::{Look, Subject, careful_group, form, group, hidden, line_form};
use crate::admin_console::html::Html;

fn path(subject: &Subject<'_>) -> String {
    format!("/tenants/{}/status", subject.tenant.id)
}

pub(super) fn activate(subject: &Subject<'_>) -> laravel::Result<Html> {
    if subject.tenant.status == "active" {
        return Ok(Html::default());
    }
    let fields = hidden("to", "active");
    let button = line_form(
        subject.frame,
        &path(subject),
        fields,
        "Activate",
        Look::Plain,
    );
    let says = "Serves this tenant to visitors again.";
    Ok(group("Activate", says, button))
}

pub(super) fn suspend(subject: &Subject<'_>) -> laravel::Result<Html> {
    if subject.tenant.status != "active" {
        return Ok(Html::default());
    }
    let fields = hidden("to", "suspended").part(Html::default().raw(
        "<label>Reason <input type=\"text\" name=\"reason\" maxlength=\"500\" required></label>\
         <label class=\"tick\"><input type=\"checkbox\" name=\"visible\" value=\"1\"> \
         Show the reason to visitors</label>",
    ));
    let button = form(
        subject.frame,
        &path(subject),
        fields,
        "Suspend",
        Look::Danger,
    );
    let says = "Visitors are turned away until somebody activates this tenant.";
    Ok(careful_group("suspend", "Suspend", says, button))
}
