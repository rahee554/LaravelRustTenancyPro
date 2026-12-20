//! The production [`SiteSource`]: a profile file under the tenant's own storage root.
//!
//! The file is `site/profile.txt` inside the root from [`StorageSettings::local_root`], so one
//! tenant's profile can only come from that tenant's directory. Format, one `key: value` per line
//! (blank lines and `#` comment lines are skipped):
//!
//! ```text
//! title: Acme Anvils
//! primary: #ff0000
//! background: #ffffff
//! logo: brand/logo.png
//! section: Heading | Body text
//! ```
//!
//! `title`, `primary` and `background` are required; `logo` is optional; `section` repeats. A
//! missing, oversized, unreadable, symlink-escaping or invalid file is "no profile", which the
//! site answers with the canonical 404, so a client cannot tell why.

use std::fs;
use std::io::Read;

use super::{SiteProfile, SiteSource};
use crate::scope::TenantScope;
use crate::storage::StorageSettings;

/// Profile file location, relative to the tenant root.
pub const PROFILE_FILE: &str = "site/profile.txt";
/// Largest profile file read, in bytes.
pub const MAX_PROFILE_BYTES: u64 = 64 * 1024;

/// Reads each tenant's profile from [`PROFILE_FILE`] under its storage root.
#[derive(Debug, Clone)]
pub struct FileSiteSource {
    storage: StorageSettings,
}

impl FileSiteSource {
    /// Reads profiles from the tenant roots of `storage`.
    pub fn new(storage: StorageSettings) -> Self {
        Self { storage }
    }
}

impl SiteSource for FileSiteSource {
    fn profile(&self, scope: &TenantScope) -> Option<SiteProfile> {
        let root = fs::canonicalize(self.storage.local_root(scope)?).ok()?;
        let real = fs::canonicalize(root.join(PROFILE_FILE)).ok()?;
        if !real.starts_with(&root) || !real.is_file() {
            return None;
        }
        let mut text = String::new();
        fs::File::open(real)
            .ok()?
            .take(MAX_PROFILE_BYTES + 1)
            .read_to_string(&mut text)
            .ok()?;
        if text.len() as u64 > MAX_PROFILE_BYTES {
            return None;
        }
        parse(&text)
    }
}

/// Parses the profile text; any problem is `None`.
pub(super) fn parse(text: &str) -> Option<SiteProfile> {
    let (mut title, mut primary, mut background, mut logo) = (None, None, None, None);
    let mut sections = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line.split_once(':')?;
        let value = value.trim();
        match key.trim() {
            "title" => set_once(&mut title, value)?,
            "primary" => set_once(&mut primary, value)?,
            "background" => set_once(&mut background, value)?,
            "logo" => set_once(&mut logo, value)?,
            "section" => {
                let (heading, body) = value.split_once('|')?;
                sections.push((heading.trim(), body.trim()));
            }
            _ => return None,
        }
    }
    let mut profile = SiteProfile::new(title?, primary?, background?).ok()?;
    if let Some(logo) = logo {
        profile = profile.with_logo(logo).ok()?;
    }
    for (heading, body) in sections {
        profile = profile.with_section(heading, body).ok()?;
    }
    Some(profile)
}

/// Stores a singleton key's value; a second occurrence is `None` so the profile is refused rather
/// than silently taking the last (or first) value.
fn set_once<'a>(slot: &mut Option<&'a str>, value: &'a str) -> Option<()> {
    if slot.is_some() {
        return None;
    }
    *slot = Some(value);
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "title: A\nprimary: #fff\nbackground: #fff\n";

    #[test]
    fn a_repeated_singleton_key_refuses_the_profile() {
        assert!(parse(BASE).is_some());
        for extra in [
            "title: B\n",
            "primary: #000\n",
            "background: #000\n",
            "logo: a.png\nlogo: b.png\n",
        ] {
            assert!(parse(&format!("{BASE}{extra}")).is_none(), "{extra}");
        }
        // `section` is the one key that may repeat.
        let p = parse(&format!("{BASE}section: A | 1\nsection: B | 2\n")).unwrap();
        assert_eq!(p.sections.len(), 2);
    }

    #[test]
    fn crlf_line_endings_parse_like_lf() {
        let crlf = "# c\r\ntitle: Acme\r\nprimary: #F00\r\nbackground: #fff\r\nlogo: a/l.png\r\nsection: H | B\r\n";
        let p = parse(crlf).unwrap();
        assert_eq!(p.title(), "Acme");
        assert_eq!(p.logo(), Some("a/l.png"));
        assert_eq!(p.sections.len(), 1);
        assert_eq!(p.sections[0].body, "B");
        assert_eq!(parse(crlf), parse(&crlf.replace("\r\n", "\n")));
    }

    #[test]
    fn parses_a_full_profile() {
        let p = parse(
            "# c\ntitle: Acme\nprimary: #F00\nbackground: #fff\nlogo: a/l.png\nsection: H | B: x\n",
        )
        .unwrap();
        assert_eq!(p.title(), "Acme");
        assert_eq!(p.logo(), Some("a/l.png"));
        assert_eq!(p.sections[0].body, "B: x");
    }

    #[test]
    fn refuses_missing_unknown_and_bad_fields() {
        assert!(parse("title: A\nprimary: #fff\n").is_none());
        assert!(parse("title: A\nprimary: #fff\nbackground: #fff\nextra: 1\n").is_none());
        assert!(parse("title: A\nprimary: red\nbackground: #fff\n").is_none());
        assert!(parse("title: A\nprimary: #fff\nbackground: #fff\nlogo: ../x.png\n").is_none());
        assert!(parse("title: A\nprimary: #fff\nbackground: #fff\nsection: nobar\n").is_none());
    }
}
