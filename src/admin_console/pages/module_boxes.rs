//! The module tick boxes of the "New tenant" form.

use crate::admin_console::html::Html;
use crate::admin_console::module_view;
use crate::modules::CORE;

/// `chosen` is what was sent before; without it the rules decide what is ticked.
pub(super) async fn html(chosen: Option<&[String]>) -> laravel::Result<Html> {
    let Some(modules) = module_view::registered().await? else {
        return Ok(Html::default());
    };
    let ticked = modules
        .rules
        .preselected(modules.catalog())
        .map_err(|error| laravel::Error::msg(error.to_string()))?;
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
        html = html.raw("> ").text(key);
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
