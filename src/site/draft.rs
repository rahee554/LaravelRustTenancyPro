//! A homepage as typed or stored, before it is a [`SiteProfile`]. It is checked field by field with
//! the profile's own limits, so a form can say what is wrong where and keep every typed character.

use serde::{Deserialize, Serialize};

use super::{Colour, MAX_BODY_CHARS, MAX_SECTIONS, MAX_TITLE_CHARS, SiteError, SiteProfile};

/// The colours of a homepage nobody has edited yet.
const STARTING_PRIMARY: &str = "#1f2933";
const STARTING_BACKGROUND: &str = "#ffffff";

/// One section as typed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct SectionText {
    pub(crate) heading: String,
    pub(crate) body: String,
}

/// A homepage as text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Draft {
    pub(crate) title: String,
    pub(crate) primary: String,
    pub(crate) background: String,
    /// Empty for none.
    pub(crate) logo: String,
    pub(crate) sections: Vec<SectionText>,
}

/// The field a problem belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Slot {
    Title,
    Primary,
    Background,
    Logo,
    Sections,
    Heading(usize),
    Body(usize),
}

impl Draft {
    /// What a tenant shows before anybody saved a homepage: its name as the title.
    pub(crate) fn starting(name: &str) -> Self {
        let title = name.chars().filter(|c| !c.is_control());
        Self {
            title: title
                .take(MAX_TITLE_CHARS)
                .collect::<String>()
                .trim()
                .to_owned(),
            primary: STARTING_PRIMARY.to_owned(),
            background: STARTING_BACKGROUND.to_owned(),
            logo: String::new(),
            sections: Vec::new(),
        }
    }

    /// Trims the one-line fields, makes line ends `\n` and drops wholly empty sections.
    pub(crate) fn tidied(mut self) -> Self {
        for field in [
            &mut self.title,
            &mut self.primary,
            &mut self.background,
            &mut self.logo,
        ] {
            *field = field.trim().to_owned();
        }
        for section in &mut self.sections {
            section.heading = section.heading.trim().to_owned();
            section.body = section.body.replace("\r\n", "\n").trim().to_owned();
        }
        self.sections
            .retain(|s| !s.heading.is_empty() || !s.body.is_empty());
        self
    }

    /// The profile, or everything that is wrong.
    pub(crate) fn check(&self) -> Result<SiteProfile, Vec<(Slot, String)>> {
        let mut problems = Vec::new();
        let mut say = |slot: Slot, words: String| problems.push((slot, words));
        if self.title.trim().is_empty() {
            say(Slot::Title, "Give the homepage a title.".to_owned());
        }
        line(&mut say, Slot::Title, &self.title);
        for (slot, value) in [
            (Slot::Primary, &self.primary),
            (Slot::Background, &self.background),
        ] {
            if Colour::new(value).is_err() {
                say(slot, "Write a colour as #rgb or #rrggbb.".to_owned());
            }
        }
        if !self.logo.is_empty()
            && let Err(error) = with_logo(&self.logo)
        {
            say(Slot::Logo, format!("Not accepted: {error}."));
        }
        if self.sections.len() > MAX_SECTIONS {
            let words = format!("A homepage has at most {MAX_SECTIONS} sections.");
            say(Slot::Sections, words);
        }
        for (n, section) in self.sections.iter().enumerate() {
            line(&mut say, Slot::Heading(n), &section.heading);
            if section.body.chars().count() > MAX_BODY_CHARS {
                let words = format!("Use at most {MAX_BODY_CHARS} characters.");
                say(Slot::Body(n), words);
            } else if section
                .body
                .chars()
                .any(|c| c.is_control() && c != '\n' && c != '\t')
            {
                say(Slot::Body(n), "Remove the control characters.".to_owned());
            }
        }
        if !problems.is_empty() {
            return Err(problems);
        }
        self.profile()
            .map_err(|error| vec![(Slot::Sections, format!("Not accepted: {error}."))])
    }

    fn profile(&self) -> Result<SiteProfile, SiteError> {
        let mut profile = SiteProfile::new(&self.title, &self.primary, &self.background)?;
        if !self.logo.is_empty() {
            profile = profile.with_logo(&self.logo)?;
        }
        for section in &self.sections {
            profile = profile.with_section(&section.heading, &section.body)?;
        }
        Ok(profile)
    }
}

fn line(say: &mut impl FnMut(Slot, String), slot: Slot, value: &str) {
    if value.chars().count() > MAX_TITLE_CHARS {
        say(slot, format!("Use at most {MAX_TITLE_CHARS} characters."));
    } else if value.chars().any(char::is_control) {
        say(slot, "Use one line of plain text.".to_owned());
    }
}

fn with_logo(path: &str) -> Result<SiteProfile, SiteError> {
    SiteProfile::new("x", STARTING_PRIMARY, STARTING_BACKGROUND)?.with_logo(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good() -> Draft {
        Draft::starting("Acme")
    }

    fn slots(draft: &Draft) -> Vec<Slot> {
        match draft.check() {
            Ok(_) => Vec::new(),
            Err(problems) => problems.into_iter().map(|(slot, _)| slot).collect(),
        }
    }

    #[test]
    fn the_limits_are_the_profiles_own() {
        let mut draft = good();
        draft.title = "é".repeat(MAX_TITLE_CHARS);
        draft.sections = vec![
            SectionText {
                heading: "h".repeat(MAX_TITLE_CHARS),
                body: "b".repeat(MAX_BODY_CHARS),
            };
            MAX_SECTIONS
        ];
        assert_eq!(slots(&draft), []);
        draft.title.push('é');
        draft.sections[1].heading.push('h');
        draft.sections[2].body.push('b');
        draft.sections.push(SectionText::default());
        assert_eq!(
            slots(&draft),
            [Slot::Title, Slot::Sections, Slot::Heading(1), Slot::Body(2)]
        );
    }

    #[test]
    fn hostile_colours_and_paths_are_refused_at_their_field() {
        for colour in ["red", "#fff;}</style><script>", "#ffff", "url(x)"] {
            let mut draft = good();
            draft.primary = colour.to_owned();
            assert_eq!(slots(&draft), [Slot::Primary], "{colour}");
        }
        for logo in [
            "../other/files/a.png",
            "/etc/a.png",
            r"..\a.png",
            "C:/a.png",
            "a.html",
            "https://evil.test/a.png",
        ] {
            let mut draft = good();
            draft.logo = logo.to_owned();
            assert_eq!(slots(&draft), [Slot::Logo], "{logo}");
        }
        let mut draft = good();
        draft.title = "a\u{0}b".to_owned();
        assert_eq!(slots(&draft), [Slot::Title]);
    }

    #[test]
    fn tidying_drops_only_wholly_empty_sections() {
        let mut draft = good();
        draft.sections = vec![
            SectionText::default(),
            SectionText {
                heading: String::new(),
                body: "a\r\nb".to_owned(),
            },
        ];
        let tidied = draft.tidied();
        assert_eq!(tidied.sections.len(), 1);
        assert_eq!(tidied.sections[0].body, "a\nb");
    }

    #[test]
    fn a_long_name_still_makes_a_valid_starting_page() {
        assert_eq!(slots(&Draft::starting(&"n".repeat(255))), []);
    }
}
