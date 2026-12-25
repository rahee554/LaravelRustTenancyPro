//! What the pages of the dangerous actions share: is it switched on, the target typed again, the
//! code when the last one is old, and the notice that nothing was done.

use super::actions::{Look, form, hidden};
use super::field::{self, Field};
use super::parts::{self, Frame};
use crate::admin_console::auth::fresh_code::{self, Need};
use crate::admin_console::html::Html;
use crate::admin_console::jobs;
use crate::admin_console::params;
use crate::admin_console::routes::PREFIX;
use crate::admin_console::settings::AdminSettings;

/// Shown in the place of a form that the server's switch refuses.
pub(super) const OFF: &str =
    "Switched off on this server. Whoever runs it can set `TENANCY_PRO_ADMIN_DANGEROUS=true`.";

/// What a backup leaves out on this server.
const NO_ROUTINES: &str = "On MySQL and MariaDB, triggers, stored routines and events are not in the backup that is \
     written first (`TENANCY_PRO_BACKUP_ROUTINES` is off on this server).";

/// The sentence about it, when it does. A setting that cannot be read is no promise.
pub(super) fn left_out() -> Option<&'static str> {
    let kept = crate::backups::routines().unwrap_or(false);
    (!kept).then_some(NO_ROUTINES)
}

/// Whether this server allows the dangerous actions.
pub(super) fn is_on() -> bool {
    laravel::config().section::<AdminSettings>().dangerous
}

/// After a POST that found another state than the one it was sent for.
pub(super) fn changed(frame: &Frame<'_>) -> Html {
    if params::get(&frame.arrival.query, "changed").is_none() {
        return Html::default();
    }
    Html::default().raw(
        "<p class=\"message\" role=\"alert\">Nothing was done: something changed after this page \
         was shown. Below is what is there now.</p>",
    )
}

/// A link to a page below the prefix, in a paragraph of its own.
pub(super) fn link(path: &str, words: &'static str) -> Html {
    Html::default()
        .raw("<p><a href=\"")
        .raw(PREFIX)
        .text(path)
        .raw("\">")
        .raw(words)
        .raw("</a></p>")
}

/// A list of sentences.
pub(super) fn list<'a>(lines: impl IntoIterator<Item = &'a str>) -> Html {
    let mut html = Html::default().raw("<ul>");
    for line in lines {
        html = html.raw("<li>").text(line).raw("</li>");
    }
    html.raw("</ul>")
}

/// One dangerous action.
pub(super) struct Danger<'a> {
    /// Where the form goes, below the prefix.
    pub(super) path: &'a str,
    /// What must be typed.
    pub(super) word: &'a str,
    /// The plan's hash.
    pub(super) seen: &'a str,
    /// The action's own fields, before the ones made here.
    pub(super) fields: Html,
    pub(super) button: &'static str,
}

/// The form, or why there is none.
pub(super) fn danger(frame: &Frame<'_>, action: Danger<'_>) -> laravel::Result<Html> {
    if !is_on() {
        return Ok(parts::paragraph(OFF));
    }
    let code = match fresh_code::need(frame.session, frame.arrival.now) {
        Need::Nothing => Html::default(),
        Need::Code => field::code(None),
        Need::SignIn => {
            return Ok(parts::paragraph(
                "You signed in more than five minutes ago. Sign out and in again to do this.",
            ));
        }
    };
    let fields = hidden("request", &jobs::request_key()?)
        .part(hidden("seen", action.seen))
        .part(action.fields)
        .part(typed(action.word))
        .part(code);
    Ok(form(
        frame,
        action.path,
        fields,
        action.button,
        Look::Danger,
    ))
}

/// The sentence that says what to type, and the field for it.
pub(super) fn typed(word: &str) -> Html {
    let field = Field {
        name: "confirm",
        label: "Confirm",
        hint: "Exactly as shown above.",
        attributes: " maxlength=\"80\" autocomplete=\"off\" autocapitalize=\"none\" \
                     spellcheck=\"false\" required",
        value: "",
        error: None,
    };
    Html::default()
        .raw("<p>Type <code>")
        .text(word)
        .raw("</code> to confirm.</p>")
        .part(field.html())
}
