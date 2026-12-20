//! What a model never gets, whatever the person, the page or the model says: places that the person did not give,
//! and those of money and passwords. The extension keeps the same rules (`extensions/chrome/policy.js`), since
//! only it sees the page; both read `rules.js` and are tested with the same `cases.json`.

use serde::Deserialize;

use crate::message::{Call, Tab};

const RULES: &str = include_str!("../../../extensions/chrome/rules.js");
const LONGEST_URL: usize = 2_048;
const LONGEST_LABEL: usize = 300;
const LONGEST_TEXT: usize = 20_000;
/// The app waits 120 seconds for a call.
const LONGEST_WAIT: u32 = 30_000;

/// Lower case throughout.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rules {
    /// With everything below them.
    domains: Vec<String>,
    /// Begins or ends a part of a name between dots and hyphens.
    host_ends: Vec<String>,
    /// A whole part of a name between dots.
    host_labels: Vec<String>,
    /// One of the first two folders of an address.
    paths: Vec<String>,
    field_types: Vec<String>,
    field_autocomplete: Vec<String>,
    /// A whole word of a field's names.
    field_words: Vec<String>,
    /// Anywhere in a field's names, without what stands between the words.
    field_parts: Vec<String>,
    click_words: Vec<String>,
    click_parts: Vec<String>,
}

impl Rules {
    /// The extension's own file. It is part of this program, and a test reads it.
    pub fn ours() -> Rules {
        let json = RULES.trim().trim_start_matches("export default").trim_end_matches(';');
        serde_json::from_str(json).expect("rules.js is JSON behind \"export default\"")
    }

    /// A site of money, or one where people sign in.
    pub fn refuse_site(&self, site: &Site) -> bool {
        let host = site.host();
        self.domains.iter().any(|d| host == d || host.strip_suffix(d.as_str()).is_some_and(|h| h.ends_with('.')))
            || host.split('.').any(|label| self.host_labels.iter().any(|l| l == label) || label.split('-').any(|part| self.host_ends.iter().any(|e| part.starts_with(e.as_str()) || part.ends_with(e.as_str()))))
    }

    /// A page for signing in or paying, by its address. The extension also looks for the fields on it.
    pub fn refuse_page(&self, url: &str) -> bool {
        let Some(site) = Site::of(url) else { return true };
        let path = url.splitn(4, '/').nth(3).unwrap_or_default().split(['?', '#']).next().unwrap_or_default().to_lowercase();
        self.refuse_site(&site) || path.split('/').filter(|f| !f.is_empty()).take(2).any(|f| self.paths.iter().any(|p| p == f))
    }

    /// A field whose content is never read and that is never filled.
    pub fn refuse_field(&self, field: &Field) -> bool {
        let is = |list: &[String], word: &str| list.iter().any(|l| l == word);
        is(&self.field_types, &field.kind.to_lowercase())
            || field.autocomplete.to_lowercase().split_whitespace().any(|w| w.starts_with("cc-") || is(&self.field_autocomplete, w))
            || field.names.iter().any(|n| says(n, &self.field_words, &self.field_parts))
    }

    /// A button that pays or buys: the person presses it.
    pub fn refuse_click(&self, label: &str) -> bool {
        says(label, &self.click_words, &self.click_parts)
    }
}

/// `words` as whole words, `parts` anywhere when all between the words is left out.
fn says(text: &str, words: &[String], parts: &[String]) -> bool {
    let mut split = String::with_capacity(text.len());
    let mut before = ' ';
    for c in text.chars() {
        if before.is_ascii_lowercase() && c.is_ascii_uppercase() {
            split.push(' ');
        }
        split.push(c);
        before = c;
    }
    let split = split.to_lowercase();
    let joined: String = split.chars().filter(|c| !c.is_whitespace() && !matches!(c, '-' | '_' | '.')).collect();
    split.split(|c: char| !c.is_alphanumeric()).any(|w| words.iter().any(|x| x == w)) || parts.iter().any(|p| joined.contains(p.as_str()))
}

/// What the extension knows of a field: its type, `autocomplete`, and its name, id, label and placeholder.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Field {
    #[serde(rename = "type")]
    kind: String,
    autocomplete: String,
    names: Vec<String>,
}

/// Whether a number like that of a payment card is in it: 13 to 19 digits, perhaps in groups, whose check digit
/// is right.
pub fn has_card(text: &str) -> bool {
    let (mut digits, mut gap): (Vec<u32>, bool) = (Vec::new(), false);
    for c in text.chars().chain(['.']) {
        if let Some(d) = c.to_digit(10) {
            digits.push(d);
            gap = false;
        } else if matches!(c, ' ' | '-') && !gap && !digits.is_empty() {
            gap = true;
        } else {
            if is_card(&digits) {
                return true;
            }
            digits.clear();
            gap = false;
        }
    }
    false
}

fn is_card(digits: &[u32]) -> bool {
    let sum: u32 = digits.iter().rev().enumerate().map(|(i, d)| if i % 2 == 0 { *d } else { d * 2 / 10 + d * 2 % 10 }).sum();
    (13..=19).contains(&digits.len()) && sum.is_multiple_of(10) && digits.iter().any(|d| *d != 0)
}

/// Where a page is from: `https://example.com`, with a port when it is not the usual one. Plain `http` only on this
/// computer. Numbers as names, names in other scripts and unusual spellings are refused, not repaired: two
/// programs that repair differently would speak of two sites.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Site(String);

impl Site {
    /// The site of an address.
    pub fn of(url: &str) -> Option<Site> {
        if url.len() > LONGEST_URL || url.bytes().any(|b| !b.is_ascii_graphic() || b == b'\\') {
            return None;
        }
        let (scheme, rest) = url.split_once("://")?;
        let scheme = scheme.to_ascii_lowercase();
        let place = rest.split(['/', '?', '#']).next()?.to_ascii_lowercase();
        let (host, port) = place.split_once(':').map_or((place.as_str(), None), |(h, p)| (h, Some(p)));
        let usual = match (scheme.as_str(), host) {
            ("https", _) => 443,
            ("http", "localhost" | "127.0.0.1") => 80,
            _ => return None,
        };
        let label = |l: &str| (1..=63).contains(&l.len()) && !l.starts_with('-') && !l.ends_with('-') && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        let (_, last) = host.rsplit_once('.').unwrap_or(("", ""));
        let name = host.len() <= 253 && host.split('.').all(label) && last.starts_with(|c: char| c.is_ascii_alphabetic());
        if !name && host != "localhost" && host != "127.0.0.1" {
            return None;
        }
        let port = match port {
            None => usual,
            Some(p) if p.len() <= 5 && p.bytes().all(|b| b.is_ascii_digit()) => p.parse::<u16>().ok().filter(|p| *p > 0)?,
            Some(_) => return None,
        };
        Some(Site(if port == usual { format!("{scheme}://{host}") } else { format!("{scheme}://{host}:{port}") }))
    }

    /// Exactly as the extension writes a site, and nothing behind it.
    pub fn exactly(text: &str) -> Option<Site> {
        Site::of(text).filter(|s| s.0 == text)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn host(&self) -> &str {
        let place = self.0.split_once("://").map_or("", |(_, p)| p);
        place.split(':').next().unwrap_or_default()
    }
}

/// Why a call is not passed on. The same words as the extension's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum No {
    /// The person pressed Stop, or no extension is connected yet.
    Stopped,
    /// No tab that the person gave.
    NoTab,
    /// The tab is somewhere else by now.
    Moved,
    /// The person did not give this site.
    NotGranted,
    /// Money, passwords, signing in: for the person.
    Person,
    /// Too long, or no such thing.
    Bad,
}

impl No {
    pub fn word(self) -> &'static str {
        match self {
            No::Stopped => "stopped",
            No::NoTab => "no_tab",
            No::Moved => "moved",
            No::NotGranted => "not_granted",
            No::Person => "for_the_person",
            No::Bad => "bad_call",
        }
    }
}

/// What the person has given, as the extension last said it. Nothing before that.
#[derive(Debug)]
pub struct Policy {
    rules: Rules,
    sites: Vec<Site>,
    tabs: Vec<Tab>,
    stopped: bool,
}

impl Default for Policy {
    fn default() -> Policy {
        Policy { rules: Rules::ours(), sites: Vec::new(), tabs: Vec::new(), stopped: true }
    }
}

impl Policy {
    /// Takes over the extension's state. A site that may not be given is left out, also when it was.
    pub fn now(&mut self, sites: &[String], tabs: Vec<Tab>, stopped: bool) {
        self.sites = sites.iter().filter_map(|s| Site::exactly(s)).filter(|s| !self.rules.refuse_site(s)).collect();
        self.tabs = tabs;
        self.tabs.retain(|t| self.sites.iter().any(|s| s.as_str() == t.site));
        self.stopped = stopped;
    }

    /// The tabs that a model may be told of.
    pub fn tabs(&self) -> &[Tab] {
        if self.stopped { &[] } else { &self.tabs }
    }

    /// Whether a call may go to the extension, which asks the same again about the page as it is then. This comes
    /// beside the app's question to the person and never in its place.
    pub fn check(&self, call: &Call) -> Result<(), No> {
        if self.stopped {
            return Err(No::Stopped);
        }
        let Some((tab, site)) = call.place() else { return Ok(()) };
        let here = &self.tabs.iter().find(|t| t.id == tab).ok_or(No::NoTab)?.site;
        if here != site {
            return Err(No::Moved);
        }
        match call {
            Call::Click { label, .. } => self.named(label).and_then(|()| if self.rules.refuse_click(label) { Err(No::Person) } else { Ok(()) }),
            Call::Type { label, text, .. } => {
                self.named(label)?;
                if text.len() > LONGEST_TEXT || text.chars().any(|c| c.is_control() && c != '\n') {
                    return Err(No::Bad);
                }
                let field = Field { names: vec![label.clone()], ..Field::default() };
                if self.rules.refuse_field(&field) || has_card(text) { Err(No::Person) } else { Ok(()) }
            }
            Call::Navigate { url, .. } => {
                let site = Site::of(url).ok_or(No::Bad)?;
                if self.rules.refuse_page(url) {
                    Err(No::Person)
                } else if self.sites.contains(&site) {
                    Ok(())
                } else {
                    Err(No::NotGranted)
                }
            }
            Call::Wait { text, ms, .. } if *ms > LONGEST_WAIT || text.as_ref().is_some_and(|t| t.is_empty() || t.len() > LONGEST_LABEL) => Err(No::Bad),
            _ => Ok(()),
        }
    }

    /// The person decides by the label, so there has to be one.
    fn named(&self, label: &str) -> Result<(), No> {
        if label.trim().is_empty() || label.len() > LONGEST_LABEL { Err(No::Bad) } else { Ok(()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Deserialize)]
    struct Cases {
        extension_id: String,
        sites: Vec<(String, Option<String>)>,
        refused_sites: Vec<String>,
        other_sites: Vec<String>,
        refused_pages: Vec<String>,
        other_pages: Vec<String>,
        refused_fields: Vec<Field>,
        other_fields: Vec<Field>,
        refused_clicks: Vec<String>,
        other_clicks: Vec<String>,
        cards: Vec<String>,
        no_cards: Vec<String>,
    }

    #[test]
    fn the_cases_that_the_extension_is_tested_with_too() {
        let cases: Cases = serde_json::from_str(include_str!("../../../extensions/chrome/test/cases.json")).unwrap();
        let rules = Rules::ours();
        // The DEV variant has an ID of its own, which the test of `scripts/pack-extensions.mjs` compares.
        if cfg!(not(feature = "dev")) {
            assert_eq!(cases.extension_id, crate::EXTENSION_ID);
        }
        for (url, site) in &cases.sites {
            assert_eq!(Site::of(url).as_ref().map(Site::as_str), site.as_deref(), "{url}");
        }
        for (list, refused) in [(&cases.refused_sites, true), (&cases.other_sites, false)] {
            for site in list {
                assert_eq!(rules.refuse_site(&Site::exactly(site).expect(site)), refused, "{site}");
            }
        }
        for (list, refused) in [(&cases.refused_pages, true), (&cases.other_pages, false)] {
            for url in list {
                assert_eq!(rules.refuse_page(url), refused, "{url}");
            }
        }
        for (list, refused) in [(&cases.refused_fields, true), (&cases.other_fields, false)] {
            for field in list {
                assert_eq!(rules.refuse_field(field), refused, "{field:?}");
            }
        }
        for (list, refused) in [(&cases.refused_clicks, true), (&cases.other_clicks, false)] {
            for label in list {
                assert_eq!(rules.refuse_click(label), refused, "{label}");
            }
        }
        for (list, found) in [(&cases.cards, true), (&cases.no_cards, false)] {
            for text in list {
                assert_eq!(has_card(text), found, "{text}");
            }
        }
    }

    const A: &str = "https://a.example";

    fn given() -> Policy {
        let mut policy = Policy::default();
        let tab = |id, site: &str| Tab { id, site: site.into(), title: String::new() };
        let sites = [A, "https://b.example", "https://www.paypal.com", "https://c.example/path"].map(String::from);
        policy.now(&sites, vec![tab(1, A), tab(2, "https://www.paypal.com"), tab(3, "https://other.example")], false);
        policy
    }

    #[test]
    fn nothing_is_allowed_before_the_person_gave_it_or_after_stop() {
        let read = Call::Read { tab: 1, site: A.into(), tree: true };
        let mut policy = Policy::default();
        assert_eq!((policy.check(&Call::Tabs {}), policy.check(&read)), (Err(No::Stopped), Err(No::Stopped)));
        policy = given();
        assert_eq!((policy.check(&read), policy.tabs().len()), (Ok(()), 1));
        policy.now(&[A.into()], policy.tabs().to_vec(), true);
        assert_eq!((policy.check(&read), policy.tabs().len()), (Err(No::Stopped), 0));
        policy.now(&[], vec![Tab { id: 1, site: A.into(), title: String::new() }], false);
        assert_eq!(policy.check(&read), Err(No::NoTab), "a tab of a site that was taken back");
    }

    #[test]
    fn a_call_holds_only_for_the_tab_and_the_site_that_the_person_saw() {
        let policy = given();
        let shot = |tab, site: &str| policy.check(&Call::Screenshot { tab, site: site.into() });
        assert_eq!(shot(1, A), Ok(()));
        assert_eq!(shot(1, "https://b.example"), Err(No::Moved));
        assert_eq!(shot(2, "https://www.paypal.com"), Err(No::NoTab), "also when the extension says that it was given");
        assert_eq!((shot(3, "https://other.example"), shot(9, A)), (Err(No::NoTab), Err(No::NoTab)));
    }

    #[test]
    fn what_is_for_the_person_is_never_passed_on() {
        let policy = given();
        let click = |label: &str| policy.check(&Call::Click { tab: 1, site: A.into(), target: 1, label: label.into() });
        assert_eq!((click("Send"), click("Pay now"), click(" ")), (Ok(()), Err(No::Person), Err(No::Bad)));
        let write = |label: &str, text: &str| policy.check(&Call::Type { tab: 1, site: A.into(), target: 1, label: label.into(), text: text.into() });
        assert_eq!(write("Comment", "two\nlines"), Ok(()));
        assert_eq!(write("Password", "x"), Err(No::Person));
        assert_eq!(write("Comment", "4111 1111 1111 1111"), Err(No::Person));
        assert_eq!((write("Comment", "a\u{1b}[0m"), write("Comment", &"x".repeat(LONGEST_TEXT + 1))), (Err(No::Bad), Err(No::Bad)));
        let go = |url: &str| policy.check(&Call::Navigate { tab: 1, site: A.into(), url: url.into() });
        assert_eq!((go("https://b.example/x?y=1"), go("https://d.example/")), (Ok(()), Err(No::NotGranted)));
        assert_eq!((go("https://b.example/login"), go("https://www.paypal.com/")), (Err(No::Person), Err(No::Person)));
        for url in ["javascript:alert(1)", "file:///etc/passwd", "https://b.example@evil.example/", "chrome://settings", "http://b.example/"] {
            assert_eq!(go(url), Err(No::Bad), "{url}");
        }
        let wait = |ms| policy.check(&Call::Wait { tab: 1, site: A.into(), text: None, ms });
        assert_eq!((wait(LONGEST_WAIT), wait(LONGEST_WAIT + 1)), (Ok(()), Err(No::Bad)));
    }
}
