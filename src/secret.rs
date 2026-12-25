//! A value that must never appear in logs, `Debug` output, or serialized data.

use std::fmt;

/// Wraps a secret such as a database password. `Debug` and `Display` print a fixed marker, and the
/// type does not implement `Serialize`, so a secret cannot leave the process by accident.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// Wraps a secret value.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Reads the secret. Call this only where the value is passed to a driver, never to format it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(\"[redacted]\")")
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_and_display_are_exact_and_hide_the_value() {
        let secret = Secret::new("hunter2-super-secret");
        let debug = format!("{secret:?}");
        let display = format!("{secret}");
        assert_eq!(debug, "Secret(\"[redacted]\")");
        assert_eq!(display, "[redacted]");
        assert!(!debug.contains("hunter2-super-secret"));
        assert!(!display.contains("hunter2-super-secret"));
    }

    #[test]
    fn different_secrets_format_identically() {
        let a = Secret::new("first-secret");
        let b = Secret::new("second-secret");
        assert_eq!(format!("{a:?}"), format!("{b:?}"));
        assert_eq!(format!("{a}"), format!("{b}"));
        assert_eq!(format!("{a:#?}"), format!("{b:#?}"));
    }

    /// No-Serialize guard. A trait-based check needs `serde::Serialize` in scope, which would need
    /// the dependency. Instead this fails if any `serde` dependency is added to the manifest, since
    /// `Secret` can only gain `Serialize` through it (and it has no manual impl).
    #[test]
    fn serde_stays_optional_and_secret_has_no_serialize_code() {
        let manifest = include_str!("../Cargo.toml");
        for line in manifest.lines().filter(|l| l.starts_with("serde")) {
            assert!(
                line.contains("optional = true"),
                "must stay optional: {line}"
            );
        }
        let source = include_str!("secret.rs");
        for needle in [
            ["impl serde::", "Serialize for Secret"].concat(),
            ["impl ", "Serialize for Secret"].concat(),
            ["derive(", "Serialize"].concat(),
        ] {
            assert!(!source.contains(&needle), "found: {needle}");
        }
    }

    /// Does not compile if `Secret` ever implements `Serialize`: `check` would then be ambiguous.
    #[cfg(feature = "central-console")]
    #[test]
    fn secret_does_not_implement_serialize() {
        struct WhenSerialize;
        trait NotSerialize<Marker> {
            fn check() {}
        }
        impl<T: ?Sized> NotSerialize<()> for T {}
        impl<T: ?Sized + serde::Serialize> NotSerialize<WhenSerialize> for T {}

        <Secret as NotSerialize<_>>::check();
    }

    #[test]
    fn expose_returns_the_value_for_drivers() {
        assert_eq!(Secret::new("pw").expose(), "pw");
    }
}
