use super::*;

fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn key(button: Button) -> Key {
    Key { primary: false, shift: false, button }
}

fn with(primary: bool, shift: bool, button: Button) -> Key {
    Key { primary, shift, button }
}

/// The text after the steps, and what is selected then.
fn after(text: &str, selected: (usize, usize), key: Key, area: bool) -> Option<(String, (usize, usize))> {
    let mut text = units(text);
    let lines = text.clone();
    let steps = edit(&text, selected, key, area, &|at| paragraph(&lines, at))?;
    let mut now = selected;
    for step in steps {
        match step {
            Step::Select(start, length) => now = (start, length),
            Step::Put(what) => {
                let put = units(&what);
                text.splice(now.0..now.0 + now.1, put.iter().copied());
                now = (now.0 + put.len(), 0);
            }
        }
    }
    Some((String::from_utf16(&text).unwrap(), now))
}

// issue: CD-029
#[test]
fn select_all_backspace_and_delete_change_the_text_as_the_keys_would() {
    let text = "Line one\nreplace THIS word.\n";
    let all = units(text).len();
    assert_eq!(after(text, (3, 0), with(true, false, Button::Letter('a')), true), Some((text.to_owned(), (0, all))));
    assert_eq!(after(text, (0, all), key(Button::Backspace), true), Some((String::new(), (0, 0))));
    assert_eq!(after("abc", (2, 0), key(Button::Backspace), false), Some(("ac".into(), (1, 0))));
    assert_eq!(after("abc", (0, 0), key(Button::Backspace), false), Some(("abc".into(), (0, 0))));
    assert_eq!(after("abc", (1, 0), key(Button::Delete), false), Some(("ac".into(), (1, 0))));
    assert_eq!(after("abc", (3, 0), key(Button::Delete), false), Some(("abc".into(), (3, 0))));
    assert_eq!(after("a🥛b", (3, 0), key(Button::Backspace), false), Some(("ab".into(), (1, 0))), "a sign of two units goes as one");
    assert_eq!(after("a🥛b", (1, 0), key(Button::Delete), false), Some(("ab".into(), (1, 0))));
    // With Command: to the start and the end of the line.
    assert_eq!(after("one\ntwo three", (8, 0), with(true, false, Button::Backspace), true), Some(("one\nthree".into(), (4, 0))));
    assert_eq!(after("one\ntwo three\nx", (5, 0), with(true, false, Button::Delete), true), Some(("one\nt\nx".into(), (5, 0))));
}

// issue: CD-029
#[test]
fn typing_keys_go_in_as_text_and_enter_only_in_several_lines() {
    assert_eq!(after("ab", (1, 0), key(Button::Space), false), Some(("a b".into(), (2, 0))));
    assert_eq!(after("ab", (0, 1), key(Button::Enter), true), Some(("\nb".into(), (1, 0))));
    assert_eq!(after("ab", (1, 0), key(Button::Tab), true), Some(("a\tb".into(), (2, 0))));
    for (button, area) in [(Button::Enter, false), (Button::Tab, false), (Button::Escape, true), (Button::Home, true), (Button::End, true), (Button::PageUp, true), (Button::PageDown, true)] {
        assert_eq!(after("ab", (1, 0), key(button), area), None, "{button:?}");
    }
    for letter in ['s', 'z', 'f', 'n', 'o'] {
        assert_eq!(after("ab", (1, 0), with(true, false, Button::Letter(letter)), true), None, "a command of the app: {letter}");
    }
    assert_eq!(after("ab", (1, 0), with(true, true, Button::Letter('a')), true), None);
}

// issue: CD-029
#[test]
fn the_arrows_move_the_place_and_with_shift_make_the_selection_larger() {
    let text = "first line\nab\nthird line";
    assert_eq!(after(text, (3, 0), key(Button::Right), true).unwrap().1, (4, 0));
    assert_eq!(after(text, (3, 0), key(Button::Left), true).unwrap().1, (2, 0));
    assert_eq!(after(text, (3, 4), key(Button::Left), true).unwrap().1, (3, 0));
    assert_eq!(after(text, (3, 4), key(Button::Right), true).unwrap().1, (7, 0));
    assert_eq!(after(text, (3, 4), with(false, true, Button::Right), true).unwrap().1, (3, 5));
    assert_eq!(after(text, (3, 4), with(false, true, Button::Left), true).unwrap().1, (2, 5));
    assert_eq!(after(text, (0, 0), key(Button::Left), true).unwrap().1, (0, 0));
    // Down keeps the column where the line is long enough, and else goes to the line's end.
    assert_eq!(after(text, (5, 0), key(Button::Down), true).unwrap().1, (13, 0));
    assert_eq!(after(text, (12, 0), key(Button::Down), true).unwrap().1, (15, 0));
    assert_eq!(after(text, (20, 0), key(Button::Down), true).unwrap().1, (24, 0));
    assert_eq!(after(text, (16, 0), key(Button::Up), true).unwrap().1, (13, 0));
    assert_eq!(after(text, (13, 0), key(Button::Up), true).unwrap().1, (2, 0));
    assert_eq!(after(text, (5, 0), key(Button::Up), true).unwrap().1, (0, 0));
    assert_eq!(after(text, (5, 0), with(false, true, Button::Down), true).unwrap().1, (5, 8));
    assert_eq!(after("ab", (1, 0), key(Button::Up), false), None, "a single line has no lines to go to");
    // With Command.
    assert_eq!(after(text, (13, 0), with(true, false, Button::Left), true).unwrap().1, (11, 0));
    assert_eq!(after(text, (12, 0), with(true, false, Button::Right), true).unwrap().1, (13, 0));
    assert_eq!(after(text, (12, 0), with(true, false, Button::Up), true).unwrap().1, (0, 0));
    assert_eq!(after(text, (12, 0), with(true, true, Button::Down), true).unwrap().1, (12, 12));
}

#[test]
fn a_place_beyond_the_text_is_taken_as_its_end() {
    assert_eq!(after("ab", (9, 4), key(Button::Backspace), false), Some(("a".into(), (1, 0))));
    assert_eq!(paragraph(&units("a\nbc"), 99), (2, 2));
    assert_eq!(paragraph(&units("a\nbc"), 1), (0, 1));
}

// issue: CD-029
#[test]
fn a_command_of_a_menu_is_the_shortcut_only_with_the_same_letter_and_shift() {
    let save = with(true, false, Button::Letter('s'));
    assert!(is_shortcut("S", 0, save) && is_shortcut("s", 0, save));
    assert!(!is_shortcut("S", 1, save) && !is_shortcut("S", 2, save) && !is_shortcut("S", 8, save) && !is_shortcut("A", 0, save) && !is_shortcut("SS", 0, save));
    assert!(is_shortcut("Z", 1, with(true, true, Button::Letter('z'))));
    assert!(!is_shortcut("S", 0, with(false, false, Button::Letter('s'))) && !is_shortcut("S", 0, key(Button::Enter)));
}
