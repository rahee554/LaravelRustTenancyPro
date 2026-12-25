//! The module tick boxes of the "New tenant" form.

use crate::admin_console::html::Html;
use crate::admin_console::module_view;
use crate::module_types::given;
use crate::modules::CORE;

/// `chosen` is what was sent before; without it the type decides what is ticked, and the rules for a
/// tenant without a type (`type_key` is empty).
pub(super) async fn html(chosen: Option<&[String]>, type_key: &str) -> laravel::Result<Html> {
    let Some(modules) = module_view::registered().await? else {
        return Ok(Html::default());
    };
    let ticked = if type_key.is_empty() {
        let ticked = modules.rules.preselected(modules.catalog());
        ticked.map_err(|error| laravel::Error::msg(error.to_string()))?
    } else {
        given(modules.catalog(), type_key)
            .map_err(|error| laravel::Error::msg(error.to_string()))?
    };
    let ticked = chosen.unwrap_or(&ticked);
    let mut html = Html::default().raw(
        "<fieldset><legend>Modules</legend>\
         <input type=\"hidden\" name=\"choose_modules\" value=\"1\">",
    );
    for key in modules.catalog().keys().filter(|key| *key != CORE) {
        let everyone = modules.for_everyone(key);
        html = html
            .raw("<label class=\"tick\"><input type=\"checkbox\" name=\"modules[]\" value=\"")
            .text(key)
            .raw("\"");
        if everyone || ticked.iter().any(|chosen| chosen == key) {
            html = html.raw(" checked");
        }
        if everyone {
            html = html.raw(" disabled");
        }
        html = html.raw("> ").text(modules.catalog().label(key));
        let needs = modules.needs(key);
        if !needs.is_empty() {
            html = html
                .raw(" (also turns on ")
                .text(&needs.join(", "))
                .raw(")");
        }
        if everyone {
            html = html.raw(" (every tenant)");
        }
        html = html.raw("</label>");
    }
    Ok(html.raw("</fieldset>"))
}
