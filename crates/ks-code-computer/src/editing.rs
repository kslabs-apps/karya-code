//! A key in a text field, done as an edit of its text instead of as a key: where the system lets this program operate
//! single apps but not send keys to the whole Mac (macOS 27.3), a text is changed through accessibility, in the app
//! that the person granted and in no other. Text is counted in UTF-16 units, as the system counts it.

use crate::desktop::{Button, Key};

/// One step of an edit, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Select from there, so many units. Nothing selected is the place where text goes.
    Select(usize, usize),
    /// Put this in the place of what is selected.
    Put(String),
}

/// A line of the text: where it starts and how long it is, without its end of line.
pub type Line = (usize, usize);

/// What a key does to a text that has `selected` (start and length) selected, or None when it is no edit of the text
/// (Enter in a single line, Escape, Home, End, the pages, and every command but select all). `line` gives the line
/// that a place is in, as the app shows it.
pub fn edit(text: &[u16], selected: (usize, usize), key: Key, area: bool, line: &dyn Fn(usize) -> Line) -> Option<Vec<Step>> {
    let end = text.len();
    let (start, length) = (selected.0.min(end), selected.1.min(end - selected.0.min(end)));
    let (first, last) = (start, start + length);
    let put = |what: &str| Some(vec![Step::Put(what.to_owned())]);
    // Without shift the selection ends at the new place; with it, it grows on that side.
    let to_back = |at: usize| Some(vec![Step::Select(if key.shift { at.min(first) } else { at }, if key.shift { last - at.min(first) } else { 0 })]);
    let to_front = |at: usize| Some(vec![Step::Select(if key.shift { first } else { at }, if key.shift { at.max(last) - first } else { 0 })]);
    let away = |from: usize, to: usize| Some(vec![Step::Select(from, to - from), Step::Put(String::new())]);
    match key.button {
        Button::Letter('a') if key.primary && !key.shift => Some(vec![Step::Select(0, end)]),
        Button::Letter(_) => None,
        Button::Space if !key.primary => put(" "),
        Button::Tab if area && !key.primary && !key.shift => put("\t"),
        Button::Enter if area && !key.primary => put("\n"),
        _ if key.primary && matches!(key.button, Button::Backspace | Button::Delete) && length > 0 => away(first, last),
        Button::Backspace if key.primary => away(line(first).0.min(first), first),
        Button::Delete if key.primary => away(first, line_end(line(first)).max(first)),
        Button::Backspace | Button::Delete if length > 0 => away(first, last),
        Button::Backspace if first == 0 => Some(Vec::new()),
        Button::Backspace => away(back(text, first), first),
        Button::Delete if first == end => Some(Vec::new()),
        Button::Delete => away(first, ahead(text, first)),
        // Up and down with Command: to the start and the end of the text; left and right: of the line.
        Button::Up if key.primary => to_back(0),
        Button::Down if key.primary => to_front(end),
        Button::Left if key.primary => to_back(line(first).0.min(first)),
        Button::Right if key.primary => to_front(line_end(line(last)).max(last)),
        // Without shift, a selection ends at its side first.
        Button::Left if length > 0 && !key.shift => to_back(first),
        Button::Right if length > 0 && !key.shift => to_front(last),
        Button::Left => to_back(back(text, first)),
        Button::Right => to_front(ahead(text, last)),
        Button::Up | Button::Down if !area => None,
        Button::Up => {
            let now = line(first);
            if now.0 == 0 {
                return to_back(0);
            }
            let above = line(now.0 - 1);
            to_back(above.0 + (first - now.0).min(above.1))
        }
        Button::Down => {
            let now = line(last);
            let after = line_end(now);
            if after >= end {
                return to_front(end);
            }
            // A line that the app wrapped goes on at its end; one that ends with an end of line, behind it.
            let next = if text[after] == u16::from(b'\n') { after + 1 } else { after };
            let below = line(next);
            to_front(below.0 + (last - now.0.min(last)).min(below.1))
        }
        _ => None,
    }
}

fn line_end((start, length): Line) -> usize {
    start + length
}

/// The place one sign before: two units for a sign beyond the first 65,536.
fn back(text: &[u16], at: usize) -> usize {
    let at = at.min(text.len());
    if at >= 2 && (0xDC00..0xE000).contains(&text[at - 1]) && (0xD800..0xDC00).contains(&text[at - 2]) { at - 2 } else { at.saturating_sub(1) }
}

fn ahead(text: &[u16], at: usize) -> usize {
    if at >= text.len() {
        return text.len();
    }
    if at + 1 < text.len() && (0xD800..0xDC00).contains(&text[at]) && (0xDC00..0xE000).contains(&text[at + 1]) { at + 2 } else { at + 1 }
}

/// The lines of a text as its ends of line make them, for an app that does not say how it shows them.
pub fn paragraph(text: &[u16], at: usize) -> Line {
    let at = at.min(text.len());
    let start = text[..at].iter().rposition(|u| *u == u16::from(b'\n')).map_or(0, |n| n + 1);
    let end = text[at..].iter().position(|u| *u == u16::from(b'\n')).map_or(text.len(), |n| at + n);
    (start, end - start)
}

/// Whether a command of a menu is the one of this key: its letter, and Command with Shift only when the key has it.
/// `modifiers` are the system's: 1 Shift, 2 Option, 4 Control, 8 without Command.
pub fn is_shortcut(letter: &str, modifiers: i64, key: Key) -> bool {
    let Button::Letter(wanted) = key.button else { return false };
    key.primary && modifiers == i64::from(key.shift) && letter.chars().count() == 1 && letter.chars().all(|c| c.eq_ignore_ascii_case(&wanted))
}

#[cfg(test)]
#[path = "editing_test.rs"]
mod tests;
