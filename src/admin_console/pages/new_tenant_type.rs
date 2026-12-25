//! The first question of "New tenant" when the application has types: which one. The answer is in
//! the address, so the form can tick the type's modules without a script.

use super::parts;
use crate::admin_console::html::Html;
use crate::admin_console::module_view;
use crate::admin_console::params;
use crate::admin_console::routes::PREFIX;
use crate::modules::ModuleCatalog;

/// What the address asks for.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Asked {
    /// Show the types to choose from.
    Nothing,
    /// The form for this type; empty for a tenant without one.
    Type(String),
}

pub(super) fn asked(catalog: Option<&ModuleCatalog>, query: &str) -> Asked {
    let Some(catalog) = catalog.filter(|catalog| !catalog.types().is_empty()) else {
        return Asked::Type(String::new());
    };
    match params::get(query, "type") {
        Some(key) if catalog.types().get(&key).is_some() => Asked::Type(key),
        None if params::get(query, "own").is_some() => Asked::Type(String::new()),
        _ => Asked::Nothing,
    }
}

/// One link for each type.
pub(super) fn chooser(catalog: &ModuleCatalog) -> Html {
    let mut html =
        parts::paragraph("What kind of tenant is it? Its type decides its modules.").raw("<ul>");
    for (key, tenant_type) in catalog.types().iter() {
        let modules: Vec<&str> = tenant_type
            .modules()
            .iter()
            .map(|module| catalog.label(module))
            .collect();
        html = html
            .raw("<li><a href=\"")
            .raw(PREFIX)
            .raw("/tenants/new?type=")
            .text(&params::encode(key))
            .raw("\">")
            .text(catalog.types().label(key))
            .raw("</a>");
        if !modules.is_empty() {
            html = html.raw(": ").text(&modules.join(", "));
        }
        html = html.raw("</li>");
    }
    html.raw("<li><a href=\"")
        .raw(PREFIX)
        .raw("/tenants/new?own=1\">No type</a>: choose the modules yourself</li></ul>")
}

/// The type on the form, with the way to another one. Empty for an application without types.
pub(super) async fn chosen(type_key: &str) -> laravel::Result<Html> {
    let Some(modules) = module_view::registered().await? else {
        return Ok(Html::default());
    };
    let types = modules.catalog().types();
    if types.is_empty() {
        return Ok(Html::default());
    }
    let mut html = Html::default().raw("<p>Type: ");
    html = if type_key.is_empty() {
        html.raw("none")
    } else {
        html.text(types.label(type_key))
    };
    Ok(html
        .raw(". <a href=\"")
        .raw(PREFIX)
        .raw("/tenants/new\">Choose another</a></p>")
        .part(super::actions::hidden("tenant_type", type_key)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::module_types::{TenantType, TenantTypes};
    use crate::modules::ModuleSpec;

    #[test]
    fn only_a_type_of_the_application_opens_the_form() {
        let types = TenantTypes::new([("shop", TenantType::new(["sales"]))]).expect("types");
        let sales = ModuleSpec::new("sales").expect("a key");
        let catalog = ModuleCatalog::new([sales]).and_then(|all| all.with_types(types));
        let catalog = catalog.expect("a catalog");
        let ask = |query: &str| asked(Some(&catalog), query);
        assert_eq!(ask("type=shop"), Asked::Type("shop".to_owned()));
        assert_eq!(ask("own=1"), Asked::Type(String::new()));
        for query in [
            "",
            "type=",
            "type=nope",
            "type=%3Cscript%3E",
            "type=nope&own=1",
        ] {
            assert_eq!(ask(query), Asked::Nothing, "{query}");
        }
        assert_eq!(asked(None, "type=shop"), Asked::Type(String::new()));
    }
}
