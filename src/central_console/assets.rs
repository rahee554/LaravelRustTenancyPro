//! The page's own files, compiled into the binary: nothing is read from disk and nothing comes
//! from another server.

const CSS: &str = "text/css; charset=utf-8";
const JS: &str = "text/javascript; charset=utf-8";

macro_rules! asset {
    ($folder:literal, $file:literal, $kind:expr) => {
        (
            $file,
            include_str!(concat!("../../resources/", $folder, "/", $file)),
            $kind,
        )
    };
}

/// Name, contents and content type of every file. One list for both pages.
const FILES: [(&str, &str, &str); 19] = [
    asset!("central-console", "base.css", CSS),
    asset!("central-console", "console.css", CSS),
    asset!("central-console", "frame.css", CSS),
    asset!("central-console", "theme.js", JS),
    asset!("central-console", "core.js", JS),
    asset!("central-console", "tests.js", JS),
    asset!("central-console", "board.js", JS),
    asset!("central-console", "inspector.js", JS),
    asset!("central-console", "charts.js", JS),
    asset!("central-console", "load.js", JS),
    asset!("central-console", "matrix.js", JS),
    asset!("central-console", "compare.js", JS),
    asset!("central-console", "flow.js", JS),
    asset!("central-console", "operations.js", JS),
    asset!("central-console", "rows.js", JS),
    asset!("central-console", "boot.js", JS),
    asset!("tenant-console", "tenant.css", CSS),
    asset!("tenant-console", "tenant.js", JS),
    asset!("admin-console", "mark-light.svg", "image/svg+xml"),
];

/// The file of this name and its content type.
pub(super) fn find(name: &str) -> Option<(&'static str, &'static str)> {
    FILES
        .iter()
        .find(|(file, _, _)| *file == name)
        .map(|(_, body, kind)| (*body, *kind))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::central_console::{PAGE, PAGE_SCRIPTS, TENANT_PAGE, TENANT_PAGE_SCRIPTS};

    /// The pages may only load the console's own files, and the console's policy allows no inline
    /// script and no inline style.
    #[test]
    fn the_files_name_no_other_server_and_carry_nothing_inline() {
        for text in FILES
            .iter()
            .map(|(_, body, _)| *body)
            .chain([PAGE, TENANT_PAGE])
        {
            for link in ["https://", "http://", "src=\"//", "@import", "url(//"] {
                let found: Vec<&str> = text
                    .lines()
                    .filter(|line| line.contains(link) && !line.contains("www.w3.org"))
                    .collect();
                assert!(found.is_empty(), "{link}: {found:?}");
            }
            for inline in [
                "<script",
                "<style",
                " style=",
                " onclick=",
                " onload=",
                "data:,",
            ] {
                assert!(!text.contains(inline), "{inline}");
            }
        }
    }

    #[test]
    fn every_file_a_page_asks_for_is_served() {
        for scripts in [PAGE_SCRIPTS, TENANT_PAGE_SCRIPTS] {
            assert!(scripts.contains(&"core.js"));
            for name in scripts {
                assert!(find(name).is_some(), "{name}");
            }
        }
        assert!(find("nothing.js").is_none() && find("../Cargo.toml").is_none());
    }

    /// The pages get their addresses from the document, never from their own text.
    #[test]
    fn no_file_holds_an_address_of_the_console() {
        for (name, body, _) in FILES {
            assert!(!body.contains("tenancy-pro/"), "{name}");
        }
    }
}
