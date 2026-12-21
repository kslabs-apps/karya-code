//! The file `karya-voice-words.v1.json` (1.3.0, CD-123): the person's own words and what dictation learnt from
//! their corrections, to take to another computer or keep. Never sound, never a dictated text, never a key: the
//! dictionary holds none, and every entry that comes in passes the same checks as a word that is typed or learnt.
//!
//! ```json
//! {
//!   "format": "karya-voice-words",
//!   "version": 1,
//!   "words": ["Karya", "कार्य"],
//!   "corrections": [{ "heard": "cargo tommel", "word": "Cargo.toml", "times": 2 }]
//! }
//! ```
//!
//! The format and version must be exactly these, and nothing else may stand at the top; a file of a later version
//! is refused whole. An entry that is no word, or no correction that could have been heard, is counted and left
//! out, and the rest comes in.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::words::{Entry, MOST, SPAN, Words, alike, fit, same};

/// The name that Export suggests.
pub const NAME: &str = "karya-voice-words.v1.json";
pub const FORMAT: &str = "karya-voice-words";
pub const VERSION: u32 = 1;
/// A file of 500 entries has some 40 KB.
pub const LARGEST: usize = 1 << 20;
/// The most that a correction counts for: more says nothing new.
const TIMES: u32 = 1000;

/// The file as it is written.
#[derive(Serialize)]
struct File<'a> {
    format: &'static str,
    version: u32,
    words: Vec<&'a str>,
    corrections: Vec<Correction>,
}

/// The file as it is read: its entries are looked at one by one, so that one that is wrong does not keep out the rest.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    format: String,
    version: u32,
    words: Vec<Value>,
    corrections: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Correction {
    pub heard: String,
    pub word: String,
    pub times: u32,
}

/// What an import brings, or would bring.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tally {
    pub new: usize,
    /// There already, or twice in the file. What is there stays as it is.
    pub duplicates: usize,
    /// No word, or no correction that could have been heard.
    pub invalid: usize,
    /// No room: the dictionary keeps [`MOST`] entries.
    pub full: usize,
}

/// Why a file is refused whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    TooLarge,
    /// Not this file, or not readable as one.
    NotOurs,
    /// Of a later version than this app knows.
    Version(u32),
}

impl Words {
    /// The file, as pretty JSON. Only what the person may see in Settings anyway: their words and corrections.
    pub fn export(&self) -> String {
        let words = self.entries.iter().filter(|e| e.heard.is_empty()).map(|e| e.word.as_str()).collect();
        let corrections = self.entries.iter().filter(|e| !e.heard.is_empty()).map(|e| Correction { heard: e.heard.clone(), word: e.word.clone(), times: e.times.min(TIMES) }).collect();
        let file = File { format: FORMAT, version: VERSION, words, corrections };
        serde_json::to_string_pretty(&file).unwrap_or_default() + "\n"
    }

    /// Takes in what a file has and this dictionary has not. Use it on a copy to see first what it would do.
    pub fn import(&mut self, file: &[u8]) -> Result<Tally, Refused> {
        if file.len() > LARGEST {
            return Err(Refused::TooLarge);
        }
        // The version is looked at first: a later one may have other fields.
        let top: Value = serde_json::from_slice(file).map_err(|_| Refused::NotOurs)?;
        if top.get("format").and_then(Value::as_str) != Some(FORMAT) {
            return Err(Refused::NotOurs);
        }
        match top.get("version").and_then(Value::as_u64) {
            Some(v) if v == u64::from(VERSION) => {}
            Some(v) => return Err(Refused::Version(u32::try_from(v).unwrap_or(u32::MAX))),
            None => return Err(Refused::NotOurs),
        }
        let read: Read = serde_json::from_value(top).map_err(|_| Refused::NotOurs)?;
        debug_assert_eq!((read.format.as_str(), read.version), (FORMAT, VERSION));
        let mut tally = Tally::default();
        for word in read.words {
            match word {
                Value::String(word) => self.take_word(word.trim(), &mut tally),
                _ => tally.invalid += 1,
            }
        }
        for correction in read.corrections {
            match serde_json::from_value::<Correction>(correction) {
                Ok(c) => self.take_correction(&c, &mut tally),
                Err(_) => tally.invalid += 1,
            }
        }
        Ok(tally)
    }

    fn take_word(&mut self, word: &str, tally: &mut Tally) {
        if !fit(word) || word.split_whitespace().count() > SPAN {
            tally.invalid += 1;
        } else if self.entries.iter().any(|e| e.heard.is_empty() && e.word == word) {
            tally.duplicates += 1;
        } else if self.entries.len() >= MOST {
            tally.full += 1;
        } else {
            self.note("", word);
            tally.new += 1;
        }
    }

    fn take_correction(&mut self, c: &Correction, tally: &mut Tally) {
        let (heard, word) = (c.heard.trim(), c.word.trim());
        let span = |s: &str| (1..=SPAN).contains(&s.split_whitespace().count());
        if c.times == 0 || !fit(heard) || !fit(word) || !span(heard) || !span(word) || !alike(heard, word) {
            tally.invalid += 1;
        } else if self.entries.iter().any(|e: &Entry| !e.heard.is_empty() && same(&e.heard, heard)) {
            // The correction of this computer stays, also when it says another word.
            tally.duplicates += 1;
        } else if self.entries.len() >= MOST {
            tally.full += 1;
        } else {
            self.note(heard, word);
            if let Some(e) = self.entries.iter_mut().find(|e| same(&e.heard, heard)) {
                e.times = c.times.min(TIMES);
            }
            tally.new += 1;
        }
    }
}
