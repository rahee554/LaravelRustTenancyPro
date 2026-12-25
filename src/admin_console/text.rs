//! Text that is stored or shown: redacted, one line, bounded (ADR-0013 section 9).

use crate::logging::{REDACTED, Redactor};

/// `text` with the redactor's known secrets and the user info of any URL replaced, line breaks and other control characters
/// turned into spaces, cut to `most` characters. Redaction comes first, so a cut cannot leave half
/// a secret. Beyond URLs, the redactor knows only the secrets it was given.
pub(crate) fn safe_text(text: &str, redactor: &Redactor, most: usize) -> String {
    mask_userinfo(&redactor.redact(text))
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
                ' '
            } else {
                c
            }
        })
        .take(most)
        .collect()
}

/// Replaces, in each `scheme://` word, what stands before the last `@` (a user name and
/// password) and what follows `?` (a password may be a query value). The whole word is searched,
/// so a password holding `/`, `#` or `@` is covered too.
fn mask_userinfo(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let (scheme, tail) = rest.split_at(at + 3);
        let (word, after) = tail.split_at(tail.find(char::is_whitespace).unwrap_or(tail.len()));
        out.push_str(scheme);
        mask_word(word, &mut out);
        rest = after;
    }
    out.push_str(rest);
    out
}

fn mask_word(word: &str, out: &mut String) {
    let (at, query) = (word.rfind('@'), word.find('?'));
    // A `?` before the last `@` is either in a password or before a query holding an `@`. Which
    // one cannot be told, so nothing of the word is kept.
    if let (Some(at), Some(query)) = (at, query)
        && query < at
    {
        out.push_str(REDACTED);
        return;
    }
    let kept = match at {
        Some(at) => {
            out.push_str(REDACTED);
            &word[at..]
        }
        None => word,
    };
    match kept.split_once('?') {
        Some((path, _)) => {
            out.push_str(path);
            out.push('?');
            out.push_str(REDACTED);
        }
        None => out.push_str(kept),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secret::Secret;

    #[test]
    fn redacts_before_cutting_and_keeps_one_line() {
        let redactor = Redactor::new([Secret::new("hunter2")]);
        let out = safe_text("a\r\nb\u{2028}c hunter2", &redactor, 500);
        assert_eq!(out, "a  b c [redacted]");
        assert!(!safe_text("xx hunter2", &redactor, 7).contains("hun"));
        let long = "x".repeat(600);
        assert_eq!(safe_text(&long, &redactor, 500).len(), 500);
    }

    #[test]
    fn masks_the_user_and_password_of_urls() {
        let redactor = Redactor::default();
        let out = safe_text(
            "mysql://root:p@ss/w#rd@db:3306/x and redis://:hunter2@cache failed",
            &redactor,
            500,
        );
        assert_eq!(
            out,
            "mysql://[redacted]@db:3306/x and redis://[redacted]@cache failed"
        );
        for (input, masked) in [
            (
                "postgres://db/central?user=app&password=hunter2 gone",
                "postgres://db/central?[redacted] gone",
            ),
            (
                "pg://u:hunter2@db/x?sslkey=abc",
                "pg://[redacted]@db/x?[redacted]",
            ),
            ("pg://db/x?password=hun@ter2", "pg://[redacted]"),
            ("pg://u:hun?ter2@db/x", "pg://[redacted]"),
        ] {
            assert_eq!(safe_text(input, &redactor, 500), masked, "{input}");
        }
        let plain = "see https://example.com/a and mail admin@example.com";
        assert_eq!(safe_text(plain, &redactor, 500), plain);
    }
}
