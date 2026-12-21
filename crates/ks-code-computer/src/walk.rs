//! The way through the elements of a window, the same on every system.

use std::time::Instant;

use crate::desktop::{Element, Fault, UNREAD, Value};
use crate::policy;
use crate::rows::words_of;

const DEEPEST: usize = 60;

/// What was found, with the node of each, and whether that is all.
pub type Walked<N> = (Vec<(N, Element)>, bool);

/// All of a window, parents first, up to a number, a depth and a moment. What goes away meanwhile is left out.
pub fn walk<N>(top: N, most: usize, until: Instant, mut read: impl FnMut(&N, usize, usize) -> Result<(Element, Vec<N>), Fault>) -> Result<Walked<N>, Fault> {
    let (mut found, mut waiting, mut whole) = (Vec::new(), vec![(top, 0)], true);
    while let Some((node, depth)) = waiting.pop() {
        if found.len() >= most || Instant::now() >= until {
            whole = false;
            break;
        }
        let (element, mut inside) = match read(&node, found.len(), depth) {
            Ok(read) => read,
            Err(fault) if found.is_empty() || matches!(fault, Fault::NotPermitted(_)) => return Err(fault),
            Err(Fault::Gone) => continue,
            Err(_) => {
                whole = false;
                continue;
            }
        };
        if depth >= DEEPEST && !inside.is_empty() {
            (whole, inside) = (false, Vec::new());
        }
        found.push((node, element));
        waiting.extend(inside.into_iter().rev().map(|n| (n, depth + 1)));
    }
    Ok((found, whole))
}

/// The value of an element, asked for only when nothing is in it: that of a document is all its text, and a secure
/// field in it would be read with it, before it is known that there is one.
pub fn with_value<N>(mut e: Element, inside: Vec<N>, value: impl FnOnce() -> Result<Option<String>, Fault>) -> Result<(Element, Vec<N>), Fault> {
    if inside.is_empty() && e.value != Value::Secret {
        e.value = value()?.filter(|v| !v.is_empty()).map_or(Value::None, Value::Text);
    }
    Ok((e, inside))
}

/// What `Hit` says of an element.
#[derive(Debug, PartialEq)]
pub struct Found {
    pub element: Element,
    pub exact: bool,
    pub secret: bool,
}

/// From what is really there outwards to the first one that was read. Each on the way is looked at as it is now: a
/// field that came after the reading may be a secure one.
pub fn around<N>(raw: N, known: impl Fn(&N) -> Option<u64>, now: impl Fn(&N, u64) -> Result<Element, Fault>, parent: impl Fn(&N) -> Result<Option<N>, Fault>) -> Result<Found, Fault> {
    let (mut at, mut found, mut first, mut secret) = (raw, None::<(Element, bool)>, None, false);
    for step in 0..=DEEPEST {
        let number = known(&at);
        let e = now(&at, number.unwrap_or(UNREAD))?;
        secret |= policy::secret(&e);
        // One that does something itself, or says something else, and was never shown to anybody, is not its parent.
        // The words of a button, as an element of their own, are that button.
        let only_words = |f: &Element| f.handle == UNREAD && f.role.passive() && !f.pressable && words_of(f) == words_of(&e);
        if found.as_ref().is_some_and(|(f, _)| number.is_some() && only_words(f)) {
            found = None;
        }
        if found.is_none() && (number.is_some() || !e.role.passive() || e.pressable || !words_of(&e).is_empty()) {
            found = Some((e.clone(), step == 0 && number.is_some()));
        }
        first.get_or_insert(e);
        let next = if number.is_some() { None } else { parent(&at)? };
        let Some(next) = next else {
            let (element, exact) = found.or(first.map(|e| (e, false))).ok_or(Fault::Gone)?;
            return Ok(Found { element, exact, secret });
        };
        at = next;
    }
    Err(Fault::System("this lies too deep in the window".into()))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::desktop::{Need, Role};
    use crate::fake;
    use crate::picture::Rect;

    /// A node is its number; each has the numbers that follow from `inside`.
    fn walked(most: usize, until: Instant, inside: impl Fn(usize) -> Result<Vec<usize>, Fault>) -> Result<(Vec<usize>, Vec<usize>, bool), Fault> {
        let (found, whole) = walk(0, most, until, |n, _, depth| Ok((Element { depth, ..fake::element(*n as u64, Role::Group, "", Rect::default()) }, inside(*n)?)))?;
        let (numbers, depths) = found.into_iter().map(|(n, e)| (n, e.depth)).unzip();
        Ok((numbers, depths, whole))
    }

    #[test]
    fn a_window_is_walked_from_the_top_and_always_ends() {
        let later = Instant::now() + Duration::from_secs(60);
        let small = |n| Ok(match n { 0 => vec![1, 4], 1 => vec![2, 3], _ => vec![] });
        assert_eq!(walked(9, later, small), Ok((vec![0, 1, 2, 3, 4], vec![0, 1, 2, 2, 1], true)));
        assert_eq!(walked(5, later, small).map(|w| w.2), Ok(true));
        assert_eq!(walked(3, later, small), Ok((vec![0, 1, 2], vec![0, 1, 2], false)));
        assert_eq!(walked(9, Instant::now(), small).map(|w| (w.0.len(), w.2)), Ok((0, false)));
        // An app that says it is inside itself.
        let (numbers, _, whole) = walked(1_000, later, |n| Ok(vec![n])).unwrap();
        assert!(numbers.len() == DEEPEST + 1 && !whole);
        let fails = |at: usize, fault: Fault| walked(9, later, move |n| if n == at { Err(fault.clone()) } else { small(n) });
        assert_eq!(fails(1, Fault::Gone), Ok((vec![0, 4], vec![0, 1], true)));
        assert_eq!(fails(1, Fault::System("no answer".into())).map(|w| w.2), Ok(false));
        assert_eq!((fails(0, Fault::Gone), fails(4, Fault::NotPermitted(Need::Look))), (Err(Fault::Gone), Err(Fault::NotPermitted(Need::Look))));
    }

    #[test]
    fn a_document_with_something_in_it_is_not_asked_for_its_text() {
        let page = || fake::element(1, Role::Area, "Page", Rect::default());
        let asked = std::cell::Cell::new(0);
        let value = || {
            asked.set(asked.get() + 1);
            Ok(Some("all of it, hunter2 too".to_owned()))
        };
        assert_eq!(with_value(page(), vec![2], value).unwrap().0.value, Value::None);
        assert_eq!(with_value(Element { value: Value::Secret, ..page() }, Vec::<u8>::new(), value).unwrap().0.value, Value::Secret);
        assert_eq!(asked.get(), 0);
        assert!(matches!(with_value(page(), Vec::<u8>::new(), value).unwrap().0.value, Value::Text(_)));
    }

    #[test]
    fn what_came_after_the_reading_is_not_taken_for_what_is_around_it() {
        // 0 is a page that was read; in it 1 a group, in that 2 the one that came.
        let found = |role, value: Value| {
            let now = |n: &u64, handle| Ok(Element { handle, value: if *n == 2 { value.clone() } else { Value::None }, ..fake::element(*n, [Role::Area, Role::Group, role][*n as usize], "", Rect::default()) });
            around(2u64, |n| (*n == 0).then_some(7), now, |n| Ok(n.checked_sub(1))).map(|f| (f.element.handle, f.element.role, f.exact, f.secret)).unwrap()
        };
        assert_eq!(found(Role::Text, Value::None), (7, Role::Area, false, false));
        assert_eq!(found(Role::Button, Value::None), (UNREAD, Role::Button, false, false));
        assert_eq!(found(Role::Field, Value::Secret), (UNREAD, Role::Field, false, true));
        assert!(found(Role::Text, Value::Secret).3);
        // 0 is a button that was read, 1 what came into it.
        let inside = |role, label: &str, pressable| {
            let now = |n: &u64, handle| Ok(Element { handle, pressable, ..fake::element(*n, if *n == 0 { Role::Button } else { role }, if *n == 0 { "Save" } else { label }, Rect::default()) });
            around(1u64, |n| (*n == 0).then_some(7), now, |n| Ok(n.checked_sub(1))).map(|f| (f.element.handle, f.exact)).unwrap()
        };
        assert_eq!((inside(Role::Text, "Save", false), inside(Role::Image, "", false)), ((7, false), (7, false)));
        assert_eq!((inside(Role::Text, "Buy now", false), inside(Role::Group, "Save", true)), ((UNREAD, false), (UNREAD, false)));
        let now = |n: &u64, handle: u64| Ok(fake::element(handle.min(*n), Role::Group, "", Rect::default()));
        assert!(around(0u64, |_| Some(7), now, |_| Ok(None)).unwrap().exact);
        assert!(around(0u64, |_| None, now, |n| Ok(Some(*n))).is_err(), "one that is in itself");
    }
}
