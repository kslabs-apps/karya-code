//! What Settings shows, without a window: its sections, which one is shown, when the rail becomes a strip, and the
//! pages of the extensions (`specs/settings.md`). Nothing here is read or kept at the app's start.

use crate::extensions::Kind;

/// Below this width of the window the rail of sections becomes a strip above the section.
pub const NARROW_BELOW: f32 = 720.;
/// The width of the rail beside the section.
pub const RAIL_WIDTH: f32 = 210.;

/// One part of Settings. Only the one that is shown is drawn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Section {
    #[default]
    General,
    Models,
    Connectors,
    /// Only while a project is open.
    Project,
    Extensions,
    Updates,
}

impl Section {
    /// In the order of the rail.
    pub const ALL: [Section; 6] = [Section::General, Section::Models, Section::Connectors, Section::Project, Section::Extensions, Section::Updates];

    /// Also a part of the ids of its controls.
    pub fn word(self) -> &'static str {
        match self {
            Section::General => "general",
            Section::Models => "models",
            Section::Connectors => "connectors",
            Section::Project => "project",
            Section::Extensions => "extensions",
            Section::Updates => "updates",
        }
    }

    /// Its name in the rail and above it.
    pub fn key(self) -> &'static str {
        match self {
            Section::General => "settings.section.general",
            Section::Models => "settings.section.models",
            Section::Connectors => "settings.section.connectors",
            Section::Project => "settings.section.project",
            Section::Extensions => "settings.section.extensions",
            Section::Updates => "settings.section.updates",
        }
    }
}

/// The sections in the rail: Project only while a project is open.
pub fn sections(project_open: bool) -> Vec<Section> {
    Section::ALL.into_iter().filter(|s| *s != Section::Project || project_open).collect()
}

/// The section that is shown for the one chosen last. One that is not in the rail any more shows General.
pub fn active(chosen: Section, project_open: bool) -> Section {
    if sections(project_open).contains(&chosen) { chosen } else { Section::General }
}

/// Whether a window this wide has the strip instead of the rail.
pub fn is_narrow(window_width: f32) -> bool {
    window_width < NARROW_BELOW
}

/// The page of one extension, opened by Configure in the overview of Extensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Logs,
    Dictation,
    Browser,
    Computer,
    Connected,
    CodeSweep,
}

impl Page {
    /// In the order of the overview.
    pub const ALL: [Page; 6] = [Page::Logs, Page::Dictation, Page::Browser, Page::Computer, Page::Connected, Page::CodeSweep];

    pub fn word(self) -> &'static str {
        match self {
            Page::Logs => "logs",
            Page::Dictation => "voice",
            Page::Browser => "browser",
            Page::Computer => "computer",
            Page::Connected => "connected",
            Page::CodeSweep => "codesweep",
        }
    }

    /// The optional program behind it; the log helper comes with the app.
    pub fn kind(self) -> Option<Kind> {
        match self {
            Page::Dictation => Some(Kind::Voice),
            Page::Browser => Some(Kind::Browser),
            Page::Computer => Some(Kind::Computer),
            Page::Connected => Some(Kind::Connected),
            Page::CodeSweep => Some(Kind::CodeSweep),
            Page::Logs => None,
        }
    }
}

/// The page of an extension that is shown: only in Extensions, and else its overview.
pub fn page(section: Section, opened: Option<Page>) -> Option<Page> {
    opened.filter(|_| section == Section::Extensions)
}

// issue: CD-101
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_is_in_the_rail_only_while_a_project_is_open() {
        use Section::*;
        assert_eq!(sections(false), [General, Models, Connectors, Extensions, Updates]);
        assert_eq!(sections(true), [General, Models, Connectors, Project, Extensions, Updates]);
    }

    #[test]
    fn the_chosen_section_is_shown_while_it_is_in_the_rail() {
        for section in Section::ALL {
            assert_eq!(active(section, true), section);
        }
        assert_eq!(active(Section::Project, false), Section::General, "the project was closed");
        assert_eq!(active(Section::Updates, false), Section::Updates);
        assert_eq!(Section::default(), Section::General, "Settings open at General");
    }

    #[test]
    fn below_720_the_rail_is_a_strip() {
        assert!(is_narrow(560.) && is_narrow(719.9));
        assert!(!is_narrow(720.) && !is_narrow(1080.));
        // The rail leaves the window most of its width.
        const { assert!(RAIL_WIDTH * 3. < NARROW_BELOW) };
    }

    #[test]
    fn a_page_of_an_extension_is_shown_only_in_extensions() {
        assert_eq!(page(Section::Extensions, Some(Page::Dictation)), Some(Page::Dictation));
        assert_eq!(page(Section::Extensions, None), None);
        for section in Section::ALL.into_iter().filter(|s| *s != Section::Extensions) {
            assert_eq!(page(section, Some(Page::Logs)), None);
        }
    }

    #[test]
    fn every_optional_program_has_its_own_page_and_words_differ() {
        for kind in Kind::ALL {
            assert_eq!(Page::ALL.iter().filter(|p| p.kind() == Some(kind)).count(), 1, "{kind:?}");
        }
        let words: std::collections::BTreeSet<_> = Page::ALL.map(Page::word).into();
        assert_eq!(words.len(), Page::ALL.len());
        let words: std::collections::BTreeSet<_> = Section::ALL.map(Section::word).into();
        assert_eq!(words.len(), Section::ALL.len());
    }
}
