//! The person's dictionary: words that the engine heard wrong and what they should be. It learns from what the
//! person changes in a dictated text before sending it. The app keeps it encrypted, and gives it only to the
//! computers that the person paired, which merge it into theirs ([`Words::merge`], CD-141).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// A wrong word is replaced by itself only when it was corrected this often.
const SURE: u32 = 2;
pub const MOST: usize = 500;
/// Words in one correction.
pub(crate) const SPAN: usize = 3;
/// Longer texts are not compared.
const COMPARED: usize = 1500;
/// Whisper takes 224 tokens and drops the first ones of more.
const TOKENS: usize = 200;

/// Too common to be replaced by themselves.
const COMMON: &[&str] = &[
    "the", "and", "for", "are", "but", "not", "you", "all", "can", "has", "have", "had", "was", "were", "with", "this", "that", "then", "than", "there", "their", "they", "from", "when", "what", "where", "which",
    "will", "would", "should", "could", "one", "two", "new", "now", "add", "use", "set", "get", "make", "file", "code", "test", "run", "hai", "hain", "nahi", "kar", "karo", "aur", "mein", "yeh", "woh",
    "और", "है", "हैं", "नहीं", "में", "यह", "वह", "करो", "कर", "का", "की", "के", "को", "से", "पर", "भी", "था", "थी", "एक",
];

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Entry {
    /// What the engine wrote. Empty for a word that the person added.
    pub heard: String,
    pub word: String,
    pub times: u32,
    /// Counts up, to know which was not used for longest.
    used: u64,
}

impl Entry {
    /// An entry of another computer's dictionary, for [`Words::merge`].
    pub fn new(heard: String, word: String, times: u32, stamp: u64) -> Entry {
        Entry { heard, word, times, used: stamp }
    }

    /// When it was last changed or used, on the clock of all computers that share the dictionary.
    pub fn stamp(&self) -> u64 {
        self.used
    }

    /// Whether the wrong word is replaced by itself.
    pub fn replaces(&self) -> bool {
        self.times >= SURE && !self.heard.is_empty() && !COMMON.contains(&self.heard.to_lowercase().as_str())
    }
}

/// An entry that was taken out, by the person or by a newer correction of the same word, and when. So a computer
/// that still has it takes it out too, instead of bringing it back.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Gone {
    pub heard: String,
    pub word: String,
    pub at: u64,
}

/// How far past this computer's clock another computer's stamp may be (CD-163). A logical clock, not a time: a
/// person learns far fewer than this many words between two connections.
pub const AHEAD: u64 = 10_000;

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Words {
    pub(crate) entries: Vec<Entry>,
    clock: u64,
    /// Older dictionaries have none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    gone: Vec<Gone>,
}

/// One entry of a merge: there, or taken out.
enum State {
    Kept(Entry),
    Gone(Gone),
}

impl State {
    fn stamp(&self) -> u64 {
        match self {
            State::Kept(e) => e.used,
            State::Gone(g) => g.at,
        }
    }

    /// The newer of the two wins, and taking out wins at the same time. Two that are both there count as often as
    /// the one that counted more, never as both together: the same correction may be in both.
    fn meet(&mut self, other: State) {
        match (&mut *self, other) {
            (State::Kept(a), State::Kept(b)) => {
                a.times = a.times.max(b.times);
                if (b.used, std::cmp::Reverse(&b.heard)) > (a.used, std::cmp::Reverse(&a.heard)) {
                    (a.used, a.heard) = (b.used, b.heard);
                }
            }
            (_, other) => {
                let newer = other.stamp() > self.stamp() || other.stamp() == self.stamp() && matches!(other, State::Gone(_));
                if newer {
                    *self = other;
                }
            }
        }
    }
}

fn key(heard: &str, word: &str) -> (String, String) {
    (heard.to_lowercase(), word.to_owned())
}

impl Words {
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// What was taken out, for the other computers.
    pub fn gone(&self) -> &[Gone] {
        &self.gone
    }

    /// Takes another computer's dictionary in: each entry once, in the state of its newest change there or here.
    /// Entries that this computer would not have learnt are left out. True when this one changed. Two computers
    /// that merged each other's have the same entries.
    pub fn merge(&mut self, entries: impl IntoIterator<Item = Entry>, gone: impl IntoIterator<Item = Gone>) -> bool {
        let before = self.clone();
        let mut all: BTreeMap<(String, String), State> = BTreeMap::new();
        let mut put = |state: State| {
            let (heard, word) = match &state {
                State::Kept(e) => (&e.heard, &e.word),
                State::Gone(g) => (&g.heard, &g.word),
            };
            match all.entry(key(heard, word)) {
                std::collections::btree_map::Entry::Vacant(v) => drop(v.insert(state)),
                std::collections::btree_map::Entry::Occupied(mut o) => o.get_mut().meet(state),
            }
        };
        // Another computer's stamps count at most `AHEAD` past this one's clock (CD-163): one that was taken over
        // cannot set the clock so far that newer changes here never win again, even after it was revoked.
        let most = self.clock.saturating_add(AHEAD);
        let theirs: Vec<Entry> = entries.into_iter().filter(could_be_learnt).map(|e| Entry { used: e.used.min(most), ..e }).collect();
        let gone: Vec<Gone> = gone.into_iter().map(|g| Gone { at: g.at.min(most), ..g }).collect();
        let order: Vec<(String, String)> = self.entries.iter().chain(&theirs).map(|e| key(&e.heard, &e.word)).collect();
        self.entries.drain(..).map(State::Kept).for_each(&mut put);
        self.gone.drain(..).map(State::Gone).for_each(&mut put);
        theirs.into_iter().map(State::Kept).for_each(&mut put);
        gone.into_iter().filter(|g| g.word.chars().count() <= 100 && g.heard.chars().count() <= 100).map(State::Gone).for_each(&mut put);

        // As in learning, the newest correction of a word counts.
        let mut newest: BTreeMap<String, (u64, String)> = BTreeMap::new();
        for ((heard, word), state) in &all {
            if let State::Kept(e) = state
                && !heard.is_empty()
            {
                let best = newest.entry(heard.clone()).or_insert((e.used, word.clone()));
                *best = (*best).clone().max((e.used, word.clone()));
            }
        }
        for ((heard, word), state) in &mut all {
            if let State::Kept(e) = state
                && let Some((at, best)) = newest.get(heard)
                && best != word
            {
                *state = State::Gone(Gone { heard: e.heard.clone(), word: e.word.clone(), at: *at });
            }
        }

        self.clock = self.clock.max(all.values().map(State::stamp).max().unwrap_or(0));
        for at in &order {
            if let Some(State::Kept(_)) = all.get(at)
                && let Some(State::Kept(e)) = all.remove(at)
            {
                self.entries.push(e);
            }
        }
        self.gone = all.into_values().filter_map(|s| if let State::Gone(g) = s { Some(g) } else { None }).collect();
        while self.entries.len() > MOST {
            let oldest = self.entries.iter().enumerate().min_by_key(|(_, e)| (e.used, key(&e.heard, &e.word))).map(|(n, _)| n);
            oldest.map(|n| self.entries.remove(n));
        }
        self.trim_gone();
        *self != before
    }

    /// Notes that an entry was taken out here.
    fn bury(&mut self, heard: &str, word: &str) {
        self.clock = self.clock.saturating_add(1);
        self.gone.retain(|g| key(&g.heard, &g.word) != key(heard, word));
        self.gone.push(Gone { heard: heard.into(), word: word.into(), at: self.clock });
        self.trim_gone();
    }

    fn trim_gone(&mut self) {
        while self.gone.len() > MOST {
            let oldest = self.gone.iter().enumerate().min_by_key(|(_, g)| (g.at, key(&g.heard, &g.word))).map(|(n, _)| n);
            oldest.map(|n| self.gone.remove(n));
        }
    }

    /// Takes out the entries that `out` says, each noted as gone.
    fn take_out(&mut self, out: impl Fn(&Entry) -> bool) {
        let (taken, kept): (Vec<Entry>, Vec<Entry>) = std::mem::take(&mut self.entries).into_iter().partition(|e| out(e));
        self.entries = kept;
        for e in taken {
            self.bury(&e.heard, &e.word);
        }
    }

    /// A word that the person wrote into the list. False when it cannot be one.
    pub fn add(&mut self, word: &str) -> bool {
        let word = word.trim();
        let good = fit(word) && word.split_whitespace().count() <= SPAN;
        if good {
            self.note("", word);
        }
        good
    }

    /// The words that the person wrote into the list, in their order.
    pub fn own(&self) -> Vec<&str> {
        self.entries.iter().filter(|e| e.heard.is_empty()).map(|e| e.word.as_str()).collect()
    }

    /// Adds what the person typed: words or names, one per line or between commas. Gives back those that cannot be
    /// one, untouched.
    pub fn add_typed(&mut self, typed: &str) -> Vec<String> {
        typed.split(['\n', ',', '،', '\u{964}']).map(str::trim).filter(|w| !w.is_empty()).filter(|w| !self.add(w)).map(String::from).collect()
    }

    /// Takes one of the person's own words out, and with it what was learnt to become it.
    pub fn remove_own(&mut self, word: &str) {
        self.take_out(|e| e.word == word);
    }

    pub fn remove(&mut self, entry: &Entry) {
        self.take_out(|e| (&e.heard, &e.word) == (&entry.heard, &entry.word));
    }

    pub(crate) fn note(&mut self, heard: &str, word: &str) {
        // The newest correction of a word counts: an earlier one was wrong, or is not wanted any more.
        if !heard.is_empty() {
            self.take_out(|e| same(&e.heard, heard) && e.word != word);
        }
        self.gone.retain(|g| key(&g.heard, &g.word) != key(heard, word));
        self.clock = self.clock.saturating_add(1);
        let clock = self.clock;
        match self.entries.iter_mut().find(|e| same(&e.heard, heard) && e.word == word) {
            Some(e) => (e.times, e.used) = (e.times.saturating_add(1), clock),
            None => self.entries.push(Entry { heard: heard.into(), word: word.into(), times: 1, used: clock }),
        }
        if self.entries.len() > MOST {
            let oldest = self.entries.iter().enumerate().min_by_key(|(_, e)| e.used).map(|(n, _)| n);
            oldest.map(|n| self.entries.remove(n));
        }
    }

    /// Puts right what is known to be heard wrong. Everything around the words stays as it is.
    pub fn correct(&mut self, text: &str) -> String {
        let words = split(text);
        let mut out = String::with_capacity(text.len());
        let (mut at, mut copied) = (0, 0);
        while at < words.len() {
            let found = (1..=SPAN.min(words.len() - at)).rev().find_map(|n| {
                let heard = joined(&words[at..at + n]);
                // Signs between two words ("cargo. Tommel") mean that they do not belong together.
                let close = words[at..at + n].windows(2).all(|w| text[w[0].end()..w[1].start].trim().is_empty());
                // One of the person's own words, written another way: more than a large first letter.
                let own = |e: &Entry| e.heard.is_empty() && small_start(&e.word) != small_start(&heard) && plain(&e.word) == plain(&heard);
                close.then(|| self.entries.iter().position(|e| e.replaces() && same(&e.heard, &heard)).or_else(|| self.entries.iter().position(own))).flatten().map(|e| (n, e))
            });
            let Some((n, e)) = found else {
                at += 1;
                continue;
            };
            out.push_str(&text[copied..words[at].start]);
            out.push_str(&self.entries[e].word);
            copied = words[at + n - 1].end();
            self.clock = self.clock.saturating_add(1);
            self.entries[e].used = self.clock;
            at += n;
        }
        out.push_str(&text[copied..]);
        out
    }

    /// Compares what was put into the field with what the person sent, which may have more around it. Gives how
    /// many corrections were in it.
    pub fn learn(&mut self, put: &str, sent: &str) -> usize {
        let (put, sent) = (split(put), split(sent));
        if put.is_empty() || sent.is_empty() || put.len() > COMPARED || sent.len() > COMPARED {
            return 0;
        }
        let mut learnt = 0;
        for (old, new) in changes(&put, &sent) {
            if !(1..=SPAN).contains(&old.len()) || !(1..=SPAN).contains(&new.len()) {
                continue;
            }
            let (heard, word) = (joined(&old), joined(&new));
            // The person took a replacement of ours back.
            let before = self.entries.len();
            self.take_out(|e| e.replaces() && e.word == heard && same(&e.heard, &word));
            // A correction to one of the person's own words, or to a word of one, is sure at once: they said that
            // they want it.
            let own = self.entries.iter().any(|e| e.heard.is_empty() && (e.word == word || e.word.split_whitespace().any(|w| w == word)));
            if self.entries.len() == before && fit(&heard) && fit(&word) && alike(&heard, &word) {
                self.note(&heard, &word);
                if own && let Some(e) = self.entries.iter_mut().find(|e| same(&e.heard, &heard) && e.word == word) {
                    e.times = e.times.max(SURE);
                }
                learnt += 1;
            }
        }
        learnt
    }

    /// The words that the engine is told to expect: the person's own, then `others` in their order, as many as it
    /// takes. The most important ones stand at the end, where they count most.
    pub fn prompt(&self, others: &[String]) -> String {
        let mut own: Vec<&Entry> = self.entries.iter().collect();
        // The person's own words first, then what was used last.
        own.sort_by_key(|e| (!e.heard.is_empty(), std::cmp::Reverse(e.used)));
        let mut left = TOKENS;
        let mut chosen: Vec<&str> = Vec::new();
        for word in own.iter().map(|e| e.word.as_str()).chain(others.iter().map(String::as_str)) {
            if !fit(word) || chosen.contains(&word) {
                continue;
            }
            let Some(rest) = left.checked_sub(tokens(word)) else { break };
            left = rest;
            chosen.push(word);
        }
        chosen.reverse();
        chosen.join(", ")
    }
}

/// The names in a text of code that an ordinary dictionary would not have, each once, in their order.
pub fn names(code: &str) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let name = |w: &&str| {
        let inner = w.trim_matches('_');
        inner.len() > 2 && !inner.starts_with(|c: char| c.is_ascii_digit()) && (inner.contains('_') || inner.chars().skip(1).any(char::is_uppercase) && inner.chars().any(char::is_lowercase))
    };
    code.split(|c: char| !c.is_alphanumeric() && c != '_').filter(name).filter(|w| fit(w) && seen.insert(*w)).map(Into::into).collect()
}

/// More than it will be: the engine alone knows exactly.
fn tokens(word: &str) -> usize {
    let ascii = word.bytes().filter(u8::is_ascii).count();
    2 + ascii.div_ceil(3) + 2 * (word.chars().count() - ascii)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Word<'a> {
    start: usize,
    text: &'a str,
}

impl Word<'_> {
    fn end(&self) -> usize {
        self.start + self.text.len()
    }
}

/// The words without the signs around them.
fn split(text: &str) -> Vec<Word<'_>> {
    let sign = |c: char| !is_letter(c) && !c.is_numeric();
    text.split_whitespace()
        .filter_map(|w| {
            let cut = w.trim_start_matches(sign);
            let start = w.as_ptr() as usize - text.as_ptr() as usize + w.len() - cut.len();
            let cut = cut.trim_end_matches(sign);
            (!cut.is_empty()).then_some(Word { start, text: cut })
        })
        .collect()
}

/// Also the vowel signs and the virama of Devanagari, which do not all count as letters.
fn is_letter(c: char) -> bool {
    c.is_alphabetic() || is_devanagari(c)
}

fn is_devanagari(c: char) -> bool {
    matches!(c, '\u{900}'..='\u{963}' | '\u{971}'..='\u{97f}')
}

fn joined(words: &[Word]) -> String {
    words.iter().map(|w| w.text).collect::<Vec<_>>().join(" ")
}

fn small_start(s: &str) -> String {
    let mut chars = s.chars();
    chars.next().map(|c| c.to_lowercase().chain(chars).collect()).unwrap_or_default()
}

/// Letters and digits alone, in small letters: "Kumar Sumit" and "kumar-sumit" are the same.
fn plain(s: &str) -> String {
    s.chars().filter(|c| is_letter(*c) || c.is_numeric()).flat_map(char::to_lowercase).collect()
}

pub(crate) fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// Whether it may be kept: a word, and nothing that could be a key, a number, an address or a whole sentence.
pub(crate) fn fit(word: &str) -> bool {
    let digits = word.chars().filter(|c| c.is_numeric()).count();
    let letters = word.chars().filter(|c| is_letter(*c)).count();
    letters >= 2 && digits < 4 && word.chars().count() <= 40 && !word.contains(['@', '\\']) && !word.contains("//") && !word.chars().any(char::is_control) && !(digits > 1 && letters + digits >= 16)
}

/// Whether this computer could have the entry itself: a word that the person may add, or a correction that it
/// could have learnt. Another computer's dictionary brings nothing else.
fn could_be_learnt(e: &Entry) -> bool {
    let word = fit(&e.word) && e.word.split_whitespace().count() <= SPAN;
    word && (e.heard.is_empty() || fit(&e.heard) && e.heard.split_whitespace().count() <= SPAN && alike(&e.heard, &e.word))
}

/// Whether one could be the other heard wrong.
pub(crate) fn alike(heard: &str, word: &str) -> bool {
    let plain = |s: &str| s.chars().filter(|c| is_letter(*c) || c.is_numeric()).flat_map(char::to_lowercase).collect::<Vec<char>>();
    let (a, b) = (plain(heard), plain(word));
    if a == b {
        // Only large letters or signs: "github" to "GitHub" is worth it, the start of a sentence is not.
        return word.chars().skip(1).any(char::is_uppercase) || word.chars().any(|c| !is_letter(c) && !c.is_whitespace());
    }
    if a.iter().copied().any(is_devanagari) != b.iter().copied().any(is_devanagari) {
        // The same word in the other script: letters say nothing, so only one for one.
        return !heard.contains(char::is_whitespace) && !word.contains(char::is_whitespace) && a.len().min(b.len()) >= 3;
    }
    let most = a.len().max(b.len());
    a.len().min(b.len()) >= 3 && distance(&a, &b) * 5 <= most * 2
}

/// How many letters have to be changed, put in or taken out.
fn distance(a: &[char], b: &[char]) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut corner = std::mem::replace(&mut row[0], i + 1);
        for (j, y) in b.iter().enumerate() {
            let here = (corner + usize::from(x != y)).min(row[j] + 1).min(row[j + 1] + 1);
            corner = std::mem::replace(&mut row[j + 1], here);
        }
    }
    row[b.len()]
}

/// The places where the two differ, each with the words on both sides, over the longest run of equal words.
fn changes<'a>(old: &[Word<'a>], new: &[Word<'a>]) -> Vec<(Vec<Word<'a>>, Vec<Word<'a>>)> {
    let wide = new.len() + 1;
    let mut equal = vec![0u16; (old.len() + 1) * wide];
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            equal[i * wide + j] = if old[i].text == new[j].text { equal[(i + 1) * wide + j + 1] + 1 } else { equal[(i + 1) * wide + j].max(equal[i * wide + j + 1]) };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut found = Vec::new();
    let mut here = (Vec::new(), Vec::new());
    while i < old.len() || j < new.len() {
        if i < old.len() && j < new.len() && old[i].text == new[j].text {
            found.push(std::mem::take(&mut here));
            (i, j) = (i + 1, j + 1);
        } else if j == new.len() || i < old.len() && equal[(i + 1) * wide + j] >= equal[i * wide + j + 1] {
            here.0.push(old[i]);
            i += 1;
        } else {
            here.1.push(new[j]);
            j += 1;
        }
    }
    found.push(here);
    found.retain(|(a, b)| !a.is_empty() && !b.is_empty());
    found
}

#[cfg(test)]
#[path = "words_merge_test.rs"]
mod merge_tests;
