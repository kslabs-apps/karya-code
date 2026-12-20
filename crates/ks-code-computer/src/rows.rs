//! Which of several: "Delete" says nothing when each row has one. Such an element gets the words of its row, which the
//! person reads in the question and which have to be true when it is done.

use std::collections::HashMap;

use crate::desktop::{Element, Role, Value};
use crate::text::{LONGEST_LABEL, shown};

const MOST_WORDS: usize = 6;

/// What the person is told. The number is never among the words: those are the app's, which can write anything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Place {
    /// "1 of 2", if several look the same in the question.
    pub which: Option<String>,
    pub words: String,
    pub parts: Vec<usize>,
}

/// The elements of one reading, parents before what is in them.
pub struct Rows<'a> {
    all: &'a [Element],
    parent: Vec<Option<usize>>,
    /// Where what is in an element ends.
    end: Vec<usize>,
    /// By what the question says of them, which is the label and not the kind. Words and frames are none of them.
    alike: HashMap<(bool, String), Vec<usize>>,
}

/// What an element says for itself. Never what stands in a field.
pub fn words_of(e: &Element) -> &str {
    match &e.value {
        _ if !e.label.trim().is_empty() => e.label.trim(),
        Value::Text(text) if e.role == Role::Text => text.trim(),
        _ => "",
    }
}

fn seen_as(e: &Element) -> (bool, String) {
    (e.role.passive(), shown(&e.label, LONGEST_LABEL))
}

impl<'a> Rows<'a> {
    pub fn of(all: &'a [Element]) -> Rows<'a> {
        let (mut parent, mut end, mut alike) = (Vec::with_capacity(all.len()), vec![all.len(); all.len()], HashMap::<_, Vec<usize>>::new());
        let mut open: Vec<usize> = Vec::new();
        for (n, e) in all.iter().enumerate() {
            while let Some(last) = open.pop_if(|o| all[*o].depth >= e.depth) {
                end[last] = n;
            }
            parent.push(open.last().copied());
            open.push(n);
            alike.entry(seen_as(e)).or_default().push(n);
        }
        Rows { all, parent, end, alike }
    }

    /// None where the label alone says which one it is.
    pub fn place(&self, n: usize) -> Option<Place> {
        let e = &self.all[n];
        let twins = &self.alike[&seen_as(e)];
        let above = |from: usize| std::iter::successors(self.parent[from], |p| self.parent[*p]);
        // A row without a label is known by what is in it.
        let own = (e.role == Role::Row && e.label.trim().is_empty()).then_some(n);
        let row = own.into_iter().chain(above(n).filter(|p| self.all[*p].role == Role::Row)).map(|r| self.words(r, n)).find(|p| !p.words.is_empty());
        let mut place = match row {
            Some(place) => place,
            None if twins.len() == 1 => return None,
            // As far up as it is still the only one of its name.
            None => {
                let lonely = |p: &usize| twins.iter().filter(|t| (*p..self.end[*p]).contains(*t)).count() == 1;
                above(n).take_while(lonely).last().map(|p| self.words(p, n)).unwrap_or_default()
            }
        };
        if twins.len() > 1 {
            let which = twins.iter().position(|t| *t == n).unwrap_or(0) + 1;
            place.which = Some(format!("{which} of {}", twins.len()));
        }
        Some(place)
    }

    /// What is written in an element, without what `but` says. Buttons only if there is nothing else.
    fn words(&self, inside: usize, but: usize) -> Place {
        let pick = |buttons: bool| {
            let mut place = Place::default();
            for n in (inside..self.end[inside]).filter(|n| *n != but) {
                let e = &self.all[n];
                let words = words_of(e);
                let button = matches!(e.role, Role::Button | Role::CheckBox | Role::MenuItem | Role::Tab);
                if e.value == Value::Secret || button != buttons || words.is_empty() || place.words.contains(words) {
                    continue;
                }
                let comma = if place.words.is_empty() { "" } else { ", " };
                place.words += &format!("{comma}{}", words.chars().take(60).collect::<String>());
                place.parts.push(n);
                if place.parts.len() == MOST_WORDS {
                    break;
                }
            }
            place
        };
        Some(pick(false)).filter(|p| !p.parts.is_empty()).unwrap_or_else(|| pick(true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::element;
    use crate::picture::Rect;

    fn all(of: &[(usize, Role, &str)]) -> Vec<Element> {
        of.iter().enumerate().map(|(n, (depth, role, label))| Element { depth: *depth, ..element(n as u64, *role, label, Rect::default()) }).collect()
    }

    fn places(of: &[Element]) -> Vec<Option<String>> {
        let rows = Rows::of(of);
        (0..of.len()).map(|n| rows.place(n).map(|p| format!("{}: {}", p.which.unwrap_or_default(), p.words))).collect()
    }

    #[test]
    fn a_button_in_a_row_says_which_row() {
        use Role::*;
        let of = all(&[(0, Window, "Notes"), (1, List, ""), (2, Row, ""), (3, Row, ""), (4, Text, "Milk"), (3, Row, ""), (4, Button, "Delete"), (2, Row, ""), (3, Text, "Bread"), (3, Button, "Delete"), (1, Button, "Save")]);
        let of = places(&of);
        assert_eq!((of[6].as_deref(), of[9].as_deref(), of[10].as_deref(), of[0].as_deref()), (Some("1 of 2: Milk"), Some("2 of 2: Bread"), None, None));
        assert_eq!((of[2].as_deref(), of[7].as_deref()), (Some("2 of 5: Milk"), Some("5 of 5: Bread")));
    }

    #[test]
    fn what_is_in_no_row_is_known_by_what_is_around_it_or_by_its_number() {
        use Role::*;
        let cards = all(&[(0, Window, "Shop"), (1, Group, ""), (2, Text, "Milk"), (2, Button, "Delete"), (1, Group, ""), (2, Text, "Bread"), (2, Button, "Delete")]);
        assert_eq!((places(&cards)[3].as_deref(), places(&cards)[6].as_deref()), (Some("1 of 2: Milk"), Some("2 of 2: Bread")));
        let bare = all(&[(0, Window, "Shop"), (1, Button, "Delete"), (1, Button, "Delete")]);
        assert_eq!(places(&bare)[2].as_deref(), Some("2 of 2: "));
    }

    #[test]
    fn the_words_of_a_row_are_never_those_in_a_field() {
        let mut of = all(&[(0, Role::Row, ""), (1, Role::Field, "Name"), (1, Role::Field, "Lock"), (1, Role::Text, ""), (1, Role::Button, "Delete")]);
        (of[1].value, of[2].value, of[3].value) = (Value::Text("typed".into()), Value::Secret, Value::Text("Milk".into()));
        assert_eq!(places(&of)[4].as_deref(), Some(": Name, Milk"));
    }
}
