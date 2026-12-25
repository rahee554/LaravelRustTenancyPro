//! The type of one tenant on its Modules page: what it has more and less than the type, and the
//! plan of another type before it is stored.

use super::actions::{Look, form, hidden};
use super::parts::{self, Frame};
use crate::admin_console::html::Html;
use crate::admin_console::module_view::Registered;
use crate::admin_console::params;
use crate::admin_console::role::AdminRole;
use crate::admin_console::routes::PREFIX;
use crate::module_types::{TenantProfile, TypeView, compare};
use crate::modules::ModuleCatalog;

/// Keys as people read them.
fn names(catalog: &ModuleCatalog, keys: &[String]) -> String {
    if keys.is_empty() {
        return "nothing".to_owned();
    }
    let labels: Vec<&str> = keys.iter().map(|key| catalog.label(key)).collect();
    labels.join(", ")
}

/// What stays off and why, one sentence each.
fn left_off(catalog: &ModuleCatalog, view: &TypeView) -> Html {
    let mut html = Html::default();
    for (key, why) in &view.left_off {
        let label = catalog.label(key);
        html = html.part(parts::paragraph(&if key == why {
            format!("Exception: {label} is turned off for this tenant.")
        } else {
            format!(
                "Exception: {label} stays off, because it needs {}, which is turned off for this \
                 tenant.",
                catalog.label(why)
            )
        }));
    }
    html
}

/// The form that stores a type. It carries what the page said it turns on.
fn store(
    frame: &Frame<'_>,
    id: &str,
    key: &str,
    view: &TypeView,
    button: &'static str,
    look: Look,
) -> Html {
    let fields = hidden("type", key).part(hidden("adds", &view.missing.join(",")));
    form(
        frame,
        &format!("/tenants/{id}/modules/type"),
        fields,
        button,
        look,
    )
}

/// Empty for an application without types.
pub(super) fn section(
    frame: &Frame<'_>,
    id: &str,
    modules: &Registered,
    profile: &TenantProfile,
    stored: &[String],
) -> laravel::Result<Html> {
    let catalog = modules.catalog();
    if catalog.types().is_empty() && profile.type_key.is_none() {
        return Ok(Html::default());
    }
    let failed = |error: crate::module_rules::Refusal| laravel::Error::msg(error.to_string());
    let look = |key: Option<&str>| {
        let wanted = TenantProfile {
            type_key: key.map(str::to_owned),
            off: profile.off.clone(),
        };
        compare(catalog, &modules.rules, &wanted, stored).map_err(failed)
    };
    let operator = frame.role >= AdminRole::Operator;
    let mut html = parts::heading("Type");
    let known = profile
        .type_key
        .as_deref()
        .filter(|key| catalog.types().get(key).is_some());
    html = match (&profile.type_key, known) {
        (_, Some(key)) => {
            let view = look(Some(key))?;
            let mut html = html.part(parts::paragraph(&format!(
                "This tenant is of the type {}.",
                catalog.types().label(key)
            )));
            if !view.extra.is_empty() {
                html = html.part(parts::paragraph(&format!(
                    "Exception: more than its type: {}.",
                    names(catalog, &view.extra)
                )));
            }
            html = html.part(left_off(catalog, &view));
            if !view.missing.is_empty() {
                html = html.part(parts::paragraph(&format!(
                    "Its type gives it more than it has: {}.",
                    names(catalog, &view.missing)
                )));
                // Nothing is turned on beside a module the code lost.
                if operator && view.gone.is_empty() {
                    html = html.part(store(
                        frame,
                        id,
                        key,
                        &view,
                        "Turn on what is missing",
                        Look::Plain,
                    ));
                }
            }
            html
        }
        (Some(key), None) => html.part(parts::paragraph(&format!(
            "This tenant is of the type {}, which the application no longer has. It keeps its \
             modules. Choose another type.",
            key.replace('`', "")
        ))),
        (None, _) => html.part(parts::paragraph(
            "This tenant has no type. Its modules are the ones below.",
        )),
    };
    if !operator {
        return Ok(html);
    }
    let asked = params::get(&frame.arrival.query, "type");
    let asked = asked
        .as_deref()
        .filter(|key| catalog.types().get(key).is_some() && known != Some(*key));
    let Some(key) = asked else {
        return Ok(html.part(others(id, catalog, known)));
    };
    let view = look(Some(key))?;
    html = html
        .part(parts::paragraph(&format!(
            "Change the type to {}? It turns on: {}. It turns nothing off and drops no table or \
             column.",
            catalog.types().label(key),
            names(catalog, &view.missing)
        )))
        .part(left_off(catalog, &view));
    if !view.extra.is_empty() {
        html = html.part(parts::paragraph(&format!(
            "Stays on, although the new type does not have it: {}.",
            names(catalog, &view.extra)
        )));
    }
    if !view.gone.is_empty() {
        return Ok(html.part(parts::paragraph(
            "First turn off the module that the code no longer has, below.",
        )));
    }
    let cancel = Html::default()
        .raw("<p><a href=\"")
        .raw(PREFIX)
        .raw("/tenants/")
        .text(&params::encode(id))
        .raw("/modules\">Keep the type</a></p>");
    Ok(html
        .part(store(frame, id, key, &view, "Change type", Look::Main))
        .part(cancel))
}

/// A link to the plan of each other type.
fn others(id: &str, catalog: &ModuleCatalog, now: Option<&str>) -> Html {
    let mut html = Html::default().raw("<p>");
    let mut first = true;
    for (key, _) in catalog.types().iter().filter(|(key, _)| Some(*key) != now) {
        html = html
            .raw(if first { "See the plan for: " } else { ", " })
            .raw("<a href=\"")
            .raw(PREFIX)
            .raw("/tenants/")
            .text(&params::encode(id))
            .raw("/modules?type=")
            .text(&params::encode(key))
            .raw("\">")
            .text(catalog.types().label(key))
            .raw("</a>");
        first = false;
    }
    if first {
        Html::default()
    } else {
        html.raw("</p>")
    }
}
