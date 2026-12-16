//! The text a person is writing: cursor, selection, undo, and what an input method (Hindi, or an
//! accent key) is composing. No window in it: the text field only draws this and passes keys on.
//! The cursor never stands inside an akshar, and deleting takes whole akshars.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use crate::text::{next_grapheme_offset, prev_grapheme_offset, snap_to_grapheme_boundary};

/// How many steps can be undone.
const UNDO_STEPS: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
struct State {
    text: String,
    anchor: usize,
    cursor: usize,
}

#[derive(Debug, Clone)]
pub struct Edit {
    now: State,
    marked: Option<Range<usize>>,
    undo: Vec<State>,
    redo: Vec<State>,
    /// Letters typed one after the other are undone together; anything else starts a new step.
    typing: bool,
    /// A field of one line turns line ends into spaces.
    one_line: bool,
}

/// Where a key moves the cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move {
    Left,
    Right,
    WordLeft,
    WordRight,
    Start,
    End,
}

impl Edit {
    pub fn new(one_line: bool) -> Edit {
        let now = State { text: String::new(), anchor: 0, cursor: 0 };
        Edit { now, marked: None, undo: Vec::new(), redo: Vec::new(), typing: false, one_line }
    }

    pub fn text(&self) -> &str {
        &self.now.text
    }

    pub fn cursor(&self) -> usize {
        self.now.cursor
    }

    pub fn selection(&self) -> Range<usize> {
        self.now.anchor.min(self.now.cursor)..self.now.anchor.max(self.now.cursor)
    }

    /// Whether the cursor is at the beginning of the selection.
    pub fn reversed(&self) -> bool {
        self.now.cursor < self.now.anchor
    }

    pub fn selected(&self) -> &str {
        &self.now.text[self.selection()]
    }

    pub fn marked(&self) -> Option<Range<usize>> {
        self.marked.clone()
    }

    /// Replaces everything, with the cursor at the end and nothing to undo (another draft is shown).
    pub fn set(&mut self, text: &str) {
        let text = self.clean(text);
        let end = text.len();
        self.now = State { text, anchor: end, cursor: end };
        self.marked = None;
        self.undo.clear();
        self.redo.clear();
        self.typing = false;
    }

    /// Takes the text out, when it is sent.
    pub fn take(&mut self) -> String {
        let text = self.now.text.clone();
        self.set("");
        text
    }

    fn clean(&self, text: &str) -> String {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        if self.one_line { text.replace('\n', " ") } else { text }
    }

    /// Puts the cursor at `offset`; `select` keeps the other end of the selection.
    pub fn place(&mut self, offset: usize, select: bool) {
        self.now.cursor = snap_to_grapheme_boundary(&self.now.text, offset);
        if !select {
            self.now.anchor = self.now.cursor;
        }
        self.typing = false;
    }

    pub fn go(&mut self, to: Move, select: bool) {
        let (text, at, range) = (&self.now.text, self.now.cursor, self.selection());
        let target = match to {
            // Without Shift an arrow first leaves the selection, at its side.
            Move::Left if !select && !range.is_empty() => range.start,
            Move::Right if !select && !range.is_empty() => range.end,
            Move::Left => prev_grapheme_offset(text, at),
            Move::Right => next_grapheme_offset(text, at),
            Move::WordLeft => word_left(text, at),
            Move::WordRight => word_right(text, at),
            Move::Start => 0,
            Move::End => text.len(),
        };
        self.place(target, select);
    }

    pub fn select_all(&mut self) {
        self.place(0, false);
        self.place(self.now.text.len(), true);
    }

    /// Selects the word at `offset` (a double click).
    pub fn select_word(&mut self, offset: usize) {
        let word = self.now.text.split_word_bound_indices().take_while(|(i, _)| *i <= offset).last();
        if let Some((start, word)) = word {
            let end = start + word.len();
            self.place(start, false);
            self.place(end, true);
        }
    }

    /// Replaces the selection with what was typed or pasted.
    pub fn insert(&mut self, text: &str) {
        let one_letter = text.graphemes(true).count() == 1 && !text.contains(['\n', ' ']);
        self.replace(self.selection(), text, one_letter);
    }

    /// Deletes the selection, or up to where `to` would move the cursor. False when nothing is there.
    pub fn delete(&mut self, to: Move) -> bool {
        if self.selection().is_empty() {
            self.go(to, true);
        }
        let range = self.selection();
        if range.is_empty() {
            return false;
        }
        self.replace(range, "", false);
        true
    }

    /// Replaces `range`. `joins` continues the undo step of the letters before it.
    fn replace(&mut self, range: Range<usize>, text: &str, joins: bool) {
        let text = self.clean(text);
        if self.marked.is_none() && !(joins && self.typing) {
            self.remember();
        }
        self.redo.clear();
        self.now.text.replace_range(range.clone(), &text);
        self.marked = None;
        // A vowel sign joins the letter before it: the end of what was typed is an end of an akshar,
        // unless letters after the cursor belong to it.
        let end = range.start + text.len();
        let end = if snap_to_grapheme_boundary(&self.now.text, end) == end { end } else { next_grapheme_offset(&self.now.text, end) };
        (self.now.anchor, self.now.cursor) = (end, end);
        self.typing = joins;
    }

    fn remember(&mut self) {
        if self.undo.len() == UNDO_STEPS {
            self.undo.remove(0);
        }
        self.undo.push(self.now.clone());
    }

    pub fn undo(&mut self) {
        if let Some(before) = self.undo.pop() {
            self.redo.push(std::mem::replace(&mut self.now, before));
            self.marked = None;
            self.typing = false;
        }
    }

    pub fn redo(&mut self) {
        if let Some(after) = self.redo.pop() {
            self.undo.push(std::mem::replace(&mut self.now, after));
            self.marked = None;
            self.typing = false;
        }
    }

    // ---- Input methods. The system counts in UTF-16. ----

    pub fn to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        let count = |to: usize| self.now.text[..to].encode_utf16().count();
        count(range.start)..count(range.end)
    }

    /// A range the system gives; one outside the text is cut to it.
    pub fn from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        let find = |wanted: usize| {
            let mut units = 0;
            for (i, c) in self.now.text.char_indices() {
                if units >= wanted {
                    return i;
                }
                units += c.len_utf16();
            }
            self.now.text.len()
        };
        let start = find(range.start);
        start..find(range.end).max(start)
    }

    /// The finished text of an input method, or plain typing. `range` is in UTF-16.
    pub fn commit(&mut self, range: Option<Range<usize>>, text: &str) {
        match range.map(|r| self.from_utf16(&r)).or_else(|| self.marked.clone()) {
            Some(range) => self.replace(range, text, false),
            None => self.insert(text),
        }
    }

    /// Text that is still being composed: shown underlined and replaced by what comes next.
    /// `selected` is the part of it that is selected, in UTF-16 from its beginning.
    pub fn compose(&mut self, range: Option<Range<usize>>, text: &str, selected: Option<Range<usize>>) {
        let range = range.map(|r| self.from_utf16(&r)).or_else(|| self.marked.clone()).unwrap_or_else(|| self.selection());
        if self.marked.is_none() {
            self.remember();
        }
        self.redo.clear();
        let text = self.clean(text);
        self.now.text.replace_range(range.clone(), &text);
        self.marked = (!text.is_empty()).then(|| range.start..range.start + text.len());
        let before = self.to_utf16(&(0..range.start)).end;
        let place = match selected {
            Some(s) => self.from_utf16(&(before + s.start..before + s.end)),
            None => range.start + text.len()..range.start + text.len(),
        };
        (self.now.anchor, self.now.cursor) = (place.start, place.end);
        self.typing = false;
    }

    /// What is composed stays as it is.
    pub fn end_composing(&mut self) {
        self.marked = None;
    }

    pub fn select_utf16(&mut self, range: &Range<usize>) {
        let range = self.from_utf16(range);
        self.place(range.start, false);
        self.place(range.end, true);
    }
}

fn is_word(part: &str) -> bool {
    part.chars().any(char::is_alphanumeric)
}

fn word_left(text: &str, at: usize) -> usize {
    text[..at].split_word_bound_indices().rfind(|(_, w)| is_word(w)).map_or(0, |(i, _)| i)
}

fn word_right(text: &str, at: usize) -> usize {
    text[at..].split_word_bound_indices().find(|(_, w)| is_word(w)).map_or(text.len(), |(i, w)| at + i + w.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(text: &str) -> Edit {
        let mut e = Edit::new(false);
        e.insert(text);
        e
    }

    #[test]
    fn moving_and_deleting_takes_whole_akshars() {
        let mut e = with("अक्षत्रि");
        e.go(Move::Left, false);
        assert_eq!(&e.text()[e.cursor()..], "त्रि");
        assert!(e.delete(Move::Left));
        assert_eq!(e.text(), "अत्रि");
        assert!(e.delete(Move::Right));
        assert_eq!(e.text(), "अ");
        assert!(!e.delete(Move::Right));
        assert!(e.delete(Move::Left) && !e.delete(Move::Left));
    }

    #[test]
    fn hindi_typed_letter_by_letter_ends_after_the_akshar() {
        let mut e = Edit::new(false);
        for c in ["क", "्", "ष", "ि"] {
            e.insert(c);
            assert_eq!(e.cursor(), e.text().len());
        }
        assert_eq!(e.text(), "क्षि");
        // A matra typed before another letter joins the one before it.
        let mut e = with("कख");
        e.go(Move::Left, false);
        e.insert("ी");
        assert_eq!((e.text(), e.cursor()), ("कीख", 6));
    }

    #[test]
    fn an_arrow_leaves_a_selection_at_its_side() {
        let mut e = with("one two");
        e.go(Move::WordLeft, true);
        assert_eq!((e.selected(), e.reversed()), ("two", true));
        e.go(Move::Right, false);
        assert_eq!(e.cursor(), 7);
        e.select_all();
        e.go(Move::Left, false);
        assert_eq!(e.cursor(), 0);
    }

    #[test]
    fn words() {
        let mut e = with("let नमस्ते = x;");
        e.go(Move::Start, false);
        let mut ends = Vec::new();
        for _ in 0..4 {
            e.go(Move::WordRight, false);
            ends.push(e.text()[..e.cursor()].to_owned());
        }
        assert_eq!(ends, ["let", "let नमस्ते", "let नमस्ते = x", "let नमस्ते = x;"]);
        e.select_word(8);
        assert_eq!(e.selected(), "नमस्ते");
        e.go(Move::End, false);
        e.delete(Move::WordLeft);
        assert_eq!(e.text(), "let नमस्ते = ");
    }

    #[test]
    fn undo_takes_back_a_typed_word_and_one_paste() {
        let mut e = Edit::new(false);
        for c in "first".chars() {
            e.insert(&c.to_string());
        }
        e.insert(" ");
        e.insert("pasted text");
        e.undo();
        assert_eq!(e.text(), "first ");
        e.undo();
        assert_eq!(e.text(), "first");
        e.undo();
        assert_eq!(e.text(), "");
        e.undo();
        e.redo();
        e.redo();
        assert_eq!(e.text(), "first ");
        e.insert("x");
        e.redo();
        assert_eq!(e.text(), "first x", "after a change there is nothing to do again");
    }

    #[test]
    fn line_ends() {
        let mut e = with("a\r\nb\rc");
        assert_eq!(e.text(), "a\nb\nc");
        assert_eq!(e.take(), "a\nb\nc");
        let mut one = Edit::new(true);
        one.insert("a\r\nb");
        assert_eq!(one.text(), "a b");
        e.undo();
        assert_eq!(e.text(), "", "what was sent does not come back");
    }

    #[test]
    fn composing_is_one_step_and_counts_in_utf16() {
        let mut e = with("👍 ");
        e.compose(None, "na", Some(2..2));
        assert_eq!((e.marked(), e.cursor()), (Some(5..7), 7));
        e.compose(None, "नमस्", Some(0..4));
        assert_eq!(e.to_utf16(&e.marked().unwrap()), 3..7);
        e.commit(None, "नमस्ते");
        assert_eq!((e.text(), e.marked(), e.cursor()), ("👍 नमस्ते", None, e.text().len()));
        e.undo();
        assert_eq!(e.text(), "👍 ");
        e.compose(None, "x", None);
        e.compose(None, "", None);
        assert_eq!((e.text(), e.marked()), ("👍 ", None));
        assert_eq!(e.from_utf16(&(0..2)), 0..4);
        assert_eq!(e.from_utf16(&Range { start: 99, end: 5 }), 5..5, "outside is cut to the text");
        e.commit(Some(0..2), "ok");
        assert_eq!(e.text(), "ok ");
    }

    #[test]
    fn any_sequence_keeps_the_cursor_between_akshars() {
        let mut seed = 42u64;
        let mut roll = |sides: usize| {
            seed ^= seed >> 12;
            seed ^= seed << 25;
            seed ^= seed >> 27;
            (seed.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % sides
        };
        let mut e = Edit::new(false);
        let moves = [Move::Left, Move::Right, Move::WordLeft, Move::WordRight, Move::Start, Move::End];
        for _ in 0..20_000 {
            match roll(8) {
                0..=2 => e.insert(["क", "्", "ि", "ष", "a", " ", "\n", "👩‍👧", "\u{200D}", "़"][roll(10)]),
                3 => drop(e.delete(moves[roll(6)])),
                4 => e.go(moves[roll(6)], roll(2) == 0),
                5 => e.place(roll(60), roll(2) == 0),
                6 => e.undo(),
                _ => e.redo(),
            }
            if e.text().len() > 400 {
                e.take();
            }
            for at in [e.selection().start, e.selection().end] {
                assert_eq!(snap_to_grapheme_boundary(e.text(), at), at, "{:?}", e.text());
            }
        }
    }
}
