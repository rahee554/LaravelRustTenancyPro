//! Maintenance on (with the message visitors read) or off.

use super::actions::{Look, Subject, group, hidden, line_form};
use crate::admin_console::html::Html;

pub(super) fn part(subject: &Subject<'_>) -> laravel::Result<Html> {
    let path = format!("/tenants/{}/maintenance", subject.tenant.id);
    let message = |current: &str| {
        Html::default()
            .raw(
                "<label>Message for visitors (optional) \
                 <input type=\"text\" name=\"message\" maxlength=\"500\" value=\"",
            )
            .text(current)
            .raw("\"></label>")
    };
    let on = |current: &str, button: &'static str| {
        let fields = hidden("state", "on").part(message(current));
        line_form(subject.frame, &path, fields, button, Look::Plain)
    };
    let forms = match &subject.maintenance {
        Some(current) => {
            let current = current.as_deref().unwrap_or_default();
            let off = hidden("state", "off");
            on(current, "Change message").part(line_form(
                subject.frame,
                &path,
                off,
                "End maintenance",
                Look::Plain,
            ))
        }
        None => on("", "Start maintenance"),
    };
    let says = "Every address of the tenant leads to a maintenance page with your message. No data \
                changes.";
    Ok(group("Maintenance", says, forms))
}
