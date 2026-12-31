//! Finding threads by their titles and messages. Both the index and the question go through
//! [`fold`], so Hindi typed without a nukta or with the other dot still finds its word.

use unicode_segmentation::UnicodeSegmentation;

use super::event::{Seq, ThreadId};

/// A thread that matches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub thread: ThreadId,
    pub title: String,
    /// The newest matching message; none when only the title matches.
    pub message: Option<Seq>,
    /// The words around the match, on one line; empty when only the title matches.
    pub excerpt: String,
}

/// What kind of entry matched a full-text session search (`Spec 84 §3.4`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionHitKind {
    Title,
    Message,
    Thinking,
    ToolCall,
    ToolOutput,
}

impl SessionHitKind {
    pub fn word(self) -> &'static str {
        match self {
            SessionHitKind::Title => "title",
            SessionHitKind::Message => "message",
            SessionHitKind::Thinking => "thinking",
            SessionHitKind::ToolCall => "tool_call",
            SessionHitKind::ToolOutput => "tool_output",
        }
    }

    pub fn from_word(word: &str) -> Option<Self> {
        match word {
            "title" => Some(SessionHitKind::Title),
            "message" => Some(SessionHitKind::Message),
            "thinking" => Some(SessionHitKind::Thinking),
            "tool_call" => Some(SessionHitKind::ToolCall),
            "tool_output" => Some(SessionHitKind::ToolOutput),
            _ => None,
        }
    }
}

/// One match across titles, messages, thinking blocks, tool names, or tool outputs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionHit {
    pub thread: ThreadId,
    pub title: String,
    pub kind: SessionHitKind,
    pub seq: Seq,
    pub tool_name: Option<String>,
    pub excerpt: String,
}

/// The form of a text that is compared: फ़ाइल, फ़ाइल (precomposed) and फाइल are one word, so are हाँ
/// and हां. Letter case and Latin accents are SQLite's part (`unicode61`).
pub(super) fn fold(text: &str) -> String {
    text.chars()
        .filter_map(|c| match c {
            '\u{0958}' => Some('क'),
            '\u{0959}' => Some('ख'),
            '\u{095A}' => Some('ग'),
            '\u{095B}' => Some('ज'),
            '\u{095C}' => Some('ड'),
            '\u{095D}' => Some('ढ'),
            '\u{095E}' => Some('फ'),
            '\u{095F}' => Some('य'),
            '\u{0901}' => Some('\u{0902}'),
            // nukta, and the joiners that only change how a conjunct is drawn
            '\u{093C}' | '\u{200C}' | '\u{200D}' => None,
            c => Some(c),
        })
        .collect()
}

/// The FTS5 question: every word, as a beginning. None when there is no word in it. Each word is a
/// quoted string, so nothing a person types is read as FTS5 syntax.
pub(super) fn question(typed: &str) -> Option<String> {
    let folded = fold(typed);
    let words: Vec<String> = folded.unicode_words().map(|w| format!("\"{w}\"*")).collect();
    (!words.is_empty()).then(|| words.join(" "))
}

const BEFORE: usize = 24;
const LENGTH: usize = 96;

/// About a line of `text` around the first word the question finds, never cutting an akshar.
pub(super) fn excerpt(text: &str, typed: &str) -> String {
    let key = |w: &str| fold(w).to_lowercase();
    let wanted: Vec<String> = fold(typed).unicode_words().map(key).collect();
    let at = text
        .unicode_word_indices()
        .find(|(_, w)| wanted.iter().any(|q| key(w).starts_with(q.as_str())))
        .map_or(0, |(i, _)| i);
    let start = text[..at].grapheme_indices(true).rev().take(BEFORE).last().map_or(0, |(i, _)| i);
    let end = text[start..].grapheme_indices(true).nth(LENGTH).map_or(text.len(), |(i, _)| start + i);
    let line = text[start..end].split_whitespace().collect::<Vec<_>>().join(" ");
    format!("{}{line}{}", if start > 0 { "…" } else { "" }, if end < text.len() { "…" } else { "" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_hindi_word_however_it_is_typed() {
        assert_eq!(fold("फ\u{093C}ाइल"), "फाइल");
        assert_eq!(fold("\u{095E}ाइल"), "फाइल");
        assert_eq!(fold("हाँ"), fold("हां"));
        assert_eq!(fold("Café x"), "Café x");
    }

    #[test]
    fn what_is_typed_is_never_syntax() {
        assert_eq!(question("  \"* ()- "), None);
        assert_eq!(question("a OR b\" NEAR").as_deref(), Some("\"a\"* \"OR\"* \"b\"* \"NEAR\"*"));
    }

    #[test]
    fn an_excerpt_is_one_short_line_with_whole_akshars() {
        let long = format!("{}\nनमस्ते दुनिया {}", "क्षत्रिय ".repeat(40), "और ".repeat(80));
        let e = excerpt(&long, "नमस्ते");
        assert!(e.contains("नमस्ते दुनिया") && e.starts_with('…') && e.ends_with('…') && !e.contains('\n'), "{e}");
        assert!(e.graphemes(true).count() <= LENGTH + 2);
        for part in e.trim_matches('…').split(' ').filter(|p| p.contains('ष')) {
            assert!("क्षत्रिय".graphemes(true).any(|g| part.ends_with(g)), "{part}");
        }
        assert_eq!(excerpt("short", "zzz"), "short");
    }
}
