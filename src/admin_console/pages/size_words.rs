//! How the size pages show a figure.

use crate::admin_console::format;
use crate::admin_console::html::Html;

/// The engine a stored name stands for.
pub(super) fn engine(stored: Option<&str>) -> &'static str {
    match stored {
        Some("mysql") => "MySQL",
        Some("mariadb") => "MariaDB",
        Some("pgsql") => "PostgreSQL",
        Some("sqlite") => "SQLite",
        _ => "not known",
    }
}

/// MySQL and MariaDB report statistics that can be old.
pub(super) fn is_estimate(stored: Option<&str>) -> bool {
    matches!(stored, Some("mysql" | "mariadb"))
}

/// `3.4 MB`, or `3.4 MB (estimate)`.
pub(super) fn size(bytes: Option<i64>, engine: Option<&str>) -> String {
    let mut words = format::size(bytes);
    if bytes.is_some() && is_estimate(engine) {
        words.push_str(" (estimate)");
    }
    words
}

/// A bar of `value` against `largest`. The figure beside it says the same in words.
pub(super) fn bar(value: i64, largest: i64) -> Html {
    let largest = largest.max(1);
    let value = value.clamp(0, largest);
    Html::default()
        .raw("<meter min=\"0\" max=\"")
        .text(&largest.to_string())
        .raw("\" value=\"")
        .text(&value.to_string())
        .raw("\" aria-label=\"share of the largest\">")
        .text(&format!("{value} of {largest} bytes"))
        .raw("</meter>")
}
