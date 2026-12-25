//! The pages' styles and scripts are part of the program, and the Content-Security-Policy names
//! them by hash. A checkout that turns their line ends into CRLF would change the bytes, so
//! `.gitattributes` keeps them as they are.

use std::path::{Path, PathBuf};

/// Kinds of files below `resources` that are text. Another kind has to be added here, and to
/// `.gitattributes` when it is text.
const TEXT: [&str; 4] = ["css", "js", "html", "svg"];

fn files(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).expect("a folder") {
        let path = entry.expect("an entry").path();
        if path.is_dir() {
            files(&path, found);
        } else {
            found.push(path);
        }
    }
}

#[test]
fn embedded_text_files_keep_their_line_ends_on_every_system() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let rules = std::fs::read_to_string(root.join(".gitattributes")).expect(".gitattributes");
    let rules: Vec<&str> = rules.lines().map(str::trim).collect();
    for kind in TEXT {
        let rule = format!("resources/**/*.{kind} text eol=lf");
        assert!(rules.contains(&rule.as_str()), "{rule}");
    }
    let mut found = Vec::new();
    files(&root.join("resources"), &mut found);
    assert!(!found.is_empty());
    for file in found {
        let kind = file.extension().and_then(|kind| kind.to_str());
        assert!(kind.is_some_and(|kind| TEXT.contains(&kind)), "{file:?}");
        let bytes = std::fs::read(&file).expect("reads");
        assert!(!bytes.contains(&b'\r'), "{file:?} has CRLF line ends");
    }
}
