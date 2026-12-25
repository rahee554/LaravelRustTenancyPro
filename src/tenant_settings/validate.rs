// Adapted from laravel-rust-tenancy (MIT, Copyright (c) 2026 Jonathan MacGregor), references/laravel-rust-tenancy/src/settings.rs
//! Validation of setting names and values, kept apart from the store. Every check returns a
//! [`SettingsError`] that names the setting and the rule, never the value.

use super::{
    MAIL_FROM_ADDRESS, MAX_HEADER_TEXT_LENGTH, MAX_NAME_LENGTH, MAX_VALUE_LENGTH, SettingsError,
};

/// Checks a setting's name: 1 to [`MAX_NAME_LENGTH`] bytes, no control characters.
pub(super) fn check_name(name: &str) -> Result<(), SettingsError> {
    if name.is_empty() || name.len() > MAX_NAME_LENGTH {
        return Err(invalid(name, "a setting's name must be 1 to 191 bytes"));
    }
    if name.chars().any(char::is_control) {
        return Err(invalid(
            name,
            "a setting's name can't hold control characters",
        ));
    }
    Ok(())
}

pub(super) fn check_value_length(name: &str, value: &str) -> Result<(), SettingsError> {
    if value.len() > MAX_VALUE_LENGTH {
        return Err(invalid(name, "the value is longer than 60,000 bytes"));
    }
    Ok(())
}

/// Checks a value that ends up in an email header or a page title: not blank, no control
/// characters (so no line break can start another header), at most 320 bytes.
pub(super) fn check_header_text(name: &str, value: &str) -> Result<(), SettingsError> {
    if value.trim().is_empty() {
        return Err(invalid(name, "the value is empty"));
    }
    if value.chars().any(char::is_control) {
        return Err(invalid(name, "the value can't hold control characters"));
    }
    if value.len() > MAX_HEADER_TEXT_LENGTH {
        return Err(invalid(name, "the value is longer than 320 bytes"));
    }
    Ok(())
}

/// Checks an address: one `@`, a local part, a dotted domain, no whitespace, no list or
/// display-name syntax. Headers can't carry a second address through it.
pub(super) fn check_address(address: &str) -> Result<(), SettingsError> {
    check_header_text(MAIL_FROM_ADDRESS, address)?;
    let valid = address.split_once('@').is_some_and(|(local, domain)| {
        !local.is_empty() && domain.contains('.') && !domain.contains('@')
    }) && !address.contains(char::is_whitespace)
        && !address.contains(['<', '>', ',', ';', '"']);
    if valid {
        Ok(())
    } else {
        Err(invalid(
            MAIL_FROM_ADDRESS,
            "the value isn't an email address",
        ))
    }
}

pub(super) fn invalid(name: &str, reason: &'static str) -> SettingsError {
    let mut end = name.len().min(MAX_NAME_LENGTH);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    SettingsError::InvalidSetting {
        name: name[..end].to_owned(),
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_header_text_and_addresses_are_checked() {
        assert!(check_name("invoice.footer").is_ok());
        assert!(check_name("").is_err());
        assert!(check_name(&"a".repeat(192)).is_err());
        assert!(check_name("a\nb").is_err());
        assert!(check_header_text("x", "Acme Portal").is_ok());
        assert!(check_header_text("x", "Acme\r\nBcc: all@example.com").is_err());
        assert!(check_header_text("x", "  ").is_err());
        assert!(check_address("billing@acme.test").is_ok());
        for bad in [
            "acme.test",
            "@acme.test",
            "a@b",
            "a@b@acme.test",
            "a b@acme.test",
            "a@acme.test, b@evil.test",
            "Acme <a@acme.test>",
            "a@acme.test\r\nBcc: x@evil.test",
        ] {
            assert!(check_address(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn invalid_name_in_error_is_cut_to_limit() {
        let long = "a".repeat(400);
        match check_name(&long) {
            Err(SettingsError::InvalidSetting { name, .. }) => {
                assert_eq!(name.len(), MAX_NAME_LENGTH);
            }
            other => panic!("expected InvalidSetting, got {other:?}"),
        }
        // 191 is not a character boundary here, so the cut moves back to one.
        match check_name(&"\u{e9}".repeat(200)) {
            Err(SettingsError::InvalidSetting { name, .. }) => {
                assert_eq!(name.len(), MAX_NAME_LENGTH - 1);
            }
            other => panic!("expected InvalidSetting, got {other:?}"),
        }
    }

    #[test]
    fn a_refused_name_cannot_forge_a_log_line() {
        let text = check_name("a\nERROR forged").unwrap_err().to_string();
        assert!(!text.contains('\n'), "{text}");
        assert!(text.contains("a\\nERROR forged"), "{text}");
    }
}
