//! The stylesheet, the script and the tab icon, compiled into the crate.
//!
//! The stylesheet begins with two files of the test page, so both have the same colours, type,
//! controls and header, and one place to change them.

use laravel::http::{Response, StatusCode};

use crate::admin_console::respond;

const STYLE: &str = concat!(
    include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/resources/central-console/base.css"
    )),
    include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/resources/central-console/frame.css"
    )),
    include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/resources/admin-console/app.css"
    )),
);
const SCRIPT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/resources/admin-console/app.js"
));

const ICON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/resources/admin-console/mark-light.svg"
));

pub(crate) fn icon(https: bool) -> Response {
    respond::with_body(StatusCode::OK, "image/svg+xml", ICON.to_owned(), https)
}

pub(crate) fn style(https: bool) -> Response {
    let content_type = "text/css; charset=utf-8";
    respond::with_body(StatusCode::OK, content_type, STYLE.to_owned(), https)
}

pub(crate) fn script(https: bool) -> Response {
    let content_type = "text/javascript; charset=utf-8";
    respond::with_body(StatusCode::OK, content_type, SCRIPT.to_owned(), https)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The declarations of the first rule with this selector.
    fn rule(selector: &str) -> Vec<&'static str> {
        let (_, rest) = STYLE.split_once(selector).expect("the rule");
        let (body, _) = rest.split_once('}').expect("its end");
        body.split(';')
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect()
    }

    /// Without a script the system chooses the colours, with it the button does: the same ones.
    #[test]
    fn the_dark_colours_are_the_same_however_they_are_chosen() {
        let chosen = rule(":root[data-theme=\"dark\"] {");
        let system = rule("  :root:not([data-theme]) {");
        assert!(chosen.len() > 20, "{chosen:?}");
        assert_eq!(chosen, system);
    }

    /// The policy allows the console's own files only, and the console serves just these and its tab icon.
    #[test]
    fn the_stylesheet_asks_for_no_other_file() {
        for text in ["@import", "url(", "http:", "https:"] {
            assert!(!STYLE.contains(text), "{text}");
        }
    }
}
