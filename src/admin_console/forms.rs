//! Fields of a posted form. The body is read by [`form`](super::auth::csrf::form): URL-encoded,
//! with a `Content-Length`, at most 16 KiB.

/// Why a line of text is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    TooLong,
    /// A line break, a control character, or a character that reorders the text around it.
    NotPlain,
}

/// One line typed by an operator: trimmed, `None` when empty, at most `limit` characters.
pub(crate) fn line(value: Option<String>, limit: usize) -> Result<Option<String>, Refused> {
    let Some(value) = value else {
        return Ok(None);
    };
    let value = value.trim();
    if value.chars().count() > limit {
        return Err(Refused::TooLong);
    }
    let reorders = |c: char| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    if value.chars().any(|c| c.is_control() || reorders(c)) {
        return Err(Refused::NotPlain);
    }
    Ok((!value.is_empty()).then(|| value.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_trimmed_bounded_and_plain() {
        let of = |value: &str| line(Some(value.to_owned()), 5);
        assert_eq!(of("  abc "), Ok(Some("abc".to_owned())));
        assert_eq!(of("   "), Ok(None));
        assert_eq!(line(None, 5), Ok(None));
        assert_eq!(of("abcdef"), Err(Refused::TooLong));
        for hostile in ["a\nb", "a\u{0}b", "a\u{202e}b"] {
            assert_eq!(of(hostile), Err(Refused::NotPlain), "{hostile:?}");
        }
    }
}
