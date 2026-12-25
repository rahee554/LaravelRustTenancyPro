//! A small HTML builder: markup is written in the source, everything else is escaped.

use laravel_core::html::escape_into;

/// Opens a table row that needs attention; see `parts::marked_row`.
pub(crate) const MARKED_ROW: &str = "<tr class=\"attention\">";

/// A page or a piece of one.
#[derive(Debug, Default)]
pub(crate) struct Html(String);

impl Html {
    /// Markup from the source code. It takes `&'static str`, so a value read at run time cannot
    /// reach it by mistake.
    pub(crate) fn raw(mut self, markup: &'static str) -> Self {
        self.0.push_str(markup);
        self
    }

    /// Text, or the content of a quoted attribute. Always escaped.
    pub(crate) fn text(mut self, text: &str) -> Self {
        escape_into(text, &mut self.0);
        self
    }

    /// Another piece built by this builder.
    pub(crate) fn part(mut self, part: Self) -> Self {
        self.0.push_str(&part.0);
        self
    }

    /// Names each table cell after its column. On a phone a row is shown as a list, and the
    /// stylesheet puts this name beside each value. The roles keep it a table for a screen reader.
    /// Text cannot be mistaken for a cell, because it is escaped. A table inside a cell was
    /// labelled when it was made, so only this table's own cells are left.
    pub(crate) fn label_cells(self, columns: &[&'static str]) -> Self {
        let mut out = String::with_capacity(self.0.len() * 2);
        let mut names = columns.iter();
        let mut rest = self.0.as_str();
        while let Some(at) = rest.find("<t") {
            out.push_str(&rest[..at]);
            rest = &rest[at..];
            if let Some(after) = rest.strip_prefix("<tr>") {
                names = columns.iter();
                out.push_str("<tr role=\"row\">");
                rest = after;
            } else if let Some(after) = rest.strip_prefix(MARKED_ROW) {
                names = columns.iter();
                out.push_str("<tr class=\"attention\" role=\"row\">");
                rest = after;
            } else if let Some(after) = rest.strip_prefix("<td>") {
                out.push_str("<td role=\"cell\" data-label=\"");
                out.push_str(names.next().unwrap_or(&""));
                out.push_str("\">");
                rest = after;
            } else {
                out.push_str("<t");
                rest = &rest[2..];
            }
        }
        out.push_str(rest);
        Self(out)
    }

    pub(crate) fn into_string(self) -> String {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_are_named_after_their_column_and_text_is_no_cell() {
        let rows = Html::default()
            .raw("<tr><td><b>a</b></td><td>")
            .text("<td>")
            .raw("</td></tr>")
            .raw(MARKED_ROW)
            .raw("<td>c</td><td></td></tr>")
            .label_cells(&["One", "Two"])
            .into_string();
        let cell = |name: &str| format!("<td role=\"cell\" data-label=\"{name}\">");
        assert_eq!(rows.matches(&cell("One")).count(), 2, "{rows}");
        assert_eq!(rows.matches(&cell("Two")).count(), 2, "{rows}");
        assert!(rows.contains("&lt;td&gt;") && rows.contains("<b>a</b>"));
        // Doing it again changes nothing, so a table inside a cell stays as it is.
        let again = Html(rows.clone()).label_cells(&["Other"]).into_string();
        assert_eq!(again, rows);
    }

    #[test]
    fn hostile_text_is_escaped_in_content_and_attributes() {
        let page = Html::default()
            .raw("<p title=\"")
            .text("\"><script>a()</script>&'")
            .raw("\">")
            .into_string();
        assert!(!page.contains("<script>"), "{page}");
        assert!(!page.contains("\"><"), "{page}");
        assert!(
            page.contains("&lt;script&gt;") && page.contains("&amp;"),
            "{page}"
        );
    }
}
