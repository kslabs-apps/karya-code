use super::*;
use crate::strings::Language;
use gpui::{Modifiers, TestAppContext, TestDispatcher, VisualTestContext, WindowHandle};
use ks_code_core::text::snap_to_grapheme_boundary;
use std::sync::Arc;

const TEXT: &str = "क्षत्रिय हिन्दी में टिप्पणी लिखते हैं और कम्प्यूटर पर स्क्रिप्ट चलाते हैं।\nfn main() {}\n\nअंत";

/// A field 200 wide in a window without a screen, with the system's real fonts.
fn open(text: &str) -> (WindowHandle<Field>, VisualTestContext) {
    let mut cx = TestAppContext::build_with_text_system(TestDispatcher::new(0), None, Arc::new(gpui_platform_apple::AppleTextSystem::new()));
    cx.update(|cx| {
        bind_keys(cx);
        cx.set_global(Look::new(Language::English, false));
    });
    let window = cx.open_window(size(px(200.), px(600.)), |window, cx| {
        let mut field = Field::new("test", 20, cx);
        field.set(text, cx);
        window.focus(&field.focus, cx);
        field
    });
    let cx = VisualTestContext::from_window(window.into(), &cx);
    cx.run_until_parked();
    (window, cx)
}

fn shown(window: WindowHandle<Field>, cx: &mut VisualTestContext) -> (Rc<Shaped>, Bounds<Pixels>) {
    window.update(cx, |f, _, _| f.shown.clone().unwrap()).unwrap()
}

#[test]
fn rows_and_places_are_between_akshars() {
    let (window, mut cx) = open(TEXT);
    let (shaped, _) = shown(window, &mut cx);
    assert!(shaped.rows.len() > 5, "{:?}", shaped.rows);
    assert_eq!((shaped.rows[0].start, shaped.rows.last().unwrap().end), (0, TEXT.len()));
    for (a, b) in shaped.rows.iter().zip(&shaped.rows[1..]) {
        assert_eq!(b.start - a.end, usize::from(a.line != b.line), "nothing is lost between rows but line ends");
    }
    for row in 0..shaped.rows.len() {
        assert_eq!(snap_to_grapheme_boundary(TEXT, shaped.rows[row].start), shaped.rows[row].start);
        for b in shaped.bounds.iter().copied().filter(|b| (shaped.rows[row].start..=shaped.last_place(row)).contains(b)) {
            let x = shaped.x_of(row, b);
            assert!(x >= px(0.) && x <= px(200.), "{x:?}");
            assert_eq!(shaped.x_of(row, shaped.nearest(row, x)), x);
        }
    }
}

#[test]
fn clicks_and_keys_move_through_wrapped_hindi() {
    let (window, mut cx) = open(TEXT);
    let (shaped, bounds) = shown(window, &mut cx);
    let cursor = |cx: &mut VisualTestContext| window.update(cx, |f, _, _| f.edit.cursor()).unwrap();
    let third = shaped.rows[2].clone();
    cx.simulate_click(bounds.origin + point(px(1.), shaped.line_height * 2.5), Modifiers::default());
    assert_eq!(cursor(&mut cx), third.start);
    cx.simulate_keystrokes("end");
    assert_eq!(cursor(&mut cx), shaped.last_place(2));
    cx.simulate_keystrokes("home up");
    assert_eq!(cursor(&mut cx), shaped.rows[1].start);
    // Down to the last row and over it, then back up to the beginning.
    let mut seen = vec![cursor(&mut cx)];
    for _ in 1..=shaped.rows.len() {
        cx.simulate_keystrokes("down");
        seen.push(cursor(&mut cx));
    }
    assert!(seen.is_sorted() && *seen.last().unwrap() == TEXT.len(), "{seen:?}");
    for _ in 0..=shaped.rows.len() {
        cx.simulate_keystrokes("shift-up");
    }
    window.update(&mut cx, |f, _, _| assert_eq!(f.edit.selected(), TEXT)).unwrap();
    // The edge below the text is its end, the edge above it the beginning.
    cx.simulate_click(point(bounds.left() + px(1.), bounds.bottom() + px(4.)), Modifiers::default());
    assert_eq!(cursor(&mut cx), TEXT.len());
    cx.simulate_click(bounds.origin + point(px(90.), px(-4.)), Modifiers::default());
    assert_eq!(cursor(&mut cx), 0);
}

#[test]
fn the_clipboard_takes_whole_akshars() {
    let (window, mut cx) = open("एक दो");
    cx.simulate_keystrokes("shift-left cmd-c");
    assert_eq!(cx.read_from_clipboard().unwrap().text().unwrap(), "दो");
    cx.simulate_keystrokes("cmd-x cmd-v cmd-v");
    window.update(&mut cx, |f, _, _| assert_eq!(f.text(), "एक दोदो")).unwrap();
    cx.simulate_keystrokes("cmd-z cmd-z cmd-z");
    window.update(&mut cx, |f, _, _| assert_eq!(f.text(), "एक दो")).unwrap();
}

// issue: CD-010
#[test]
fn the_first_word_in_an_empty_box_has_its_suggestions_at_the_cursor() {
    let (window, mut cx) = open("");
    let place = Bounds::new(point(px(30.), px(40.)), size(px(200.), px(21.)));
    window
        .update(&mut cx, |f, window, cx| {
            let empty = f.bounds_for_range(0..0, place, window, cx).unwrap();
            assert!(empty.origin == place.origin && empty.size.height > px(10.), "{empty:?}");
            // Written, but not drawn yet.
            f.replace_and_mark_text_in_range(None, "न", Some(1..1), window, cx);
            assert_eq!(f.bounds_for_range(0..1, place, window, cx), Some(empty));
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(&mut cx, |f, window, cx| {
            let drawn = f.bounds_for_range(0..1, place, window, cx).unwrap();
            assert!(drawn.origin == place.origin && drawn.size.width > px(3.), "{drawn:?}");
            // Emptied again.
            f.set("", cx);
        })
        .unwrap();
    cx.run_until_parked();
    window.update(&mut cx, |f, window, cx| assert_eq!(f.bounds_for_range(0..0, place, window, cx).unwrap().origin, place.origin)).unwrap();
}

/// What an input method asks and writes, in UTF-16.
#[test]
fn an_input_method_composes_hindi() {
    let (window, mut cx) = open("👍 ");
    window
        .update(&mut cx, |f, window, cx| {
            f.replace_and_mark_text_in_range(None, "नम", Some(2..2), window, cx);
            assert_eq!(f.marked_text_range(window, cx), Some(3..5));
            f.replace_text_in_range(None, "नमस्ते", window, cx);
            assert_eq!((f.text(), f.marked_text_range(window, cx)), ("👍 नमस्ते", None));
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(&mut cx, |f, window, cx| {
            let bounds = f.shown.clone().unwrap().1;
            let at = f.bounds_for_range(3..9, bounds, window, cx).unwrap();
            assert!(at.size.width > px(10.) && bounds.intersects(&at));
            assert_eq!(f.character_index_for_point(at.origin + point(px(0.5), px(5.)), window, cx), Some(3));
        })
        .unwrap();
}

// issue: CD-027
#[test]
fn a_value_set_through_accessibility_is_written_and_can_be_undone() {
    let (window, mut cx) = open("old words");
    // Only with a screen reader or the like is the tree there, and the field says that its value may be set.
    cx.simulate_accessibility_activation();
    cx.run_until_parked();
    let tree = cx.update(|w, _| w.debug_a11y_tree_json()).unwrap_or_default();
    assert!(tree.contains("SetValue") || tree.contains("setValue"), "{tree}");
    let text = |cx: &mut VisualTestContext| window.update(cx, |f, _, _| f.edit.text().to_owned()).unwrap();
    let value = accesskit::ActionData::Value("नमस्ते Karya".into());
    window.update(&mut cx, |f, w, cx| f.set_by_access(Some(&value), w, cx)).unwrap();
    assert_eq!(text(&mut cx), "नमस्ते Karya");
    // Anything else is not a text, and changes nothing.
    window.update(&mut cx, |f, w, cx| f.set_by_access(Some(&accesskit::ActionData::NumericValue(3.)), w, cx)).unwrap();
    window.update(&mut cx, |f, w, cx| f.set_by_access(None, w, cx)).unwrap();
    assert_eq!(text(&mut cx), "नमस्ते Karya");
    cx.simulate_keystrokes("cmd-z");
    assert_eq!(text(&mut cx), "old words");
}

// Spec 31 Test 5: Tab with a suggestion takes it via insert_untyped and sends nothing;
// without a suggestion Tab moves focus to the next control.
#[test]
fn tab_takes_suggestion_via_insert_untyped_without_sending_and_without_suggestion_moves_focus() {
    use gpui::{EventEmitter, InteractiveElement, ParentElement, actions};

    actions!(spec31_test, [TestFocusNext]);

    struct Harness {
        field: Entity<Field>,
        next_focus: FocusHandle,
        submits: usize,
        _sub: gpui::Subscription,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .key_context("TestHost")
                .on_action(cx.listener(|this, _: &TestFocusNext, window, cx| {
                    let accepted = this.field.focus_handle(cx).is_focused(window)
                        && this.field.update(cx, |f, cx| f.accept_suggestion(cx));
                    if !accepted {
                        window.focus_next(cx);
                    }
                    cx.notify();
                }))
                .child(self.field.clone())
                .child(div().id("next-control").track_focus(&self.next_focus))
        }
    }

    impl EventEmitter<()> for Harness {}

    let mut cx = TestAppContext::build_with_text_system(
        TestDispatcher::new(0),
        None,
        Arc::new(gpui_platform_apple::AppleTextSystem::new()),
    );
    cx.update(|cx| {
        bind_keys(cx);
        cx.bind_keys([KeyBinding::new("tab", TestFocusNext, Some("TestHost"))]);
        cx.set_global(Look::new(Language::English, false));
    });
    let window = cx.open_window(size(px(300.), px(200.)), |window, cx| {
        let field = cx.new(|cx| Field::new("composer", 4, cx));
        let next_focus = cx.focus_handle().tab_stop(true);
        let _sub = cx.subscribe(&field, |this: &mut Harness, _, event: &FieldEvent, _| {
            if matches!(event, FieldEvent::Submit) {
                this.submits += 1;
            }
        });
        window.focus(&field.focus_handle(cx), cx);
        Harness { field, next_focus, submits: 0, _sub }
    });
    let mut cx = VisualTestContext::from_window(window.into(), &cx);
    cx.run_until_parked();

    // 1. With a suggestion (even starting with `!`): Tab takes it via `insert_untyped`, sends nothing, keeps focus.
    window
        .update(&mut cx, |h, _, cx| {
            h.field.update(cx, |f, cx| {
                f.set_suggestion(
                    Some("!echo never-run".into()),
                    "Tab".into(),
                    "Suggestion: !echo never-run Press Tab to use it.".into(),
                    cx,
                );
            });
        })
        .unwrap();
    cx.simulate_keystrokes("tab");
    window
        .update(&mut cx, |h, window, cx| {
            let f = h.field.read(cx);
            assert_eq!(f.text(), "!echo never-run");
            assert!(!f.is_strictly_typed(), "must be inserted via insert_untyped");
            assert!(f.suggestion().is_none(), "suggestion cleared after accepting");
            assert_eq!(h.submits, 0, "Tab must never send");
            assert!(h.field.focus_handle(cx).is_focused(window), "focus stays in field");
        })
        .unwrap();

    // 2. Without a suggestion (box emptied): Tab moves focus to the next control.
    window
        .update(&mut cx, |h, _, cx| {
            h.field.update(cx, |f, cx| f.set("", cx));
        })
        .unwrap();
    cx.simulate_keystrokes("tab");
    window
        .update(&mut cx, |h, window, cx| {
            assert!(h.next_focus.is_focused(window), "without suggestion Tab must move focus");
            assert!(!h.field.focus_handle(cx).is_focused(window));
            assert_eq!(h.submits, 0);
        })
        .unwrap();

    // 3. Backoff classification when typing over a shown suggestion vs accepting with Tab (Claude 12:15 point 1).
    let mut shown: Option<String> = None;
    let mut backoff = ks_code_core::next_message::BackoffTracker::new();
    let on_typed = |field: &mut Field, cx: &mut Context<Field>| {
        // Mirrors `on_composer_typed_for_suggestion`: hides grey text while keeping `shown`.
        field.clear_suggestion(cx);
    };
    let on_send = |shown: &mut Option<String>, backoff: &mut ks_code_core::next_message::BackoffTracker, sent: &str| {
        if let Some(s) = shown.take() {
            if ks_code_core::next_message::BackoffTracker::is_taken(sent, &s) {
                backoff.record_taken();
            } else {
                backoff.record_missed();
            }
        }
    };

    // (a) Show suggestion -> type something else -> send -> 1 miss recorded.
    window
        .update(&mut cx, |h, window, cx| {
            window.focus(&h.field.focus_handle(cx), cx);
            h.field.update(cx, |f, cx| {
                f.set("", cx);
                f.set_suggestion(
                    Some("Run the tests".into()),
                    "Tab".into(),
                    "Suggestion: Run the tests Press Tab to use it.".into(),
                    cx,
                );
                shown = Some("Run the tests".into());
            });
        })
        .unwrap();
    cx.simulate_keystrokes("other");
    window
        .update(&mut cx, |h, _, cx| {
            let sent = h.field.update(cx, |f, cx| {
                on_typed(f, cx);
                assert!(f.suggestion().is_none(), "grey text hidden while typing");
                f.text().to_owned()
            });
            on_send(&mut shown, &mut backoff, &sent);
            assert_eq!(backoff.consecutive_misses(), 1, "typing something else and sending must record 1 miss");
        })
        .unwrap();

    // (b) Show suggestion -> take with Tab -> add a word -> send -> taken (misses reset to 0).
    window
        .update(&mut cx, |h, window, cx| {
            window.focus(&h.field.focus_handle(cx), cx);
            h.field.update(cx, |f, cx| {
                f.set("", cx);
                f.set_suggestion(
                    Some("Run the tests".into()),
                    "Tab".into(),
                    "Suggestion: Run the tests Press Tab to use it.".into(),
                    cx,
                );
                shown = Some("Run the tests".into());
            });
        })
        .unwrap();
    cx.simulate_keystrokes("tab");
    window
        .update(&mut cx, |h, window, cx| {
            let sent = h.field.update(cx, |f, cx| {
                assert_eq!(f.text(), "Run the tests");
                f.insert(" now", window, cx);
                on_typed(f, cx);
                f.text().to_owned()
            });
            on_send(&mut shown, &mut backoff, &sent);
            assert_eq!(backoff.consecutive_misses(), 0, "taking with Tab, adding a word, and sending must reset misses to 0");
        })
        .unwrap();
}

#[test]
fn b27_paste_then_clear_restores_strictly_typed_while_pasted_stays_untyped() {
    let mut cx = TestAppContext::build_with_text_system(
        TestDispatcher::new(0),
        None,
        Arc::new(gpui_platform_apple::AppleTextSystem::new()),
    );
    cx.update(|cx| {
        bind_keys(cx);
        cx.set_global(Look::new(Language::English, false));
    });
    let window = cx.open_window(size(px(300.), px(200.)), |window, cx| {
        let f = Field::new("composer", 4, cx);
        window.focus(&f.focus, cx);
        f
    });
    let mut cx = VisualTestContext::from_window(window.into(), &cx);
    cx.run_until_parked();

    // Pasted `!echo hi` must NEVER be strictly typed.
    cx.write_to_clipboard(ClipboardItem::new_string("!echo hi".into()));
    cx.simulate_keystrokes("cmd-v");
    window
        .update(&mut cx, |f, _, _| {
            assert_eq!(f.text(), "!echo hi");
            assert!(!f.is_strictly_typed(), "pasted !command must never be strictly typed");
        })
        .unwrap();

    // Clearing the field completely with Backspace/Delete resets `has_untyped_insert`.
    cx.simulate_keystrokes("cmd-a backspace");
    window
        .update(&mut cx, |f, _, _| {
            assert_eq!(f.text(), "");
            assert!(f.is_strictly_typed(), "clearing field to empty must reset untyped flag");
        })
        .unwrap();

    // Typing `!echo hi` directly afterwards IS strictly typed.
    cx.simulate_keystrokes("!echo space hi");
    window
        .update(&mut cx, |f, _, _| {
            assert_eq!(f.text(), "!echo hi");
            assert!(f.is_strictly_typed(), "genuinely typed !command after clearing must execute locally");
        })
        .unwrap();
}
