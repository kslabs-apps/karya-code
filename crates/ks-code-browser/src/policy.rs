//! What a model never gets, whatever the person, the page or the model says: places that the person did not give,
//! and those of money and passwords. The extension keeps the same rules (`extensions/chrome/policy.js`), since
//! only it sees the page; both read `rules.js` and are tested with the same `cases.json`.

use serde::Deserialize;

use crate::message::{Call, Tab};

const RULES: &str = include_str!("../../../extensions/chrome/rules.js");
const LONGEST_URL: usize = 2_048;
/// 200 signs, as the extension cuts them.
const LONGEST_LABEL: usize = 800;
const LONGEST_TEXT: usize = 20_000;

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
    /// Ends of addresses of files. Only the extension uses them, which also knows where a click leads.
    #[allow(dead_code)]
    files: Vec<String>,
    field_types: Vec<String>,
    field_autocomplete: Vec<String>,
    /// A whole word of a field's names.
    field_words: Vec<String>,
    /// Anywhere in a field's names, without what stands between the words.
    field_parts: Vec<String>,
    click_words: Vec<String>,
    click_parts: Vec<String>,
    /// Whole words one after another, written together: "Top up" is `topup`.
    click_phrases: Vec<String>,
    /// So too, what only names a topic, as "Payment methods": left out before the others are looked for.
    click_not: Vec<String>,
    /// With an amount of money beside it.
    amount_words: Vec<String>,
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
        self.refuse_site(&site) || folders(url).iter().any(|f| self.paths.contains(f))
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
        let amount = label.contains(['₹', '$', '€', '£', '¥']) && label.contains(|c: char| c.is_ascii_digit());
        let mut words = words_in(label);
        let mut rest = label.to_owned();
        while let Some((from, to)) = phrase_in(&words, &self.click_not) {
            words.drain(from..to);
            rest = words.join(" ");
        }
        says(&rest, &self.click_words, &self.click_parts) || phrase_in(&words, &self.click_phrases).is_some() || (amount && says(label, &self.amount_words, &[]))
    }
}

/// The first two folders of an address, as a server reads them: with signs written as numbers, and ways up, undone.
fn folders(url: &str) -> Vec<String> {
    let mut path = url.splitn(4, '/').nth(3).unwrap_or_default().split(['?', '#']).next().unwrap_or_default().to_owned();
    loop {
        let (mut plain, mut rest) = (String::with_capacity(path.len()), path.as_str());
        while let Some(c) = rest.chars().next() {
            let sign = if c == '%' { rest.get(1..3).filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit())).and_then(|h| u8::from_str_radix(h, 16).ok()).filter(u8::is_ascii) } else { None };
            plain.push(sign.map_or(c, char::from));
            rest = &rest[if sign.is_some() { 3 } else { c.len_utf8() }..];
        }
        if plain == path {
            break;
        }
        path = plain;
    }
    let path = path.to_lowercase();
    let mut folders = Vec::new();
    for part in path.split(['/', '\\']) {
        match part.split(';').next().unwrap_or_default() {
            "" | "." => {}
            ".." => drop(folders.pop()),
            folder => folders.push(folder.split('.').next().unwrap_or_default().to_owned()),
        }
    }
    folders.truncate(2);
    folders
}

/// In one spelling: without the dot below a Hindi letter, which many leave out, and without signs that nobody sees.
/// Accents that are written as signs of their own are put together by the extension alone, which has the page.
fn plain(c: char) -> Option<char> {
    Some(match c {
        '\u{93c}' | '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{2069}' | '\u{feff}' => return None,
        '\u{929}' => 'न',
        '\u{931}' => 'र',
        '\u{934}' => 'ळ',
        '\u{958}' => 'क',
        '\u{959}' => 'ख',
        '\u{95a}' => 'ग',
        '\u{95b}' => 'ज',
        '\u{95c}' => 'ड',
        '\u{95d}' => 'ढ',
        '\u{95e}' => 'फ',
        '\u{95f}' => 'य',
        c => c,
    })
}

/// The words, lower case, with the signs of Hindi that are no letters of their own.
fn words_in(text: &str) -> Vec<String> {
    let mut split = String::with_capacity(text.len());
    let mut before = ' ';
    for c in text.chars().filter_map(plain) {
        if before.is_ascii_lowercase() && c.is_ascii_uppercase() {
            split.push(' ');
        }
        split.push(c);
        before = c;
    }
    split.to_lowercase().split(|c: char| !(c.is_alphanumeric() || ('\u{900}'..='\u{97f}').contains(&c))).filter(|w| !w.is_empty()).map(str::to_owned).collect()
}

/// Where whole words one after another, written together, are one of `phrases`: "Top up", "TopUp", "TOPUP".
fn phrase_in(words: &[String], phrases: &[String]) -> Option<(usize, usize)> {
    for i in 0..words.len() {
        let mut joined = String::new();
        for (j, word) in words.iter().enumerate().skip(i) {
            if joined.chars().count() > 40 {
                break;
            }
            joined.push_str(word);
            if phrases.contains(&joined) {
                return Some((i, j + 1));
            }
        }
    }
    None
}

/// `words` as whole words, `parts` anywhere when all between the words is left out.
fn says(text: &str, words: &[String], parts: &[String]) -> bool {
    let mut split = String::with_capacity(text.len());
    let mut before = ' ';
    for c in text.chars().filter_map(plain) {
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
            // The words of its row are no name of the button: there may well be "paid" in them.
            Call::Click { label, which, .. } => {
                self.named(label, which).and_then(|()| if self.rules.refuse_click(label.split(" (in: ").next().unwrap_or_default()) { Err(No::Person) } else { Ok(()) })
            }
            Call::Fill { label, which, text, .. } => {
                self.named(label, which)?;
                if text.len() > LONGEST_TEXT || text.chars().any(|c| c.is_control() && c != '\n') {
                    return Err(No::Bad);
                }
                let field = Field { names: vec![label.split(" (in: ").next().unwrap_or_default().into()], ..Field::default() };
                if self.rules.refuse_field(&field) || has_card(text) { Err(No::Person) } else { Ok(()) }
            }
            Call::Open { url, .. } => {
                let to = Site::of(url).ok_or(No::Bad)?;
                if self.rules.refuse_page(url) {
                    Err(No::Person)
                } else if to.as_str() == site {
                    Ok(())
                } else {
                    Err(No::NotGranted)
                }
            }
            _ => Ok(()),
        }
    }

    /// The person decides by the label, so there has to be one, and by `which`, so it is "1 of 2" and nothing else.
    fn named(&self, label: &str, which: &Option<String>) -> Result<(), No> {
        let number = |n: &str| (1..=5).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit());
        let good = which.as_ref().is_none_or(|w| w.split_once(" of ").is_some_and(|(n, all)| number(n) && number(all)));
        if label.trim().is_empty() || label.len() > LONGEST_LABEL || !good { Err(No::Bad) } else { Ok(()) }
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
        let dev: serde_json::Value = serde_json::from_str(include_str!("../../../extensions/chrome/dev.json")).unwrap();
        assert_eq!(crate::EXTENSION_ID, if cfg!(feature = "dev") { dev["id"].as_str().unwrap() } else { &cases.extension_id });
        assert!(!cfg!(feature = "dev") || dev["host"] == crate::HOST_NAME);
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
        let shot = |tab, site: &str| policy.check(&Call::Read { tab, site: site.into(), tree: false });
        assert_eq!(shot(1, A), Ok(()));
        assert_eq!(shot(1, "https://b.example"), Err(No::Moved));
        assert_eq!(shot(2, "https://www.paypal.com"), Err(No::NoTab), "also when the extension says that it was given");
        assert_eq!((shot(3, "https://other.example"), shot(9, A)), (Err(No::NoTab), Err(No::NoTab)));
    }

    #[test]
    fn what_is_for_the_person_is_never_passed_on() {
        let policy = given();
        let click = |label: &str| policy.check(&Call::Click { tab: 1, site: A.into(), target: 1, label: label.into(), which: None });
        assert_eq!((click("Send"), click("Pay now"), click(" ")), (Ok(()), Err(No::Person), Err(No::Bad)));
        assert_eq!((click("Delete (in: How to pay)"), click("Pay (in: Invoice 7)")), (Ok(()), Err(No::Person)));
        let of = |which: &str| policy.check(&Call::Click { tab: 1, site: A.into(), target: 1, label: "Delete".into(), which: Some(which.into()) });
        assert_eq!(of("1 of 2"), Ok(()));
        for bad in ["", "1", "1 of ", "the one of them", "1 of 2, yes", "1 of 200000"] {
            assert_eq!(of(bad), Err(No::Bad), "{bad}");
        }
        let write = |label: &str, text: &str| policy.check(&Call::Fill { tab: 1, site: A.into(), target: 1, label: label.into(), which: None, text: text.into() });
        assert_eq!(write("Comment", "two\nlines"), Ok(()));
        assert_eq!(write("Password", "x"), Err(No::Person));
        assert_eq!(write("Comment", "4111 1111 1111 1111"), Err(No::Person));
        assert_eq!((write("Comment", "a\u{1b}[0m"), write("Comment", &"x".repeat(LONGEST_TEXT + 1))), (Err(No::Bad), Err(No::Bad)));
        let go = |url: &str| policy.check(&Call::Open { tab: 1, site: A.into(), url: url.into() });
        assert_eq!((go("https://a.example/x?y=1"), go("https://b.example/")), (Ok(()), Err(No::NotGranted)));
        assert_eq!((go("https://a.example/login"), go("https://www.paypal.com/")), (Err(No::Person), Err(No::Person)));
        for url in ["javascript:alert(1)", "file:///etc/passwd", "https://b.example@evil.example/", "chrome://settings", "http://b.example/"] {
            assert_eq!(go(url), Err(No::Bad), "{url}");
        }
    }
}
