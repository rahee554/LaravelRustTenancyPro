//! A labelled text field with its hint and, when it was refused, why.

use crate::admin_console::html::Html;

pub(super) struct Field<'a> {
    /// Also the control's id, so once on a page.
    pub(super) name: &'static str,
    pub(super) label: &'static str,
    pub(super) hint: &'static str,
    /// More attributes, each after a space.
    pub(super) attributes: &'static str,
    pub(super) value: &'a str,
    pub(super) error: Option<&'a str>,
}

impl Field<'_> {
    pub(super) fn html(&self) -> Html {
        Html::default()
            .raw("<div class=\"field\"><label for=\"")
            .raw(self.name)
            .raw("\">")
            .raw(self.label)
            .raw("</label><input type=\"text\" id=\"")
            .raw(self.name)
            .raw("\" name=\"")
            .raw(self.name)
            .raw("\" value=\"")
            .text(self.value)
            .raw("\"")
            .raw(self.attributes)
            .part(described(self.name, self.error))
            .raw(">")
            .part(hint(self.name, self.hint))
            .part(problem(self.name, self.error))
            .raw("</div>")
    }
}

/// The field for a one-time code, shown when `fresh_code::need` says so.
pub(super) fn code(error: Option<&str>) -> Html {
    let code = Field {
        name: "code",
        label: "6-digit code",
        hint: "From your authenticator app.",
        attributes: " inputmode=\"numeric\" autocomplete=\"one-time-code\" \
                     pattern=\"[0-9]{6}\" maxlength=\"6\" required",
        value: "",
        error,
    };
    code.html()
}

/// Ties a control to its hint and its error.
pub(super) fn described(name: &'static str, error: Option<&str>) -> Html {
    let html = Html::default()
        .raw(" aria-describedby=\"")
        .raw(name)
        .raw("-hint");
    if error.is_none() {
        return html.raw("\"");
    }
    html.raw(" ")
        .raw(name)
        .raw("-error\" aria-invalid=\"true\"")
}

pub(super) fn hint(name: &'static str, words: &'static str) -> Html {
    Html::default()
        .raw("<span class=\"hint\" id=\"")
        .raw(name)
        .raw("-hint\">")
        .raw(words)
        .raw("</span>")
}

pub(super) fn problem(name: &'static str, error: Option<&str>) -> Html {
    let Some(error) = error else {
        return Html::default();
    };
    Html::default()
        .raw("<span class=\"field-error\" id=\"")
        .raw(name)
        .raw("-error\">")
        .text(error)
        .raw("</span>")
}
