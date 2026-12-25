//! The homepage form. It works without script: every button posts, and a refused or added section
//! comes back with every typed character.

use super::actions::hidden;
use super::parts::{self, Frame};
use crate::admin_console::html::Html;
use crate::admin_console::params;
use crate::admin_console::routes::PREFIX;
use crate::site::{Draft, MAX_SECTIONS, Record, Slot};

/// What the form holds.
pub(crate) struct Shown {
    pub(crate) draft: Draft,
    /// The revision the text is based on.
    pub(crate) revision: u64,
    pub(crate) problems: Vec<(Slot, String)>,
}

impl Shown {
    pub(crate) fn stored(record: &Record) -> Self {
        Self {
            draft: record.draft.clone(),
            revision: record.revision,
            problems: Vec::new(),
        }
    }

    fn problem(&self, slot: Slot) -> Option<&str> {
        let found = self.problems.iter().find(|(at, _)| *at == slot);
        found.map(|(_, words)| words.as_str())
    }
}

fn label(name: &str, words: &str) -> Html {
    Html::default()
        .raw("<label for=\"")
        .text(name)
        .raw("\">")
        .text(words)
        .raw("</label>")
}

/// The id and what ties the control to its error.
fn marked(id: &str, error: Option<&str>) -> Html {
    let html = Html::default().raw(" id=\"").text(id).raw("\"");
    if error.is_none() {
        return html;
    }
    html.raw(" aria-invalid=\"true\" aria-describedby=\"")
        .text(id)
        .raw("-error\"")
}

fn problem(id: &str, error: Option<&str>) -> Html {
    let Some(error) = error else {
        return Html::default();
    };
    Html::default()
        .raw("<span class=\"field-error\" id=\"")
        .text(id)
        .raw("-error\">")
        .text(error)
        .raw("</span>")
}

fn input(id: &str, name: &'static str, words: &str, value: &str, error: Option<&str>) -> Html {
    label(id, words)
        .raw("<input type=\"text\" name=\"")
        .raw(name)
        .raw("\" value=\"")
        .text(value)
        .raw("\" autocomplete=\"off\"")
        .part(marked(id, error))
        .raw(">")
        .part(problem(id, error))
}

pub(super) fn form(frame: &Frame<'_>, id: &str, shown: &Shown) -> Html {
    let draft = &shown.draft;
    let mut html = Html::default()
        .raw("<div class=\"fields\"><form method=\"post\" action=\"")
        .raw(PREFIX)
        .raw("/tenants/")
        .text(&params::encode(id))
        .raw("/homepage\">")
        .part(hidden("csrf", frame.session.csrf.expose()))
        .part(hidden("revision", &shown.revision.to_string()))
        // Enter in a text field presses a form's first button: that must be Save.
        .raw("<button type=\"submit\" name=\"action\" value=\"save\" hidden></button>");
    for (slot, name, words, value) in [
        (Slot::Title, "title", "Title", &draft.title),
        (
            Slot::Primary,
            "primary",
            "Heading colour (#rgb or #rrggbb)",
            &draft.primary,
        ),
        (
            Slot::Background,
            "background",
            "Background colour (#rgb or #rrggbb)",
            &draft.background,
        ),
        (
            Slot::Logo,
            "logo",
            "Logo: a path in the tenant's files, such as brand/logo.png (optional)",
            &draft.logo,
        ),
    ] {
        html = html.part(input(name, name, words, value, shown.problem(slot)));
    }
    for (n, section) in draft.sections.iter().enumerate() {
        let number = n + 1;
        let (heading, body) = (format!("heading-{n}"), format!("body-{n}"));
        let error = shown.problem(Slot::Body(n));
        html = html
            .raw("<fieldset><legend>Section ")
            .text(&number.to_string())
            .raw("</legend>")
            .part(input(
                &heading,
                "heading[]",
                "Heading",
                &section.heading,
                shown.problem(Slot::Heading(n)),
            ))
            .part(label(&body, "Text"))
            .raw("<textarea name=\"body[]\" rows=\"5\"")
            .part(marked(&body, error))
            // The parser drops one line break right after the tag.
            .raw(">\n")
            .text(&section.body)
            .raw("</textarea>")
            .part(problem(&body, error))
            .raw("<p><button type=\"submit\" name=\"action\" value=\"remove-")
            .text(&n.to_string())
            .raw("\" formnovalidate>Remove section ")
            .text(&number.to_string())
            .raw("</button></p></fieldset>");
    }
    html = html.part(problem("sections", shown.problem(Slot::Sections)));
    html = html.raw("<p><button type=\"submit\" class=\"primary\" name=\"action\" value=\"save\">Save</button> ");
    if draft.sections.len() < MAX_SECTIONS {
        html =
            html.raw("<button type=\"submit\" name=\"action\" value=\"add\">Add section</button> ");
    }
    html.raw(
        "<button type=\"submit\" name=\"action\" value=\"preview\" formtarget=\"_blank\">\
         Preview in a new tab</button></p></form></div>",
    )
    .part(parts::paragraph(
        "The preview shows what is typed, without saving it and without the logo.",
    ))
}

/// The page as text, for viewers and for comparing after a conflict.
pub(crate) fn summary(draft: &Draft) -> Html {
    let mut html = Html::default().raw("<dl>");
    for (term, value) in [
        ("Title", &draft.title),
        ("Heading colour", &draft.primary),
        ("Background colour", &draft.background),
        ("Logo", &draft.logo),
    ] {
        html = html
            .raw("<dt>")
            .raw(term)
            .raw("</dt><dd>")
            .text(value)
            .raw("</dd>");
    }
    for section in &draft.sections {
        html = html
            .raw("<dt>Section: ")
            .text(&section.heading)
            .raw("</dt><dd>")
            .text(&section.body)
            .raw("</dd>");
    }
    html.raw("</dl>")
}
