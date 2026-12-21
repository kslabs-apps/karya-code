//! None of these reads another app or makes the system ask: what needs the permission is not called here.

use super::*;

#[test]
fn texts_lists_and_errors_of_the_system_are_read() {
    let words = ["दूध 🥛", "", "x"].map(|t| Held::word(t).unwrap());
    let list = Held::list(&words).unwrap();
    assert_eq!(list.items(2).iter().map(|w| w.text().unwrap()).collect::<Vec<_>>(), ["दूध 🥛", ""]);
    assert!(list.text().is_none() && words[0].items(9).is_empty() && words[0].yes().is_none() && words[0].number().is_none() && words[0].boxed().is_none() && words[0].field("a").is_none());
    assert!(Held::word("a").unwrap() == Held::word("a").unwrap() && Held::word("a").unwrap() != words[0]);
    assert_eq!(Held::word(&"a".repeat(9_000)).unwrap().text().unwrap().len(), LONGEST as usize);
}

#[test]
fn places_and_errors_come_out_of_their_boxes() {
    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn AXValueCreate(kind: u32, from: *const c_void) -> Ref;
    }
    let (point, error) = ([3.5f64, -2.0], NO_VALUE);
    let (point, error) = unsafe { (Held::made(AXValueCreate(AX_POINT, (&raw const point).cast())).unwrap(), Held::made(AXValueCreate(AX_ERROR, (&raw const error).cast())).unwrap()) };
    assert_eq!((point.pair(AX_POINT), point.pair(AX_SIZE), point.error()), (Some([3.5, -2.0]), None, None));
    assert_eq!((error.error(), error.pair(AX_POINT)), (Some(NO_VALUE), None));
}

#[test]
fn an_app_is_known_by_its_bundle_and_a_browser_by_what_it_opens() {
    let edit = app_of(std::process::id() as i32, Path::new("/System/Applications/TextEdit.app/Contents/MacOS/TextEdit")).unwrap();
    assert_eq!((edit.id.as_str(), edit.name.as_str(), edit.elevated, edit.browser), ("com.apple.TextEdit", "TextEdit", elevated(), false));
    assert!(app_of(1, Path::new("/System/Applications/TextEdit.app/Contents/MacOS/TextEdit")).unwrap().elevated, "a program of the system's own user");
    assert!(app_of(1, Path::new("/usr/bin/true")).is_none() && app_of(1, Path::new("/nowhere/A.app/Contents/MacOS/A")).is_none());
    // A browser that is in no list.
    let folder = std::env::temp_dir().join(format!("karya-computer-{}", std::process::id())).join("New.app");
    std::fs::create_dir_all(folder.join("Contents/MacOS")).unwrap();
    std::fs::write(
        folder.join("Contents/Info.plist"),
        r#"<?xml version="1.0"?><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>org.example.new</string><key>CFBundleURLTypes</key><array><dict><key>CFBundleURLSchemes</key><array><string>ftp</string><string>HTTPS</string></array></dict></array></dict></plist>"#,
    )
    .unwrap();
    let new = app_of(1, &folder.join("Contents/MacOS/New")).unwrap();
    assert!(new.browser && new.id == "org.example.new");
    std::fs::remove_dir_all(folder.parent().unwrap()).unwrap();
}

#[test]
fn running_programs_are_found_without_asking_them() {
    let me = std::process::id() as i32;
    assert_eq!(path_of(me).unwrap().canonicalize().unwrap(), std::env::current_exe().unwrap().canonicalize().unwrap());
    assert!(user_of(me).is_some() && path_of(-1).is_none() && user_of(-1).is_none());
    assert!(running().iter().all(|a| a.pid > 0 && !a.id.is_empty()));
}

#[test]
fn without_the_permission_it_says_so_and_what_is_not_built_too() {
    let mut mac = Mac::new(None).unwrap();
    assert_eq!(mac.ready(Need::Look).is_ok(), trusted());
    assert_eq!((mac.ready(Need::Act), mac.ready(Need::Picture)), (Err(Fault::Absent), Err(Fault::Absent)));
    assert!(matches!(mac.tree(1, 10), Err(Fault::Gone | Fault::NotPermitted(Need::Look))) && mac.again(1).is_err());
    assert_eq!((fault(NOT_PERMITTED), fault(NOT_THERE)), (Fault::NotPermitted(Need::Look), Fault::Gone));
}

// issue: CD-030
/// Makes an event and sends none. Tests run on other threads than the first one, as the work of the app does: there
/// a keyboard event says it writes nothing, and Command+A found no key (CD-030).
#[test]
fn a_letter_is_the_key_that_writes_it_also_on_another_thread_and_an_event_is_marked() {
    let found = std::thread::spawn(|| ['a', 's', 'z'].map(|l| (l, code(Button::Letter(l), signs)))).join().unwrap();
    let signs = signs();
    for (letter, key) in found {
        let key = key.unwrap_or_else(|| panic!("no key for {letter}"));
        // The keyboard's own key; a keyboard without the letter, the key of a US one.
        assert!(signs.get(usize::from(key)) == Some(&Some(letter)) || !signs.contains(&Some(letter)), "{letter}: {key}");
    }
    assert_eq!((code(Button::Enter, super::signs), code(Button::Letter('é'), super::signs).is_none_or(|k| signs[usize::from(k)] == Some('é'))), (Some(36), true));
    assert!(stroke(0, true).is_some());
}

// issue: CD-030
#[test]
fn a_letter_is_found_where_the_keyboard_has_it_and_else_where_a_us_keyboard_has_it() {
    let us: Vec<_> = (0..LETTER_KEYS).map(|k| ANSI.iter().position(|a| *a == k).map(|i| char::from(b'a' + i as u8))).collect();
    for (i, letter) in ('a'..='z').enumerate() {
        assert_eq!(letter_key(letter, &us), Some(ANSI[i]), "{letter}");
    }
    assert_eq!((letter_key('a', &us), letter_key('s', &us), letter_key('z', &us), letter_key('q', &us)), (Some(0), Some(1), Some(6), Some(12)));
    // French: A and Q change places, and so do Z and W.
    let mut french = us.clone();
    french.swap(0, 12);
    french.swap(6, 13);
    assert_eq!((letter_key('a', &french), letter_key('q', &french), letter_key('z', &french)), (Some(12), Some(0), Some(13)));
    // macOS did not say, as in CD-030, or a keyboard without Latin letters: the keys of a US keyboard.
    let russian: Vec<_> = (0..LETTER_KEYS).map(|k| char::from_u32(0x430 + u32::from(k))).collect();
    assert_eq!((letter_key('a', &[]), letter_key('s', &[None; 51]), letter_key('z', &russian)), (Some(0), Some(1), Some(6)));
    // Other signs only where the keyboard has them.
    assert_eq!((letter_key('é', &us), letter_key('A', &[]), letter_key('é', &[Some('x'), Some('é')])), (None, None, Some(1)));
}

// issue: CD-030
/// With a window the keyboard is asked only on the first thread, never here; a first thread that does not answer gives
/// the keys of a US keyboard. Without a window, here.
#[test]
fn with_a_window_the_keyboard_is_asked_on_the_first_thread_and_without_an_answer_a_us_keyboard_is_used() {
    let asked = std::cell::Cell::new(false);
    let french = || {
        let mut french: Vec<_> = (0..LETTER_KEYS).map(|k| ANSI.iter().position(|a| *a == k).map(|i| char::from(b'a' + i as u8))).collect();
        french.swap(0, 12);
        french
    };
    let there = |_look: fn() -> Vec<Option<char>>| {
        asked.set(true);
        Some(french())
    };
    assert_eq!(code(Button::Letter('q'), || signs_where(Some(there))), Some(0));
    assert!(asked.get());
    let silent = |_look: fn() -> Vec<Option<char>>| None;
    assert_eq!((signs_where(Some(silent)), code(Button::Letter('q'), || signs_where(Some(silent)))), (Vec::new(), Some(12)));
    type Signs = Vec<Option<char>>;
    type First = fn(fn() -> Signs) -> Option<Signs>;
    assert_eq!(signs_where(None::<First>), signs());
}

#[test]
fn nothing_is_done_without_a_window_for_stop() {
    let mut mac = Mac::new(None).unwrap();
    let window = Window { id: 1, title: String::new(), app: App { id: "a".into(), name: "A".into(), pid: 1, elevated: false, browser: false }, place: Rect::default() };
    let key = Key { primary: false, shift: false, button: Button::Escape };
    assert!(!mac.stop_shown());
    assert_eq!([mac.show_stop(&window), mac.press(1), mac.click(0.0, 0.0), mac.focus(1), mac.type_text("a"), mac.key(key), mac.scroll(0.0, 0.0, 1)], [const { Err(Fault::Absent) }; 7]);
}

#[test]
fn a_field_that_may_be_a_password_is_never_asked_for_its_value() {
    let named = |name: &str| Ok(name.to_owned());
    assert!(secure(Role::Field, &named("AXSecureTextField")) && !secure(Role::Field, &named("AXSearchField")));
    assert!(!secure(Role::Field, &Err(NO_VALUE)) && !secure(Role::Field, &Err(UNSUPPORTED)));
    assert!(secure(Role::Field, &Err(NO_ANSWER)) && !secure(Role::Text, &Err(NO_ANSWER)));
    assert_eq!((role_of("AXTextField", "AXSecureTextField"), role_of("AXRadioButton", "AXTabButton"), role_of("AXNew", "")), (Role::Field, Role::Tab, Role::Other));
}

#[test]
fn ranges_numbers_and_whole_texts_go_to_the_system_and_back() {
    let (range, n) = (Held::range(3, 9).unwrap(), Held::count(7).unwrap());
    assert_eq!((range.part(), range.pair(AX_POINT), n.number(), n.part()), (Some((3, 9)), None, Some(7.0), None));
    let long = Held::word(&"ab".repeat(5_000)).unwrap();
    assert_eq!((long.units(LONGEST_EDIT, false).map(|u| u.len()), long.units(4, false), long.units(4, true).map(|u| u.len())), (Some(10_000), None, Some(4)));
    assert_eq!(Held::word("🥛").unwrap().units(9, false), Some("🥛".encode_utf16().collect()));
}

#[test]
fn without_a_window_that_was_read_nothing_is_done_through_accessibility() {
    let mut mac = Mac::new(None).unwrap();
    assert_eq!(mac.keyboard().err(), Some(Fault::Gone));
    assert_eq!(mac.command(Key { primary: true, shift: false, button: Button::Letter('s') }).err(), Some(Fault::Gone));
    assert!(mac.key(Key { primary: false, shift: false, button: Button::Enter }).is_err() && mac.type_text("x").is_err());
}

// issue: CD-031
#[test]
fn a_shortcut_sends_its_modifiers_as_keys_and_ends_with_nothing_held() {
    let p = |key, down, flags| Press { key, down, flags };
    // Command+A: Command down, A down and up with Command, Command up with no flags (CD-031).
    assert_eq!(shortcut(0, true, false), [p(55, true, COMMAND), p(0, true, COMMAND), p(0, false, COMMAND), p(55, false, 0)]);
    // Command+Shift+Z: the flags grow as each goes down and shrink in the reverse order.
    let both = COMMAND | SHIFT;
    assert_eq!(shortcut(6, true, true), [p(55, true, COMMAND), p(56, true, both), p(6, true, both), p(6, false, both), p(56, false, COMMAND), p(55, false, 0)]);
    assert_eq!(shortcut(48, false, true), [p(56, true, SHIFT), p(48, true, SHIFT), p(48, false, SHIFT), p(56, false, 0)]);
    // A key alone has no modifier and no flags.
    assert_eq!(shortcut(36, false, false), [p(36, true, 0), p(36, false, 0)]);
    for (command, shift) in [(true, false), (false, true), (true, true), (false, false)] {
        let all = shortcut(0, command, shift);
        assert_eq!(all.last().unwrap().flags, 0);
        // Every key that goes down comes up again.
        for key in [0, 55, 56] {
            assert_eq!(all.iter().filter(|e| e.key == key && e.down).count(), all.iter().filter(|e| e.key == key && !e.down).count());
        }
    }
}

// issue: CD-031
#[test]
fn a_modifier_that_stays_held_is_let_go_only_if_it_was_sent_here() {
    let up = |key| Press { key, down: false, flags: 0 };
    let command_a = shortcut(0, true, false);
    // As seen on the owner's Mac: 0x20100000 after Command+A.
    assert_eq!(still_held(0x2010_0000, &command_a), [up(55)]);
    assert!(still_held(0x2000_0000, &command_a).is_empty());
    // Shift was not sent here, so it is not touched.
    assert_eq!(still_held(COMMAND | SHIFT, &command_a), [up(55)]);
    assert_eq!(still_held(COMMAND | SHIFT, &shortcut(6, true, true)), [up(55), up(56)]);
    assert!(still_held(COMMAND | SHIFT, &shortcut(36, false, false)).is_empty());
}
