use super::*;

fn chat(thread: &str, running: usize, waiting: usize, since_ms: u64) -> ChatState {
    ChatState { thread: thread.into(), title: format!("Chat {thread}"), running, waiting, since_ms }
}

#[test]
fn a_leader_that_waits_is_not_counted_as_running() {
    let helpers = [("h1", HelperState::Running), ("h2", HelperState::Done), ("h3", HelperState::Waiting), ("h1", HelperState::Running)];
    assert_eq!(running_agents(Some(false), helpers.into_iter()), 2);
    assert_eq!(running_agents(Some(true), helpers.into_iter()), 1);
    assert_eq!(running_agents(None, [].into_iter()), 0);
}

#[test]
fn two_agents_that_wait_at_once_are_both_counted_and_the_oldest_comes_to_the_front() {
    let view = pill_view(&[chat("a", 1, 1, 900), chat("b", 1, 1, 100)], false, Language::English).unwrap();
    assert_eq!(view.title, "2 running · 2 waiting for you");
    assert_eq!(view.front, "b");
    let hindi = pill_view(&[chat("a", 2, 1, 5)], false, Language::Hindi).unwrap();
    assert_eq!(hindi.title, "2 चल रहे · 1 आपकी प्रतीक्षा में");
}

#[test]
fn there_is_no_pill_without_a_reason() {
    assert_eq!(pill_view(&[], false, Language::English), None);
    let away = pill_view(&[], true, Language::English).unwrap();
    assert_eq!((away.title.as_str(), away.front.as_str()), ("Finished", ""));
    assert_eq!(away.entries, [PillEntry::Chat { thread: String::new(), label: "Open Karya Code".into() }]);
}

#[test]
fn the_menu_lists_who_waits_before_who_runs() {
    let view = pill_view(&[chat("a", 3, 0, 0), chat("b", 0, 1, 7)], false, Language::English).unwrap();
    assert_eq!(
        view.entries,
        [
            PillEntry::Heading("Waiting for you".into()),
            PillEntry::Chat { thread: "b".into(), label: "Chat b".into() },
            PillEntry::Heading("Running".into()),
            PillEntry::Chat { thread: "a".into(), label: "Chat a (3)".into() },
            PillEntry::Line,
            PillEntry::Chat { thread: String::new(), label: "Open Karya Code".into() },
        ]
    );
}

#[test]
fn a_title_cannot_break_the_menu() {
    let mut odd = chat("a", 1, 0, 0);
    odd.title = "one\ntwo\tthree\u{202e}".repeat(20);
    let view = pill_view(&[odd], false, Language::English).unwrap();
    let PillEntry::Chat { label, .. } = &view.entries[1] else { panic!("no chat") };
    assert!(label.chars().count() <= 48 && !label.contains(['\n', '\t', '\u{202e}']), "{label}");
}
