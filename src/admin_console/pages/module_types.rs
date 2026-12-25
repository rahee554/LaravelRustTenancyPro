//! The types of tenant on `/modules`, and the way back to the rules of the module file.

use super::actions::{Look, form, hidden};
use super::modules::words;
use super::parts::{self, Frame};
use crate::admin_console::html::Html;
use crate::admin_console::jobs;
use crate::admin_console::module_view::{Registered, Usage};
use crate::module_rules::Start;
use crate::module_types::{compare, given};
use crate::modules::CORE;

/// Every type with its modules, how many tenants have it, and how many lack one of its modules.
/// Empty for an application without types.
pub(super) async fn section(modules: &Registered, usage: &Usage) -> laravel::Result<Html> {
    let catalog = modules.catalog();
    if catalog.types().is_empty() {
        return Ok(Html::default());
    }
    let failed = |error: &dyn std::fmt::Display| laravel::Error::msg(error.to_string());
    let profiles = modules
        .store
        .profiles()
        .await
        .map_err(|error| failed(&error))?;
    let mut rows = Html::default();
    for (key, _) in catalog.types().iter() {
        let (mut tenants, mut behind) = (0_usize, Some(0_usize));
        // Only tenants that exist: a row may outlive its tenant.
        for (id, _) in &usage.tenants {
            let Some(profile) = profiles
                .get(id)
                .filter(|p| p.type_key.as_deref() == Some(key))
            else {
                continue;
            };
            tenants += 1;
            behind = match (behind, usage.modules_of(id)) {
                (Some(count), Some(stored)) => {
                    let view = compare(catalog, &modules.rules, profile, &stored)
                        .map_err(|error| failed(&error))?;
                    Some(count + usize::from(!view.missing.is_empty()))
                }
                _ => None,
            };
        }
        let names: Vec<String> = given(catalog, key)
            .map_err(|error| failed(&error))?
            .iter()
            .map(|module| catalog.label(module).to_owned())
            .collect();
        rows = rows.part(parts::row([
            parts::text(catalog.types().label(key)),
            if names.is_empty() {
                parts::quiet("only what every tenant has")
            } else {
                parts::text(&names.join(", "))
            },
            parts::text(&tenants.to_string()),
            behind.map_or_else(
                || parts::quiet("not known"),
                |count| parts::text(&count.to_string()),
            ),
        ]));
    }
    Ok(parts::heading("Types of tenant")
        .part(parts::paragraph(
            "Types come from the module file. \"Missing something\" counts tenants that lack a \
             module of their type: `tenant:module:plan` lists them.",
        ))
        .part(parts::table(
            "Types of tenant",
            &["Type", "Modules", "Tenants", "Missing something"],
            rows,
        )))
}

/// The rule the module file states, when another one was saved here.
fn file_says(modules: &Registered, module: &str) -> Option<Start> {
    let own = modules.catalog().own_rules()?.start(module);
    (own != modules.rules.start(module)).then_some(own)
}

/// Words behind a rule that was changed here.
pub(super) fn changed(modules: &Registered, module: &str) -> Html {
    file_says(modules, module).map_or_else(Html::default, |own| {
        parts::quiet(&format!(" (changed here; the file says: {})", words(own)))
    })
}

/// The button that takes every rule from the file again. Empty while none was changed.
pub(super) fn way_back(frame: &Frame<'_>, modules: &Registered) -> laravel::Result<Html> {
    let catalog = modules.catalog();
    let Some(own) = catalog.own_rules() else {
        return Ok(Html::default());
    };
    let keys = || catalog.keys().filter(|key| *key != CORE);
    if !keys().any(|key| file_says(modules, key).is_some()) {
        return Ok(Html::default());
    }
    let mut fields = hidden("request", &jobs::request_key()?)
        .part(hidden("revision", &modules.revision.to_string()));
    for key in keys() {
        fields = fields
            .raw("<input type=\"hidden\" name=\"rules[")
            .text(key)
            .raw("]\" value=\"")
            .raw(own.start(key).as_str())
            .raw("\">");
    }
    Ok(
        parts::paragraph("Some rules were changed here and no longer follow the module file.")
            .part(form(
                frame,
                "/modules/rules",
                fields,
                "Use the file's rules",
                Look::Plain,
            )),
    )
}
