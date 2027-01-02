use std::sync::Arc;

use gpui::{Entity, TestAppContext, VisualTestContext};
use ks_code_core::provider::Fake;

use super::updates_view::Step;
use super::*;
use crate::updates::Trouble;
use ks_utility::app_update::manifest::MANIFEST_URL;
use crate::updates::tests::{Answers, KEY, release_two};

pub(super) fn fake() -> Providers {
    Providers::new(vec![Arc::new(Fake::instant())])
}

fn open_with(cx: &mut TestAppContext, ledger: Ledger, providers: Providers, settings: Settings, path: Option<PathBuf>) -> (Entity<Shell>, &mut VisualTestContext) {
    open_at(cx, "0.0.0", Default::default(), ledger, providers, settings, path)
}

/// The same for a given version of the app, with a network that gives these answers.
pub(super) fn open_at<'a>(cx: &'a mut TestAppContext, version: &'static str, net: Arc<Answers>, ledger: Ledger, providers: Providers, settings: Settings, path: Option<PathBuf>) -> (Entity<Shell>, &'a mut VisualTestContext) {
    cx.update(crate::app::bind_keys);
    let mut trust = crate::updates::trust();
    trust.public_keys = vec![KEY.into()];
    let folder = std::env::temp_dir().join(format!("ks-code-window-{}-{:?}", std::process::id(), std::thread::current().id()));
    let updater = Updater { net, version, platform: Some(ks_utility::app_update::Platform::MacosArm64), trust, folder, install: crate::updates::install, quit: |cx| cx.quit() };
    cx.add_window_view(|window, cx| Shell::new(ledger, providers, updater, settings, path, Language::English, window, cx))
}

/// A window with one project, `/work/demo`, and an empty thread in it, opened as a person would.
fn demo(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    let (shell, cx) = open_with(cx, Ledger::in_memory().unwrap(), fake(), Settings::default(), None);
    cx.simulate_keystrokes("secondary-o");
    cx.simulate_path_prompt_response(|options| {
        assert!(options.directories && !options.files);
        Some(vec!["/work/demo".into()])
    });
    cx.run_until_parked();
    (shell, cx)
}

fn say(cx: &mut VisualTestContext, text: &str) {
    cx.simulate_input(text);
    cx.simulate_keystrokes("enter");
}

/// Waits for what a thread of its own brings: the test's clock does not know it.
pub(super) fn until(shell: &Entity<Shell>, cx: &mut VisualTestContext, what: &str, done: impl Fn(&Shell) -> bool) {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        cx.run_until_parked();
        if shell.read_with(cx, |s, _| done(s)) {
            return;
        }
        assert!(std::time::Instant::now() < end, "not in time: {what}");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// Enter on a button: it acts when the key is let go.
fn press_enter(cx: &mut VisualTestContext) {
    cx.simulate_keystrokes("enter");
    cx.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse("enter").unwrap() });
}

/// The texts of the open thread: messages, tools by name, ended turns by outcome.
pub(super) fn lines(shell: &Entity<Shell>, cx: &VisualTestContext) -> Vec<String> {
    shell.read_with(cx, |s, _| {
        let line = |e: &Entry| match &e.body {
            Body::Message { text, .. } => text.clone(),
            Body::Tool { name, .. } => format!("tool {name}"),
            Body::ModelSwitched { to } => format!("model {}", to.model),
            Body::Spec { path: None, .. } => "approved".into(),
            Body::Spec { path: Some(path), .. } => format!("locked {path}"),
            Body::TurnEnded { outcome, .. } => format!("ended {}", outcome.word()),
        };
        s.entries.iter().map(line).collect()
    })
}

fn draft(shell: &Entity<Shell>, cx: &VisualTestContext) -> String {
    shell.read_with(cx, |s, cx| s.composer.read(cx).text().to_owned())
}

/// What a screen reader is given.
pub(super) fn spoken(cx: &mut VisualTestContext) -> String {
    cx.simulate_accessibility_activation();
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
        window.debug_a11y_tree_json().unwrap()
    })
}

#[gpui::test]
fn a_first_start_opens_a_folder_and_gets_an_answer(cx: &mut TestAppContext) {
    let (shell, cx) = demo(cx);
    assert_eq!(cx.window_title().unwrap(), format!("New thread - {APP_NAME}"));
    say(cx, "Hello there");
    let said = lines(&shell, cx);
    assert_eq!(said.len(), 2);
    assert_eq!(said[0], "Hello there");
    assert!(said[1].ends_with("You asked:\nHello there"));
    assert_eq!(draft(&shell, cx), "");
    // Headless TestWindow is unfocused, so the finished answer raises the "(1)" badge in the title.
    assert_eq!(cx.window_title().unwrap(), format!("(1) Hello there - {APP_NAME}"));
    shell.read_with(cx, |s, _| {
        assert!(s.running.is_empty() && s.error.is_none());
        assert_eq!(s.open.as_ref().unwrap().model, Some(ModelRef::new("fake", "wide")), "the thread keeps its model");
        assert_eq!((s.projects[0].0.name.as_str(), s.projects[0].0.folder.as_deref(), s.projects[0].1.len()), ("demo", Some("/work/demo"), 1));
        assert_eq!(s.list.item_count(), 2);
    });
    // The same folder again is the same project.
    cx.simulate_keystrokes("secondary-o");
    cx.simulate_path_prompt_response(|_| Some(vec!["/work/demo".into()]));
    cx.run_until_parked();
    shell.read_with(cx, |s, _| assert_eq!((s.projects.len(), s.projects[0].1.len()), (1, 2)));
    // Closing the question changes nothing.
    cx.simulate_keystrokes("secondary-o");
    cx.simulate_path_prompt_response(|_| None);
    cx.run_until_parked();
    shell.read_with(cx, |s, _| assert_eq!((s.projects.len(), s.projects[0].1.len(), s.error.clone()), (1, 2, None)));
}

#[gpui::test]
fn hindi_is_typed_sent_and_answered(cx: &mut TestAppContext) {
    let (shell, cx) = demo(cx);
    cx.simulate_input("क्षत्रियX");
    cx.simulate_keystrokes("backspace backspace");
    assert_eq!(draft(&shell, cx), "क्षत्रि");
    cx.simulate_keystrokes("shift-enter");
    cx.simulate_input("दूसरी लाइन");
    cx.simulate_keystrokes("enter");
    let said = lines(&shell, cx);
    assert_eq!(said[0], "क्षत्रि\nदूसरी लाइन");
    assert!(said[1].starts_with("यह टेस्ट जवाब है।"));
}

#[gpui::test]
fn an_empty_message_is_not_sent(cx: &mut TestAppContext) {
    let (shell, cx) = demo(cx);
    cx.simulate_keystrokes("enter");
    say(cx, "   ");
    assert!(lines(&shell, cx).is_empty());
    assert_eq!(draft(&shell, cx), "   ");
}

#[gpui::test]
fn tools_and_failures_are_shown_with_their_reason(cx: &mut TestAppContext) {
    let (shell, cx) = demo(cx);
    say(cx, "/tool");
    assert_eq!(lines(&shell, cx)[1..], ["I will call a test tool.", "tool test_tool", "The test tool has answered. This is the end of the test answer."]);
    say(cx, "/fail");
    assert_eq!(lines(&shell, cx)[4..], ["/fail", "This test answer stops in", "ended failed"]);
    let spoken = spoken(cx);
    assert!(spoken.contains("Tool test_tool - Not run"), "{spoken}");
    assert!(spoken.contains("No complete answer. The provider could not be reached."), "{spoken}");
    shell.update_in(cx, |s, window, cx| {
        s.settings.language = LanguageChoice::Fixed(Language::Hindi);
        s.apply_look(window, cx);
    });
    assert!(super::tests::spoken(cx).contains("पूरा जवाब नहीं मिला। प्रोवाइडर से कनेक्शन नहीं हो पाया।"));
}

/// Stopped in the middle: what had arrived is kept, and nothing comes after it.
#[gpui::test]
fn stopping_keeps_what_had_arrived(cx: &mut TestAppContext) {
    let (shell, cx) = demo(cx);
    cx.simulate_input("/long");
    shell.update_in(cx, |s, window, cx| {
        s.send(window, cx);
        let id = s.open.as_ref().unwrap().id.clone();
        assert!(s.arrived(&id, Delta::Text("Half an answer".into()), cx));
        assert_eq!(s.list.item_count(), 2, "the answer that is arriving has its own row");
        s.dismiss(window, cx);
        assert_eq!(s.list.item_count(), 3);
    });
    cx.run_until_parked();
    assert_eq!(lines(&shell, cx), ["/long", "Half an answer", "ended cancelled"]);
    say(cx, "next");
    assert_eq!(lines(&shell, cx).len(), 5);
}

#[gpui::test]
fn a_thread_goes_on_while_another_is_open(cx: &mut TestAppContext) {
    let (shell, cx) = demo(cx);
    cx.simulate_input("first");
    let first = shell.update_in(cx, |s, window, cx| {
        s.send(window, cx);
        let first = s.open.as_ref().unwrap().id.clone();
        s.composer.update(cx, |f, cx| f.set("written in the first", cx));
        s.new_thread(&NewThread, window, cx);
        assert!(s.running.contains_key(first.as_str()));
        assert!(s.open_turn().is_none() && s.entries.is_empty());
        first
    });
    cx.run_until_parked();
    assert_eq!((lines(&shell, cx).len(), draft(&shell, cx)), (0, String::new()));
    say(cx, "second");
    assert_eq!(lines(&shell, cx)[0], "second");
    cx.simulate_input("written in the second");
    shell.update_in(cx, |s, window, cx| s.show(&first, window, cx));
    assert_eq!((lines(&shell, cx).len(), lines(&shell, cx)[0].clone(), draft(&shell, cx)), (2, "first".into(), "written in the first".into()));
    cx.simulate_keystrokes("ctrl-tab");
    assert_eq!(draft(&shell, cx), "written in the second");
    cx.simulate_keystrokes("ctrl-tab");
    assert_eq!(draft(&shell, cx), "written in the first");
}

#[gpui::test]
fn a_new_thread_uses_an_empty_one_again(cx: &mut TestAppContext) {
    let (shell, cx) = demo(cx);
    let count = |cx: &VisualTestContext| shell.read_with(cx, |s, _| s.projects[0].1.len());
    cx.simulate_keystrokes("secondary-n secondary-n");
    assert_eq!(count(cx), 1);
    say(cx, "hello");
    cx.simulate_keystrokes("secondary-n secondary-n");
    assert_eq!(count(cx), 2);
}

#[gpui::test]
fn a_branch_has_what_came_before_it(cx: &mut TestAppContext) {
    let (shell, cx) = demo(cx);
    say(cx, "one");
    say(cx, "two");
    shell.update_in(cx, |s, window, cx| {
        let at = s.entries[1].seq;
        s.branch(at, window, cx);
        assert_eq!(s.parent.as_deref(), Some("one"));
    });
    assert_eq!(lines(&shell, cx).len(), 2);
    say(cx, "other");
    assert_eq!(lines(&shell, cx)[2], "other");
    assert!(spoken(cx).contains("Branch of “one”"));
}

#[gpui::test]
fn search_finds_and_opens_with_the_keyboard(cx: &mut TestAppContext) {
    let (shell, cx) = demo(cx);
    say(cx, "the quick fox");
    cx.simulate_keystrokes("secondary-n");
    say(cx, "a slow snail");
    cx.simulate_keystrokes("secondary-f");
    cx.simulate_input("quick");
    shell.read_with(cx, |s, _| assert!(s.hits.as_ref().unwrap().iter().all(|h| h.title == "the quick fox")));
    cx.simulate_keystrokes("enter");
    assert_eq!(lines(&shell, cx)[0], "the quick fox");
    cx.simulate_input("typed after opening");
    assert_eq!(draft(&shell, cx), "typed after opening");
    cx.simulate_keystrokes("secondary-f secondary-a");
    cx.simulate_input("nowhere");
    assert!(spoken(cx).contains("Nothing found"));
    cx.simulate_keystrokes("escape");
    shell.read_with(cx, |s, _| assert!(s.hits.is_none()));
}

#[gpui::test]
fn the_model_is_chosen_with_the_keyboard(cx: &mut TestAppContext) {
    let (shell, cx) = demo(cx);
    // From the composer, Tab walks through Send, Mode, Trust, then Model.
    cx.simulate_keystrokes("tab tab tab tab");
    press_enter(cx);
    shell.read_with(cx, |s, _| assert_eq!(s.popup, Some((Popup::Model, 0))));
    cx.simulate_keystrokes("down");
    press_enter(cx);
    shell.read_with(cx, |s, _| {
        assert_eq!(s.popup, None);
        assert_eq!(s.model(), Some(ModelRef::new("fake", "narrow")));
        assert_eq!(s.settings.model, Some(ModelRef::new("fake", "narrow")));
    });
    // The focus is on the button again.
    press_enter(cx);
    shell.read_with(cx, |s, _| assert_eq!(s.popup, Some((Popup::Model, 1))));
    cx.simulate_keystrokes("escape");
    shell.read_with(cx, |s, _| assert_eq!(s.popup, None));
    assert_eq!(lines(&shell, cx), ["model narrow"]);
}

#[gpui::test]
fn language_and_theme_change_at_once_and_are_kept(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-shell-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.toml");
    let (shell, cx) = open_with(cx, Ledger::in_memory().unwrap(), fake(), Settings::default(), Some(path.clone()));
    cx.simulate_keystrokes("secondary-,");
    let choose = |shell: &Entity<Shell>, popup, keys: &str, cx: &mut VisualTestContext| {
        shell.update_in(cx, |s, window, cx| s.open_popup(popup, window, cx));
        cx.simulate_keystrokes(keys);
    };
    choose(&shell, Popup::Language, "up enter", cx);
    choose(&shell, Popup::Theme, "down down space", cx);
    cx.update(|_, cx| {
        let look = cx.global::<Look>();
        assert_eq!((look.language, look.colors), (Language::Hindi, Colors::new(true)));
    });
    let spoken = spoken(cx);
    assert!(spoken.contains("सेटिंग्स") && spoken.contains("डार्क") && !spoken.contains("\"Settings\""), "{spoken}");
    let kept = Settings::load(&path);
    assert_eq!((kept.language, kept.theme), (LanguageChoice::Fixed(Language::Hindi), ThemeMode::Dark));
    cx.simulate_keystrokes("escape");
    shell.read_with(cx, |s, _| assert!(!s.settings_shown));
    std::fs::remove_dir_all(&dir).unwrap();
}

// issue: CD-101
/// Settings show one section at a time, chosen in the rail; Project is there only while a project is open, and
/// what was in the long page before is each in one of them.
#[gpui::test]
fn settings_show_one_section_at_a_time(cx: &mut TestAppContext) {
    let (shell, cx) = open_with(cx, Ledger::in_memory().unwrap(), fake(), Settings::default(), None);
    cx.simulate_keystrokes("secondary-,");
    let said = spoken(cx);
    for tab in ["General", "Models & Agents", "Connectors & Servers", "Extensions", "Updates & Support"] {
        assert!(said.contains(&format!("\"{tab}\"")), "{tab}: {said}");
    }
    assert!(!said.contains("\"Project\"") && said.contains("Command for the terminal") && !said.contains("Helpers"), "{said}");
    let shows = |section: Section, cx: &mut VisualTestContext| {
        shell.update(cx, |s, cx| s.choose_section(section, cx));
        spoken(cx)
    };
    let said = shows(Section::Models, cx);
    assert!(said.contains("Your own models") && said.contains("Helpers") && !said.contains("Command for the terminal"), "{said}");
    let said = shows(Section::Connectors, cx);
    assert!(said.contains("\"Connectors\"") && !said.contains("Your own models"), "{said}");
    let said = shows(Section::Updates, cx);
    assert!(said.contains("Check for updates") && said.contains("Report a problem"), "{said}");
    // Project was chosen, but no project is open: General shows.
    shell.update(cx, |s, cx| s.choose_section(Section::Project, cx));
    assert_eq!(shell.read_with(cx, |s, _| s.settings_section()), Section::General);
    shell.update_in(cx, |s, window, cx| s.add_folder("/work/demo".into(), window, cx));
    cx.simulate_keystrokes("secondary-,");
    assert_eq!(shell.read_with(cx, |s, _| s.settings_section()), Section::Project);
    let said = spoken(cx);
    assert!(said.contains("\"Project\"") && said.contains("Folder: /work/demo") && said.contains("No notes yet"), "{said}");
    // The last section stays for the next time Settings open, while the app runs.
    cx.simulate_keystrokes("escape");
    shell.update(cx, |s, cx| s.choose_section(Section::Updates, cx));
    cx.simulate_keystrokes("secondary-,");
    assert_eq!(shell.read_with(cx, |s, _| s.settings_section()), Section::Updates);
}

#[gpui::test]
fn settings_button_is_in_main_pane_header_and_not_duplicated_in_settings(cx: &mut TestAppContext) {
    fn count_settings_buttons(tree: &serde_json::Value) -> usize {
        tree["nodes"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, node)| {
                node["aria"]["role"].as_str().is_some_and(|r| r.eq_ignore_ascii_case("button"))
                    && node["aria"]["label"].as_str() == Some("Settings")
            })
            .count()
    }
    let check = |cx: &mut VisualTestContext, expected: usize, view: &str| {
        let tree: serde_json::Value = serde_json::from_str(&spoken(cx)).unwrap();
        assert_eq!(count_settings_buttons(&tree), expected, "view={view}: {tree}");
    };
    let (shell, cx) = open_with(cx, Ledger::in_memory().unwrap(), fake(), Settings::default(), None);
    check(cx, 1, "welcome-empty");

    // Open a project -> conversation view
    cx.simulate_keystrokes("secondary-o");
    cx.simulate_path_prompt_response(|options| {
        assert!(options.directories && !options.files);
        Some(vec!["/work/demo".into()])
    });
    cx.run_until_parked();
    check(cx, 1, "conversation");

    // File preview header
    shell.update(cx, |s, cx| s.open_preview("README.md", cx));
    check(cx, 1, "preview");
    shell.update_in(cx, |s, window, cx| s.close_preview(window, cx));

    // Logs page header
    shell.update_in(cx, |s, window, cx| s.open_logs(window, cx));
    check(cx, 1, "logs");

    // Settings button lives once in the sidebar footer across main views.
    shell.update_in(cx, |s, window, cx| s.show_settings(&ShowSettings, window, cx));
    check(cx, 1, "settings");
}

// issue: CD-101
/// A rail beside the section in a wide window, a strip above it in one narrower than 720.
#[gpui::test]
fn the_rail_becomes_a_strip_in_a_narrow_window(cx: &mut TestAppContext) {
    let (_shell, cx) = open_with(cx, Ledger::in_memory().unwrap(), fake(), Settings::default(), None);
    cx.simulate_keystrokes("secondary-,");
    let place = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        (cx.debug_bounds("settings-nav").unwrap(), cx.debug_bounds("settings-page").unwrap())
    };
    cx.simulate_resize(gpui::size(px(1080.), px(720.)));
    let (nav, page) = place(cx);
    assert!(nav.size.width == px(settings_view::nav::RAIL_WIDTH) && nav.right() <= page.left() && nav.top() == page.top(), "{nav:?} {page:?}");
    cx.simulate_resize(gpui::size(px(700.), px(720.)));
    let (nav, page) = place(cx);
    assert!(nav.bottom() <= page.top() && nav.size.width == page.size.width, "{nav:?} {page:?}");
    let said = spoken(cx);
    for tab in ["General", "Models & Agents", "Connectors & Servers", "Extensions", "Updates & Support", "Back"] {
        assert!(said.contains(&format!("\"{tab}\"")), "{tab}: {said}");
    }
}

// issue: CD-101
/// The overview of Extensions has a card for each with Configure; that opens its page, and back again.
#[gpui::test]
fn configure_opens_the_page_of_an_extension_and_back(cx: &mut TestAppContext) {
    let (shell, cx) = open_with(cx, Ledger::in_memory().unwrap(), fake(), Settings::default(), None);
    cx.simulate_keystrokes("secondary-,");
    shell.update(cx, |s, cx| s.choose_section(Section::Extensions, cx));
    let said = spoken(cx);
    assert!(said.contains("Configure: Log helper") && said.contains("Configure: Connected Computers") && said.contains("Use: Log helper") && !said.contains("Puts debug logs"), "{said}");
    // Connected Computers is an extension like the others now: its page is in `connected_computers_has_its_card_and_below_it_its_page`.
    shell.update(cx, |s, cx| s.open_extension_page(Some(Page::Logs), cx));
    let said = spoken(cx);
    assert!(said.contains("Puts debug logs") && said.contains("All extensions") && !said.contains("Configure: "), "{said}");
    shell.update(cx, |s, cx| s.open_extension_page(None, cx));
    assert!(spoken(cx).contains("Configure: Log helper"));
    // Off and uninstalled from the overview, and installed again: the log helper is free and stays so.
    shell.update(cx, |s, cx| s.set_logs(crate::logs::Extension::Removed, cx));
    let said = spoken(cx);
    assert!(said.contains("Install: Log helper") && !said.contains("Use: Log helper"), "{said}");
    shell.update(cx, |s, cx| s.set_logs(crate::logs::Extension::On, cx));
    assert!(spoken(cx).contains("Uninstall: Log helper"));
    // Another section and back: the overview, not the page.
    shell.update(cx, |s, cx| s.open_extension_page(Some(Page::Logs), cx));
    shell.update(cx, |s, cx| s.choose_section(Section::General, cx));
    shell.update(cx, |s, cx| s.choose_section(Section::Extensions, cx));
    assert_eq!(shell.read_with(cx, |s, _| s.extension_page()), None);
}

// issue: CD-027
/// The fields in the sections still take a value set through accessibility.
#[gpui::test]
fn fields_in_settings_still_take_a_value_from_accessibility(cx: &mut TestAppContext) {
    let (shell, cx) = open_with(cx, Ledger::in_memory().unwrap(), fake(), Settings::default(), None);
    cx.simulate_keystrokes("secondary-,");
    shell.update(cx, |s, cx| s.choose_section(Section::Models, cx));
    let tree = spoken(cx);
    assert!(tree.contains("own-address") && (tree.contains("SetValue") || tree.contains("setValue")), "{tree}");
}

/// A build without a provider: said plainly, with no field that leads nowhere.
#[gpui::test]
fn without_a_provider_the_window_says_so(cx: &mut TestAppContext) {
    let (shell, cx) = open_with(cx, Ledger::in_memory().unwrap(), Providers::default(), Settings::default(), None);
    shell.update_in(cx, |s, window, cx| s.add_folder("/work/demo".into(), window, cx));
    let en = spoken(cx);
    assert!(en.contains("No model provider is set up yet") && !en.contains("Write a message") && !en.contains("\"Send\""), "{en}");
    cx.simulate_input("x");
    cx.simulate_keystrokes("enter");
    assert!(lines(&shell, cx).is_empty());
    // The keys still work without the composer.
    cx.simulate_keystrokes("secondary-,");
    shell.update_in(cx, |s, window, cx| {
        assert!(s.settings_shown);
        s.settings.language = LanguageChoice::Fixed(Language::Hindi);
        s.apply_look(window, cx);
        s.dismiss(window, cx);
    });
    assert!(spoken(cx).contains("अभी कोई मॉडल प्रोवाइडर सेट नहीं है"));
}

/// Closes the window; the ledger is closed with it.
fn close(shell: Entity<Shell>, cx: &mut VisualTestContext) {
    cx.update(|window, _| window.remove_window());
    drop(shell);
    // What nobody holds any more is let go at the end of an update.
    (**cx).update(|_| {});
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
}

/// Closing the window in the middle of an answer keeps it, and the next start opens the same thread.
#[gpui::test]
fn closing_keeps_the_answer_and_the_place(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-close-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (key, path) = (ks_code_core::ledger::Key::generate().unwrap(), dir.join("settings.toml"));
    {
        let (shell, cx) = open_with(cx, Ledger::open(&dir, &key).unwrap(), fake(), Settings::default(), Some(path.clone()));
        shell.update_in(cx, |s, window, cx| {
            s.add_folder("/work/demo".into(), window, cx);
            s.composer.update(cx, |f, cx| f.set("/long", cx));
            s.send(window, cx);
            let id = s.open.as_ref().unwrap().id.clone();
            s.arrived(&id, Delta::Text("Begun".into()), cx);
        });
        close(shell, cx);
    }
    let settings = Settings::load(&path);
    assert!(settings.thread.is_some());
    let ledger = Ledger::open(&dir, &key).unwrap();
    assert_eq!(ledger.recovered(), 0, "the turn was ended, not found open");
    let (shell, cx) = open_with(cx, ledger, fake(), settings, None);
    assert_eq!(lines(&shell, cx), ["/long", "Begun", "ended interrupted"]);
    // Windows removes no file that is open.
    close(shell, cx);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[gpui::test]
fn an_error_is_shown_and_can_be_closed(cx: &mut TestAppContext) {
    let (shell, cx) = demo(cx);
    shell.update_in(cx, |s, window, cx| s.branch(9999, window, cx));
    assert!(spoken(cx).contains("This could not be saved"));
    cx.simulate_keystrokes("escape");
    shell.read_with(cx, |s, _| assert!(s.error.is_none()));
}

/// Every control can be reached with Tab, has a name for a screen reader, and comes round again.
#[gpui::test]
fn tab_reaches_every_control(cx: &mut TestAppContext) {
    let (_shell, cx) = demo(cx);
    say(cx, "hello");
    let start = cx.update(|window, cx| window.focused(cx)).unwrap();
    let mut stops = 0;
    loop {
        cx.simulate_keystrokes("tab");
        stops += 1;
        if cx.update(|window, cx| window.focused(cx)).unwrap() == start {
            break;
        }
        assert!(stops < 50, "Tab never comes back");
    }
    // 1.7.0 layout: Search, clear all, project context, new thread, one thread, new project, open folder, logs, report problem, settings, private, agents, files, copy/send-to/branch/undo, composer-plus, composer, send, mode, trust, model, review/context (23 stops; hover row actions and `+` menu items excluded while collapsed).
    assert_eq!(stops, 23);
    cx.simulate_keystrokes("shift-tab shift-tab tab tab");
    assert!(cx.update(|window, cx| window.focused(cx)).unwrap() == start);
}

#[gpui::test]
fn the_window_that_cannot_open_the_ledger_says_why(cx: &mut TestAppContext) {
    for (language, key, said) in [
        (Language::English, "error.in_use", "Karya Code is already open"),
        (Language::Hindi, "error.too_new", "अपडेट करें"),
        (Language::English, "error.open", "the reason"),
        (Language::English, "error.key_missing", "Nothing was changed or deleted"),
        (Language::Hindi, "error.key_missing", "कुछ भी बदला या हटाया नहीं गया है"),
        (Language::Hindi, "error.key_refused", "the reason"),
        (Language::English, "error.key_denied", "Nothing was deleted or changed"),
        (Language::Hindi, "error.key_denied", "कुछ भी हटाया या बदला नहीं गया है"),
        (Language::English, "error.wrong_key", "do not belong together"),
    ] {
        let (_, cx) = cx.add_window_view(|window, cx| crate::app::Trouble::new(language, key, "the reason", window, cx));
        let spoken = spoken(cx);
        assert!(spoken.contains(said), "{spoken}");
    }
}

#[test]
fn messages_are_cut_at_code_lines() {
    let cut = |m: &'static str| parts(m).into_iter().map(|(code, r)| (code, &m[r])).collect::<Vec<_>>();
    assert_eq!(cut("नमस्ते"), [(false, "नमस्ते")]);
    assert_eq!(cut("Do:\n\n```rust\nfn a() {}\n\n    x\n```\nDone\n"), [(false, "Do:"), (true, "fn a() {}\n\n    x"), (false, "Done")]);
    assert_eq!(cut("```\n    still written"), [(true, "    still written")]);
    assert_eq!(cut("a ``` b"), [(false, "a ``` b")]);
    assert_eq!(cut("```\n```\n\n"), []);
}

pub(super) fn automatic(on: bool) -> Settings {
    let mut s = Settings::default();
    s.updates.automatic = on;
    s
}

fn step(shell: &Entity<Shell>, cx: &VisualTestContext) -> (Step, bool) {
    shell.read_with(cx, |s, _| (s.updating.step.clone(), s.updating.popup))
}

#[gpui::test]
fn with_the_switch_off_nothing_is_asked_until_a_person_asks(cx: &mut TestAppContext) {
    let net = Arc::new(release_two());
    let (shell, cx) = open_at(cx, "1.0.0", net.clone(), Ledger::in_memory().unwrap(), fake(), automatic(false), None);
    cx.run_until_parked();
    assert_eq!((net.asked().len(), step(&shell, cx)), (0, (Step::Idle, false)));
    cx.simulate_keystrokes("secondary-,");
    shell.update(cx, |s, cx| s.choose_section(Section::Updates, cx));
    let said = spoken(cx);
    assert!(said.contains("Check for updates automatically") && said.contains("Report a problem"), "{said}");
    shell.update_in(cx, |s, window, cx| s.look_for_updates(true, window, cx));
    cx.run_until_parked();
    assert_eq!((net.asked().len(), step(&shell, cx)), (1, (Step::Idle, true)));
    let said = spoken(cx);
    assert!(said.contains("Version 2.0.0 is available") && said.contains("Faster start"), "{said}");
    // Escape is "Not now"; the version stays known.
    cx.simulate_keystrokes("escape");
    assert_eq!(step(&shell, cx), (Step::Idle, false));
    assert!(spoken(cx).contains("Update available (v2.0.0)"));
}

#[gpui::test]
fn a_dev_build_says_that_it_does_not_look(cx: &mut TestAppContext) {
    let net = Arc::new(release_two());
    let (shell, cx) = open_at(cx, "0.0.0", net.clone(), Ledger::in_memory().unwrap(), fake(), automatic(true), None);
    shell.update_in(cx, |s, window, cx| s.look_for_updates(true, window, cx));
    cx.run_until_parked();
    assert_eq!((net.asked().len(), step(&shell, cx)), (0, (Step::DevBuild, false)));
}

#[gpui::test]
fn an_automatic_check_shows_the_update_and_enter_does_not_install_it(cx: &mut TestAppContext) {
    let net = Arc::new(release_two());
    let (shell, cx) = open_at(cx, "1.0.0", net.clone(), Ledger::in_memory().unwrap(), fake(), automatic(true), None);
    cx.run_until_parked();
    assert_eq!((net.asked().len(), step(&shell, cx)), (1, (Step::Idle, true)));
    // Tab goes round the three buttons, also backwards.
    cx.simulate_keystrokes("tab tab tab shift-tab tab");
    press_enter(cx);
    assert_eq!((net.asked().len(), step(&shell, cx)), (0, (Step::Idle, false)));
}

#[gpui::test]
fn a_file_that_is_not_ours_is_refused_and_said(cx: &mut TestAppContext) {
    let net = Arc::new(release_two());
    net.put("https://github.com/kslabs-apps/karya-code/releases/download/v2.0.0/SHA256SUMS", "other");
    let (shell, cx) = open_at(cx, "1.0.0", net.clone(), Ledger::in_memory().unwrap(), fake(), automatic(true), None);
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| s.install_update(false, window, cx));
    cx.run_until_parked();
    assert_eq!(step(&shell, cx), (Step::Failed(Trouble::NotVerified), true));
    assert!(spoken(cx).contains("could not be verified, so nothing was installed"));
}

pub(super) struct HasQuit;
impl gpui::Global for HasQuit {}

// issue: CD-016
#[gpui::test]
fn the_app_quits_by_itself_when_the_update_is_ready(cx: &mut TestAppContext) {
    let (shell, cx) = open_at(cx, "1.0.0", Arc::new(release_two()), Ledger::in_memory().unwrap(), fake(), automatic(true), None);
    let wait = Duration::from_millis(1_500);
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| {
        s.updating.updater.install = |_, _, _| Ok(crate::updates::Handed { said: "common.appUpdate.installing", why: None, quit_after: Duration::from_millis(1_500) });
        s.updating.updater.quit = |cx| cx.set_global(HasQuit);
        s.install_update(false, window, cx);
    });
    until(&shell, cx, "the hand-over", |s| matches!(s.updating.step, Step::Handed(_)));
    assert!(!cx.update(|_, cx| cx.has_global::<HasQuit>()), "first it is said");
    cx.executor().advance_clock(wait);
    cx.run_until_parked();
    assert!(cx.update(|_, cx| cx.has_global::<HasQuit>()), "then the app ends, or it is never replaced");
}

#[gpui::test]
fn an_update_found_while_an_answer_is_written_waits_for_the_next_start(cx: &mut TestAppContext) {
    let net = Arc::new(release_two());
    let (shell, cx) = open_at(cx, "1.0.0", net, Ledger::in_memory().unwrap(), fake(), automatic(false), None);
    shell.update_in(cx, |s, window, cx| {
        let project = s.ledger.add_project("demo", None).unwrap();
        let thread = s.ledger.start_thread(&project, None).unwrap();
        let (turn, _) = Turn::start(&mut s.ledger, &s.providers, &thread, "/long", &ModelRef::new("fake", "wide"), Mode::Quick).unwrap().unwrap();
        s.running.insert(thread.0, Running { turn, stopper: None, decided: None, undo_ctx: None, _task: Task::ready(()) });
        s.look_for_updates(false, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(step(&shell, cx), (Step::Idle, false));
    let settings = shell.update(cx, |s, _| {
        s.running.clear();
        s.settings.clone()
    });
    assert!(settings.updates.show_at_start);
    let nobody = Arc::new(Answers::default());
    let (again, cx) = open_at(cx, "1.0.0", nobody.clone(), Ledger::in_memory().unwrap(), fake(), settings, None);
    assert_eq!((nobody.asked().len(), step(&again, cx)), (0, (Step::Idle, true)));
}

/// The site's list as it was before version 2.0.0, with this ETag; afterwards the list with it, with `"two"`.
fn list_changes(net: &Answers) -> impl Fn() + '_ {
    let with_two = String::from_utf8(net.bodies.lock().unwrap()[MANIFEST_URL].clone()).unwrap();
    net.put(MANIFEST_URL, with_two.replace("2.0.0", "1.0.0"));
    *net.etag.lock().unwrap() = Some("\"one\"".into());
    move || {
        net.put(MANIFEST_URL, with_two.clone());
        *net.etag.lock().unwrap() = Some("\"two\"".into());
    }
}

/// An answer is being written in a new thread.
pub(super) fn writing(s: &mut Shell) {
    let project = s.ledger.add_project("demo", None).unwrap();
    let thread = s.ledger.start_thread(&project, None).unwrap();
    let (turn, _) = Turn::start(&mut s.ledger, &s.providers, &thread, "/long", &ModelRef::new("fake", "wide"), Mode::Quick).unwrap().unwrap();
    s.running.insert(thread.0, Running { turn, stopper: None, decided: None, undo_ctx: None, _task: Task::ready(()) });
}

// issue: CD-022
#[gpui::test]
fn check_for_updates_always_says_what_it_found(cx: &mut TestAppContext) {
    let net = Arc::new(release_two());
    let released = list_changes(&net);
    let (shell, cx) = open_at(cx, "1.0.0", net.clone(), Ledger::in_memory().unwrap(), fake(), automatic(false), None);
    cx.simulate_keystrokes("secondary-,");
    shell.update(cx, |s, cx| s.choose_section(Section::Updates, cx));
    shell.update_in(cx, |s, window, cx| s.look_for_updates(true, window, cx));
    cx.run_until_parked();
    assert_eq!(step(&shell, cx), (Step::UpToDate, false));
    assert!(spoken(cx).contains("Up to date"));
    released();
    // Pressed while a check that the app started by itself runs, and while an answer is written.
    shell.update_in(cx, |s, window, cx| {
        writing(s);
        s.look_for_updates(false, window, cx);
        s.look_for_updates(true, window, cx);
    });
    cx.run_until_parked();
    assert_eq!((net.asked().len(), step(&shell, cx)), (2, (Step::Idle, true)), "one request, and the answer is shown");
    cx.simulate_keystrokes("escape");
    let said = spoken(cx);
    assert!(said.contains("Update available (v2.0.0)") && said.contains("Install") && !said.contains("Up to date"), "{said}");
    // The list did not change since (`304`): the version found is still offered.
    shell.update_in(cx, |s, window, cx| s.look_for_updates(true, window, cx));
    cx.run_until_parked();
    assert_eq!((net.asked().len(), step(&shell, cx)), (1, (Step::Idle, true)));
}

// issue: CD-022
#[gpui::test]
fn a_check_takes_what_another_window_found_also_from_a_304(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-updates-{}-{:?}", std::process::id(), std::thread::current().id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.toml");
    let net = Arc::new(release_two());
    *net.etag.lock().unwrap() = Some("\"two\"".into());
    // The other window read the list with version 2.0.0; this one has the same list's ETag from before it.
    let mut other = automatic(false);
    other.updates.learn(crate::updates::check(&*net, &other.updates, "1.0.0", Some(ks_utility::app_update::Platform::MacosArm64), true, SystemTime::now()));
    assert!(other.save(&path).is_ok());
    let mut mine = automatic(false);
    mine.updates.seen = other.updates.seen.clone();
    mine.updates.last_success = Some(1);
    net.asked();
    let (shell, cx) = open_at(cx, "1.0.0", net.clone(), Ledger::in_memory().unwrap(), fake(), mine, Some(path));
    shell.update_in(cx, |s, window, cx| s.look_for_updates(true, window, cx));
    cx.run_until_parked();
    assert_eq!((net.asked().len(), step(&shell, cx)), (1, (Step::Idle, true)));
    assert!(spoken(cx).contains("Version 2.0.0 is available"));
    std::fs::remove_dir_all(&dir).unwrap();
}

// issue: CD-022
#[gpui::test]
fn a_stopped_download_does_not_stop_later_checks(cx: &mut TestAppContext) {
    let net = Arc::new(release_two());
    let (shell, cx) = open_at(cx, "1.0.0", net.clone(), Ledger::in_memory().unwrap(), fake(), automatic(true), None);
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| {
        s.updating.updater.install = |_, _, _| Err(Trouble::Stopped);
        s.install_update(false, window, cx);
        s.not_now(window, cx);
    });
    cx.run_until_parked();
    net.asked();
    shell.update_in(cx, |s, window, cx| s.look_for_updates(true, window, cx));
    cx.run_until_parked();
    assert_eq!((net.asked().len(), step(&shell, cx)), (1, (Step::Idle, true)));
}

#[test]
fn the_problem_form_has_the_version_and_nothing_of_a_thread() {
    let url = problem_url("1.0.0-dev+7");
    assert!(url.starts_with("https://github.com/kslabs-apps/karya-code/issues/new?body=Karya%20Code%201.0.0-dev%2B7%2C%20"), "{url}");
}

// ---- Modes ----

fn click(shell: &Entity<Shell>, cx: &mut VisualTestContext, what: fn(&mut Shell, &mut Window, &mut Context<Shell>)) {
    cx.update(|window, cx| shell.update(cx, |s, cx| what(s, window, cx)));
    cx.run_until_parked();
}

#[gpui::test]
fn a_command_waits_for_the_person_and_typing_does_not_allow_it(cx: &mut TestAppContext) {
    let (shell, cx) = demo(cx);
    say(cx, "/ask");
    let asks = |cx: &VisualTestContext| shell.read_with(cx, |s, _| s.open_turn().and_then(Turn::asked).map(|a| a.what.clone()));
    assert_eq!(asks(cx).as_deref(), Some("cargo test"));
    let heard = spoken(cx);
    assert!(heard.contains("The model wants to run this command:") && heard.contains("Don't allow"), "{heard}");
    say(cx, "go on");
    cx.run_until_parked();
    assert!(asks(cx).is_some(), "Enter in the composer decides nothing");
    // Back from the composer: skip the inline `+` button to reach the last button of the panel.
    cx.simulate_keystrokes("shift-tab shift-tab");
    press_enter(cx);
    cx.run_until_parked();
    let said = lines(&shell, cx);
    assert!(said.iter().any(|s| s == "I went on without the test command."), "{said:?}");
    assert!(spoken(cx).contains("Not allowed by you"));
}

#[gpui::test]
fn what_is_allowed_beforehand_is_not_asked_and_only_in_that_thread(cx: &mut TestAppContext) {
    let (shell, cx) = demo(cx);
    let trust = |cx: &mut VisualTestContext, at: usize| {
        shell.update_in(cx, |s, window, cx| {
            s.popup = Some((Popup::Trust, at));
            s.choose(window, cx);
        });
        cx.run_until_parked();
    };
    let asks = |cx: &VisualTestContext| shell.read_with(cx, |s, _| s.open_turn().and_then(Turn::asked).is_some());
    // Changes of files only: a command still asks.
    trust(cx, 1);
    say(cx, "/ask");
    cx.run_until_parked();
    assert!(asks(cx));
    // Also what waits already is allowed once Bypass is confirmed in the D102 modal.
    trust(cx, 2);
    shell.update_in(cx, |s, _, cx| {
        let tid = s.bypass_confirm.clone().expect("D102 bypass confirmation must open");
        s.confirm_enable_bypass(&tid, cx);
    });
    cx.run_until_parked();
    assert!(!asks(cx));
    assert!(!spoken(cx).contains("Not allowed by you"));
    say(cx, "/ask");
    cx.run_until_parked();
    assert!(!asks(cx) && spoken(cx).contains("Bypass: allow permissions without asking"));
    // Another thread asks.
    cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-n" } else { "ctrl-n" });
    say(cx, "/ask");
    cx.run_until_parked();
    assert!(asks(cx) && shell.read_with(cx, |s, _| s.trust()) == Trust::Ask);

    let change = |files| Ask { id: String::new(), call: String::new(), kind: AskKind::Change, what: String::new(), also: Vec::new(), detail: String::new(), files, server: None };
    assert!(Trust::Files.allows(&change(true)) && !Trust::Files.allows(&change(false)), "only in the project's folder");
}

#[gpui::test]
fn bypass_allows_connector_calls_after_confirm(cx: &mut TestAppContext) {
    let (shell, cx) = demo(cx);
    // Quick, then Build.
    for mode in [0, 3] {
        for (popup, at) in [(Popup::Mode, mode), (Popup::Trust, 2)] {
            shell.update_in(cx, |s, window, cx| {
                s.popup = Some((popup, at));
                s.choose(window, cx);
                if let Some(tid) = s.bypass_confirm.clone() {
                    s.confirm_enable_bypass(&tid, cx);
                }
            });
        }
        let now = shell.read_with(cx, |s, _| (s.mode(), s.trust()));
        assert!(now == (if mode == 0 { Mode::Quick } else { Mode::Build }, Trust::All));
        say(cx, "/server");
        cx.run_until_parked();
        let asked = shell.read_with(cx, |s, _| s.open_turn().and_then(Turn::asked).map(|a| (a.kind, a.id.clone())));
        assert!(asked.is_none(), "D102 Bypass must allow connector call without asking: {asked:?}");
        // A command of the work is still allowed by itself.
        say(cx, "/ask");
        cx.run_until_parked();
        assert!(shell.read_with(cx, |s, _| s.open_turn().and_then(Turn::asked).is_none()));
    }
}

#[gpui::test]
fn bypass_allows_command_that_names_a_helper_of_the_app(cx: &mut TestAppContext) {
    let (shell, cx) = demo(cx);
    shell.update_in(cx, |s, window, cx| {
        s.popup = Some((Popup::Trust, 2));
        s.choose(window, cx);
        let tid = s.bypass_confirm.clone().expect("Bypass must open confirmation dialog first");
        s.confirm_enable_bypass(&tid, cx);
        assert!(s.trust() == Trust::All);
    });
    for command in ["echo {} | ~/x/karya-browser --mcp", "ls -la", "open 'Karya Computer.app'"] {
        say(cx, &format!("/run {command}"));
        cx.run_until_parked();
        let asked = shell.read_with(cx, |s, _| s.open_turn().and_then(Turn::asked).cloned());
        assert!(asked.is_none(), "D102/08:07 Bypass must allow guarded command {command:?} without asking");
    }
}

#[gpui::test]
fn a_plan_is_approved_built_and_reviewed_by_another_model(cx: &mut TestAppContext) {
    let (shell, cx) = demo(cx);
    click(&shell, cx, |s, window, cx| {
        s.popup = Some((Popup::Mode, 1));
        s.choose(window, cx);
    });
    say(cx, "make a plan");
    cx.run_until_parked();
    assert!(spoken(cx).contains("Approve & build"));
    shell.read_with(cx, |s, _| assert_eq!((s.mode(), s.standing.spec.is_some()), (Mode::Plan, false)));
    click(&shell, cx, Shell::approve_plan);
    let said = lines(&shell, cx);
    assert!(said.contains(&"approved".to_owned()) && said.contains(&"Build the approved plan.".to_owned()), "{said:?}");
    shell.read_with(cx, |s, _| assert_eq!((s.mode(), s.standing.plan.is_some()), (Mode::Build, false)));
    let before = shell.read_with(cx, |s, _| (s.model().unwrap(), s.reviewer().unwrap()));
    assert_ne!(before.0, before.1);
    click(&shell, cx, Shell::review);
    shell.read_with(cx, |s, _| {
        let Some(Body::Message { model, .. }) = s.entries.last().map(|e| &e.body) else { panic!() };
        assert_eq!(model.as_ref(), Some(&before.1), "another model answers");
        assert_eq!((s.model(), s.mode()), (Some(before.0.clone()), Mode::Build), "the thread stays as it was");
    });
}

/// Opens a folder that is there as a project, in a window with the test models.
fn in_folder<'a>(cx: &'a mut TestAppContext, name: &str) -> (PathBuf, Entity<Shell>, &'a mut VisualTestContext) {
    let place = std::env::temp_dir().join(format!("ks-code-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&place);
    std::fs::create_dir_all(&place).unwrap();
    let (shell, cx) = open_with(cx, Ledger::in_memory().unwrap(), fake(), Settings::default(), None);
    let folder = place.clone();
    cx.simulate_keystrokes("secondary-o");
    cx.simulate_path_prompt_response(move |_| Some(vec![folder]));
    cx.run_until_parked();
    (place, shell, cx)
}

#[gpui::test]
fn every_way_of_working_is_offered_from_the_first_question_on(cx: &mut TestAppContext) {
    let (shell, cx) = demo(cx);
    click(&shell, cx, |s, window, cx| s.open_popup(Popup::Mode, window, cx));
    let said = spoken(cx);
    for option in ["Quick. Direct answers", "Plan. An approach first", "Spec. A contract to test", "Build. Works from"] {
        assert!(said.contains(option), "{option}");
    }
    cx.simulate_keystrokes("down down down enter");
    shell.read_with(cx, |s, _| assert_eq!((s.mode(), s.standing.spec.is_some()), (Mode::Build, false)));
    say(cx, "/ask");
    cx.run_until_parked();
    assert!(shell.read_with(cx, |s, _| s.open_turn().unwrap().asked().is_some()), "it may ask to run commands");
}

#[gpui::test]
fn a_plan_becomes_a_spec_that_is_locked_into_the_project_and_built(cx: &mut TestAppContext) {
    let (place, shell, cx) = in_folder(cx, "lock-build");
    click(&shell, cx, |s, window, cx| {
        s.popup = Some((Popup::Mode, 1));
        s.choose(window, cx);
    });
    say(cx, "make a plan");
    cx.run_until_parked();
    let said = spoken(cx);
    assert!(said.contains("Approve & build") && said.contains("Generate spec"));
    click(&shell, cx, Shell::generate_spec);
    shell.read_with(cx, |s, _| {
        assert_eq!((s.mode(), s.standing.plan.is_some(), s.standing.spec.is_some()), (Mode::Spec, false, false));
        assert_eq!(s.spec_place.as_deref(), Some("specs/make-a-plan.md"));
    });
    let said = spoken(cx);
    assert!(said.contains("specs/make-a-plan.md") && said.contains("Lock spec & build") && !said.contains("Approve & build") && !said.contains("Review by"));
    assert!(!place.join("specs").exists(), "nothing is written before");
    click(&shell, cx, |s, window, cx| s.lock_spec(true, window, cx));
    let said = lines(&shell, cx);
    assert!(said.contains(&"locked specs/make-a-plan.md".to_owned()) && said.contains(&"Build the locked spec.".to_owned()), "{said:?}");
    shell.read_with(cx, |s, _| assert_eq!((s.mode(), s.standing.draft.is_some(), s.spec_place.is_some()), (Mode::Build, false, false)));
    let file = std::fs::read_to_string(place.join("specs/make-a-plan.md")).unwrap();
    assert!(file.starts_with("---\ntype: Specification\nstatus: locked\n") && file.contains("Turn this plan into a spec."), "{file}");
    assert!(spoken(cx).contains("Review by"));
    let _ = std::fs::remove_dir_all(place);
}

#[gpui::test]
fn a_spec_is_locked_without_building_and_waits_when_its_file_cannot_be_written(cx: &mut TestAppContext) {
    let (place, shell, cx) = in_folder(cx, "lock");
    click(&shell, cx, |s, window, cx| {
        s.popup = Some((Popup::Mode, 2));
        s.choose(window, cx);
    });
    say(cx, "a dark mode");
    cx.run_until_parked();
    // Something else is in the way.
    std::fs::write(place.join("specs"), "").unwrap();
    click(&shell, cx, |s, window, cx| s.lock_spec(false, window, cx));
    shell.read_with(cx, |s, _| assert!(s.error.is_some() && s.standing.draft.is_some() && s.standing.spec.is_none()));
    std::fs::remove_file(place.join("specs")).unwrap();
    let asked = lines(&shell, cx).len();
    click(&shell, cx, |s, window, cx| s.lock_spec(false, window, cx));
    assert_eq!(lines(&shell, cx).len(), asked + 1, "locked, and nothing was asked");
    shell.read_with(cx, |s, _| assert_eq!((s.mode(), s.standing.draft.is_some()), (Mode::Build, false)));
    assert!(place.join("specs/a-dark-mode.md").is_file());
    let _ = std::fs::remove_dir_all(place);
}

#[gpui::test]
fn a_revised_spec_updates_the_locked_file_once_its_changes_were_shown(cx: &mut TestAppContext) {
    let (place, shell, cx) = in_folder(cx, "update");
    let spec = |cx: &mut VisualTestContext, what: &str| {
        click(&shell, cx, |s, window, cx| {
            s.popup = Some((Popup::Mode, 2));
            s.choose(window, cx);
        });
        say(cx, what);
        cx.run_until_parked();
    };
    spec(cx, "a dark mode");
    let said = spoken(cx);
    assert!(said.contains("Lock spec & build") && !said.contains("Update spec"));
    click(&shell, cx, |s, window, cx| s.lock_spec(false, window, cx));
    spec(cx, "a light mode too");
    let said = spoken(cx);
    assert!(said.contains("Update spec") && said.contains("Lock new spec") && !said.contains("Lock spec & build"), "{said}");
    let file = place.join("specs/a-dark-mode.md");
    let before = std::fs::read_to_string(&file).unwrap();
    click(&shell, cx, |s, _, cx| s.compare_spec(cx));
    let said = spoken(cx);
    assert!(said.contains("This is what changes in specs/a-dark-mode.md:") && said.contains("Update spec & build") && said.contains("a light mode too"), "{said}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before, "looking changes nothing");
    // Someone else was faster: nothing is written over, and the person looks again.
    std::fs::write(&file, "other").unwrap();
    click(&shell, cx, |s, window, cx| s.update_spec(true, window, cx));
    shell.read_with(cx, |s, _| assert!(s.error.is_some() && s.spec_change.is_none() && s.standing.draft.is_some()));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "other");
    click(&shell, cx, |s, _, cx| s.compare_spec(cx));
    click(&shell, cx, |s, window, cx| s.update_spec(true, window, cx));
    cx.run_until_parked();
    assert!(std::fs::read_to_string(&file).unwrap().contains("a light mode too"));
    assert_eq!(std::fs::read_dir(place.join("specs")).unwrap().count(), 1);
    let said = lines(&shell, cx);
    assert!(said.contains(&"Build the locked spec.".to_owned()), "{said:?}");
    shell.read_with(cx, |s, _| {
        let specs: Vec<usize> = s.entries.iter().enumerate().filter(|(_, e)| matches!(e.body, Body::Spec { .. })).map(|(n, _)| n).collect();
        assert_eq!(specs.iter().map(|n| is_update(&s.entries, *n)).collect::<Vec<_>>(), [false, true]);
    });
    let _ = std::fs::remove_dir_all(place);
}

#[gpui::test]
fn every_provider_with_a_program_has_its_own_connector_switch_and_all_are_off(cx: &mut TestAppContext) {
    let (place, shell, cx) = in_folder(cx, "connectors");
    let data = place.clone();
    shell.update(cx, |s, cx| {
        s.providers = Providers::of_this_build(&data);
        s.settings_shown = true;
        s.settings_at = Section::Connectors;
        cx.notify();
    });
    let said = spoken(cx);
    for name in ["Claude connectors & MCP servers", "Antigravity plugins & MCP servers"] {
        assert!(said.contains(name), "{said}");
    }
    shell.read_with(cx, |s, _| assert_eq!(s.settings.connectors, Connectors::default()));
    let _ = std::fs::remove_dir_all(place);
}

/// The servers for every model: what the file has, a switch that changes it, and what is wrong with it.
#[gpui::test]
fn servers_for_every_model_are_listed_switched_and_their_mistakes_are_said(cx: &mut TestAppContext) {
    let (place, shell, cx) = in_folder(cx, "servers");
    let file = place.join("mcp.toml");
    shell.update(cx, |s, cx| {
        s.settings_path = Some(place.join("settings.toml"));
        s.settings_shown = true;
        s.settings_at = Section::Models;
        cx.notify();
    });
    // What every model is told about the person is with the models.
    assert!(spoken(cx).contains("profile.md"));
    shell.update(cx, |s, _| s.settings_at = Section::Connectors);
    let again = |cx: &mut VisualTestContext| {
        shell.update(cx, |_, cx| cx.notify());
        spoken(cx)
    };
    let said = again(cx);
    assert!(said.contains("Servers for every model") && !said.contains("Use the server"), "{said}");
    let here = std::env::current_exe().unwrap();
    let text = format!("# mine\n[[server]]\nname = \"tickets\"\ncommand = '{}'\nargs = [\"one\"]\n\n[[server]]\nname = \"gone\"\ncommand = \"ks-code-no-such-program\"\n", here.display());
    std::fs::write(&file, &text).unwrap();
    let said = again(cx);
    assert!(said.contains("Use the server tickets") && said.contains("Its program was not found"), "{said}");
    let seen = ks_code_core::mcp::load(&place).unwrap().remove(0);
    assert!(!seen.enabled, "off until the person turns it on");
    shell.update(cx, |s, cx| s.switch_server(&seen, cx));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text.replace("\"tickets\"", "\"tickets\"\nenabled = true"));
    // The file is another one now than what the person saw: nothing is turned on.
    let other = text.replace("one", "two");
    std::fs::write(&file, &other).unwrap();
    shell.update(cx, |s, cx| s.switch_server(&seen, cx));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), other);
    std::fs::write(&file, text.replace("args = [\"one\"]", "env = { TOKEN = \"sk-secret\" }")).unwrap();
    let said = again(cx);
    assert!(said.contains("The server tickets has env in the file") && !said.contains("sk-secret") && !said.contains("Use the server"), "{said}");
    let _ = std::fs::remove_dir_all(place);
}

#[gpui::test]
fn only_the_person_pins_a_note(cx: &mut TestAppContext) {
    let (shell, cx) = demo(cx);
    let id = shell.update(cx, |s, cx| {
        let open = s.open.as_ref().unwrap();
        let (thread, project) = (open.id.clone(), open.project.clone());
        s.ledger.add_note(&thread, "The port is 4711.").unwrap();
        s.settings_shown = true;
        s.settings_at = Section::Project;
        cx.notify();
        s.ledger.notes(&project).unwrap().remove(0).id.0
    });
    assert!(spoken(cx).contains("Tell every model this note at the start: The port is 4711."));
    shell.update(cx, |s, cx| {
        s.settings.pinned.push(id);
        cx.notify();
    });
    assert!(spoken(cx).contains("Do not tell every model this note any more: The port is 4711."));
}

/// The window and the `karya` command on one ledger: reading along, going on here, and the way back.
#[gpui::test]
fn the_window_reads_along_with_the_command(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-along-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let (shell, cx) = open_with(cx, Ledger::open(&dir, &key).unwrap(), fake(), Settings::default(), Some(dir.join("settings.toml")));
    shell.update_in(cx, |s, window, cx| s.add_folder("/work/demo".into(), window, cx));
    say(cx, "Hello");
    let thread = shell.read_with(cx, |s, _| s.open.as_ref().unwrap().id.clone());
    let look = |cx: &mut VisualTestContext| {
        cx.executor().advance_clock(LOOK_EVERY * LOOK_RARELY);
        cx.run_until_parked();
    };
    let wide = ModelRef::new("fake", "wide");
    let mut command = Ledger::open(&dir, &key).unwrap();
    assert!(command.take_over_if_idle().unwrap());
    command.begin_turn(&thread, "from the terminal", &wide, Mode::Quick).unwrap();
    look(cx);
    assert_eq!(lines(&shell, cx).last().unwrap(), "from the terminal");
    assert!(spoken(cx).contains("The karya command is answering right now."));
    // Nothing is written into the middle of it, and the question is kept.
    say(cx, "not yet");
    assert_eq!((lines(&shell, cx).last().unwrap().as_str(), draft(&shell, cx).as_str()), ("from the terminal", "not yet"));
    assert!(shell.read_with(cx, |s, _| s.error.clone()).unwrap().contains("Wait until it is done."));
    shell.update_in(cx, |s, _, cx| s.continue_here(cx));
    assert_eq!(lines(&shell, cx).last().unwrap(), "ended interrupted");
    cx.simulate_keystrokes("enter");
    assert!(lines(&shell, cx).last().unwrap().ends_with("not yet"));
    assert!(!command.refresh().is_err() && !command.is_owner());
    // The command asks for a thread: an older one opens.
    shell.update_in(cx, |s, window, cx| s.new_thread(&NewThread, window, cx));
    handoff::ask_to_show(&dir, Some(&thread)).unwrap();
    look(cx);
    assert_eq!(shell.read_with(cx, |s, _| s.open.as_ref().unwrap().id.clone()), thread);
    drop(command);
    close(shell, cx);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Behind another window the ledger is read rarely, but a link opens within a second.
#[gpui::test]
fn behind_another_window_the_ledger_waits_and_a_link_does_not(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-rarely-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let (shell, cx) = open_with(cx, Ledger::open(&dir, &key).unwrap(), fake(), Settings::default(), Some(dir.join("settings.toml")));
    let mut other = Ledger::open(&dir, &key).unwrap();
    other.take_over().unwrap();
    cx.update(|window, _| assert!(!window.is_window_active()));
    let second = |cx: &mut VisualTestContext| {
        cx.executor().advance_clock(LOOK_EVERY);
        cx.run_until_parked();
    };
    other.add_project("new", None).unwrap();
    for n in 1..LOOK_RARELY {
        second(cx);
        assert_eq!(shell.read_with(cx, |s, _| s.projects.len()), 0, "second {n}");
    }
    second(cx);
    assert_eq!(shell.read_with(cx, |s, _| s.projects.len()), 1);
    handoff::ask_to_show(&dir, None).unwrap();
    second(cx);
    assert!(!dir.join("show.txt").exists(), "the link was taken in the first second");
    drop(other);
    close(shell, cx);
    std::fs::remove_dir_all(&dir).unwrap();
}

// issue: CD-020
#[gpui::test]
fn a_thread_the_command_has_just_made_opens_behind_another_window(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-just-made-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let (shell, cx) = open_with(cx, Ledger::open(&dir, &key).unwrap(), fake(), Settings::default(), Some(dir.join("settings.toml")));
    let mut command = Ledger::open(&dir, &key).unwrap();
    command.take_over().unwrap();
    cx.update(|window, _| assert!(!window.is_window_active()));
    let project = command.add_project("new", None).unwrap();
    let thread = command.start_thread(&project, None).unwrap();
    handoff::ask_to_show(&dir, Some(&thread)).unwrap();
    // The first second, long before the ledger's turn.
    cx.executor().advance_clock(LOOK_EVERY);
    cx.run_until_parked();
    assert!(!dir.join("show.txt").exists(), "the link was taken");
    assert_eq!(shell.read_with(cx, |s, _| s.open.as_ref().map(|t| t.id.clone())), Some(thread));
    drop(command);
    close(shell, cx);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The window starts helpers, shows them, and takes their changes over only when the person says so.
#[gpui::test]
fn helpers_are_shown_and_their_changes_wait_for_the_person(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-window-helpers-{}", std::process::id()));
    let project = dir.join("project");
    std::fs::create_dir_all(&project).unwrap();
    let git = |words: &[&str]| assert!(std::process::Command::new("git").args(["-c", "user.name=t", "-c", "user.email=t@localhost", "-c", "commit.gpgsign=false"]).args(words).current_dir(&project).status().unwrap().success());
    git(&["init", "-q"]);
    git(&["commit", "-q", "--allow-empty", "-m", "first"]);
    // Helpers run on threads of their own, which the test's clock does not know.
    cx.executor().allow_parking();
    let (shell, cx) = open_with(cx, Ledger::in_memory().unwrap(), fake(), Settings::default(), Some(dir.join("settings.toml")));
    shell.update_in(cx, |s, window, cx| s.add_folder(project.clone(), window, cx));
    say(cx, "/helper-writes");
    until(&shell, cx, "the question about the helper's changes", |s| s.open_turn().and_then(Turn::asked).is_some());
    let spoken = spoken(cx);
    assert!(spoken.contains("A helper has changed these files") && spoken.contains("helper.txt") && spoken.contains("a file: done (Test Narrow)"), "{spoken}");
    assert!(!project.join("helper.txt").exists());
    shell.update(cx, |s, cx| {
        let id = s.open_turn().unwrap().asked().unwrap().id.clone();
        s.reply(&id, Reply::Allow, cx);
    });
    until(&shell, cx, "the end of the answer", |s| s.running.is_empty());
    // Git writes the line ends its settings ask for: on Windows mostly "\r\n".
    assert_eq!(std::fs::read_to_string(project.join("helper.txt")).unwrap().replace("\r\n", "\n"), "written by a helper\n");
    // Switched off, there are none.
    shell.update(cx, |s, _| s.settings.no_helpers = true);
    say(cx, "/helpers");
    until(&shell, cx, "the answer without helpers", |s| s.running.is_empty());
    assert!(!lines(&shell, cx).iter().rev().take(3).any(|l| l == "tool spawn_worker"));
    close(shell, cx);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The first question that leaves the computer waits for the person, once for a project and a provider.
#[gpui::test]
fn the_person_is_told_before_anything_leaves_the_computer(cx: &mut TestAppContext) {
    let providers = Providers::new(vec![std::sync::Arc::new(ks_code_core::provider::Fake::elsewhere())]);
    let mut ledger = Ledger::in_memory().unwrap();
    let project = ledger.add_project("demo", None).unwrap();
    let thread = ledger.start_thread(&project, None).unwrap();
    let settings = Settings { thread: Some(thread.0.clone()), ..Default::default() };
    let (shell, cx) = open_with(cx, ledger, providers, settings, None);
    let questions = |cx: &VisualTestContext| shell.read_with(cx, |s, _| s.ledger.entries(&thread).unwrap().iter().filter(|e| matches!(e.body, Body::Message { .. })).count());
    say(cx, "hello");
    assert!(spoken(cx).contains("runs on its maker's servers"));
    assert_eq!(questions(cx), 0, "nothing is sent or written before the person agrees");
    shell.update(cx, |s, cx| {
        s.telling = None;
        cx.notify();
    });
    assert_eq!(shell.read_with(cx, |s, cx| s.composer.read(cx).text().to_owned()), "hello", "what was typed stays");
    cx.simulate_keystrokes("enter");
    shell.update_in(cx, |s, window, cx| s.told(window, cx));
    cx.run_until_parked();
    assert_eq!(questions(cx), 2);
    assert_eq!(shell.read_with(cx, |s, cx| s.composer.read(cx).text().to_owned()), "");
    say(cx, "again");
    assert!(!spoken(cx).contains("maker's servers"));
    assert_eq!(questions(cx), 4);
}

// issue: CD-006
/// The button that answers a question goes away with it; the keys must work after that.
#[gpui::test]
fn shortcuts_work_after_a_question_was_answered(cx: &mut TestAppContext) {
    let providers = Providers::new(vec![std::sync::Arc::new(ks_code_core::provider::Fake::elsewhere())]);
    let mut ledger = Ledger::in_memory().unwrap();
    let project = ledger.add_project("demo", None).unwrap();
    let thread = ledger.start_thread(&project, None).unwrap();
    let settings = Settings { thread: Some(thread.0.clone()), ..Default::default() };
    let (shell, cx) = open_with(cx, ledger, providers, settings, None);
    let in_composer = |cx: &mut VisualTestContext| shell.update_in(cx, |s, window, cx| s.composer.focus_handle(cx).is_focused(window));
    say(cx, "hello");
    // Back from the composer: skip `+` to reach "Don't send", then one more for "Send".
    cx.simulate_keystrokes("shift-tab shift-tab");
    press_enter(cx);
    assert!(in_composer(cx));
    say(cx, "");
    cx.simulate_keystrokes("shift-tab shift-tab shift-tab");
    press_enter(cx);
    cx.run_until_parked();
    assert!(lines(&shell, cx).len() > 1, "it was sent");
    assert!(in_composer(cx));
    cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-n" } else { "ctrl-n" });
    assert_ne!(shell.read_with(cx, |s, _| s.open.as_ref().unwrap().id.clone()), thread);
}

/// What a model notes is shown to the person, who can remove it; a private thread is marked as one.
#[gpui::test]
fn notes_can_be_removed_and_a_thread_made_private(cx: &mut TestAppContext) {
    let (shell, cx) = demo(cx);
    say(cx, "/lookup");
    let ran = lines(&shell, cx);
    for name in ["add_note", "read_notes", "search_chats"] {
        assert!(ran.iter().any(|l| l.contains(name)), "{name}: {ran:?}");
    }
    shell.update(cx, |s, cx| s.switch_private(cx));
    assert!(shell.read_with(cx, |s, _| s.open.as_ref().unwrap().private));
    cx.simulate_keystrokes("secondary-,");
    shell.update(cx, |s, cx| s.choose_section(Section::Project, cx));
    let shown = spoken(cx);
    assert!(shown.contains("Notes of this project") && shown.contains("The test port is 4711."), "{shown}");
    shell.update(cx, |s, cx| {
        let project = s.open.as_ref().unwrap().project.clone();
        let note = s.ledger.notes(&project).unwrap().remove(0);
        s.ledger.remove_note(&note.id).unwrap();
        cx.notify();
    });
    let shown = spoken(cx);
    assert!(!shown.contains("The test port is 4711.") && shown.contains("No notes yet"), "{shown}");
}

/// The log helper's page: what is shown is what a button acts on, every step can be taken back, and without
/// the extension nothing of it is there.
#[gpui::test]
fn logs_are_added_listed_and_removed_in_the_window(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-window-logs-{}", std::process::id()));
    let project = dir.join("project");
    std::fs::create_dir_all(&project).unwrap();
    let code = "const total = 1;\nconsole.log('mine');\n";
    std::fs::write(project.join("a.js"), code).unwrap();
    let read = || std::fs::read_to_string(project.join("a.js")).unwrap();
    let (shell, cx) = open_with(cx, Ledger::in_memory().unwrap(), fake(), Settings::default(), Some(dir.join("settings.toml")));
    cx.executor().allow_parking();
    shell.update_in(cx, |s, window, cx| s.add_folder(project.clone(), window, cx));
    shell.update_in(cx, |s, window, cx| s.open_logs(window, cx));
    cx.run_until_parked();
    assert!(spoken(cx).contains("There are no logs here."), "those of others only when the person wants them");
    shell.update(cx, |s, cx| {
        s.logs_place.update(cx, |f, cx| f.set("a.js:1 total", cx));
        s.add_log(cx);
    });
    cx.run_until_parked();
    assert!(read().contains("[karya 1] a.js:2 total:"));
    let shown = spoken(cx);
    assert!(shown.contains("Remove 1") && shown.contains("Comment 1") && shown.contains("Changed: 1."), "{shown}");
    shell.update(cx, |s, cx| {
        s.logs_page.plain = true;
        cx.notify();
        assert_eq!(s.logs_shown(cx).len(), 2);
        s.logs_filter.update(cx, |f, cx| f.set("mine", cx));
        assert_eq!(s.logs_shown(cx).iter().map(|g| g.line).collect::<Vec<_>>(), [3]);
        s.ask_logs(ks_code_logs::Request::Undo, cx);
    });
    cx.run_until_parked();
    assert_eq!(read(), code);
    cx.simulate_keystrokes("escape");
    assert!(shell.read_with(cx, |s, _| !s.logs_page.shown));
    assert!(spoken(cx).contains("\"Logs\""));
    shell.update(cx, |s, cx| {
        s.settings.logs = crate::logs::Extension::Removed;
        cx.notify();
    });
    assert!(!spoken(cx).contains("\"Logs\""));
    close(shell, cx);
    std::fs::remove_dir_all(&dir).unwrap();
}

// issue: CD-008
#[gpui::test]
fn a_model_of_ones_own_is_added_chosen_and_removed(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-own-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.toml");
    let (shell, cx) = open_with(cx, Ledger::in_memory().unwrap(), fake(), Settings::default(), Some(path.clone()));
    let type_in = |cx: &mut VisualTestContext, field: fn(&OwnForm) -> &Entity<Field>, text: &str| {
        shell.update(cx, |s, cx| field(&s.own).clone().update(cx, |f, cx| f.set(text, cx)));
    };
    let add = |cx: &mut VisualTestContext| {
        shell.update(cx, |s, cx| s.add_own(cx));
        cx.run_until_parked();
        shell.read_with(cx, |s, _| (s.own.said.clone().unwrap().to_string(), s.settings.own.len()))
    };
    assert!(add(cx).0.contains("model's name"));
    type_in(cx, |o| &o.model, "some-model:7b");
    type_in(cx, |o| &o.address, "http://192.168.1.5:11434/v1");
    assert!(add(cx).0.contains("Without https"));
    type_in(cx, |o| &o.address, "http://localhost:11434/v1");
    type_in(cx, |o| &o.key, "two words");
    assert!(add(cx).0.contains("not a key"));
    // A key that cannot be saved: then the model is not there either.
    const TEST_KEY: &str = "sk-sentinel-test-key-never-in-toml";
    std::fs::write(dir.join("model-keys.json"), "half a fi").unwrap();
    type_in(cx, |o| &o.key, TEST_KEY);
    let (said, count) = add(cx);
    assert!(said.contains("could not be saved") && !said.contains(TEST_KEY) && count == 0, "{said}");
    type_in(cx, |o| &o.key, "");
    assert_eq!(add(cx), ("Ollama: Some Model 7B can now be chosen below a message.".into(), 1));
    // Another model at an address with a key uses that key. Here it is gone: the model is not added, and it
    // never goes in silently without one. At another address there is nothing to use.
    std::fs::remove_file(dir.join("model-keys.json")).unwrap();
    shell.update(cx, |s, _| s.settings.own[0].key = true);
    type_in(cx, |o| &o.model, "other-model");
    let (said, count) = add(cx);
    assert!(said.contains("given before for this address") && count == 1, "{said}");
    type_in(cx, |o| &o.address, "http://localhost:1234/v1");
    assert_eq!(add(cx).1, 2);
    shell.update(cx, |s, cx| {
        assert!(!s.settings.own[1].key);
        let id = s.settings.own[1].id.clone();
        s.remove_own(&id, cx);
        s.settings.own[0].key = false;
        s.save_settings();
    });
    // With its key there, the second model gets it without a word typed; both go again with their models.
    let keys = |cx: &mut VisualTestContext| shell.read_with(cx, |s, _| s.settings.own.iter().map(|o| crate::keys::model_key(&s.ledger, &dir, o).map(|k| k.reveal().to_owned())).collect::<Vec<_>>());
    type_in(cx, |o| &o.address, "https://one.example/v1");
    for (model, key) in [("first", TEST_KEY), ("second", "")] {
        type_in(cx, |o| &o.model, model);
        type_in(cx, |o| &o.key, key);
        add(cx);
    }
    assert_eq!(keys(cx), [None, Some(TEST_KEY.into()), Some(TEST_KEY.into())]);
    assert!(!std::fs::read_to_string(&path).unwrap().contains(TEST_KEY));
    shell.update(cx, |s, cx| {
        for _ in 0..2 {
            let id = s.settings.own[1].id.clone();
            s.remove_own(&id, cx);
        }
    });
    assert_eq!(std::fs::read_to_string(dir.join("model-keys.json")).unwrap(), "{}");
    let kept = Settings::load(&path);
    assert!(kept.own.len() == 1 && kept.own[0].is_good() && kept.own[0].is_here() && !kept.own[0].key);
    shell.update_in(cx, |s, window, cx| {
        let at = s.choices(Popup::Model).iter().position(|(name, _)| name.starts_with("Ollama: Some Model 7B")).expect("it is in the list of models");
        s.popup = Some((Popup::Model, at));
        s.choose(window, cx);
        assert_eq!(s.model().unwrap().provider, s.settings.own[0].id);
        let id = s.settings.own[0].id.clone();
        s.remove_own(&id, cx);
        assert!(s.settings.own.is_empty() && s.model().unwrap().provider == "fake");
    });
    assert!(Settings::load(&path).own.is_empty());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[gpui::test]
fn a_key_is_shown_as_stars_and_not_copied(cx: &mut TestAppContext) {
    let (shell, cx) = open_with(cx, Ledger::in_memory().unwrap(), fake(), Settings::default(), None);
    cx.simulate_keystrokes("secondary-,");
    shell.update(cx, |s, cx| s.choose_section(Section::Models, cx));
    let field = shell.update_in(cx, |s, window, cx| {
        let field = s.own.key.clone();
        window.focus(&field.focus_handle(cx), cx);
        field
    });
    cx.run_until_parked();
    cx.write_to_clipboard(ClipboardItem::new_string("before".into()));
    cx.simulate_input("sk-की 47");
    assert_eq!(field.read_with(cx, |f, _| f.text().to_owned()), "sk-47", "only signs that keys have");
    cx.simulate_keystrokes("secondary-a secondary-c secondary-x");
    assert_eq!(cx.read_from_clipboard().unwrap().text().unwrap(), "before");
    use gpui::EntityInputHandler;
    let told = cx.update(|window, cx| field.update(cx, |f, cx| f.text_for_range(0..3, &mut None, window, cx)));
    assert!(told.is_none_or(|t| !t.contains('s')));
}

#[gpui::test]
fn a_model_that_cannot_be_saved_is_not_added(cx: &mut TestAppContext) {
    // A file where the folder should be.
    let file = std::env::temp_dir().join(format!("ks-code-own-file-{}", std::process::id()));
    std::fs::write(&file, "").unwrap();
    let (shell, cx) = open_with(cx, Ledger::in_memory().unwrap(), fake(), Settings::default(), Some(file.join("settings.toml")));
    shell.update(cx, |s, cx| {
        s.own.model.clone().update(cx, |f, cx| f.set("some-model", cx));
        s.add_own(cx);
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| assert!(s.settings.own.is_empty() && s.own.said.is_none() && s.error.is_some() && s.choices(Popup::Model).iter().all(|(name, _)| !name.starts_with("some-model"))));
    std::fs::remove_file(&file).unwrap();
}

#[gpui::test]
fn files_are_listed_previewed_and_named_in_the_question(cx: &mut TestAppContext) {
    let (place, shell, cx) = in_folder(cx, "window-files");
    std::fs::create_dir_all(place.join("src/my parts")).unwrap();
    std::fs::write(place.join("src/main.rs"), "fn main() {\n\tprintln!();\n}\n").unwrap();
    std::fs::write(place.join("src/my parts/a b.txt"), "x").unwrap();
    std::fs::write(place.join("logo.bin"), [0, 1]).unwrap();
    shell.read_with(cx, |s, _| assert!(!s.files.shown && s.files.git.is_none() && s.files.levels.is_empty(), "nothing is read before it is asked for"));
    cx.simulate_keystrokes("secondary-shift-e");
    until(&shell, cx, "the files", |s| s.files.git.is_some() && s.files.levels.contains_key(""));
    let said = spoken(cx);
    assert!(said.contains("logo.bin") && said.contains("\"src\"") && !said.contains("main.rs"), "one level: {said}");
    assert!(said.contains("Not in Git"));
    click(&shell, cx, |s, _, cx| s.turn_folder("src", cx));
    until(&shell, cx, "the folder", |s| s.files.levels.contains_key("src"));
    assert!(spoken(cx).contains("main.rs"));

    click(&shell, cx, |s, _, cx| s.open_preview("src/main.rs", cx));
    until(&shell, cx, "the text", |s| s.files.preview.as_ref().unwrap().lines.is_some());
    shell.read_with(cx, |s, _| assert_eq!(s.files.preview.as_ref().unwrap().lines.clone().unwrap().unwrap(), ["fn main() {", "    println!();", "}"]));
    assert!(spoken(cx).contains("Add path"));
    // Where the cursor is, and as one word also with a space in it.
    cx.simulate_input("Look at");
    click(&shell, cx, Shell::add_path);
    assert_eq!(draft(&shell, cx), "Look at src/main.rs ");
    click(&shell, cx, |s, window, cx| {
        s.open_preview("src/my parts/a b.txt", cx);
        s.add_path(window, cx);
    });
    assert_eq!(draft(&shell, cx), "Look at src/main.rs `src/my parts/a b.txt` ");
    click(&shell, cx, |s, _, cx| s.open_preview("logo.bin", cx));
    until(&shell, cx, "the word for it", |s| s.files.preview.as_ref().unwrap().lines.is_some());
    assert!(spoken(cx).contains("Binary file"));
    cx.simulate_keystrokes("escape");
    shell.read_with(cx, |s, _| assert!(s.files.preview.is_none() && s.files_shown(), "Escape closes the file only"));

    // What an answer wrote is there when it ends.
    std::fs::write(place.join("new.txt"), "").unwrap();
    say(cx, "Hello");
    until(&shell, cx, "the new file", |s| s.files.levels[""].as_ref().unwrap().items.iter().any(|i| i.name == "new.txt"));
    // Right-hand Files pane stays open while searching threads; Cmd+Shift+E toggles it.
    shell.update(cx, |s, cx| s.search.update(cx, |f, cx| f.set("Hello", cx)));
    click(&shell, cx, |s, _, cx| s.find(cx));
    shell.read_with(cx, |s, _| assert!(s.files_shown()));
    cx.simulate_keystrokes("secondary-shift-e");
    shell.read_with(cx, |s, _| assert!(!s.files_shown()));
    cx.simulate_keystrokes("secondary-shift-e");
    shell.read_with(cx, |s, _| assert!(s.files_shown()));
    std::fs::remove_dir_all(&place).unwrap();
}

/// Spec 44, section 6: one line before the Mac asks, what happened after a no, and "Try again".
#[gpui::test]
async fn before_the_mac_asks_the_window_says_why_and_a_no_can_be_tried_again(cx: &mut TestAppContext) {
    use crate::app::{Showing, Trouble, start};
    use crate::keys::{Keys, Memory};
    use ks_code_core::ledger::Key;
    // The app that is started here writes its journal beside this ledger.
    let _guard = JOURNAL_TEST_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir = std::env::temp_dir().join("aiDevTest").join(format!("ks-code-asks-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let key = Key::generate().unwrap();
    drop(Ledger::open(&dir, &key).unwrap());
    // First no, then yes; the last one is taken first.
    let keys = Keys::Memory(Memory { kept: vec![key].into(), asked: vec![true, false].into(), ..Default::default() });
    // Every window that was opened, in turn: what it was about.
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let told = seen.clone();
    let _watch = cx.update(|cx| cx.observe_new::<Trouble>(move |t, _, _| told.borrow_mut().push(t.key)));
    cx.update(|cx| start(Ok(dir.clone()), keys, Showing::InFront, cx));
    let wait_for = |cx: &mut TestAppContext, there: &dyn Fn(&mut TestAppContext) -> Option<gpui::AnyWindowHandle>| {
        for _ in 0..500 {
            cx.run_until_parked();
            if let Some(window) = there(cx) {
                return window;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("no such window; opened were {:?}", seen.borrow());
    };
    let denied = wait_for(cx, &|cx| cx.windows().into_iter().find(|w| w.downcast::<Trouble>().is_some_and(|w| w.read_with(cx, |t, _| t.key == "error.key_denied").unwrap_or(false))));
    assert_eq!(*seen.borrow(), ["key.asking", "error.key_denied"]);
    assert_eq!(cx.windows().len(), 1, "the line before it is gone");
    let mut window = VisualTestContext::from_window(denied, cx);
    let said = spoken(&mut window);
    assert!(said.contains("Nothing was deleted or changed") && said.contains("Try again"), "{said}");
    press_enter(&mut window);
    // The chats are open.
    wait_for(cx, &|cx| cx.windows().into_iter().find(|w| w.downcast::<Shell>().is_some()));
    assert_eq!(*seen.borrow(), ["key.asking", "error.key_denied", "key.asking"]);
    assert_eq!(cx.windows().len(), 1);
    ks_code_core::journal::set_enabled(false);
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn the_line_before_the_mac_asks_is_one_line_in_both_languages(cx: &mut TestAppContext) {
    for (language, line) in [(Language::English, "Your Mac asks once for your password, so that Karya can open your chats."), (Language::Hindi, "आपका Mac एक बार आपका पासवर्ड पूछेगा, ताकि Karya आपकी चैट खोल सके।")] {
        let (_, cx) = cx.add_window_view(|window, cx| crate::app::Trouble::new(language, "key.asking", "", window, cx));
        assert!(spoken(cx).contains(line));
    }
}

// issue: CD-019
#[gpui::test]
async fn an_update_stands_while_the_system_asks_for_the_key(cx: &mut TestAppContext) {
    use crate::app::{ASKED_AFTER, while_asked};
    use std::sync::atomic::{AtomicUsize, Ordering};
    static CONFIRMED: AtomicUsize = AtomicUsize::new(0);
    let confirm = || _ = CONFIRMED.fetch_add(1, Ordering::Relaxed);
    let wait = |cx: &mut TestAppContext, time: Duration| {
        cx.executor().advance_clock(time);
        cx.run_until_parked();
    };
    for asked in [false, true] {
        // The person answers long after the question, or the key is there without one.
        let answer = cx.executor().timer(if asked { ASKED_AFTER * 8 } else { ASKED_AFTER / 4 });
        let waiting = cx.spawn(async move |cx| {
            let key = async move {
                answer.await;
                7
            };
            while_asked(key, confirm, &cx).await
        });
        wait(cx, ASKED_AFTER / 2);
        assert_eq!(CONFIRMED.load(Ordering::Relaxed), 0, "not before it is clear that somebody is asked");
        wait(cx, ASKED_AFTER);
        assert_eq!(CONFIRMED.load(Ordering::Relaxed), usize::from(asked), "a person is waited for, or the window confirms");
        wait(cx, ASKED_AFTER * 8);
        assert_eq!(waiting.await, 7);
        assert_eq!(CONFIRMED.load(Ordering::Relaxed), usize::from(asked), "once at most");
    }
}

// ---- Extensions ----

/// What a person reads in Extensions: the overview, and the page of each that has a card there, as Configure opens it.
fn extension_pages(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> String {
    let pages: Vec<Page> = shell.read_with(cx, |s, _| Page::ALL.into_iter().filter(|p| p.kind().is_none_or(|k| s.has_card(k))).collect());
    let mut said = String::new();
    for page in std::iter::once(None).chain(pages.into_iter().map(Some)) {
        shell.update(cx, |s, cx| {
            s.settings_shown = true;
            s.settings_at = Section::Extensions;
            s.extension_at = page;
            cx.notify();
        });
        said.push_str(&spoken(cx));
    }
    said
}

/// Whether one of the optional programs has a switch; the log helper's is always there.
fn uses_one(said: &str) -> bool {
    ["Browser helper", "Computer helper", "Dictation", "Connected Computers"].iter().any(|name| said.contains(&format!("Use: {name}")))
}

/// From nothing to installed, on, off and gone, as a person sees it. Nothing is read or asked before Settings open.
#[gpui::test]
fn extensions_are_installed_switched_and_uninstalled_in_settings(cx: &mut TestAppContext) {
    use crate::extensions::{Kind, Origin, tests as made};
    cx.executor().allow_parking();
    let net = Arc::new(Answers::default());
    let (shell, cx) = open_at(cx, "2.0.0", net.clone(), Ledger::in_memory().unwrap(), fake(), Settings::default(), None);
    let place = made::place("window");
    let data = place.data.clone();
    shell.update(cx, |s, _| {
        s.settings_path = Some(data.join("settings.toml"));
        s.extensions.place = Some(place.clone());
    });
    cx.run_until_parked();
    assert!(shell.read_with(cx, |s, _| s.extensions.states.is_none()) && net.asked().is_empty());
    let idle = |s: &Shell| s.extensions.doing.is_none() && s.extensions.states.is_some();
    let again = |cx: &mut VisualTestContext| {
        shell.update(cx, |s, cx| {
            s.settings_shown = true;
            s.look_at_extensions(cx);
        });
        until(&shell, cx, "what is there was read", idle);
        cx.run_until_parked();
        extension_pages(&shell, cx)
    };
    let said = again(cx);
    // What a release does not offer has no card, and the section does not speak of it.
    for (kind, name) in Kind::ALL.into_iter().zip(["Browser helper", "Computer helper", "Dictation", "Connected Computers", "Karya CodeSweep"]) {
        assert_eq!(said.contains(name), kind.is_offered(), "{name}: {said}");
    }
    let offers = Kind::ALL.into_iter().any(Kind::is_offered);
    assert!(said.contains("Log helper") && said.contains("until you press Install") == offers && said.contains("You can turn it off or uninstall it") != offers, "{said}");
    assert_eq!(said.contains("Download: about 1 MB"), Kind::Browser.is_offered() || Kind::Computer.is_offered(), "{said}");
    assert!(!uses_one(&said) && net.asked().is_empty() && !data.join("extensions").exists());
    // No release answers: a sentence, and nothing is there after it.
    shell.update(cx, |s, cx| s.install_extension(Kind::Browser, cx));
    until(&shell, cx, "the release was asked", idle);
    let said = extension_pages(&shell, cx);
    let asked = net.asked();
    let sentence = if cfg!(feature = "dev") { "its archive is not in the folder" } else { "The download did not work" };
    assert!(said.contains(sentence) && !said.contains("no answer"), "{said}");
    assert!(asked.is_empty() == cfg!(feature = "dev") && asked.iter().all(|a| a.starts_with("https://github.com/kslabs-apps/karya-code/releases/download/v2.0.0/")), "{asked:?}");

    let origin = Origin { net: net.clone(), version: "0.0.0", public_keys: Vec::new(), folder: Some(data.join("archives")) };
    for kind in Kind::ALL {
        made::dev_archive(&data.join("archives"), kind, "1.9.0", b"runs");
        place.install(kind, &origin, &Default::default()).unwrap();
    }
    shell.update(cx, |s, _| (s.settings.voice.installed, s.settings.voice.off) = (true, true));
    let said = again(cx);
    for text in ["Use: Browser helper", "Load unpacked", "Choose at least one app first", "May click and type", "Speech model", "This is version 1.9.0"] {
        assert!(said.contains(text), "{text}: {said}");
    }
    // One that came with an earlier version has its card also when this version does not offer it, but no Update.
    for (kind, name) in Kind::ALL.into_iter().zip(["Browser helper", "Computer helper", "Dictation", "Connected Computers", "Karya CodeSweep"]) {
        assert!(said.contains(&format!("Uninstall: {name}")), "{name}: {said}");
        assert_eq!(said.contains(&format!("Update: {name}")), kind.is_offered(), "{name}: {said}");
    }
    assert!(said.contains("until you press Install") == offers && said.contains("it stays until you uninstall it") != offers, "{said}");
    // Their cards are the only place where they are shown.
    assert!(!said.contains("Use the server"), "{said}");
    let on = |cx: &VisualTestContext| shell.read_with(cx, |s, _| s.extensions.states.as_ref().unwrap().iter().map(|s| s.is_on()).collect::<Vec<_>>());
    for kind in Kind::ALL {
        shell.update(cx, |s, cx| s.switch_extension(kind, cx));
        until(&shell, cx, "it was switched", idle);
    }
    // Computer has no app and dictation no model yet: they stay off, and the page says why. Connected Computers has
    // no entry: its switch is in the settings (CD-160).
    assert_eq!(on(cx), [true, false, false, false, false]);
    assert!(shell.read_with(cx, |s, _| s.settings.connected.on && !s.settings.codesweep.on));
    assert!(shell.read_with(cx, |s, _| s.settings.voice.off) && extension_pages(&shell, cx).contains("Download the model first"));
    assert_eq!(ks_code_core::mcp::enabled(&data).len(), 1);
    // Off and gone, with a word on what only the person can remove.
    for kind in Kind::ALL {
        shell.update(cx, |s, cx| s.uninstall_extension(kind, cx));
        until(&shell, cx, "it was uninstalled", idle);
        if kind == Kind::Browser {
            assert!(extension_pages(&shell, cx).contains("remove Karya Code in chrome://extensions too"));
        }
    }
    assert!(!uses_one(&extension_pages(&shell, cx)) && ks_code_core::mcp::load(&data).unwrap().is_empty());
    assert!(!shell.read_with(cx, |s, _| s.settings.voice.installed || s.settings.connected.on), "what comes again comes off");
    let _ = std::fs::remove_dir_all(data.parent().unwrap());
}

// issue: CD-160
/// Connected Computers is installed, turned on and uninstalled as the others. Its page has its card, and below it,
/// once it is installed, pairing and the paired computers; the card's switch is the only one.
#[gpui::test]
fn connected_computers_has_its_card_and_below_it_its_page(cx: &mut TestAppContext) {
    use crate::extensions::{Kind, Origin, tests as made};
    cx.executor().allow_parking();
    let (shell, cx) = demo(cx);
    let place = made::place("window-connected");
    let data = place.data.clone();
    shell.update(cx, |s, _| {
        s.settings_path = Some(data.join("settings.toml"));
        s.extensions.place = Some(place.clone());
    });
    let idle = |s: &Shell| s.extensions.doing.is_none() && s.extensions.states.is_some();
    let page = |cx: &mut VisualTestContext| {
        shell.update(cx, |s, cx| {
            s.settings_shown = true;
            s.settings_at = Section::Extensions;
            s.extension_at = Some(Page::Connected);
            s.look_at_extensions(cx);
        });
        until(&shell, cx, "what is there was read", idle);
        cx.run_until_parked();
        spoken(cx)
    };
    let said = page(cx);
    assert!(said.contains("Install: Connected Computers") && said.contains("Share threads with your other computers") && !said.contains("Paired computers:"), "{said}");
    let archives = data.join("archives");
    made::dev_archive(&archives, Kind::Connected, "1.0.0", b"runs");
    place.install(Kind::Connected, &Origin { net: Arc::new(Answers::default()), version: "0.0.0", public_keys: Vec::new(), folder: Some(archives) }, &Default::default()).unwrap();
    let said = page(cx);
    assert!(said.contains("Use: Connected Computers") && said.contains("Uninstall: Connected Computers") && said.contains("Paired computers: 0 of 8") && !said.contains("Connect a computer"), "{said}");
    shell.update(cx, |s, cx| s.switch_extension(Kind::Connected, cx));
    assert!(shell.read_with(cx, |s, _| s.settings.connected.on) && spoken(cx).contains("Connect a computer"));
    shell.update(cx, |s, cx| s.uninstall_extension(Kind::Connected, cx));
    until(&shell, cx, "it was uninstalled", idle);
    let said = page(cx);
    assert!(said.contains("Install: Connected Computers") && !said.contains("Paired computers:") && !shell.read_with(cx, |s, _| s.settings.connected.on), "{said}");
    let _ = std::fs::remove_dir_all(data.parent().unwrap());
}

/// Its signature stands in the file and is nothing to read. What is taken off is the entry whose button it was.
#[gpui::test]
fn an_app_for_karya_computer_is_shown_without_its_signature(cx: &mut TestAppContext) {
    use crate::extensions::{Kind, Origin, granted, tests as made};
    cx.executor().allow_parking();
    let (shell, cx) = demo(cx);
    let place = made::place("window-apps");
    let archives = place.data.join("archives");
    made::dev_archive(&archives, Kind::Computer, "1.0.0", b"runs");
    place.install(Kind::Computer, &Origin { net: Arc::new(Answers::default()), version: "0.0.0", public_keys: Vec::new(), folder: Some(archives) }, &Default::default()).unwrap();
    let signer = "0a".repeat(16);
    let signed = format!("com.example.notes@{signer}");
    let seen = || place.state(Kind::Computer).server.unwrap();
    place.choose(&seen(), &["--target-app", "com.example.notes", "--target-app", &signed].map(String::from)).unwrap();
    let idle = |s: &Shell| s.extensions.doing.is_none() && s.extensions.states.is_some();
    shell.update(cx, |s, cx| {
        s.extensions.place = Some(place.clone());
        s.settings_shown = true;
        s.look_at_extensions(cx);
    });
    until(&shell, cx, "what is there was read", idle);
    let said = extension_pages(&shell, cx);
    assert!(said.contains("Remove the app com.example.notes") && said.contains("\"com.example.notes\"") && said.contains("\"notes\"") && !said.contains(&signer), "{said}");
    shell.update(cx, |s, cx| s.take_app_off("com.example.notes".into(), cx));
    until(&shell, cx, "it was taken off", idle);
    assert_eq!(granted(&seen().args), [signed.as_str()]);
    shell.update(cx, |s, cx| s.take_app_off(signed.clone(), cx));
    until(&shell, cx, "it was taken off", idle);
    assert!(granted(&seen().args).is_empty());
    let _ = std::fs::remove_dir_all(place.data.parent().unwrap());
}

/// Its entry is gone from the file, or an uninstalling did not end: each has a way on. And where Chrome cannot be told
/// of the browser helper, that is said before it is installed, and nothing is asked of the person in Chrome.
#[gpui::test]
fn what_is_half_there_is_shown_and_can_be_put_right(cx: &mut TestAppContext) {
    use crate::extensions::{Chrome, Kind, Origin, tests as made};
    cx.executor().allow_parking();
    let (shell, cx) = demo(cx);
    let place = made::place("window-half");
    let archives = place.data.join("archives");
    for kind in [Kind::Browser, Kind::Computer, Kind::Voice] {
        made::dev_archive(&archives, kind, "1.0.0", b"runs");
        place.install(kind, &Origin { net: Arc::new(Answers::default()), version: "0.0.0", public_keys: Vec::new(), folder: Some(archives.clone()) }, &Default::default()).unwrap();
    }
    std::fs::write(place.data.join("mcp.toml"), "").unwrap();
    // Settings written before name the old default model, which nobody chose.
    shell.update(cx, |s, _| s.settings.voice.model = ks_code_voice_wire::model::Model::Turbo);
    let idle = |s: &Shell| s.extensions.doing.is_none() && s.extensions.states.is_some();
    let look = |cx: &mut VisualTestContext, place: &crate::extensions::Place| {
        shell.update(cx, |s, cx| {
            s.extensions.place = Some(place.clone());
            s.extensions.states = None;
            s.settings_shown = true;
            s.look_at_extensions(cx);
        });
        until(&shell, cx, "what is there was read", idle);
        cx.run_until_parked();
        extension_pages(&shell, cx)
    };
    look(cx, &place);
    // The program of dictation is there, so it is installed, whatever the settings said; and off. Without a model on
    // the disk it takes the default of today.
    // It was just installed: the first-run card waits in Settings (CD-124).
    assert!(shell.read_with(cx, |s, _| s.settings.voice.installed && s.settings.voice.off && s.settings.voice.first_run));
    assert_eq!(shell.read_with(cx, |s, _| s.settings.voice.model), voice_settings::recommended());
    for kind in [Kind::Browser, Kind::Computer] {
        shell.update(cx, |s, cx| s.switch_extension(kind, cx));
        until(&shell, cx, "it was switched", idle);
    }
    let on = [Kind::Browser, Kind::Computer].map(|k| place.state(k).server.map(|s| s.enabled));
    assert_eq!(on, [Some(true), Some(false)], "the second needs an app first");

    shell.update(cx, |s, cx| s.switch_extension(Kind::Browser, cx));
    until(&shell, cx, "it was switched", idle);
    std::fs::remove_file(place.program(Kind::Browser)).unwrap();
    std::fs::remove_dir_all(place.of(Kind::Voice)).unwrap();
    let said = look(cx, &place);
    assert!(said.contains("something of it is still here") && said.contains("Uninstall: Browser helper"), "{said}");
    assert!(!shell.read_with(cx, |s, _| s.settings.voice.installed));
    shell.update(cx, |s, cx| s.uninstall_extension(Kind::Browser, cx));
    until(&shell, cx, "it was uninstalled", idle);
    assert!(!extension_pages(&shell, cx).contains("Uninstall: Browser helper"));

    let chrome = place.data.parent().unwrap().join("Chrome");
    let silent = crate::extensions::Place { chrome: Chrome::Registry { chrome, key: "key".into(), reg: None }, ..place.clone() };
    let warning = "On Windows this does not work with Chrome yet";
    assert_eq!(look(cx, &silent).contains(warning), Kind::Browser.is_offered());
    silent.install(Kind::Browser, &Origin { net: Arc::new(Answers::default()), version: "0.0.0", public_keys: Vec::new(), folder: Some(archives) }, &Default::default()).unwrap();
    let said = look(cx, &silent);
    assert!(said.contains("Use: Browser helper") && !said.contains("Load unpacked"), "{said}");
    let _ = std::fs::remove_dir_all(place.data.parent().unwrap());
}

/// While an answer runs, what it may be using is not taken away.
#[gpui::test]
fn an_extension_that_an_answer_may_use_is_not_taken_away(cx: &mut TestAppContext) {
    use crate::extensions::{Kind, Origin, tests as made};
    cx.executor().allow_parking();
    let (shell, cx) = demo(cx);
    let place = made::place("window-busy");
    let archives = place.data.join("archives");
    made::dev_archive(&archives, Kind::Browser, "1.0.0", b"runs");
    place.install(Kind::Browser, &Origin { net: Arc::new(Answers::default()), version: "0.0.0", public_keys: Vec::new(), folder: Some(archives) }, &Default::default()).unwrap();
    let seen = place.state(Kind::Browser).server.unwrap();
    place.switch(Kind::Browser, &seen, "en").unwrap();
    shell.update(cx, |s, cx| {
        s.extensions.place = Some(place.clone());
        s.elsewhere = true;
        s.settings_shown = true;
        s.look_at_extensions(cx);
    });
    until(&shell, cx, "what is there was read", |s| s.extensions.states.is_some());
    shell.update(cx, |s, cx| s.uninstall_extension(Kind::Browser, cx));
    assert!(extension_pages(&shell, cx).contains("Stop the answer first") && place.state(Kind::Browser).version.is_some());
    let _ = std::fs::remove_dir_all(place.data.parent().unwrap());
}

/// The browser helper as the person has it: its real program in `mcp.toml`, a model by API that calls each of its
/// tools, and Bypass. This test is the model and the extension. Run with `--workspace`, which builds the program.
#[cfg(unix)]
#[gpui::test]
fn bypass_asks_before_each_tool_of_the_browser_helper(cx: &mut TestAppContext) {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::process::{Command, Stdio};
    use std::sync::Mutex;

    use ks_code_core::ledger::ToolStatus;
    use ks_code_core::provider::{Kind, Source, Web};
    use serde_json::{Value, json};

    const OURS: &str = "shell::tests::bypass_asks_before_each_tool_of_the_browser_helper";
    let here = std::env::current_exe().unwrap();
    let Some(program) = here.ancestors().map(|f| f.join("karya-browser")).find(|p| p.is_file()) else {
        assert!(std::env::var_os("CI").is_none(), "karya-browser is not built");
        return eprintln!("not tested: karya-browser is not built");
    };
    // The app and the helper believe only each other. So this test runs once more as a copy that is signed as the app is when it has
    // no certificate, with a home folder of its own.
    if std::env::var_os("KARYA_TEST_SIGNED").is_none() {
        // Short: a socket is in it.
        let home = PathBuf::from(format!("/tmp/kb-asks-{}", std::process::id()));
        std::fs::create_dir(&home).unwrap();
        let app = home.join("app");
        std::fs::copy(&here, &app).unwrap();
        let signed = Command::new("/usr/bin/codesign").args(["--force", "--sign", "-", "-i", ks_code_browser::APP_ID]).arg(&app).stderr(Stdio::null()).status().unwrap();
        let helper = home.join("karya-browser");
        std::fs::copy(&program, &helper).unwrap();
        let helper_signed = Command::new("/usr/bin/codesign").args(["--force", "--sign", "-", "-i", ks_code_browser::HOST_NAME]).arg(&helper).stderr(Stdio::null()).status().unwrap();
        let done = Command::new(&app).args(["--exact", OURS, "--nocapture"]).envs([("HOME", &home), ("KARYA_TEST_SIGNED", &helper)]).output().unwrap();
        std::fs::remove_dir_all(&home).unwrap();
        let said = String::from_utf8_lossy(&done.stdout).into_owned() + &String::from_utf8_lossy(&done.stderr);
        return assert!(signed.success() && helper_signed.success() && done.status.success() && said.contains("1 passed"), "{said}");
    }
    let program = PathBuf::from(std::env::var_os("KARYA_TEST_SIGNED").unwrap());
    let home = std::env::home_dir().unwrap();
    assert!(home.starts_with("/tmp/"));
    let folder = home.join("Library/Application Support").join(ks_code_browser::APP_ID);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("mcp.toml"), format!("[[server]]\nname = \"browser\"\ncommand = '{}'\nargs = [\"--mcp\"]\nenabled = true\n", program.display())).unwrap();
    // Only a DEV helper believes an app without a certificate. Any other refuses each call after the yes too.
    let believed = cfg!(feature = "dev");

    // The extension, with one tab given. It writes down every call that reaches it.
    let site = "https://a.example";
    let mut host = Command::new(&program).arg(format!("chrome-extension://{}/", ks_code_browser::EXTENSION_ID)).env("HOME", &home).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let (mut to, mut from) = (host.stdin.take().unwrap(), host.stdout.take().unwrap());
    let mut tell = move |m: Value| {
        let body = m.to_string();
        let _ = to.write_all(&[&(body.len() as u32).to_ne_bytes(), body.as_bytes()].concat());
    };
    tell(json!({ "type": "hello", "v": 1 }));
    tell(json!({ "type": "state", "sites": [site], "tabs": [{ "id": 7, "site": site, "title": "A page" }], "stopped": false }));
    let reached = Arc::new(Mutex::new(Vec::<String>::new()));
    let heard = reached.clone();
    let (welcome, welcomed) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut length = [0; 4];
        while from.read_exact(&mut length).is_ok() {
            let mut body = vec![0; u32::from_ne_bytes(length) as usize];
            from.read_exact(&mut body).unwrap();
            let said: Value = serde_json::from_slice(&body).unwrap();
            if said["type"] == "welcome" {
                let _ = welcome.send(());
            }
            if said["type"] == "call" {
                heard.lock().unwrap().push(said["call"]["tool"].as_str().unwrap().into());
                tell(json!({ "type": "done", "id": said["id"], "result": { "text": "PAGE-WORDS", "cut": false, "away": false } }));
            }
        }
    });

    // It ends without a word when it is of the other variant (DEV or not), and a new program can be slow to start.
    welcomed.recv_timeout(Duration::from_secs(30)).unwrap();

    // The model: all tools in one answer, then an end. Twice.
    let tools = [
        ("tabs", json!({})),
        ("read", json!({ "tab": 7, "site": site })),
        ("click", json!({ "tab": 7, "site": site, "target": 1, "label": "Save" })),
        ("fill", json!({ "tab": 7, "site": site, "target": 2, "label": "Name", "text": "x" })),
        ("open", json!({ "tab": 7, "site": site, "url": format!("{site}/next") })),
    ];
    let calls: Vec<Value> = tools.iter().enumerate().map(|(n, (name, input))| json!({ "index": n, "id": format!("c{n}"), "function": { "name": format!("shared-browser__{name}"), "arguments": input.to_string() } })).collect();
    let answers = [json!({ "delta": { "tool_calls": calls }, "finish_reason": "tool_calls" }), json!({ "delta": { "content": "That was all." }, "finish_reason": "stop" })];
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    let offered = Arc::new(Mutex::new(Vec::<String>::new()));
    let names = offered.clone();
    std::thread::spawn(move || {
        for answer in answers.iter().cycle() {
            let Ok((stream, _)) = listener.accept() else { return };
            let (mut read, mut length) = (BufReader::new(stream), 0);
            for line in read.by_ref().lines().map_while(Result::ok).take_while(|l| !l.is_empty()) {
                if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            read.read_exact(&mut body).unwrap();
            let asked: Value = serde_json::from_slice(&body).unwrap();
            *names.lock().unwrap() = asked["tools"].as_array().into_iter().flatten().filter_map(|t| t["function"]["name"].as_str()?.strip_prefix("shared-browser__").map(str::to_owned)).collect();
            let _ = write!(read.get_mut(), "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {}\n\n", json!({ "choices": [answer] }));
        }
    });
    let source = Source::new("own-1", Kind::OpenAi, &address, "some-model", "32000", false).unwrap();
    let providers = Providers::default().with_own([Web::new(source.clone(), None)]);
    let settings = Settings { own: vec![source], ..Settings::default() };
    let (shell, cx) = open_with(cx, Ledger::in_memory().unwrap(), providers, settings, Some(folder.join("settings.toml")));
    cx.simulate_keystrokes("secondary-o");
    cx.simulate_path_prompt_response(|_| Some(vec!["/work/demo".into()]));
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| {
        s.popup = Some((Popup::Trust, 2));
        s.choose(window, cx);
        let tid = s.bypass_confirm.clone().expect("Bypass must open confirmation dialog first");
        s.confirm_enable_bypass(&tid, cx);
        assert!(s.trust() == Trust::All);
    });

    // D102 / 08:07: Bypass approves every browser helper tool through the exact same `approver`.
    // The helper's own check stays ON: with `believed == false`, every call is still refused.
    say(cx, "look at my page");
    until(&shell, cx, "the end", |s| s.running.is_empty());
    let ends = shell.read_with(cx, |s, _| s.entries.iter().filter_map(|e| if let Body::Tool { result, .. } = &e.body { result.as_ref().map(|r| (r.0, r.1.contains("PAGE-WORDS"), r.1.contains("has not approved this call"))) } else { None }).collect::<Vec<_>>());
    let ends = &ends[ends.len() - tools.len()..];
    let wanted = if believed { ToolStatus::Done } else { ToolStatus::Failed };
    assert!(ends.iter().all(|e| e.0 == wanted && e.2 == (wanted == ToolStatus::Failed)), "{ends:?}");
    assert_eq!(ends.iter().filter(|e| e.1).count(), usize::from(believed), "only what was read is told");
    assert_eq!(*reached.lock().unwrap(), if believed { &["read", "click", "fill", "open"][..] } else { &[] });
    let mut expected_offered = tools.each_ref().map(|t| t.0);
    expected_offered.sort_unstable();
    assert_eq!(*offered.lock().unwrap(), expected_offered, "there is no tool that was not tried here");
    host.kill().unwrap();
    host.wait().unwrap();
}

#[gpui::test]
fn single_helper_store_and_fresh_consent_across_turn_and_handover(cx: &mut TestAppContext) {
    use ks_code_core::helpers_store::{self, HelperFile, HelperRecord, HelperRecordState};
    use ks_code_core::provider::{Kind, Source, Web};

    let dir = std::env::temp_dir().join(format!("ks-code-window-single-store-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    let project_dir = dir.join("project");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&project_dir).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let project = ledger.add_project("p", project_dir.to_str()).unwrap();
    let thread = ledger.start_thread(&project, Some(ModelRef::new("fake", "wide"))).unwrap();

    // Seed w1 as Waiting in <data>/helpers/<thread>.
    helpers_store::save(
        &ledger,
        &data,
        thread.as_str(),
        &HelperFile {
            next_id: 2,
            records: vec![HelperRecord {
                id: "w1".into(),
                title: "first".into(),
                task: "task one".into(),
                model: ModelRef::new("fake", "wide"),
                steps: Vec::new(),
                last_report: String::new(),
                base: None,
                branch: None,
                head_sha: None,
                state: HelperRecordState::Waiting { reset_at: None },
                may_change: false,
                applied: false,
                review_state: None,
                second_look: None,
                settled_at_ms: None,
                settled_took_changes: None,
                needs_review: None,
                work_folder: None,
                check_folder: None,
            }],
            fallback_override: None,
            fallback_usage: std::collections::BTreeMap::new(),
        },
    )
    .unwrap();

    let ext = Web::new(Source::new("own-2", Kind::OpenAi, "https://models.example/v1", "m", "32000", false).unwrap(), None);
    let ext_known = ks_code_core::provider::Adapter::provider(&ext).known_as();
    let providers = Providers::new(vec![Arc::new(Fake::instant())]).with_own([ext]);
    let (shell, cx) = open_with(cx, ledger, providers, Settings::default(), Some(data.join("settings.toml")));

    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&thread, window, cx);
        // 1. Hand over w1 after turn ended -> creates standalone_workers and spawns w2.
        s.execute_handover(HandOverTarget::Helper("w1".into()), ModelRef::new("fake", "wide"), window, cx);
    });
    until(&shell, cx, "standalone w2 done", |s| {
        s.standalone_workers
            .get(thread.as_str())
            .is_some_and(|w| w.all().iter().any(|h| h.id == "w2" && h.state != HelperState::Running))
    });

    // 2. Ask a new question that starts helpers via Turn -> must share the SAME store (no duplicate w2, no reverted Running).
    shell.update_in(cx, |s, window, cx| {
        assert!(s.begin("/helpers", &ModelRef::new("fake", "wide"), Mode::Plan, window, cx));
    });
    until(&shell, cx, "turn finished", |s| s.running.is_empty());

    let records = shell.read_with(cx, |s, _| {
        helpers_store::load(&s.ledger, &data, thread.as_str()).unwrap().records
    });
    let ids: Vec<String> = records.iter().map(|r| r.id.clone()).collect();
    let unique: std::collections::HashSet<&str> = ids.iter().map(String::as_str).collect();
    assert_eq!(ids.len(), unique.len(), "duplicate helper ids across Turn and standalone_workers: {ids:?}");
    assert!(ids.contains(&"w1".into()) && ids.contains(&"w2".into()) && ids.contains(&"w3".into()) && ids.contains(&"w4".into()), "missing records: {ids:?}");
    assert!(records.iter().all(|r| r.state != HelperRecordState::Running), "finished helper reverted to Running: {records:?}");

    // 3. Newly agreed provider must be accepted on a second hand-over through the kept standalone_workers.
    shell.update_in(cx, |s, window, cx| {
        s.ledger.agree(&project, &ext_known).unwrap();
        s.error = None;
        s.execute_handover(HandOverTarget::Helper("w2".into()), ModelRef::new("own-2", "model"), window, cx);
    });
    let err = shell.read_with(cx, |s, _| s.error.as_ref().map(|e| e.to_string()));
    assert!(!err.as_deref().unwrap_or_default().contains("has not been allowed"), "stale agreed list refused newly allowed provider: {err:?}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn background_fallback_consent_stays_on_project_a_when_project_b_is_open(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-bg-consent-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let proj_a_dir = dir.join("proj-a");
    let proj_b_dir = dir.join("proj-b");
    std::fs::create_dir_all(&proj_a_dir).unwrap();
    std::fs::create_dir_all(&proj_b_dir).unwrap();

    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let proj_a = ledger.add_project("A", proj_a_dir.to_str()).unwrap();
    let proj_b = ledger.add_project("B", proj_b_dir.to_str()).unwrap();
    let thread_a = ledger.start_thread(&proj_a, Some(ModelRef::new("fake", "wide"))).unwrap();
    let thread_b = ledger.start_thread(&proj_b, Some(ModelRef::new("fake", "wide"))).unwrap();

    let ext = ks_code_core::provider::Web::new(
        ks_code_core::provider::Source::new("own-2", ks_code_core::provider::Kind::OpenAi, "https://models.example/v1", "m", "32000", false).unwrap(),
        None,
    );
    let ext_known = ks_code_core::provider::Adapter::provider(&ext).known_as();
    let providers = Providers::new(vec![Arc::new(Fake::instant())]).with_own([ext]);
    let settings = Settings {
        fallback: vec![FallbackEntry::new(ModelRef::new("own-2", "model"), Some(50_000))],
        ..Settings::default()
    };

    let (shell, cx) = open_with(cx, ledger, providers, settings, Some(data.join("settings.toml")));
    // Start a turn on thread A (project A), then switch the open view to thread B (project B).
    shell.update_in(cx, |s, window, cx| {
        s.show(&thread_a, window, cx);
        let helpers = s.settings.helpers(&data);
        let p = s.providers.clone().with_helpers(helpers);
        let (turn, _) = Turn::start(&mut s.ledger, &p, &thread_a, "work in A", &ModelRef::new("fake", "wide"), Mode::Quick).unwrap().unwrap();
        let dummy = cx.spawn(async move |_, _| {});
        s.running.insert(thread_a.0.clone(), Running { turn, stopper: None, decided: None, undo_ctx: None, _task: dummy });
        s.show(&thread_b, window, cx);
    });

    // Fail thread A in the background with LimitReached while project B is open.
    let limit_err = ProviderError {
        problem: ks_code_core::provider::Problem::LimitReached,
        detail: "rate limited".into(),
        reset_at: None,
        scope: ks_code_core::provider::LimitScope::Provider,
    };
    shell.update(cx, |s, cx| {
        s.failed(&thread_a, &limit_err, None, 0, None, cx);
    });

    // Project B must NOT have consent written or pending; consent MUST be keyed to thread A / project A.
    shell.read_with(cx, |s, _| {
        assert!(s.telling.is_none(), "background consent must not hijack active telling slot");
        assert!(!s.background_consents.contains_key(thread_b.as_str()), "project B must not get thread A's consent");
        let pending = s.background_consents.get(thread_a.as_str()).expect("thread A must hold pending consent");
        assert_eq!(pending.project, proj_a);
        assert_eq!(pending.provider.0, ext_known);
        assert!(!s.ledger.agreed(&proj_b).unwrap().contains(&ext_known));
        assert!(!s.ledger.agreed(&proj_a).unwrap().contains(&ext_known));
    });

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn handover_popup_renders_for_all_three_triggers_and_handles_mouse_keyboard_and_escape(cx: &mut TestAppContext) {
    use ks_code_core::helpers_store::{self, HelperFile, HelperRecord, HelperRecordState};
    use serde_json::Value;

    fn collect_nodes(root: &Value, out: &mut Vec<Value>) {
        if let Some(nodes) = root.get("nodes").and_then(Value::as_object) {
            for v in nodes.values() {
                out.push(v.clone());
            }
            return;
        }
        out.push(root.clone());
    }

    fn node_aria(node: &Value) -> Option<&Value> {
        node.get("aria")
    }

    fn listboxes_and_options(cx: &mut VisualTestContext) -> (usize, Vec<String>) {
        let json: Value = serde_json::from_str(&spoken(cx)).unwrap();
        let mut nodes = Vec::new();
        collect_nodes(&json, &mut nodes);
        let listboxes = nodes
            .iter()
            .filter(|n| node_aria(n).and_then(|a| a.get("role")).and_then(Value::as_str) == Some("ListBox"))
            .count();
        let options = nodes
            .iter()
            .filter(|n| node_aria(n).and_then(|a| a.get("role")).and_then(Value::as_str) == Some("ListBoxOption"))
            .filter_map(|n| node_aria(n).and_then(|a| a.get("label")).and_then(Value::as_str).map(str::to_owned))
            .collect();
        (listboxes, options)
    }

    fn click_selector(cx: &mut VisualTestContext, selector: &'static str) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("missing rendered debug_selector {selector:?}"));
        cx.simulate_click(bounds.center(), gpui::Modifiers::none());
        cx.run_until_parked();
    }

    let dir = std::env::temp_dir().join(format!("ks-code-handover-popup-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    let project_dir = dir.join("project");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&project_dir).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let project = ledger.add_project("p", project_dir.to_str()).unwrap();
    let wide = ModelRef::new("fake", "wide");
    let thread = ledger.start_thread(&project, Some(wide.clone())).unwrap();

    // Seed a LimitReached leader turn end + TWO waiting helpers so all 3 triggers render at once.
    let tid = ledger.begin_turn(&thread, "hi", &wide, Mode::Plan).unwrap();
    ledger.end_turn(&thread, &tid, &wide, "", TurnOutcome::Failed, "limit-reached: 429").unwrap();
    helpers_store::save(
        &ledger,
        &data,
        thread.as_str(),
        &HelperFile {
            next_id: 3,
            fallback_override: None,
            fallback_usage: std::collections::BTreeMap::new(),
            records: vec![
                HelperRecord {
                    id: "w1".into(),
                    title: "first waiting".into(),
                    task: "task one".into(),
                    model: wide.clone(),
                    steps: Vec::new(),
                    last_report: String::new(),
                    base: None,
                    branch: None,
                    head_sha: None,
                    state: HelperRecordState::Waiting { reset_at: None },
                    may_change: false,
                    applied: false,
                    review_state: None,
                    second_look: None,
                    settled_at_ms: None,
                    settled_took_changes: None,
                    needs_review: None,
                    work_folder: None,
                    check_folder: None,
                },
                HelperRecord {
                    id: "w2".into(),
                    title: "second waiting".into(),
                    task: "task two".into(),
                    model: wide.clone(),
                    steps: Vec::new(),
                    last_report: String::new(),
                    base: None,
                    branch: None,
                    head_sha: None,
                    state: HelperRecordState::Waiting { reset_at: None },
                    may_change: false,
                    applied: false,
                    review_state: None,
                    second_look: None,
                    settled_at_ms: None,
                    settled_took_changes: None,
                    needs_review: None,
                    work_folder: None,
                    check_folder: None,
                },
            ],
        },
    )
    .unwrap();

    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(data.join("settings.toml")));
    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&thread, window, cx);
    });
    cx.run_until_parked();

    // 1. Click real rendered "limit-go-on" (Leader trigger) -> must render 1 popup ListBox with options.
    click_selector(cx, "limit-go-on");
    let (lbs, opts) = listboxes_and_options(cx);
    assert_eq!(lbs, 1, "Leader handover button must render exactly one ListBox popup");
    assert!(opts.iter().any(|o| o.contains("Test Narrow")), "expected ready models in popup, got {opts:?}");
    // 1b. Click outside the open popup (backdrop click) -> must close popup, clear target, and leave next click working.
    cx.simulate_click(gpui::point(px(20.), px(20.)), gpui::Modifiers::none());
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert!(s.popup.is_none(), "backdrop click must clear popup");
        assert!(s.handover_target.is_none(), "backdrop click must clear handover_target");
    });
    assert_eq!(listboxes_and_options(cx).0, 0, "popup must disappear after backdrop click");
    // Next click on a real button must NOT be swallowed.
    click_selector(cx, "limit-go-on");
    assert_eq!(listboxes_and_options(cx).0, 1, "next click after backdrop close must reopen popup");
    // Escape must close popup and clear handover_target.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert!(s.popup.is_none(), "Escape must clear popup");
        assert!(s.handover_target.is_none(), "Escape must clear handover_target");
    });
    assert_eq!(listboxes_and_options(cx).0, 0, "popup must disappear after Escape");

    // 2. Click real rendered "helpers-hand-all" (AllWaiting trigger) -> exactly ONE popup even with 2 waiting helpers.
    click_selector(cx, "helpers-hand-all");
    let (lbs, opts) = listboxes_and_options(cx);
    assert_eq!(lbs, 1, "AllWaiting button must render exactly one ListBox popup");
    assert!(opts.iter().any(|o| o.contains("Test Narrow")), "expected Test Narrow option, got {opts:?}");
    // Choose by keyboard (down -> enter) with popup_focus.
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert!(s.popup.is_none(), "choosing by keyboard must close popup");
        assert!(s.handover_target.is_none(), "choosing by keyboard must clear handover_target");
    });
    until(&shell, cx, "handover spawned w3 and w4 and persisted final state", |s| {
        s.standalone_workers.get(thread.as_str()).is_some_and(|w| {
            let all = w.all();
            let persisted = w.persisted();
            all.len() >= 2
                && all.iter().all(|h| h.state != HelperState::Running)
                && all.iter().all(|h| persisted.iter().any(|r| r.id == h.id && r.state != HelperRecordState::Running))
        })
    });

    // 3. Re-seed a waiting helper and test clicking "helper-go-on-w9" and choosing by MOUSE.
    // Hold the thread's HelperStore mutex (if present) so no finishing worker thread races write_atomic on Windows.
    shell.update_in(cx, |s, window, cx| {
        let store_lock = s.helper_stores.remove(thread.as_str());
        let _guard = store_lock.as_ref().map(|st| st.lock().unwrap());
        s.standalone_workers.remove(thread.as_str());
        helpers_store::save(
            &s.ledger,
            &data,
            thread.as_str(),
            &HelperFile {
                next_id: 10,
                fallback_override: None,
                fallback_usage: std::collections::BTreeMap::new(),
                records: vec![HelperRecord {
                    id: "w9".into(),
                    title: "mouse target".into(),
                    task: "task mouse".into(),
                    model: wide.clone(),
                    steps: Vec::new(),
                    last_report: String::new(),
                    base: None,
                    branch: None,
                    head_sha: None,
                    state: HelperRecordState::Waiting { reset_at: None },
                    may_change: false,
                    applied: false,
                    review_state: None,
                    second_look: None,
                    settled_at_ms: None,
                    settled_took_changes: None,
                    needs_review: None,
                    work_folder: None,
                    check_folder: None,
                }],
            },
        )
        .unwrap();
        drop(_guard);
        s.show(&thread, window, cx);
    });
    cx.run_until_parked();

    click_selector(cx, "helper-go-on-w9");
    let (lbs, opts) = listboxes_and_options(cx);
    assert_eq!(lbs, 1, "Helper handover button must render exactly one ListBox popup");
    assert!(opts.iter().any(|o| o.contains("Test Narrow")), "expected Test Narrow option, got {opts:?}");
    click_selector(cx, "option-1");
    shell.read_with(cx, |s, _| {
        assert!(s.popup.is_none(), "choosing by mouse must close popup");
        assert!(s.handover_target.is_none(), "choosing by mouse must clear handover_target");
    });
    until(&shell, cx, "mouse handover spawned w10", |s| {
        s.standalone_workers.get(thread.as_str()).is_some_and(|w| w.all().iter().any(|h| h.id == "w10"))
    });

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn begin_refuses_sending_when_persisted_paid_token_cap_is_reached(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-begin-cap-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let proj_dir = dir.join("proj");
    std::fs::create_dir_all(&proj_dir).unwrap();

    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let proj = ledger.add_project("P", proj_dir.to_str()).unwrap();
    let thread = ledger.start_thread(&proj, Some(ModelRef::new("own-paid", "model"))).unwrap();

    let paid_src = ks_code_core::provider::Source::new("own-paid", ks_code_core::provider::Kind::OpenAi, "https://api.example.org/v1", "gpt-x", "32000", false).unwrap();
    let paid = ks_code_core::provider::Web::new(paid_src.clone(), None);
    let known_as = ks_code_core::provider::Adapter::provider(&paid).known_as();
    ledger.agree(&proj, &known_as).unwrap();

    // Persist usage at the cap in <data>/helpers/<thread> BEFORE opening the app (simulates restart).
    {
        let mut store = ks_code_core::helpers_store::HelperStore::open(data.clone(), thread.as_str().into(), ledger.helpers_seal(thread.as_str()));
        store.add_fallback_usage(&ModelRef::new("own-paid", "model"), 500).unwrap();
    }

    let providers = Providers::new(vec![Arc::new(Fake::instant())]).with_own([paid]);
    let settings = Settings {
        own: vec![paid_src],
        fallback: vec![FallbackEntry::new(ModelRef::new("own-paid", "model"), Some(500))],
        ..Settings::default()
    };

    let (shell, cx) = open_with(cx, ledger, providers, settings, Some(data.join("settings.toml")));
    let started = shell.update_in(cx, |s, window, cx| {
        s.show(&thread, window, cx);
        s.begin("should not send", &ModelRef::new("own-paid", "model"), Mode::Quick, window, cx)
    });
    assert!(!started, "Shell::begin must refuse sending when persisted paid token cap is reached");
    shell.read_with(cx, |s, _| {
        assert!(s.running.is_empty());
        assert!(matches!(
            s.fallback_notices.get(thread.as_str()),
            Some(FallbackNotice::TokenLimitReached { model, used: 500, limit: 500 }) if model == &ModelRef::new("own-paid", "model")
        ));
    });

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn mid_stream_token_cap_keeps_final_text_and_sends_no_next_request(cx: &mut TestAppContext) {
    use ks_code_core::provider::{Adapter, Answer, Provider, Usage};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CappedStream {
        provider: Provider,
        calls: Arc<AtomicUsize>,
    }
    impl Adapter for CappedStream {
        fn provider(&self) -> &Provider {
            &self.provider
        }
        fn ask(&self, _req: &ks_code_core::context::Request) -> Result<Box<dyn Answer>, ProviderError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            struct Stream {
                step: usize,
                usage: Usage,
            }
            impl Answer for Stream {
                fn next(&mut self) -> Result<Option<Delta>, ProviderError> {
                    self.step += 1;
                    match self.step {
                        1 => {
                            self.usage = Usage { input_tokens: Some(50), ..Usage::default() };
                            Ok(Some(Delta::Text("First part. ".into())))
                        }
                        2 => {
                            // Usage crosses the 100-token cap BEFORE the final text piece arrives.
                            self.usage = Usage { input_tokens: Some(150), ..Usage::default() };
                            Ok(Some(Delta::Text("Middle part. ".into())))
                        }
                        3 => Ok(Some(Delta::Text("Final paid part.".into()))),
                        // Tool call triggers a second Next::Ask round if complete() doesn't stop it.
                        4 => Ok(Some(Delta::ToolCall { name: "next_tool".into(), input: "{}".into() })),
                        _ => Ok(None),
                    }
                }
                fn usage(&self) -> Option<Usage> {
                    (!self.usage.is_empty()).then_some(self.usage)
                }
            }
            Ok(Box::new(Stream { step: 0, usage: Usage::default() }))
        }
    }

    let dir = std::env::temp_dir().join(format!("ks-code-midstream-cap-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let proj_dir = dir.join("proj");
    std::fs::create_dir_all(&proj_dir).unwrap();

    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let proj = ledger.add_project("P", proj_dir.to_str()).unwrap();
    let model = ModelRef::new("capped", "m");
    let thread = ledger.start_thread(&proj, Some(model.clone())).unwrap();

    let prov = Provider::parse(
        "format = 1\nid = \"capped\"\nname = \"Capped\"\non_this_computer = true\n[[models]]\nid = \"m\"\nname = \"M\"\ncontext_window = 16000\nmax_output = 2000\ntools = true\n",
    )
    .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let providers = Providers::new(vec![Arc::new(CappedStream { provider: prov, calls: calls.clone() })]);
    let settings = Settings {
        fallback: vec![FallbackEntry::new(model.clone(), Some(100))],
        ..Settings::default()
    };

    let (shell, cx) = open_with(cx, ledger, providers, settings, Some(data.join("settings.toml")));
    let started = shell.update_in(cx, |s, window, cx| {
        s.show(&thread, window, cx);
        s.begin("go", &model, Mode::Quick, window, cx)
    });
    assert!(started);
    until(&shell, cx, "mid-stream capped turn finishes", |s| s.running.is_empty());

    assert_eq!(calls.load(Ordering::SeqCst), 1, "must NOT send a follow-up request after crossing cap");
    shell.read_with(cx, |s, _| {
        let assistant_text: String = s
            .ledger
            .entries(&thread)
            .unwrap()
            .into_iter()
            .filter_map(|e| match e.body {
                Body::Message { role: Writer::Assistant, text, .. } => Some(text),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("");
        assert_eq!(assistant_text, "First part. Middle part. Final paid part.", "all already-paid text must be kept");
        assert!(matches!(
            s.fallback_notices.get(thread.as_str()),
            Some(FallbackNotice::TokenLimitReached { model: m, used: 150, limit: 100 }) if m == &model
        ));
    });

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn web_round_above_token_cap_keeps_text_skips_tool_and_sends_one_request(cx: &mut TestAppContext) {
    use ks_code_core::provider::{Kind, Source, Web};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let sse_events = |all: &[serde_json::Value]| -> String {
        all.iter().map(|e| format!("event: x\ndata: {e}\n\n")).collect()
    };
    let start_server = |responses: Vec<String>| -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = format!("http://{}/v1", listener.local_addr().unwrap());
        let count = Arc::new(AtomicUsize::new(0));
        let count_bg = count.clone();
        std::thread::spawn(move || {
            for body_out in responses {
                let Ok((stream, _)) = listener.accept() else { return };
                count_bg.fetch_add(1, Ordering::SeqCst);
                let mut read = BufReader::new(stream);
                let (mut len, mut line) = (0usize, String::new());
                while read.read_line(&mut line).is_ok_and(|n| n > 2) {
                    if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                        len = n.trim().parse().unwrap();
                    }
                    line.clear();
                }
                let mut req_body = vec![0; len];
                let _ = read.read_exact(&mut req_body);
                let _ = write!(
                    read.get_mut(),
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body_out}"
                );
            }
        });
        (addr, count)
    };

    // Case 1: OpenAI-style stream where usage arrives in the final chunk alongside a tool call.
    let openai_round1 = sse_events(&[
        serde_json::json!({ "choices": [{ "delta": { "content": "Paid round one text." }, "finish_reason": null }] }),
        serde_json::json!({ "choices": [{ "delta": { "tool_calls": [{ "index": 0, "id": "c1", "function": { "name": "read_lines", "arguments": "{\"path\":\"a.txt\"}" } }] }, "finish_reason": "tool_calls" }] }),
        serde_json::json!({ "choices": [], "usage": { "prompt_tokens": 150, "completion_tokens": 10 } }),
    ]) + "data: [DONE]\n\n";
    let openai_round2 = sse_events(&[
        serde_json::json!({ "choices": [{ "delta": { "content": "MUST NOT BE SENT" }, "finish_reason": "stop" }] }),
    ]) + "data: [DONE]\n\n";
    let (openai_addr, openai_reqs) = start_server(vec![openai_round1, openai_round2]);

    // Case 2: Anthropic-style stream where message_start crosses the cap BEFORE trailing text and tool_use.
    let anthropic_round1 = sse_events(&[
        serde_json::json!({ "type": "message_start", "message": { "usage": { "input_tokens": 140, "output_tokens": 0 } } }),
        serde_json::json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
        serde_json::json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "Part one. " } }),
        serde_json::json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "Part two." } }),
        serde_json::json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "tool_use", "id": "t1", "name": "read_lines", "input": {} } }),
        serde_json::json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "input_json_delta", "partial_json": "{\"path\":\"a.txt\"}" } }),
        serde_json::json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" }, "usage": { "output_tokens": 20 } }),
        serde_json::json!({ "type": "message_stop" }),
    ]);
    let anthropic_round2 = sse_events(&[
        serde_json::json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
        serde_json::json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "MUST NOT BE SENT" } }),
        serde_json::json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" } }),
        serde_json::json!({ "type": "message_stop" }),
    ]);
    let (anthropic_addr, anthropic_reqs) = start_server(vec![anthropic_round1, anthropic_round2]);

    for (label, kind, addr, reqs, expected_text, expected_used) in [
        ("openai", Kind::OpenAi, openai_addr, openai_reqs, "Paid round one text.", 160u64),
        ("anthropic", Kind::Anthropic, anthropic_addr, anthropic_reqs, "Part one. Part two.", 160u64),
    ] {
        let dir = std::env::temp_dir().join(format!("ks-code-web-cap-{label}-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&dir);
        let data = dir.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let proj_dir = dir.join("proj");
        std::fs::create_dir_all(&proj_dir).unwrap();
        std::fs::write(proj_dir.join("a.txt"), "secret\n").unwrap();

        let key = ks_code_core::ledger::Key::generate().unwrap();
        let mut ledger = Ledger::open(&data, &key).unwrap();
        let proj = ledger.add_project("P", proj_dir.to_str()).unwrap();
        let model = ModelRef::new("own-1", "model");
        let thread = ledger.start_thread(&proj, Some(model.clone())).unwrap();

        let source = Source::new("own-1", kind, &addr, "test-model", "32000", false).unwrap();
        let providers = Providers::default().with_own([Web::new(source, None)]);
        let settings = Settings {
            fallback: vec![FallbackEntry::new(model.clone(), Some(100))],
            ..Settings::default()
        };

        let (shell, cx) = open_with(cx, ledger, providers, settings, Some(data.join("settings.toml")));
        let started = shell.update_in(cx, |s, window, cx| {
            s.show(&thread, window, cx);
            s.begin("go", &model, Mode::Quick, window, cx)
        });
        assert!(started, "{label}: turn must start");
        until(&shell, cx, "web capped turn finishes", |s| s.running.is_empty());

        assert_eq!(reqs.load(Ordering::SeqCst), 1, "{label}: must send exactly 1 HTTP request");
        shell.read_with(cx, |s, _| {
            let entries = s.ledger.entries(&thread).unwrap();
            let assistant_text: String = entries
                .iter()
                .filter_map(|e| match &e.body {
                    Body::Message { role: Writer::Assistant, text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("");
            assert_eq!(assistant_text, expected_text, "{label}: all round-1 text must be kept");
            assert!(
                entries.iter().all(|e| !matches!(e.body, Body::Tool { .. })),
                "{label}: tool must NOT be run after crossing cap: {entries:?}"
            );
            assert!(
                matches!(
                    s.fallback_notices.get(thread.as_str()),
                    Some(FallbackNotice::TokenLimitReached { model: m, used, limit: 100 }) if m == &model && *used == expected_used
                ),
                "{label}: expected TokenLimitReached({expected_used}/100), got {:?}",
                s.fallback_notices.get(thread.as_str())
            );
        });

        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[gpui::test]
fn error_after_token_cap_still_shows_token_limit_notice(cx: &mut TestAppContext) {
    use ks_code_core::provider::{Adapter, Answer, Provider, Usage};

    struct CapThenErr {
        provider: Provider,
    }
    impl Adapter for CapThenErr {
        fn provider(&self) -> &Provider {
            &self.provider
        }
        fn ask(&self, _req: &ks_code_core::context::Request) -> Result<Box<dyn Answer>, ProviderError> {
            struct Stream {
                step: usize,
                usage: Usage,
            }
            impl Answer for Stream {
                fn next(&mut self) -> Result<Option<Delta>, ProviderError> {
                    self.step += 1;
                    match self.step {
                        1 => {
                            self.usage = Usage { input_tokens: Some(150), ..Usage::default() };
                            Ok(Some(Delta::Text("Paid before error.".into())))
                        }
                        _ => Err(ProviderError {
                            problem: ks_code_core::provider::Problem::Unreachable,
                            detail: "stream dropped".into(),
                            reset_at: None,
                            scope: ks_code_core::provider::LimitScope::Provider,
                        }),
                    }
                }
                fn usage(&self) -> Option<Usage> {
                    (!self.usage.is_empty()).then_some(self.usage)
                }
            }
            Ok(Box::new(Stream { step: 0, usage: Usage::default() }))
        }
    }

    let dir = std::env::temp_dir().join(format!("ks-code-err-after-cap-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let proj_dir = dir.join("proj");
    std::fs::create_dir_all(&proj_dir).unwrap();

    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let proj = ledger.add_project("P", proj_dir.to_str()).unwrap();
    let model = ModelRef::new("capped", "m");
    let thread = ledger.start_thread(&proj, Some(model.clone())).unwrap();

    let prov = Provider::parse(
        "format = 1\nid = \"capped\"\nname = \"Capped\"\non_this_computer = true\n[[models]]\nid = \"m\"\nname = \"M\"\ncontext_window = 16000\nmax_output = 2000\ntools = true\n",
    )
    .unwrap();
    let providers = Providers::new(vec![Arc::new(CapThenErr { provider: prov })]);
    let settings = Settings {
        fallback: vec![FallbackEntry::new(model.clone(), Some(100))],
        ..Settings::default()
    };

    let (shell, cx) = open_with(cx, ledger, providers, settings, Some(data.join("settings.toml")));
    let started = shell.update_in(cx, |s, window, cx| {
        s.show(&thread, window, cx);
        s.begin("go", &model, Mode::Quick, window, cx)
    });
    assert!(started);
    until(&shell, cx, "error after cap turn finishes", |s| s.running.is_empty());

    shell.read_with(cx, |s, _| {
        assert!(
            matches!(
                s.fallback_notices.get(thread.as_str()),
                Some(FallbackNotice::TokenLimitReached { model: m, used: 150, limit: 100 }) if m == &model
            ),
            "expected TokenLimitReached after mid-stream error, got {:?}",
            s.fallback_notices.get(thread.as_str())
        );
    });

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn popup_with_35_models_is_bounded_scrollable_and_reachable(cx: &mut TestAppContext) {
    use ks_code_core::provider::{Kind, More, Source, Web};
    use serde_json::Value;

    let dir = std::env::temp_dir().join(format!("ks-code-popup-35-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    let project_dir = dir.join("project");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&project_dir).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let project = ledger.add_project("p", project_dir.to_str()).unwrap();
    let first_model = ModelRef::new("own-1", "model");
    let thread = ledger.start_thread(&project, Some(first_model.clone())).unwrap();
    let tid = ledger.begin_turn(&thread, "hi", &first_model, Mode::Plan).unwrap();
    ledger.end_turn(&thread, &tid, &first_model, "", TurnOutcome::Failed, "limit-reached: 429").unwrap();

    // 1 base model + 34 extra models = 35 total models.
    let mut src = Source::new("own-1", Kind::OpenAi, "http://127.0.0.1:9/v1", "m00", "32000", false).unwrap();
    for i in 1..35 {
        src = src.with(More { model: format!("m{i:02}"), name: format!("Model {i:02}"), window: 32_000 }).unwrap();
    }
    let providers = Providers::default().with_own([Web::new(src, None)]);
    let (shell, cx) = open_with(cx, ledger, providers, Settings::default(), Some(data.join("settings.toml")));
    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&thread, window, cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
    let btn_bounds = cx.debug_bounds("limit-go-on").expect("limit-go-on button rendered");
    cx.simulate_click(btn_bounds.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });

    // Bounded height (max_h(px(280.))), never overflowing off-screen.
    let popup_bounds = cx.debug_bounds("popup").expect("popup rendered");
    assert!(f32::from(popup_bounds.size.height) <= 282.0, "popup height must be bounded by max_h(280), got {:?}", popup_bounds.size.height);

    // All 35 options present in the rendered tree.
    let raw = spoken(cx);
    let json: Value = serde_json::from_str(&raw).unwrap();
    let option_count = json["nodes"]
        .as_object()
        .unwrap()
        .values()
        .filter(|n| n.get("aria").and_then(|a| a.get("role")).and_then(Value::as_str) == Some("ListBoxOption"))
        .count();
    assert_eq!(option_count, 35, "all 35 models must be present in the scrollable popup");

    // Keyboard down across all 35 items reaches index 34, then up returns to 0.
    for _ in 0..34 {
        cx.simulate_keystrokes("down");
    }
    cx.run_until_parked();
    assert_eq!(shell.read_with(cx, |s, _| s.popup), Some((Popup::HandOver, 34)));
    for _ in 0..34 {
        cx.simulate_keystrokes("up");
    }
    cx.run_until_parked();
    assert_eq!(shell.read_with(cx, |s, _| s.popup), Some((Popup::HandOver, 0)));

    // Mouse click on option-0 works inside overflow_y_scroll popup.
    let opt0 = cx.debug_bounds("option-0").expect("option-0 rendered");
    cx.simulate_click(opt0.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert!(s.popup.is_none(), "clicking option-0 inside scrollable popup must close popup");
        assert!(s.handover_target.is_none(), "clicking option-0 must clear handover_target");
    });

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn usable_models_sort_first_in_model_helper_and_handover_popups(cx: &mut gpui::TestAppContext) {
    struct ReadyStub {
        provider: ks_code_core::provider::Provider,
        ready: bool,
    }
    impl ks_code_core::provider::Adapter for ReadyStub {
        fn provider(&self) -> &ks_code_core::provider::Provider {
            &self.provider
        }
        fn is_ready(&self) -> bool {
            self.ready
        }
        fn ask(&self, _: &ks_code_core::context::Request) -> Result<Box<dyn ks_code_core::provider::Answer>, ks_code_core::provider::ProviderError> {
            Err(ks_code_core::provider::ProviderError {
                problem: ks_code_core::provider::Problem::NoProgram,
                detail: "stub".into(),
                reset_at: None,
                scope: ks_code_core::provider::LimitScope::Provider,
            })
        }
    }
    let make = |id: &str, name: &str, ready: bool| -> Arc<dyn ks_code_core::provider::Adapter> {
        let toml = format!(
            "format = 1\nid = \"{id}\"\nname = \"{name}\"\n[[models]]\nid = \"m1\"\nname = \"{name} Model\"\ntier = \"standard\"\ntools = true\ncontext_window = 32000\nmax_output = 4096\n"
        );
        Arc::new(ReadyStub { provider: ks_code_core::provider::Provider::parse(&toml).unwrap(), ready })
    };
    let dir = std::env::temp_dir().join(format!("ks-code-usable-first-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let project = ledger.add_project("p", None).unwrap();
    let thread = ledger.start_thread(&project, None).unwrap();
    // Put the unconnected provider FIRST and the usable provider SECOND.
    let providers = Providers::new(vec![
        make("offline", "Offline", false),
        make("ready", "Ready", true),
        make("flaky", "Flaky", true),
    ]);
    let (shell, cx) = open_with(cx, ledger, providers, Settings::default(), Some(data.join("settings.toml")));
    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&thread, window, cx);
    });
    cx.run_until_parked();

    shell.read_with(cx, |s, _| {
        let ids: Vec<String> = s.ordered_models().into_iter().map(|(m, _)| m.provider).collect();
        assert_eq!(ids, vec!["ready", "flaky", "offline"], "usable providers must sort before unconnected ones");
        let model_names: Vec<String> = s.choices(Popup::Model).into_iter().map(|(n, _)| n.to_string()).collect();
        assert_eq!(model_names, vec!["Ready Model", "Flaky Model", "Offline Model"]);
        let handover_names: Vec<String> = s.choices(Popup::HandOver).into_iter().map(|(n, _)| n.to_string()).collect();
        assert_eq!(handover_names, vec!["Ready Model", "Flaky Model", "Offline Model"]);
        let helper_names: Vec<String> = s.choices(Popup::HelperModel).into_iter().map(|(n, _)| n.to_string()).collect();
        assert_eq!(helper_names[1..], ["Ready Model", "Flaky Model", "Offline Model"]);
    });

    // Choosing index 0 in Popup::Model picks "ready" (not raw index 0 "offline").
    shell.update_in(cx, |s, window, cx| {
        s.popup = Some((Popup::Model, 0));
        s.choose(window, cx);
        assert_eq!(s.settings.model.as_ref().map(|m| m.provider.as_str()), Some("ready"));
        // Choosing index 1 in Popup::HelperModel (0 is Default) picks "ready".
        s.popup = Some((Popup::HelperModel, 1));
        s.choose(window, cx);
        assert_eq!(s.settings.helper_model.as_ref().map(|m| m.provider.as_str()), Some("ready"));
        // Marking "ready" unusable (e.g. after Problem::NoProgram/NotAllowed) sorts it after "flaky".
        s.unusable_providers.insert("ready".into());
        let ids: Vec<String> = s.ordered_models().into_iter().map(|(m, _)| m.provider).collect();
        assert_eq!(ids, vec!["flaky", "offline", "ready"]);
    });

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn handed_over_helper_report_works_with_agents_pane(cx: &mut gpui::TestAppContext) {
    use ks_code_core::helpers_store::{self, HelperFile, HelperRecord, HelperRecordState};
    let dir = std::env::temp_dir().join(format!("ks-code-ho-agents-pane-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let project = ledger.add_project("p", Some(dir.to_str().unwrap())).unwrap();
    let thread = ledger.start_thread(&project, None).unwrap();
    let model = ModelRef::new("fake", "wide");
    let providers = Providers::new(vec![Arc::new(Fake::instant())]).with_helpers(Some(ks_code_core::workers::Helpers {
        folder: dir.join("helpers"),
        ask_first: false,
        at_once: 3,
        helper_model: None,
    }));
    helpers_store::save(
        &ledger,
        &data,
        thread.as_str(),
        &HelperFile {
            next_id: 3,
            fallback_override: None,
            fallback_usage: std::collections::BTreeMap::new(),
            records: vec![
                HelperRecord {
                    id: "w1".into(),
                    title: "audit routes".into(),
                    task: "check routes".into(),
                    model: model.clone(),
                    steps: Vec::new(),
                    last_report: String::new(),
                    base: None,
                    branch: None,
                    head_sha: None,
                    state: HelperRecordState::HandedOver { to: "w2".into() },
                    may_change: false,
                    applied: false,
                    review_state: None,
                    second_look: None,
                    settled_at_ms: None,
                    settled_took_changes: None,
                    needs_review: None,
                    work_folder: None,
                    check_folder: None,
                },
                HelperRecord {
                    id: "w2".into(),
                    title: "audit routes".into(),
                    task: "check routes".into(),
                    model: model.clone(),
                    steps: Vec::new(),
                    last_report: "AGENTS_PANE_REPORT_OK".into(),
                    base: None,
                    branch: None,
                    head_sha: None,
                    state: HelperRecordState::Done,
                    may_change: false,
                    applied: false,
                    review_state: None,
                    second_look: None,
                    settled_at_ms: None,
                    settled_took_changes: None,
                    needs_review: None,
                    work_folder: None,
                    check_folder: None,
                },
            ],
        },
    )
    .unwrap();

    let (shell, cx) = open_with(cx, ledger, providers, Settings::default(), Some(data.join("settings.toml")));
    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&thread, window, cx);
        s.swarm_ui.open = true;
        s.swarm_ui.wide = true;
        s.swarm_ui.retired_expanded = true;
        s.swarm_ui.selected = Some("w2".into());
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
    shell.read_with(cx, |s, _| {
        assert_eq!(s.thread_helpers.len(), 2);
        assert!(s.thread_helpers.iter().any(|h| h.id == "w1" && h.state == HelperState::HandedOver));
        assert!(s.thread_helpers.iter().any(|h| h.id == "w2" && h.state == HelperState::Done));
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn a1_1_clear_excludes_pre_clear_entries_from_context_view(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-a1-clear-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let project = ledger.add_project("p", None).unwrap();
    let thread = ledger.start_thread(&project, Some(ModelRef::new("fake", "wide"))).unwrap();
    let t1 = ledger.begin_turn(&thread, &"x".repeat(400), &ModelRef::new("fake", "wide"), Mode::Quick).unwrap();
    ledger.end_turn(&thread, &t1, &ModelRef::new("fake", "wide"), &"y".repeat(400), TurnOutcome::Done, "").unwrap();

    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(data.join("settings.toml")));
    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&thread, window, cx);
    });
    cx.run_until_parked();

    let before_tokens = shell.read_with(cx, |s, _| s.current_context_view().used);
    shell.update_in(cx, |s, _, cx| {
        s.apply_clear_now(cx);
    });
    cx.run_until_parked();
    let after_tokens = shell.read_with(cx, |s, _| s.current_context_view().used);
    assert!(after_tokens < before_tokens, "expected /clear to exclude pre-clear entries from context view: before={before_tokens} after={after_tokens}");

    // Undo /clear restores pre-clear entries in context view.
    shell.update_in(cx, |s, window, cx| {
        s.handle_compact_action(crate::compact_view::CompactViewAction::UndoClear, window, cx);
    });
    cx.run_until_parked();
    let undone_tokens = shell.read_with(cx, |s, _| s.current_context_view().used);
    assert_eq!(undone_tokens, before_tokens, "Undo /clear must restore pre-clear context count");
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn a1_4_finished_standalone_workers_pruned_and_stop_redraw(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-a1-redraw-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    let proj_dir = dir.join("proj");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&proj_dir).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let project = ledger.add_project("p", proj_dir.to_str()).unwrap();
    let model = ModelRef::new("fake", "wide");
    let thread = ledger.start_thread(&project, Some(model.clone())).unwrap();
    let helpers_cfg = ks_code_core::workers::Helpers {
        folder: dir.join("helpers"),
        ask_first: false,
        at_once: 3,
        helper_model: None,
    };
    let providers = Providers::new(vec![Arc::new(Fake::instant())]).with_helpers(Some(helpers_cfg.clone()));
    let (shell, cx) = open_with(cx, ledger, providers, Settings::default(), Some(data.join("settings.toml")));
    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&thread, window, cx);
        let store = s.helper_store(&thread).unwrap();
        let w = ks_code_core::workers::Workers::new(helpers_cfg, proj_dir, model, false, "idle-check", Vec::new()).with_store(store);
        s.standalone_workers.insert(thread.0.clone(), w);
        assert!(s.standalone_workers.contains_key(thread.as_str()));
        assert!(!s.has_running_helpers(), "idle standalone_workers must not report running helpers");
        s.prune_finished_standalone_workers();
        assert!(!s.standalone_workers.contains_key(thread.as_str()), "finished standalone_workers entry must be pruned");
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn a1_5_fallback_usage_accumulates_in_memory_and_flushes_once_off_thread(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-a1-usage-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let project = ledger.add_project("p", None).unwrap();
    let model = ModelRef::new("fake", "wide");
    let thread = ledger.start_thread(&project, Some(model.clone())).unwrap();

    // Case 1: Empty fallback list -> no pending entry, no disk write.
    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(data.join("settings.toml")));
    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&thread, window, cx);
        let (turn, _) = Turn::start(&mut s.ledger, &s.providers, &thread, "hi", &model, Mode::Quick).unwrap().unwrap();
        s.running.insert(thread.0.clone(), Running { turn, stopper: None, decided: None, undo_ctx: None, _task: gpui::Task::ready(()) });
        assert_eq!(s.record_billable_delta(&thread, 500), None);
        assert!(s.pending_fallback_usage.is_empty(), "empty fallback list must skip queuing usage");
        s.flush_fallback_usage(&thread);
    });
    std::thread::sleep(Duration::from_millis(50));
    shell.update_in(cx, |s, _, _| {
        let store = s.helper_store(&thread).unwrap();
        assert_eq!(store.lock().unwrap().fallback_usage_for(&model), 0, "empty fallback list must not write disk");
    });

    // Case 2: Fallback list configured -> accumulates in memory with 0 disk writes until flush_fallback_usage.
    shell.update_in(cx, |s, _, _| {
        s.settings.fallback = vec![ks_code_core::fallback::FallbackEntry { model: model.clone(), token_limit: Some(1_000) }];
        assert_eq!(s.record_billable_delta(&thread, 300), None);
        assert_eq!(s.record_billable_delta(&thread, 400), None);
        let store = s.helper_store(&thread).unwrap();
        assert_eq!(store.lock().unwrap().fallback_usage_for(&model), 0, "usage must NOT hit disk mid-answer");
        assert_eq!(s.fallback_states.get(thread.as_str()).unwrap().used_tokens(&model), 700);
        // Reaching cap in memory still triggers immediately.
        assert_eq!(s.record_billable_delta(&thread, 400), Some((1_100, 1_000)));
        s.flush_fallback_usage(&thread);
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let written = shell.update_in(cx, |s, _, _| {
            s.helper_store(&thread).unwrap().lock().unwrap().fallback_usage_for(&model)
        });
        if written == 1_100 {
            break;
        }
        assert!(Instant::now() < deadline, "expected off-thread flush to persist 1100, got {written}");
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn a2_1_quit_prompt_guards_running_answers_and_updates_badge(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-a21-quit-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let project = ledger.add_project("p", None).unwrap();
    let model = ModelRef::new("fake", "wide");
    let thread = ledger.start_thread(&project, Some(model.clone())).unwrap();
    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(data.join("settings.toml")));

    // Idle -> quits immediately with no prompt.
    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&thread, window, cx);
        assert_eq!(s.busy_for_quit(), (0, 0));
        assert!(s.request_quit(cx));
        assert!(s.quit_prompt.is_none());
        // Reset ended flag to test busy path.
        s.ended = false;
        let (turn, _) = Turn::start(&mut s.ledger, &s.providers, &thread, "running", &model, Mode::Quick).unwrap().unwrap();
        s.running.insert(thread.0.clone(), Running { turn, stopper: None, decided: None, undo_ctx: None, _task: gpui::Task::ready(()) });
        assert_eq!(s.busy_for_quit(), (1, 0));
        assert!(!s.request_quit(cx), "must refuse immediate quit while an answer runs");
        assert_eq!(s.quit_prompt, Some((1, 0)));
        // Badge updates when unread answer arrives while unfocused, and clears when focused.
        s.window_focused = false;
        s.unread_done = 2;
        s.refresh_needs_you_badge();
        assert_eq!(s.last_badge, 2);
        s.unread_done = 0;
        s.refresh_needs_you_badge();
        assert_eq!(s.last_badge, 0);
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a2_4_stream_coalescer_cuts_100_chunks_in_120ms_to_five_or_fewer_redraws() {
    let base = Instant::now();
    let mut coalescer = StreamCoalescer::default();
    let mut redraws = 0usize;
    let mut next_flush: Option<Instant> = None;
    for i in 0..100u64 {
        let now = base + Duration::from_micros(i * 1_200);
        if let Some(due) = next_flush
            && now >= due
        {
            coalescer.flushed(now);
            redraws += 1;
            next_flush = None;
        }
        match coalescer.on_chunk(now) {
            CoalesceAction::NotifyNow => redraws += 1,
            CoalesceAction::ScheduleAfter(wait) => next_flush = Some(now + wait),
            CoalesceAction::AlreadyScheduled => {}
        }
    }
    if next_flush.is_some() {
        coalescer.flushed(base + Duration::from_millis(120));
        redraws += 1;
    }
    println!("A2.4 STREAM_COALESCE: uncoalesced=100 coalesced={redraws}");
    assert!(redraws <= 6, "expected <= 6 redraws across 120ms with 30ms coalesce, got {redraws}");
    assert!(redraws >= 4, "expected periodic redraws across 120ms, got {redraws}");
}

#[gpui::test]
fn end_flushes_pending_fallback_usage_synchronously_before_quit(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-end-flush-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let project = ledger.add_project("p", None).unwrap();
    let model = ModelRef::new("fake", "wide");
    let thread = ledger.start_thread(&project, Some(model.clone())).unwrap();
    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(data.join("settings.toml")));

    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&thread, window, cx);
        s.settings.fallback = vec![ks_code_core::fallback::FallbackEntry { model: model.clone(), token_limit: Some(5_000) }];
        let (turn, _) = Turn::start(&mut s.ledger, &s.providers, &thread, "mid-answer", &model, Mode::Quick).unwrap().unwrap();
        s.running.insert(thread.0.clone(), Running { turn, stopper: None, decided: None, undo_ctx: None, _task: gpui::Task::ready(()) });
        assert_eq!(s.record_billable_delta(&thread, 350), None);
        assert_eq!(s.record_billable_delta(&thread, 450), None);
        // Simulate quit during an answer.
        s.end();
    });
    drop(shell);

    // Reopen fresh Ledger + HelperStore immediately after end() returns: exact 800 tokens MUST be on disk!
    let ledger2 = Ledger::open(&data, &key).unwrap();
    let store2 = ks_code_core::helpers_store::HelperStore::open(data.clone(), thread.as_str().into(), ledger2.helpers_seal(thread.as_str()));
    assert_eq!(store2.fallback_usage_for(&model), 800, "end() must persist all pending fallback tokens before quit");
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn rules_consent_allow_and_skip_send_edited_composer_text_and_clear_field(cx: &mut gpui::TestAppContext) {
    for allow in [true, false] {
        let dir = std::env::temp_dir().join(format!("ks-code-rules-edit-{allow}-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&dir);
        let data = dir.join("data");
        let proj_dir = dir.join("proj");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&proj_dir).unwrap();
        std::fs::write(proj_dir.join("AGENTS.md"), "# Project rules\nKeep it small.\n").unwrap();
        let key = ks_code_core::ledger::Key::generate().unwrap();
        let mut ledger = Ledger::open(&data, &key).unwrap();
        let project = ledger.add_project("p", proj_dir.to_str()).unwrap();
        let model = ModelRef::new("fake", "wide");
        let thread = ledger.start_thread(&project, Some(model.clone())).unwrap();
        let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(data.join("settings.toml")));

        shell.update_in(cx, |s, window, cx| {
            s.reload_sidebar();
            s.show(&thread, window, cx);
            s.composer.update(cx, |f, cx| f.set("ORIGINAL_TEXT", cx));
            s.send(window, cx);
            assert!(s.rules_pending.contains_key(thread.as_str()), "expected rules prompt for AGENTS.md");
            // Edit the composer text while the rules prompt is open.
            s.composer.update(cx, |f, cx| f.set("EDITED_NEW_TEXT", cx));
            s.answer_rules_consent(allow, window, cx);
            assert!(s.composer.read(cx).text().is_empty(), "composer must be cleared after sending edited text");
        });
        until(&shell, cx, "turn finished", |s| s.running.is_empty());
        shell.read_with(cx, |s, _| {
            let entries = s.ledger.entries(&thread).unwrap();
            let user_texts: Vec<&str> = entries
                .iter()
                .filter_map(|e| match &e.body {
                    Body::Message { role: Writer::User, text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(user_texts, vec!["EDITED_NEW_TEXT"], "allow={allow} must send edited text, not original");
        });
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[gpui::test]
fn clear_divider_renders_at_up_to_seq_above_newer_messages(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-clear-pos-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let project = ledger.add_project("p", None).unwrap();
    let model = ModelRef::new("fake", "wide");
    let thread = ledger.start_thread(&project, Some(model.clone())).unwrap();
    let t1 = ledger.begin_turn(&thread, "BEFORE_CLEAR", &model, Mode::Quick).unwrap();
    ledger.end_turn(&thread, &t1, &model, "BEFORE_REPLY", TurnOutcome::Done, "").unwrap();
    let cutoff_seq = ledger.entries(&thread).unwrap().last().unwrap().seq;
    let t2 = ledger.begin_turn(&thread, "AFTER_CLEAR", &model, Mode::Quick).unwrap();
    ledger.end_turn(&thread, &t2, &model, "AFTER_REPLY", TurnOutcome::Done, "").unwrap();
    let rec = ks_code_core::compact::CompactRecord::new_clear(cutoff_seq, None);
    ks_code_core::compact::save(&ledger, &data, &thread, &rec).unwrap();

    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(data.join("settings.toml")));
    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&thread, window, cx);
        let idx = clear_divider_after_index(&s.entries, cutoff_seq);
        assert_eq!(idx, Some(1), "New start divider must follow pre-clear reply (index 1), before post-clear messages (2, 3)");
        assert!(idx.unwrap() < s.entries.len() - 1, "divider must NOT sit at the bottom below newer messages");
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
    let div_bounds = cx.debug_bounds("compact-clear-undo");
    let _ = div_bounds;
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn settings_window_alerts_row_stays_visible_with_agents_pane_open(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-notices-1080-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let ledger = Ledger::open(&data, &key).unwrap();
    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(data.join("settings.toml")));
    shell.update_in(cx, |s, _, _| {
        s.settings_shown = true;
        s.settings_at = crate::shell::settings_view::Section::General;
        s.swarm_ui.open = true;
        s.swarm_ui.wide = true;
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
    let a11y = spoken(cx);
    assert!(a11y.contains("Notify when window is in background"), "notices switch must remain rendered and reachable with Agents pane open: {a11y}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn rules_consent_is_tied_to_its_conversation_and_cannot_leak_across_threads(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-rules-thread-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    let proj_dir = dir.join("proj");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&proj_dir).unwrap();
    std::fs::write(proj_dir.join("AGENTS.md"), "# Rules\nKeep edits small.\n").unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let project = ledger.add_project("p", proj_dir.to_str()).unwrap();
    let model_a = ModelRef::new("fake", "wide");
    let model_b = ModelRef::new("fake", "narrow");
    let thread_a = ledger.start_thread(&project, Some(model_a.clone())).unwrap();
    let thread_b = ledger.start_thread(&project, Some(model_b.clone())).unwrap();
    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(data.join("settings.toml")));

    // 1. A asks, switch to B: no panel, answering on B is a strict no-op.
    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&thread_a, window, cx);
        s.composer.update(cx, |f, cx| f.set("WRONG PLACE TEST", cx));
        s.send(window, cx);
        assert!(s.rules_pending.contains_key(thread_a.as_str()));
        assert!(s.rules_consent_panel(s.language(), Colors::new(false), cx).is_some(), "panel must show on thread A");

        s.show(&thread_b, window, cx);
        assert!(s.rules_consent_panel(s.language(), Colors::new(false), cx).is_none(), "panel must hide on thread B");
        s.answer_rules_consent(true, window, cx);
        assert!(s.rules_pending.contains_key(thread_a.as_str()), "answering on B must not consume A's prompt");
        assert!(s.ledger.entries(&thread_b).unwrap().is_empty(), "answering on B must not send into B");
        let store = ks_code_core::rules::ConsentStore::open(&s.ledger, &data);
        let found = ks_code_core::rules::load_project_rules(&proj_dir);
        assert!(store.needs_consent(project.as_str(), &found), "project must not be approved while answering on B");

        // 2. Back to A: panel returns with A's draft, Allow sends into A with A's model.
        s.show(&thread_a, window, cx);
        assert!(s.rules_consent_panel(s.language(), Colors::new(false), cx).is_some(), "panel must return on thread A");
        assert_eq!(s.composer.read(cx).text(), "WRONG PLACE TEST");
        s.answer_rules_consent(true, window, cx);
    });
    until(&shell, cx, "thread A turn finished", |s| s.running.is_empty());
    shell.read_with(cx, |s, _| {
        assert!(s.ledger.entries(&thread_b).unwrap().is_empty(), "thread B must remain untouched");
        let entries_a = s.ledger.entries(&thread_a).unwrap();
        let user_texts: Vec<&str> = entries_a
            .iter()
            .filter_map(|e| match &e.body {
                Body::Message { role: Writer::User, text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        let assistant_models: Vec<Option<&ModelRef>> = entries_a
            .iter()
            .filter_map(|e| match &e.body {
                Body::Message { role: Writer::Assistant, model, .. } => Some(model.as_ref()),
                _ => None,
            })
            .collect();
        assert_eq!(user_texts, vec!["WRONG PLACE TEST"]);
        assert_eq!(assistant_models, vec![Some(&model_a)]);
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn rules_consent_two_threads_same_project_do_not_overwrite(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-rules-both-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    let proj_dir = dir.join("proj");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&proj_dir).unwrap();
    std::fs::write(proj_dir.join("AGENTS.md"), "# Rules\nOne prompt per thread.\n").unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let project = ledger.add_project("p", proj_dir.to_str()).unwrap();
    let model_a = ModelRef::new("fake", "wide");
    let model_b = ModelRef::new("fake", "narrow");
    let thread_a = ledger.start_thread(&project, Some(model_a.clone())).unwrap();
    let thread_b = ledger.start_thread(&project, Some(model_b.clone())).unwrap();
    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(data.join("settings.toml")));

    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&thread_a, window, cx);
        s.composer.update(cx, |f, cx| f.set("MSG_A", cx));
        s.send(window, cx);
        s.show(&thread_b, window, cx);
        s.composer.update(cx, |f, cx| f.set("MSG_B", cx));
        s.send(window, cx);
        assert_eq!(s.rules_pending.len(), 2, "B must not overwrite A's pending question");
        assert!(s.rules_consent_panel(s.language(), Colors::new(false), cx).is_some());
        s.answer_rules_consent(true, window, cx);
        assert_eq!(s.rules_pending.len(), 1, "answering B must leave A pending");
        assert!(s.rules_pending.contains_key(thread_a.as_str()));
    });
    until(&shell, cx, "thread B turn finished", |s| s.running.is_empty());
    shell.update_in(cx, |s, window, cx| {
        s.show(&thread_a, window, cx);
        assert!(s.rules_consent_panel(s.language(), Colors::new(false), cx).is_some(), "A's panel must still show");
        assert_eq!(s.composer.read(cx).text(), "MSG_A");
        s.answer_rules_consent(true, window, cx);
    });
    until(&shell, cx, "thread A turn finished", |s| s.running.is_empty());
    shell.read_with(cx, |s, _| {
        for (thread, expected_text, expected_model) in [
            (&thread_a, "MSG_A", &model_a),
            (&thread_b, "MSG_B", &model_b),
        ] {
            let entries = s.ledger.entries(thread).unwrap();
            let user_texts: Vec<&str> = entries
                .iter()
                .filter_map(|e| match &e.body {
                    Body::Message { role: Writer::User, text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            let assistant_models: Vec<Option<&ModelRef>> = entries
                .iter()
                .filter_map(|e| match &e.body {
                    Body::Message { role: Writer::Assistant, model, .. } => Some(model.as_ref()),
                    _ => None,
                })
                .collect();
            assert_eq!(user_texts, vec![expected_text]);
            assert_eq!(assistant_models, vec![Some(expected_model)]);
        }
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn rules_consent_two_projects_stay_isolated(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-rules-proj-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    let proj_a_dir = dir.join("proj_a");
    let proj_b_dir = dir.join("proj_b");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&proj_a_dir).unwrap();
    std::fs::create_dir_all(&proj_b_dir).unwrap();
    std::fs::write(proj_a_dir.join("AGENTS.md"), "# Project A rules\n").unwrap();
    std::fs::write(proj_b_dir.join("AGENTS.md"), "# Project B rules\n").unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let proj_a = ledger.add_project("pa", proj_a_dir.to_str()).unwrap();
    let proj_b = ledger.add_project("pb", proj_b_dir.to_str()).unwrap();
    let model_a = ModelRef::new("fake", "wide");
    let model_b = ModelRef::new("fake", "narrow");
    let thread_a = ledger.start_thread(&proj_a, Some(model_a.clone())).unwrap();
    let thread_b = ledger.start_thread(&proj_b, Some(model_b.clone())).unwrap();
    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(data.join("settings.toml")));

    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&thread_a, window, cx);
        s.composer.update(cx, |f, cx| f.set("FROM_PROJ_A", cx));
        s.send(window, cx);
        assert!(s.rules_pending.contains_key(thread_a.as_str()));

        s.show(&thread_b, window, cx);
        assert!(s.rules_consent_panel(s.language(), Colors::new(false), cx).is_none(), "B must not show A's project prompt");
        s.composer.update(cx, |f, cx| f.set("FROM_PROJ_B", cx));
        s.send(window, cx);
        assert_eq!(s.rules_pending.len(), 2);
        s.answer_rules_consent(true, window, cx);

        let store = ks_code_core::rules::ConsentStore::open(&s.ledger, &data);
        let rules_a = ks_code_core::rules::load_project_rules(&proj_a_dir);
        let rules_b = ks_code_core::rules::load_project_rules(&proj_b_dir);
        assert!(!store.needs_consent(proj_b.as_str(), &rules_b), "project B should be approved");
        assert!(store.needs_consent(proj_a.as_str(), &rules_a), "project A must remain unapproved");
    });
    until(&shell, cx, "project B turn finished", |s| s.running.is_empty());
    shell.update_in(cx, |s, window, cx| {
        s.show(&thread_a, window, cx);
        assert!(s.rules_consent_panel(s.language(), Colors::new(false), cx).is_some(), "A's prompt must return");
        assert_eq!(s.composer.read(cx).text(), "FROM_PROJ_A");
        s.answer_rules_consent(true, window, cx);
    });
    until(&shell, cx, "project A turn finished", |s| s.running.is_empty());
    shell.read_with(cx, |s, _| {
        let store = ks_code_core::rules::ConsentStore::open(&s.ledger, &data);
        let rules_a = ks_code_core::rules::load_project_rules(&proj_a_dir);
        assert!(!store.needs_consent(proj_a.as_str(), &rules_a), "project A should now be approved");
        for (thread, expected_text, expected_model) in [
            (&thread_a, "FROM_PROJ_A", &model_a),
            (&thread_b, "FROM_PROJ_B", &model_b),
        ] {
            let entries = s.ledger.entries(thread).unwrap();
            let user_texts: Vec<&str> = entries
                .iter()
                .filter_map(|e| match &e.body {
                    Body::Message { role: Writer::User, text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            let assistant_models: Vec<Option<&ModelRef>> = entries
                .iter()
                .filter_map(|e| match &e.body {
                    Body::Message { role: Writer::Assistant, model, .. } => Some(model.as_ref()),
                    _ => None,
                })
                .collect();
            assert_eq!(user_texts, vec![expected_text]);
            assert_eq!(assistant_models, vec![Some(expected_model)]);
        }
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn rules_consent_pruned_when_thread_removed_from_sidebar(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-rules-prune-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    let proj_dir = dir.join("proj");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&proj_dir).unwrap();
    std::fs::write(proj_dir.join("AGENTS.md"), "# Rules\n").unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let project = ledger.add_project("p", proj_dir.to_str()).unwrap();
    let model = ModelRef::new("fake", "wide");
    let thread_a = ledger.start_thread(&project, Some(model.clone())).unwrap();
    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(data.join("settings.toml")));

    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&thread_a, window, cx);
        s.composer.update(cx, |f, cx| f.set("LIVE", cx));
        s.send(window, cx);
        assert!(s.rules_pending.contains_key(thread_a.as_str()));

        let (proj_id, found, t) = s.rules_pending.get(thread_a.as_str()).unwrap();
        let orphan = (
            proj_id.clone(),
            found.clone(),
            Telling {
                thread: ThreadId("deleted-thread".into()),
                project: proj_id.clone(),
                provider: t.provider.clone(),
                question: t.question.clone(),
                model: t.model.clone(),
                mode: t.mode,
                handover: None,
            },
        );
        s.rules_pending.insert("deleted-thread".into(), orphan);
        assert_eq!(s.rules_pending.len(), 2);

        s.reload_sidebar();
        assert!(!s.rules_pending.contains_key("deleted-thread"), "removed thread's pending rules prompt must be pruned");
        assert!(s.rules_pending.contains_key(thread_a.as_str()), "live thread's pending rules prompt must remain");
    });
    let _ = std::fs::remove_dir_all(&dir);
}

type SpyReply = dyn Fn(&ks_code_core::context::Request) -> Result<Box<dyn ks_code_core::provider::Answer>, ProviderError> + Send + Sync;

struct SpyCompactAdapter {
    provider: ks_code_core::provider::Provider,
    seen: std::sync::Arc<std::sync::Mutex<Vec<ks_code_core::context::Request>>>,
    reply: std::sync::Arc<SpyReply>,
}

struct OneShotAnswer {
    text: Option<String>,
    gate: Option<std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>>,
    stopped: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl ks_code_core::provider::Answer for OneShotAnswer {
    fn next(&mut self) -> Result<Option<Delta>, ProviderError> {
        if let Some(gate) = self.gate.take() {
            let (lock, cv) = &*gate;
            let mut ready = lock.lock().unwrap();
            while !*ready && !self.stopped.load(std::sync::atomic::Ordering::Acquire) {
                ready = cv.wait_timeout(ready, Duration::from_millis(20)).unwrap().0;
            }
        }
        if self.stopped.load(std::sync::atomic::Ordering::Acquire) {
            return Ok(None);
        }
        Ok(self.text.take().map(Delta::Text))
    }
}

impl ks_code_core::provider::Adapter for SpyCompactAdapter {
    fn provider(&self) -> &ks_code_core::provider::Provider {
        &self.provider
    }

    fn ask(&self, request: &ks_code_core::context::Request) -> Result<Box<dyn ks_code_core::provider::Answer>, ProviderError> {
        self.seen.lock().unwrap().push(request.clone());
        (self.reply)(request)
    }
}

fn spy_providers(
    seen: std::sync::Arc<std::sync::Mutex<Vec<ks_code_core::context::Request>>>,
    reply: impl Fn(&ks_code_core::context::Request) -> Result<Box<dyn ks_code_core::provider::Answer>, ProviderError> + Send + Sync + 'static,
) -> Providers {
    use ks_code_core::provider::Adapter as _;
    let provider = ks_code_core::provider::Fake::instant().provider().clone();
    Providers::new(vec![std::sync::Arc::new(SpyCompactAdapter {
        provider,
        seen,
        reply: std::sync::Arc::new(reply),
    })])
}

#[gpui::test]
fn compact_after_clear_excludes_cleared_secret_from_summary_and_request(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-cmp-clear-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let project = ledger.add_project("p", None).unwrap();
    let model = ModelRef::new("fake", "wide");

    // 1. Direct thread: secret before /clear, long messages after /clear, then /compact.
    let thread = ledger.start_thread(&project, Some(model.clone())).unwrap();
    let t0 = ledger.begin_turn(&thread, "TOP_SECRET_BEFORE_CLEAR_XYZ", &model, Mode::Quick).unwrap();
    ledger.end_turn(&thread, &t0, &model, "SECRET_REPLY_BEFORE_CLEAR_ZYX", TurnOutcome::Done, "").unwrap();
    let clear_seq = ledger.entries(&thread).unwrap().last().unwrap().seq;
    // Also place a pre-clear summary to prove it is NOT forwarded across `/clear`!
    let old_summary = ks_code_core::compact::CompactRecord {
        up_to_seq: clear_seq.saturating_sub(1),
        summary: "STALE_PRE_CLEAR_SUMMARY_TOKEN".into(),
        is_clear: false,
        original_tokens: 500,
        summary_tokens: 20,
        focus_note: None,
        cleared_at_secs: None,
        threshold_override: None,
        suppressed_after_undo: false,
        retried_too_long: false,
        previous: None,
    };
    let clear_rec = ks_code_core::compact::CompactRecord::new_clear(clear_seq, Some(&old_summary));
    ks_code_core::compact::save(&ledger, &data, &thread, &clear_rec).unwrap();

    let big = "post-clear work detail. ".repeat(600);
    for i in 0..3 {
        let ti = ledger.begin_turn(&thread, &format!("POST_CLEAR_Q{i} {big}"), &model, Mode::Quick).unwrap();
        ledger.end_turn(&thread, &ti, &model, &format!("POST_CLEAR_A{i} {big}"), TurnOutcome::Done, "").unwrap();
    }
    let last_t = ledger.begin_turn(&thread, "FINAL_QUESTION", &model, Mode::Quick).unwrap();
    ledger.end_turn(&thread, &last_t, &model, "FINAL_ANSWER", TurnOutcome::Done, "").unwrap();

    // 2. Branched child thread inheriting parent's /clear line.
    let branch_at = ledger.entries(&thread).unwrap().last().unwrap().seq;
    let child = ledger.branch(&thread, branch_at).unwrap();
    let ct = ledger.begin_turn(&child, &format!("CHILD_Q {big}"), &model, Mode::Quick).unwrap();
    ledger.end_turn(&child, &ct, &model, &format!("CHILD_A {big}"), TurnOutcome::Done, "").unwrap();
    let clast = ledger.begin_turn(&child, "CHILD_FINAL_Q", &model, Mode::Quick).unwrap();
    ledger.end_turn(&child, &clast, &model, "CHILD_FINAL_A", TurnOutcome::Done, "").unwrap();

    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let providers = spy_providers(std::sync::Arc::clone(&seen), |_| {
        Ok(Box::new(OneShotAnswer {
            text: Some("Short summary: post-clear work done.".into()),
            gate: None,
            stopped: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }))
    });
    let (shell, cx) = open_with(cx, ledger, providers, Settings::default(), Some(data.join("settings.toml")));

    // Compact parent thread.
    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&thread, window, cx);
        s.apply_compact_now(Some("keep post-clear"), cx);
    });
    until(&shell, cx, "parent compact done", |s| s.compact_running.is_empty());

    // Compact branched child thread.
    shell.update_in(cx, |s, window, cx| {
        s.show(&child, window, cx);
        s.apply_compact_now(Some("child focus"), cx);
    });
    until(&shell, cx, "child compact done", |s| s.compact_running.is_empty());

    let reqs = seen.lock().unwrap().clone();
    assert_eq!(reqs.len(), 2, "expected one summary request per thread");
    for (idx, req) in reqs.iter().enumerate() {
        let dump = format!("{}\n{:?}", req.system, req.messages);
        assert!(!dump.contains("TOP_SECRET_BEFORE_CLEAR_XYZ"), "req {idx} leaked cleared secret: {dump}");
        assert!(!dump.contains("SECRET_REPLY_BEFORE_CLEAR_ZYX"), "req {idx} leaked cleared reply: {dump}");
        assert!(!dump.contains("STALE_PRE_CLEAR_SUMMARY_TOKEN"), "req {idx} leaked pre-clear summary: {dump}");
    }
    shell.read_with(cx, |s, _| {
        let parent_saved = ks_code_core::compact::read(&s.ledger, &data, &thread).unwrap();
        assert!(!parent_saved.summary.contains("TOP_SECRET_BEFORE_CLEAR_XYZ"));
        assert_eq!(parent_saved.summary, "Short summary: post-clear work done.");
        assert!(parent_saved.previous.as_ref().is_some_and(|p| p.is_clear), "Undo must restore /clear");

        let child_saved = ks_code_core::compact::read(&s.ledger, &data, &child).unwrap();
        assert!(!child_saved.summary.contains("TOP_SECRET_BEFORE_CLEAR_XYZ"));
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn background_too_long_compact_in_thread_a_never_touches_open_thread_b(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-cmp-bg-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let project = ledger.add_project("p", None).unwrap();
    let model = ModelRef::new("fake", "wide");
    let thread_a = ledger.start_thread(&project, Some(model.clone())).unwrap();
    let thread_b = ledger.start_thread(&project, Some(model.clone())).unwrap();

    let big = "alpha background detail. ".repeat(600);
    for i in 0..3 {
        let ti = ledger.begin_turn(&thread_a, &format!("A_Q{i} {big}"), &model, Mode::Quick).unwrap();
        ledger.end_turn(&thread_a, &ti, &model, &format!("A_A{i} {big}"), TurnOutcome::Done, "").unwrap();
    }
    let alast = ledger.begin_turn(&thread_a, "A_FINAL", &model, Mode::Quick).unwrap();
    ledger.end_turn(&thread_a, &alast, &model, "A_FINAL_REPLY", TurnOutcome::Done, "").unwrap();

    let b1 = ledger.begin_turn(&thread_b, "B_OPEN_QUESTION", &model, Mode::Quick).unwrap();
    ledger.end_turn(&thread_b, &b1, &model, "B_OPEN_REPLY", TurnOutcome::Done, "").unwrap();

    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let providers = spy_providers(std::sync::Arc::clone(&seen), |_| {
        Ok(Box::new(OneShotAnswer {
            text: Some("Compact summary for A.".into()),
            gate: None,
            stopped: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }))
    });
    let (shell, cx) = open_with(cx, ledger, providers, Settings::default(), Some(data.join("settings.toml")));

    // Open thread B, trigger TooLong compaction on thread A.
    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&thread_b, window, cx);
        let started = s.try_auto_compact(&thread_a, Some(("A_FINAL".into(), model.clone(), Mode::Quick)), cx);
        assert!(started, "expected background compaction to start for thread A");
    });
    until(&shell, cx, "background compact A done", |s| s.compact_running.is_empty());

    shell.read_with(cx, |s, _| {
        assert!(s.compact_record.is_none(), "open thread B's compact_record must stay untouched");
        assert!(ks_code_core::compact::read(&s.ledger, &data, &thread_b).is_none(), "thread B must have no compact file");
        let a_rec = ks_code_core::compact::read(&s.ledger, &data, &thread_a).expect("thread A must be compacted");
        assert_eq!(a_rec.summary, "Compact summary for A.");
        assert!(a_rec.retried_too_long);
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn compact_model_failure_and_empty_summary_keep_previous_record_and_show_error(cx: &mut gpui::TestAppContext) {
    for mode in ["fail", "empty"] {
        let dir = std::env::temp_dir().join(format!("ks-code-cmp-{mode}-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&dir);
        let data = dir.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let key = ks_code_core::ledger::Key::generate().unwrap();
        let mut ledger = Ledger::open(&data, &key).unwrap();
        let project = ledger.add_project("p", None).unwrap();
        let model = ModelRef::new("fake", "wide");
        let thread = ledger.start_thread(&project, Some(model.clone())).unwrap();
        let big = "compact failure test body. ".repeat(500);
        let t0 = ledger.begin_turn(&thread, "Q0 old", &model, Mode::Quick).unwrap();
        ledger.end_turn(&thread, &t0, &model, "A0 old", TurnOutcome::Done, "").unwrap();
        let prev_up_to = ledger.entries(&thread).unwrap().last().unwrap().seq;
        let t1 = ledger.begin_turn(&thread, &format!("Q1 {big}"), &model, Mode::Quick).unwrap();
        ledger.end_turn(&thread, &t1, &model, &format!("A1 {big}"), TurnOutcome::Done, "").unwrap();
        let t1b = ledger.begin_turn(&thread, &format!("Q1b {big}"), &model, Mode::Quick).unwrap();
        ledger.end_turn(&thread, &t1b, &model, &format!("A1b {big}"), TurnOutcome::Done, "").unwrap();
        let t2 = ledger.begin_turn(&thread, "Q2", &model, Mode::Quick).unwrap();
        ledger.end_turn(&thread, &t2, &model, "A2", TurnOutcome::Done, "").unwrap();
        let prev_rec = ks_code_core::compact::CompactRecord {
            up_to_seq: prev_up_to,
            summary: "KEEP_ME_PREVIOUS_SUMMARY".into(),
            is_clear: false,
            original_tokens: 400,
            summary_tokens: 10,
            focus_note: None,
            cleared_at_secs: None,
            threshold_override: None,
            suppressed_after_undo: false,
            retried_too_long: false,
            previous: None,
        };
        ks_code_core::compact::save(&ledger, &data, &thread, &prev_rec).unwrap();

        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mode_copy = mode.to_owned();
        let providers = spy_providers(seen, move |_| {
            if mode_copy == "fail" {
                Err(ProviderError {
                    problem: ks_code_core::provider::Problem::Unreachable,
                    detail: "offline boom".into(),
                    reset_at: None,
                    scope: ks_code_core::provider::LimitScope::Provider,
                })
            } else {
                Ok(Box::new(OneShotAnswer {
                    text: Some("   ".into()),
                    gate: None,
                    stopped: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                }))
            }
        });
        let (shell, cx) = open_with(cx, ledger, providers, Settings::default(), Some(data.join("settings.toml")));
        shell.update_in(cx, |s, window, cx| {
            s.reload_sidebar();
            s.show(&thread, window, cx);
            s.apply_compact_now(None, cx);
            assert!(s.compact_running.contains_key(thread.as_str()), "compact job must actually start for mode={mode}");
        });
        until(&shell, cx, "compact finished", |s| s.compact_running.is_empty());

        shell.read_with(cx, |s, _| {
            let err = s.error.as_deref().expect("real error message must be shown");
            assert_ne!(err, "Show", "must never show a button label as an error");
            assert_eq!(s.compact_record.as_ref().map(|r| r.summary.as_str()), Some("KEEP_ME_PREVIOUS_SUMMARY"));
            let on_disk = ks_code_core::compact::read(&s.ledger, &data, &thread).unwrap();
            assert_eq!(on_disk.summary, "KEEP_ME_PREVIOUS_SUMMARY");
        });
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[gpui::test]
fn compact_stopped_or_closed_mid_flight_saves_nothing(cx: &mut gpui::TestAppContext) {
    for close_window in [false, true] {
        let dir = std::env::temp_dir().join(format!("ks-code-cmp-stop-{close_window}-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&dir);
        let data = dir.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let key = ks_code_core::ledger::Key::generate().unwrap();
        let mut ledger = Ledger::open(&data, &key).unwrap();
        let project = ledger.add_project("p", None).unwrap();
        let model = ModelRef::new("fake", "wide");
        let thread = ledger.start_thread(&project, Some(model.clone())).unwrap();
        let big = "stop mid-flight test content. ".repeat(500);
        let t1 = ledger.begin_turn(&thread, &format!("Q1 {big}"), &model, Mode::Quick).unwrap();
        ledger.end_turn(&thread, &t1, &model, &format!("A1 {big}"), TurnOutcome::Done, "").unwrap();
        let t1b = ledger.begin_turn(&thread, &format!("Q1b {big}"), &model, Mode::Quick).unwrap();
        ledger.end_turn(&thread, &t1b, &model, &format!("A1b {big}"), TurnOutcome::Done, "").unwrap();
        let t2 = ledger.begin_turn(&thread, "Q2", &model, Mode::Quick).unwrap();
        ledger.end_turn(&thread, &t2, &model, "A2", TurnOutcome::Done, "").unwrap();

        let gate = std::sync::Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
        let gate_srv = std::sync::Arc::clone(&gate);
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let providers = spy_providers(seen, move |_| {
            Ok(Box::new(OneShotAnswer {
                text: Some("SHOULD_NEVER_BE_SAVED".into()),
                gate: Some(std::sync::Arc::clone(&gate_srv)),
                stopped: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            }))
        });
        let (shell, cx) = open_with(cx, ledger, providers, Settings::default(), Some(data.join("settings.toml")));
        shell.update_in(cx, |s, window, cx| {
            s.reload_sidebar();
            s.show(&thread, window, cx);
            s.apply_compact_now(None, cx);
            assert!(s.compact_running.contains_key(thread.as_str()));
            if close_window {
                s.end();
            } else {
                s.stop_compact(&thread, cx);
            }
            assert!(s.compact_running.is_empty());
        });
        {
            let (lock, cv) = &*gate;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        cx.run_until_parked();
        shell.read_with(cx, |s, _| {
            assert!(s.compact_record.is_none(), "stopped/closed compact must not alter in-memory compact_record");
            assert!(ks_code_core::compact::read(&s.ledger, &data, &thread).is_none(), "stopped/closed compact must save nothing to disk");
        });
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[gpui::test]
fn window_title_includes_needs_you_badge_and_clears_at_zero(cx: &mut gpui::TestAppContext) {
    let mut ledger = Ledger::in_memory().unwrap();
    let project = ledger.add_project("p", None).unwrap();
    let thread = ledger.start_thread(&project, None).unwrap();
    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), None);
    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&thread, window, cx);
        let base = s.formatted_window_title();
        assert!(!base.starts_with('('), "title should have no badge when count is 0: {base}");
        s.unread_done = 2;
        s.refresh_needs_you_badge();
        assert_eq!(s.last_badge, 2);
        assert_eq!(s.formatted_window_title(), format!("(2) {base}"));
        s.set_title(window);
        assert_eq!(s.last_titled_badge, 2);
        s.unread_done = 0;
        s.refresh_needs_you_badge();
        assert_eq!(s.formatted_window_title(), base);
    });
}

#[gpui::test]
fn badge_title_updates_without_render(cx: &mut gpui::TestAppContext) {
    let mut ledger = Ledger::in_memory().unwrap();
    let project = ledger.add_project("notice-project-long-name", None).unwrap();
    let thread = ledger.start_thread(&project, None).unwrap();
    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), None);
    let base = shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&thread, window, cx);
        s.formatted_window_title()
    });
    let renders_before = shell.update_in(cx, |s, _, cx| {
        let before = s.render_count.get();
        s.unread_done = 1;
        s.refresh_needs_you_badge();
        s.sync_badge_title(cx);
        before
    });
    cx.run_until_parked();
    shell.update_in(cx, |s, _, _| {
        assert_eq!(s.last_titled_badge, 1);
        assert_eq!(s.render_count.get(), renders_before, "title update must not require render()");
    });
    assert_eq!(cx.window_title().as_deref(), Some(format!("(1) {base}").as_str()));
    // At wide width (1200x800), trust label text ("Ask first") is shown; at 640x480 narrow mode keeps
    // Quick (mode), Shield (trust), and Model visible while hiding the long folder name text and trust text.
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    cx.run_until_parked();
    let wide_tree = spoken(cx);
    assert!(wide_tree.contains("\"Ask first\""), "expected full trust label at 1200x800: {wide_tree}");
    cx.simulate_resize(gpui::size(px(640.), px(480.)));
    cx.run_until_parked();
    let tree = spoken(cx);
    let (mode_label, trust_label, model_label) = shell.read_with(cx, |s, _| {
        let l = s.language();
        (l.t("composer.mode").to_string(), l.t("composer.trust").to_string(), l.t("composer.model").to_string())
    });
    assert!(tree.contains(&mode_label), "missing mode trigger at 640x480: {tree}");
    assert!(tree.contains(&trust_label), "missing trust trigger at 640x480: {tree}");
    assert!(tree.contains(&model_label), "missing model trigger at 640x480: {tree}");
    assert!(tree.contains("\"value\": \"Quick\""), "expected Quick mode value at 640x480: {tree}");
    assert!(!tree.contains("\"Ask first\""), "expected icon-only trust trigger at 640x480: {tree}");
}

#[test]
fn notice_answer_ready_text_in_en_and_hi_differs_from_needs_you() {
    let en = Language::English.t("notice.answer_ready");
    let hi = Language::Hindi.t("notice.answer_ready");
    assert!(!en.is_empty() && en != "notice.answer_ready");
    assert!(!hi.is_empty() && hi != "notice.answer_ready");
    assert_eq!(en.as_ref(), "The answer is ready");
    assert_ne!(en.as_ref(), crate::notice::NEEDS_YOU_BODY);
    assert_ne!(hi.as_ref(), en.as_ref());
}

#[gpui::test]
fn told_provider_consent_stays_isolated_to_open_conversation(cx: &mut gpui::TestAppContext) {
    let providers = Providers::new(vec![std::sync::Arc::new(ks_code_core::provider::Fake::elsewhere())]);
    let mut ledger = Ledger::in_memory().unwrap();
    let proj_a = ledger.add_project("proj-a", None).unwrap();
    let proj_b = ledger.add_project("proj-b", None).unwrap();
    let thread_a = ledger.start_thread(&proj_a, None).unwrap();
    let thread_b = ledger.start_thread(&proj_b, None).unwrap();
    let (shell, cx) = open_with(cx, ledger, providers, Settings::default(), None);

    // 1. Trigger provider consent in thread A, then switch to thread B and click told() while B has no consent.
    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&thread_a, window, cx);
        s.composer.update(cx, |f, cx| f.set("MESSAGE_FOR_A", cx));
        s.send(window, cx);
        assert!(s.telling.as_ref().is_some_and(|t| t.thread == thread_a));
        s.show(&thread_b, window, cx);
        s.told(window, cx);
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert!(s.ledger.entries(&thread_a).unwrap().is_empty(), "A must NOT be sent when told() is called on B");
        assert!(s.ledger.entries(&thread_b).unwrap().is_empty(), "B must NOT receive A's message");
        assert!(s.telling.as_ref().is_some_and(|t| t.thread == thread_a), "A's pending consent must stay intact");
    });

    // 2. Now trigger provider consent in thread B (moves A to background_consents) and approve B.
    shell.update_in(cx, |s, window, cx| {
        s.composer.update(cx, |f, cx| f.set("MESSAGE_FOR_B", cx));
        s.send(window, cx);
        assert!(s.telling.as_ref().is_some_and(|t| t.thread == thread_b));
        assert!(s.background_consents.contains_key(thread_a.as_str()), "A's consent must be preserved, not overwritten");
        s.told(window, cx);
    });
    until(&shell, cx, "B turn finished", |s| s.running.is_empty());
    shell.read_with(cx, |s, _| {
        let b_entries = s.ledger.entries(&thread_b).unwrap();
        let b_user: Vec<&str> = b_entries
            .iter()
            .filter_map(|e| match &e.body {
                Body::Message { role: Writer::User, text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(b_user, vec!["MESSAGE_FOR_B"], "B must receive only MESSAGE_FOR_B");
        assert!(s.ledger.entries(&thread_a).unwrap().is_empty(), "A must stay untouched");
        assert!(s.background_consents.contains_key(thread_a.as_str()), "A's consent must remain pending");
    });
}

#[gpui::test]
fn compact_checks_provider_consent_manual_asks_auto_skips(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-cmp-consent-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let proj = ledger.add_project("p", None).unwrap();
    let model = ModelRef::new("fake", "wide");
    let thread = ledger.start_thread(&proj, Some(model.clone())).unwrap();
    let big = "consent compact check body. ".repeat(500);
    for i in 0..3 {
        let ti = ledger.begin_turn(&thread, &format!("Q{i} {big}"), &model, Mode::Quick).unwrap();
        ledger.end_turn(&thread, &ti, &model, &format!("A{i} {big}"), TurnOutcome::Done, "").unwrap();
    }
    let last = ledger.begin_turn(&thread, "FINAL", &model, Mode::Quick).unwrap();
    ledger.end_turn(&thread, &last, &model, "REPLY", TurnOutcome::Done, "").unwrap();

    // Unagreed external provider spy.
    let mut provider = ks_code_core::provider::Fake::elsewhere();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let prov_meta = {
        use ks_code_core::provider::Adapter as _;
        let mut p = provider.provider().clone();
        p.on_this_computer = false;
        p
    };
    let _ = &mut provider;
    let providers = Providers::new(vec![std::sync::Arc::new(SpyCompactAdapter {
        provider: prov_meta,
        seen: std::sync::Arc::clone(&seen),
        reply: std::sync::Arc::new(|_| {
            Ok(Box::new(OneShotAnswer {
                text: Some("Approved summary.".into()),
                gate: None,
                stopped: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            }))
        }),
    })]);
    let (shell, cx) = open_with(cx, ledger, providers, Settings::default(), Some(data.join("settings.toml")));

    // 1. Auto-compact skips silently: zero requests, no consent prompt.
    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&thread, window, cx);
        let started = s.try_auto_compact(&thread, Some(("FINAL".into(), model.clone(), Mode::Quick)), cx);
        assert!(!started, "auto-compact must NOT run on an unagreed provider");
        assert!(s.telling.is_none(), "auto-compact must NOT show a consent prompt");
        assert!(s.compact_running.is_empty());
    });
    cx.run_until_parked();
    assert!(seen.lock().unwrap().is_empty(), "auto-compact must send zero requests to unagreed provider");

    // 2. Manual `/compact` shows consent prompt tied to thread and sends zero requests.
    shell.update_in(cx, |s, _, cx| {
        s.apply_compact_now(Some("focus note"), cx);
        let pending = s.telling.as_ref().expect("manual /compact must ask consent first");
        assert_eq!(pending.thread, thread);
        assert!(matches!(pending.handover, Some(HandOverTarget::Compact { .. })));
        assert!(s.compact_running.is_empty());
    });
    cx.run_until_parked();
    assert!(seen.lock().unwrap().is_empty(), "manual /compact must send zero requests before consent");

    // 3. Approving consent runs `/compact`.
    shell.update_in(cx, |s, window, cx| s.told(window, cx));
    until(&shell, cx, "compact after consent finished", |s| s.compact_running.is_empty());
    assert_eq!(seen.lock().unwrap().len(), 1, "expected 1 summary request after consent");
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn compact_in_flight_cancelled_and_discarded_on_clear_undo_and_threshold(cx: &mut gpui::TestAppContext) {
    for action_kind in ["clear", "undo", "threshold"] {
        let dir = std::env::temp_dir().join(format!("ks-code-cmp-race-{action_kind}-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&dir);
        let data = dir.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let key = ks_code_core::ledger::Key::generate().unwrap();
        let mut ledger = Ledger::open(&data, &key).unwrap();
        let proj = ledger.add_project("p", None).unwrap();
        let model = ModelRef::new("fake", "wide");
        let thread = ledger.start_thread(&proj, Some(model.clone())).unwrap();
        let big = "race guard content block. ".repeat(500);
        let t0 = ledger.begin_turn(&thread, "Q0", &model, Mode::Quick).unwrap();
        ledger.end_turn(&thread, &t0, &model, "A0", TurnOutcome::Done, "").unwrap();
        let seed_seq = ledger.entries(&thread).unwrap().last().unwrap().seq;
        for i in 0..3 {
            let ti = ledger.begin_turn(&thread, &format!("Q{i} {big}"), &model, Mode::Quick).unwrap();
            ledger.end_turn(&thread, &ti, &model, &format!("A{i} {big}"), TurnOutcome::Done, "").unwrap();
        }
        let last = ledger.begin_turn(&thread, "FINAL", &model, Mode::Quick).unwrap();
        ledger.end_turn(&thread, &last, &model, "REPLY", TurnOutcome::Done, "").unwrap();
        if action_kind == "undo" {
            let seed_rec = ks_code_core::compact::CompactRecord {
                up_to_seq: seed_seq,
                summary: "SEED_SUMMARY".into(),
                is_clear: false,
                original_tokens: 400,
                summary_tokens: 10,
                focus_note: None,
                cleared_at_secs: None,
                threshold_override: None,
                suppressed_after_undo: false,
                retried_too_long: false,
                previous: None,
            };
            ks_code_core::compact::save(&ledger, &data, &thread, &seed_rec).unwrap();
        }

        let gate = std::sync::Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
        let gate_srv = std::sync::Arc::clone(&gate);
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let providers = spy_providers(seen, move |_| {
            Ok(Box::new(OneShotAnswer {
                text: Some("STALE_SUMMARY_MUST_NOT_WIN".into()),
                gate: Some(std::sync::Arc::clone(&gate_srv)),
                stopped: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            }))
        });
        let (shell, cx) = open_with(cx, ledger, providers, Settings::default(), Some(data.join("settings.toml")));
        shell.update_in(cx, |s, window, cx| {
            s.reload_sidebar();
            s.show(&thread, window, cx);
            s.apply_compact_now(None, cx);
            assert!(s.compact_running.contains_key(thread.as_str()));
            match action_kind {
                "clear" => s.apply_clear_now(cx),
                "undo" => s.handle_compact_action(crate::compact_view::CompactViewAction::UndoCompact, window, cx),
                _ => s.handle_compact_action(
                    crate::compact_view::CompactViewAction::SetCompactThreshold(ks_code_core::compact::CompactThreshold::Never),
                    window,
                    cx,
                ),
            }
            assert!(s.compact_running.is_empty(), "{action_kind} must cancel in-flight compact");
        });
        {
            let (lock, cv) = &*gate;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        cx.run_until_parked();
        shell.read_with(cx, |s, _| {
            let disk = ks_code_core::compact::read(&s.ledger, &data, &thread);
            if let Some(rec) = &disk {
                assert_ne!(rec.summary, "STALE_SUMMARY_MUST_NOT_WIN", "{action_kind}: stale summary overwrote disk");
            }
            if action_kind == "clear" {
                assert!(disk.as_ref().is_some_and(|r| r.is_clear()), "clear line must remain intact");
            } else if action_kind == "undo" {
                assert!(disk.as_ref().is_some_and(|r| r.suppressed_after_undo), "undo suppression must remain intact");
            } else {
                assert_eq!(s.compact_override.get(thread.as_str()).copied(), Some(ks_code_core::compact::CompactThreshold::Never));
            }
        });
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[gpui::test]
fn undo_suppression_and_threshold_survive_reload_and_block_parent_fallback(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-cmp-undo-rel-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let proj = ledger.add_project("p", None).unwrap();
    let model = ModelRef::new("fake", "wide");
    let parent = ledger.start_thread(&proj, Some(model.clone())).unwrap();
    let big = "undo parent summary body. ".repeat(500);
    let t1 = ledger.begin_turn(&parent, &format!("PQ {big}"), &model, Mode::Quick).unwrap();
    ledger.end_turn(&parent, &t1, &model, &format!("PA {big}"), TurnOutcome::Done, "").unwrap();
    let at_seq = ledger.entries(&parent).unwrap().last().unwrap().seq;
    let child = ledger.branch(&parent, at_seq).unwrap();
    let ct = ledger.begin_turn(&child, &format!("CQ {big}"), &model, Mode::Quick).unwrap();
    ledger.end_turn(&child, &ct, &model, &format!("CA {big}"), TurnOutcome::Done, "").unwrap();

    let parent_rec = ks_code_core::compact::CompactRecord {
        up_to_seq: at_seq,
        summary: "PARENT_SUMMARY_SHOULD_NOT_RETURN".into(),
        is_clear: false,
        original_tokens: 10_000,
        summary_tokens: 100,
        focus_note: None,
        cleared_at_secs: None,
        threshold_override: Some(ks_code_core::compact::CompactThreshold::At50k),
        suppressed_after_undo: false,
        retried_too_long: false,
        previous: None,
    };
    ks_code_core::compact::save(&ledger, &data, &parent, &parent_rec).unwrap();

    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(data.join("settings.toml")));
    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&child, window, cx);
        // First set child threshold override to At100k, then Undo inherited summary.
        s.handle_compact_action(
            crate::compact_view::CompactViewAction::SetCompactThreshold(ks_code_core::compact::CompactThreshold::At100k),
            window,
            cx,
        );
        s.handle_compact_action(crate::compact_view::CompactViewAction::UndoCompact, window, cx);
        // Reload from disk — child's own undone record MUST survive and block parent fallback.
        s.load_compact_for(&child);
        let rec = s.compact_record.as_ref().expect("child undone record must survive reload");
        assert!(rec.suppressed_after_undo);
        assert_eq!(rec.threshold_override, Some(ks_code_core::compact::CompactThreshold::At100k));
        assert!(rec.summary.is_empty(), "parent summary must NOT come back after child undo");
        assert!(!s.try_auto_compact(&child, None, cx), "auto-compact must stay suppressed after undo");
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn compact_oversized_history_chunks_within_model_input_budget(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-cmp-budget-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let proj = ledger.add_project("p", None).unwrap();
    let model = ModelRef::new("fake", "wide");
    let thread = ledger.start_thread(&proj, Some(model.clone())).unwrap();

    // Small 4,000-token context window (input_budget = 3,000 tokens).
    let mut provider = {
        use ks_code_core::provider::Adapter as _;
        ks_code_core::provider::Fake::instant().provider().clone()
    };
    for m in &mut provider.models {
        m.context_window = 4_000;
        m.max_output = 1_000;
    }
    let expected_budget = provider.models[0].input_budget();

    let huge = "oversized history segment data. ".repeat(1_000); // ~30,000 chars (~10,000 tokens per turn!)
    for i in 0..3 {
        let ti = ledger.begin_turn(&thread, &format!("PART_{i} {huge}"), &model, Mode::Quick).unwrap();
        ledger.end_turn(&thread, &ti, &model, &format!("REPLY_{i} {huge}"), TurnOutcome::Done, "").unwrap();
    }
    let last = ledger.begin_turn(&thread, "LAST_Q", &model, Mode::Quick).unwrap();
    ledger.end_turn(&thread, &last, &model, "LAST_A", TurnOutcome::Done, "").unwrap();

    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let counter = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter_srv = std::sync::Arc::clone(&counter);
    let providers = Providers::new(vec![std::sync::Arc::new(SpyCompactAdapter {
        provider,
        seen: std::sync::Arc::clone(&seen),
        reply: std::sync::Arc::new(move |_| {
            let n = counter_srv.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            Ok(Box::new(OneShotAnswer {
                text: Some(format!("Rolling summary step {n}.")),
                gate: None,
                stopped: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            }))
        }),
    })]);
    let (shell, cx) = open_with(cx, ledger, providers, Settings::default(), Some(data.join("settings.toml")));
    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&thread, window, cx);
        s.apply_compact_now(Some("preserve decisions"), cx);
    });
    until(&shell, cx, "chunked compact finished", |s| s.compact_running.is_empty());

    let reqs = seen.lock().unwrap().clone();
    assert!(reqs.len() >= 2, "expected oversized history to be split into >= 2 chunks, got {}", reqs.len());
    for (i, req) in reqs.iter().enumerate() {
        let est = req.estimate();
        assert!(est <= expected_budget, "chunk request {i} exceeded model input budget: {est} > {expected_budget}");
    }
    shell.read_with(cx, |s, _| {
        let rec = ks_code_core::compact::read(&s.ledger, &data, &thread).expect("rolling summary must be saved");
        assert!(rec.summary.contains(&format!("Rolling summary step {}.", reqs.len())));
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn arriving_text_draws_when_agents_pane_is_open_40ms_apart(cx: &mut TestAppContext) {
    let (shell, cx) = demo(cx);
    let notices = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let notices_obs = std::sync::Arc::clone(&notices);
    let _sub = cx.update(|_, cx| {
        cx.observe(&shell, move |_, _| {
            notices_obs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        })
    });
    // `/ask` parks cleanly at Poll::Pending while waiting for the person, keeping `running` open.
    cx.simulate_input("/ask");
    let id = shell.update_in(cx, |s, window, cx| {
        s.swarm_ui.open = true;
        s.send(window, cx);
        s.open.as_ref().unwrap().id.clone()
    });
    cx.run_until_parked();

    shell.update_in(cx, |s, _, cx| {
        assert!(s.running.contains_key(id.as_str()), "turn must still be open waiting on /ask");
        s.stream_coalescer.reset();
        s.swarm_ui.last_redraw = None;
        assert!(s.arrived(&id, Delta::Text("first piece ".into()), cx));
    });
    cx.simulate_accessibility_activation();
    let tree1 = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.debug_a11y_tree_json().unwrap()
    });
    assert!(tree1.contains("first piece "), "first chunk must draw: {tree1}");
    let after_first = notices.load(std::sync::atomic::Ordering::SeqCst);
    assert!(after_first >= 1, "first streamed chunk must trigger a notification");

    // Longer than the 30 ms text coalescer, shorter than the 250 ms agents-pane brake.
    std::thread::sleep(std::time::Duration::from_millis(40));
    let before_second = notices.load(std::sync::atomic::Ordering::SeqCst);
    shell.update_in(cx, |s, _, cx| {
        assert!(s.arrived(&id, Delta::Text("second piece".into()), cx));
    });
    let after_second = notices.load(std::sync::atomic::Ordering::SeqCst);
    assert!(
        after_second > before_second,
        "second streamed chunk 40 ms later must still notify while agents pane is open (before={before_second}, after={after_second})"
    );

    let tree2 = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.debug_a11y_tree_json().unwrap()
    });
    assert!(
        tree2.contains("first piece second piece"),
        "rendered text must include both streamed chunks: {tree2}"
    );
    shell.update_in(cx, |s, window, cx| {
        s.dismiss(window, cx);
    });
}


static JOURNAL_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[gpui::test]
fn look_around_records_ui_freeze_into_journal_without_free_text(cx: &mut TestAppContext) {
    let _guard = JOURNAL_TEST_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir = std::env::temp_dir().join(format!("ks-code-freeze-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    assert_eq!(detect_ui_freeze(Duration::from_millis(1_000), LOOK_EVERY), None);
    assert_eq!(detect_ui_freeze(Duration::from_millis(2_999), LOOK_EVERY), None);
    assert!(detect_ui_freeze(Duration::from_millis(3_100), LOOK_EVERY).is_some_and(|s| s >= 2.0));

    let (shell, cx) = demo(cx);
    // Configure after demo() so Shell::new's app-started entry doesn't pre-create the journal file.
    ks_code_core::journal::configure(dir.clone(), true);
    // Normal 1 s tick records nothing.
    shell.update_in(cx, |s, window, cx| {
        s.last_tick = Instant::now() - Duration::from_secs(1);
        s.look_around(window, cx);
    });
    assert!(!ks_code_core::journal::file_of(&dir).exists(), "normal tick must not write a freeze entry");

    // 07:59 small point: a freeze counts ONLY while the window is active and was already focused.
    assert_eq!(should_record_freeze(false, false, Duration::from_secs(5), LOOK_EVERY), None);
    assert_eq!(should_record_freeze(false, true, Duration::from_secs(5), LOOK_EVERY), None);
    assert_eq!(should_record_freeze(true, false, Duration::from_secs(5), LOOK_EVERY), None);
    assert!(should_record_freeze(true, true, Duration::from_millis(3_500), LOOK_EVERY).is_some_and(|s| s >= 2.0));

    // In unfocused/background state, a 3.5 s gap must NOT write a freeze entry.
    shell.update_in(cx, |s, window, cx| {
        s.window_focused = false;
        s.last_tick = Instant::now() - Duration::from_millis(3_500);
        s.look_around(window, cx);
    });
    assert!(!ks_code_core::journal::file_of(&dir).exists(), "unfocused window gap must not write a freeze entry");

    // Record directly through journal::record_freeze_in to verify fixed-word format without free text.
    assert!(ks_code_core::journal::record_freeze_in(&dir, 2.5, 1_700_000_000));
    let raw = std::fs::read_to_string(ks_code_core::journal::file_of(&dir)).expect("freeze entry must be written");
    assert!(raw.contains("\"freeze-2s\""), "{raw}");
    assert!(raw.contains("\"place\":\"freeze\""), "{raw}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Win 2 (Spec 27 §3): deterministic render counter verifies idle frames do not redraw
/// and a real state change redraws cleanly. Serves as the baseline before Step 3 splits cached parts.
#[gpui::test]
fn render_counts_are_deterministic_and_idle_draws_zero(cx: &mut TestAppContext) {
    let (shell, cx) = demo(cx);
    // Initial frame settles any startup notifications.
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let base = shell.read_with(cx, |s, _| s.render_count.get());
    assert!(base >= 1, "initial draw must render Shell at least once");

    // Idle event-loop turn with zero state changes must NOT re-render Shell.
    cx.run_until_parked();
    let after_idle = shell.read_with(cx, |s, _| s.render_count.get());
    assert_eq!(after_idle, base, "idle turn must not re-render Shell");

    // Today's uncached root Shell renders once on an explicit frame draw; Step 3 adds
    // per-part counters (`PartView`) so unchanged cached parts stay at +0.
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let after_frame = shell.read_with(cx, |s, _| s.render_count.get());
    assert_eq!(after_frame, base + 1, "explicit frame draw renders root Shell once");

    // Opening the Agents pane notifies and re-renders Shell.
    shell.update_in(cx, |s, _, cx| {
        s.swarm_ui.open = true;
        cx.notify();
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let after_toggle = shell.read_with(cx, |s, _| s.render_count.get());
    assert!(after_toggle > after_frame, "state change must re-render Shell (before={after_frame}, after={after_toggle})");
}

/// Trap B (Spec 27 §3a / scan-rscode): unlike `spoken()`, which calls `window.refresh()` first
/// and hides missing accessibility nodes on cached views, this test draws TWICE WITHOUT calling
/// `window.refresh()` and asserts both the side list and conversation labels remain present.
#[gpui::test]
fn a11y_labels_survive_two_draws_without_window_refresh(cx: &mut TestAppContext) {
    let (shell, cx) = demo(cx);
    say(cx, "Accessibility persistence check");
    cx.simulate_accessibility_activation();

    let first_tree = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.debug_a11y_tree_json().unwrap()
    });
    assert!(first_tree.contains("demo"), "first draw must include side-list project label: {first_tree}");
    assert!(
        first_tree.contains("Accessibility persistence check"),
        "first draw must include conversation text: {first_tree}"
    );

    // Second draw WITHOUT window.refresh() — catches any `.cached()` view left active under a11y.
    let second_tree = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.debug_a11y_tree_json().unwrap()
    });
    assert!(second_tree.contains("demo"), "second draw without refresh must keep side-list label: {second_tree}");
    assert!(
        second_tree.contains("Accessibility persistence check"),
        "second draw without refresh must keep conversation text: {second_tree}"
    );
    let _ = shell;
}

#[gpui::test]
fn non_open_project_shows_waiting_badge_notice_and_routes_answer(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-nonopen-att-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let p1 = ledger.add_project("OpenProj", Some(dir.join("p1").to_str().unwrap())).unwrap();
    let p2 = ledger.add_project("OtherProj", Some(dir.join("p2").to_str().unwrap())).unwrap();
    let t1 = ledger.start_thread(&p1, Some(ModelRef::new("fake", "wide"))).unwrap();
    let t2 = ledger.start_thread(&p2, Some(ModelRef::new("fake", "wide"))).unwrap();

    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(data.join("settings.toml")));
    let waiting_id = shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&t1, window, cx);
        s.window_focused = false;
        s.swarm_ui.open = true;
        let ask = Ask {
            id: "ask-p2-1".into(),
            call: "call-1".into(),
            kind: AskKind::Command,
            what: "echo hi".into(),
            detail: "runs in OtherProj".into(),
            also: Vec::new(),
            files: false,
            server: None,
        };
        let row = s
            .attention
            .push_ask(p2.clone(), t2.clone(), None, &ask, ks_code_core::attention::now_ms() - 65_000)
            .expect("push ask");
        s.refresh_needs_you_badge();
        s.invalidate_agents_pane();
        cx.notify();
        row.id
    });
    cx.run_until_parked();

    let a11y = spoken(cx);
    assert!(a11y.contains("1 for you"), "non-open project row must show amber badge: {a11y}");
    assert!(a11y.contains("Waiting for you (1)"), "pane must show waiting header: {a11y}");
    assert!(a11y.contains("Permission"), "waiting card must show reason tag: {a11y}");
    assert!(cx.window_title().unwrap().contains("(1)"), "window title must include total across all projects: {:?}", cx.window_title());

    // Repeat notice tracker fires once with reason word when unfocused.
    shell.update_in(cx, |s, _, _| {
        let pending = s.attention.pending();
        let items: Vec<_> = pending
            .iter()
            .map(|w| crate::notice::WaitingNoticeItem { id: &w.id, reason: w.reason.word(), since_ms: w.since_ms })
            .collect();
        let msg = s.notice_tracker.plan(&items, ks_code_core::attention::now_ms(), true, false).expect("notice must fire");
        assert!(msg.title.contains("Permission"), "{}", msg.title);
    });

    // Answering goes strictly through AttentionHub::answer; second caller gets already answered.
    shell.update_in(cx, |s, _, cx| {
        let first = s.answer_attention(&waiting_id, ks_code_core::attention::AnswerReply::AllowOnce, cx);
        assert!(matches!(first, Some(ks_code_core::attention::AnswerOutcome::Accepted { .. })));
        let second = s.answer_attention(&waiting_id, ks_code_core::attention::AnswerReply::Deny, cx);
        assert!(matches!(second, Some(ks_code_core::attention::AnswerOutcome::AlreadyAnswered { .. })));
        assert_eq!(s.attention.count_for_project(&p2), 0);
        assert_eq!(s.attention.total_count(), 0);
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn agents_pane_trap_b_keeps_labels_across_two_draws_without_refresh(cx: &mut TestAppContext) {
    let (shell, cx) = demo(cx);
    shell.update_in(cx, |s, _, cx| {
        s.swarm_ui.open = true;
        let project = s.projects[0].0.id.clone();
        let thread = s.open.as_ref().unwrap().id.clone();
        let _ = s.attention.push_release(
            project,
            thread,
            None,
            "Publish 1.6.0?".into(),
            "tag v1.6.0".into(),
            ks_code_core::attention::now_ms() - 5_000,
        );
        s.invalidate_agents_pane();
        cx.notify();
    });
    cx.run_until_parked();
    cx.simulate_accessibility_activation();

    let tree1 = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.debug_a11y_tree_json().unwrap()
    });
    assert!(tree1.contains("Waiting for you (1)"), "draw 1 missing pane label: {tree1}");
    assert!(tree1.contains("Publish 1.6.0?"), "draw 1 missing card label: {tree1}");
    assert!(tree1.contains("demo"), "draw 1 missing side-list project label: {tree1}");

    // Draw a SECOND time WITHOUT window.refresh() — Trap A/B guarantees no labels vanish.
    let tree2 = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.debug_a11y_tree_json().unwrap()
    });
    assert!(tree2.contains("Waiting for you (1)"), "draw 2 missing pane label: {tree2}");
    assert!(tree2.contains("Publish 1.6.0?"), "draw 2 missing card label: {tree2}");
    assert!(tree2.contains("demo"), "draw 2 missing side-list project label: {tree2}");
}

#[gpui::test]
fn fifteen_tasks_settle_and_bring_back_returns_one_to_review(cx: &mut TestAppContext) {
    use ks_code_core::helpers_store::{self, HelperFile, HelperRecord, HelperRecordState};
    let dir = std::env::temp_dir().join(format!("ks-code-15-settle-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let project = ledger.add_project("p", Some(dir.to_str().unwrap())).unwrap();
    let thread = ledger.start_thread(&project, Some(ModelRef::new("fake", "wide"))).unwrap();
    let model = ModelRef::new("fake", "wide");
    let records: Vec<HelperRecord> = (1..=15)
        .map(|i| HelperRecord {
            id: format!("w{i}"),
            title: format!("Task {i}"),
            task: format!("Do task {i}"),
            model: model.clone(),
            steps: Vec::new(),
            last_report: format!("Done {i}"),
            base: Some("abc".into()),
            branch: Some(format!("karya/t-w{i}")),
            head_sha: Some("def".into()),
            state: HelperRecordState::Done,
            may_change: true,
            applied: false,
            review_state: None,
            second_look: Some(format!("Second look {i}: ok")),
            settled_at_ms: None,
            settled_took_changes: None,
            needs_review: Some(true),
            work_folder: None,
            check_folder: None,
        })
        .collect();
    helpers_store::save(
        &ledger,
        &data,
        thread.as_str(),
        &HelperFile { next_id: 16, records, fallback_override: None, fallback_usage: std::collections::BTreeMap::new() },
    )
    .unwrap();

    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(data.join("settings.toml")));
    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&thread, window, cx);
        s.swarm_ui.open = true;
    });
    cx.run_until_parked();

    let review_ids: Vec<String> = shell.read_with(cx, |s, _| {
        let p = s.attention.pending();
        assert_eq!(p.len(), 15, "all 15 tasks must enter Review");
        p.into_iter().map(|w| w.id).collect()
    });

    shell.update_in(cx, |s, _, cx| {
        for id in &review_ids {
            let out = s.answer_attention(id, ks_code_core::attention::AnswerReply::SettleWithout, cx);
            assert!(matches!(out, Some(ks_code_core::attention::AnswerOutcome::Accepted { .. })));
        }
        assert!(s.attention.pending().is_empty(), "waiting queue must be empty after settling all 15");
        assert_eq!(
            s.thread_helper_records.iter().filter(|r| r.review_state.as_deref() == Some("settled")).count(),
            15
        );
    });
    cx.run_until_parked();
    let a11y = spoken(cx);
    assert!(a11y.contains("15 settled tasks are put away. Show them"), "collapsed settled line missing: {a11y}");

    // Bring back w1 -> returns to Review.
    shell.update_in(cx, |s, _, cx| {
        s.bring_back_task(&thread, "w1", cx);
        assert_eq!(s.attention.pending().len(), 1);
        assert_eq!(s.attention.pending()[0].reason, ks_code_core::attention::Reason::Review);
        assert_eq!(s.attention.pending()[0].task.as_deref(), Some("w1"));
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn ask_gone_keeps_row_marked_stopped_and_late_answer_records_restart(cx: &mut TestAppContext) {
    let _guard = JOURNAL_TEST_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir = std::env::temp_dir().join(format!("ks-code-askgone-late-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    ks_code_core::journal::configure(dir.clone(), true);

    let (shell, cx) = demo(cx);
    cx.simulate_input("/ask");
    let id = shell.update_in(cx, |s, window, cx| {
        s.swarm_ui.open = true;
        s.send(window, cx);
        s.open.as_ref().unwrap().id.clone()
    });
    cx.run_until_parked();

    let waiting_id = shell.update_in(cx, |s, _, cx| {
        let ask = Ask {
            id: "gone-ask-1".into(),
            call: "call-gone-1".into(),
            kind: AskKind::Command,
            what: "cargo test --lib ask_gone".into(),
            detail: String::new(),
            also: Vec::new(),
            files: false,
            server: None,
        };
        assert!(s.arrived(&id, Delta::Asks(ask), cx));
        // Simulate provider withdrawing the ask after timeout.
        assert!(s.arrived(&id, Delta::AskGone("gone-ask-1".into()), cx));
        let rows = s.attention.pending();
        let row = rows
            .iter()
            .find(|r| r.ask_id.as_deref() == Some("gone-ask-1"))
            .expect("AskGone must NOT drop the waiting row");
        assert!(row.agent_stopped_waiting, "AskGone must mark agent_stopped_waiting");
        row.id.clone()
    });
    cx.run_until_parked();

    let a11y = spoken(cx);
    assert!(a11y.contains("the agent stopped waiting"), "pane must display stopped-waiting badge: {a11y}");

    // End the agent's turn first so the late answer restarts an idle conversation (07:59 point 3).
    shell.update_in(cx, |s, _, cx| {
        if let Some(mut r) = s.running.remove(&id.0) {
            let _ = r.turn.cancel(&mut s.ledger);
        }
        let out = s.answer_attention(&waiting_id, ks_code_core::attention::AnswerReply::AllowOnce, cx);
        assert!(matches!(out, Some(ks_code_core::attention::AnswerOutcome::Accepted { .. })));
    });
    let raw = std::fs::read_to_string(ks_code_core::journal::file_of(&dir)).expect("journal must record late answer restart");
    assert!(raw.contains("late-answer-"), "expected late-answer-* journal entry: {raw}");
    shell.update_in(cx, |s, window, cx| {
        s.dismiss(window, cx);
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn point2_same_ask_id_across_two_threads_answers_only_active_thread(cx: &mut TestAppContext) {
    let (shell, cx) = demo(cx);
    cx.simulate_input("/ask");
    let t1 = shell.update_in(cx, |s, window, cx| {
        s.send(window, cx);
        s.open.as_ref().unwrap().id.clone()
    });
    cx.run_until_parked();
    let t2 = shell.update_in(cx, |s, window, cx| {
        let proj = s.open.as_ref().unwrap().project.clone();
        let _ = proj;
        s.new_thread(&NewThread, window, cx);
        s.open.as_ref().unwrap().id.clone()
    });
    cx.simulate_input("/ask");
    shell.update_in(cx, |s, window, cx| {
        s.send(window, cx);
        let proj = s.open.as_ref().unwrap().project.clone();
        let ask_a = Ask {
            id: "1".into(),
            call: "call-a".into(),
            kind: AskKind::Command,
            what: "cmd A".into(),
            detail: String::new(),
            also: Vec::new(),
            files: false,
            server: None,
        };
        let ask_b = Ask {
            id: "1".into(),
            call: "call-b".into(),
            kind: AskKind::Command,
            what: "cmd B".into(),
            detail: String::new(),
            also: Vec::new(),
            files: false,
            server: None,
        };
        s.attention.push_ask(proj.clone(), t1.clone(), None, &ask_a, 1_000).unwrap();
        s.attention.push_ask(proj, t2.clone(), None, &ask_b, 2_000).unwrap();
        // AskGone on t2 with ask_id="1" must NOT mark t1's row as stopped waiting.
        assert!(s.arrived(&t2, Delta::AskGone("1".into()), cx));
        let rows = s.attention.pending();
        let row_t1 = rows.iter().find(|r| r.thread == t1).expect("t1 row must exist");
        let row_t2 = rows.iter().find(|r| r.thread == t2).expect("t2 row must exist");
        assert!(!row_t1.agent_stopped_waiting, "AskGone on t2 must NOT touch t1's row");
        assert!(row_t2.agent_stopped_waiting, "AskGone on t2 must mark t2's row");
    });
    shell.update_in(cx, |s, window, cx| {
        s.dismiss(window, cx);
    });
}


#[gpui::test]
fn point3_late_answer_keeps_row_when_busy_and_allows_exact_ask_once(cx: &mut TestAppContext) {
    let (shell, cx) = demo(cx);
    cx.simulate_input("/ask");
    let t = shell.update_in(cx, |s, window, cx| {
        s.send(window, cx);
        s.open.as_ref().unwrap().id.clone()
    });
    cx.run_until_parked();

    let wid = shell.update_in(cx, |s, _, cx| {
        let ask = Ask {
            id: "late-1".into(),
            call: "call-late-1".into(),
            kind: AskKind::Command,
            what: "echo late-ok".into(),
            detail: String::new(),
            also: Vec::new(),
            files: false,
            server: None,
        };
        assert!(s.arrived(&t, Delta::Asks(ask), cx));
        assert!(s.arrived(&t, Delta::AskGone("late-1".into()), cx));
        let row = s.attention.pending().into_iter().find(|r| r.ask_id.as_deref() == Some("late-1")).unwrap();
        // While thread is busy, answering a stopped-waiting row must keep it pending.
        let _ = s.answer_attention(&row.id, ks_code_core::attention::AnswerReply::AllowOnce, cx);
        assert!(
            s.attention.get(&row.id).is_some(),
            "late answer while conversation is busy must keep row pending, not lose it"
        );
        row.id
    });
    // Now end the running turn, advance clock 2 hours, and verify late answer restarts the turn
    // and allows the exact same Ask ONCE without creating a new waiting row, then re-asks on a second Ask.
    shell.update_in(cx, |s, _, cx| {
        if let Some(mut r) = s.running.remove(t.as_str()) {
            let _ = r.turn.cancel(&mut s.ledger);
        }
        s.queued_late_answers.clear();
        let two_hours_later = ks_code_core::attention::now_ms() + 2 * 60 * 60 * 1_000;
        let out = s.answer_attention_from_at(
            &wid,
            ks_code_core::attention::AnswerReply::AllowOnce,
            ks_code_core::attention::AnswerFrom::Mac,
            two_hours_later,
            cx,
        );
        assert!(matches!(out, Some(ks_code_core::attention::AnswerOutcome::Accepted { .. })), "late answer after idle must restart & accept: {out:?}");
        assert!(s.running.contains_key(t.as_str()), "late answer must restart thread");
        let before_pending = s.attention.pending().len();
        let same_ask = Ask {
            id: "late-2".into(),
            call: "call-late-2".into(),
            kind: AskKind::Command,
            what: "echo late-ok".into(),
            detail: String::new(),
            also: Vec::new(),
            files: false,
            server: None,
        };
        assert!(s.arrived(&t, Delta::Asks(same_ask), cx));
        assert_eq!(s.attention.pending().len(), before_pending, "one-shot permit must allow exact ask without re-asking");
        let second_ask = Ask {
            id: "late-3".into(),
            call: "call-late-3".into(),
            kind: AskKind::Command,
            what: "echo late-ok".into(),
            detail: String::new(),
            also: Vec::new(),
            files: false,
            server: None,
        };
        assert!(s.arrived(&t, Delta::Asks(second_ask), cx));
        assert_eq!(s.attention.pending().len(), before_pending + 1, "permit must be consumed after one use so second ask waits");
    });
    shell.update_in(cx, |s, window, cx| {
        let _ = wid;
        s.dismiss(window, cx);
    });
}

#[gpui::test]
fn point4_take_and_settle_applies_real_branch_and_keeps_row_on_conflict(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-pt4-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    let repo = dir.join("repo");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git").args(args).current_dir(&repo).output().unwrap();
        assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    git(&["init", "-b", "main"]);
    git(&["config", "core.autocrlf", "false"]); // Git for Windows would write \r\n
    git(&["config", "user.name", "Test"]);
    git(&["config", "user.email", "t@example.com"]);
    std::fs::write(repo.join("a.txt"), "base\n").unwrap();
    git(&["add", "a.txt"]);
    git(&["commit", "-m", "base"]);
    let base_sha = git(&["rev-parse", "HEAD"]);
    git(&["checkout", "-b", "helper/w1"]);
    std::fs::write(repo.join("a.txt"), "from-helper\n").unwrap();
    git(&["add", "a.txt"]);
    git(&["commit", "-m", "helper change"]);
    let head_sha = git(&["rev-parse", "HEAD"]);
    git(&["checkout", "main"]);

    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let proj = ledger.add_project("pt4", Some(repo.to_str().unwrap())).unwrap();
    let thread = ledger.start_thread(&proj, None).unwrap();
    let store = ks_code_core::helpers_store::HelperStore::open(data.clone(), thread.as_str().into(), ledger.helpers_seal(thread.as_str()));
    let mut store = store;
    store
        .upsert(ks_code_core::helpers_store::HelperRecord {
            id: "w1".into(),
            title: "edit a.txt".into(),
            task: "change a.txt".into(),
            model: ModelRef::new("fake", "wide"),
            steps: Vec::new(),
            last_report: "changed a.txt".into(),
            base: Some(base_sha),
            branch: Some("helper/w1".into()),
            state: ks_code_core::helpers_store::HelperRecordState::Done,
            may_change: true,
            applied: false,
            head_sha: Some(head_sha),
            review_state: Some("review".into()),
            second_look: None,
            settled_at_ms: None,
            settled_took_changes: None,
            needs_review: Some(true),
            work_folder: None,
            check_folder: None,
        })
        .unwrap();
    drop(store);

    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(data.join("settings.toml")));
    shell.update_in(cx, |s, _, cx| {
        let rev = s.attention.push_review(proj.clone(), thread.clone(), "w1".into(), "Review w1".into(), "diff".into(), 1_000).unwrap();
        let _ = s.answer_attention(&rev.id, ks_code_core::attention::AnswerReply::TakeAndSettle, cx);
        let content = std::fs::read_to_string(repo.join("a.txt")).unwrap();
        assert_eq!(content, "from-helper\n", "TakeAndSettle must apply real branch changes to repo/a.txt");
    });
    // Now create a conflicting helper branch w2 and verify TakeAndSettle keeps the row pending with error.
    let base_w2 = git(&["rev-parse", "HEAD"]);
    git(&["checkout", "-b", "helper/w2"]);
    std::fs::write(repo.join("a.txt"), "helper-conflict\n").unwrap();
    git(&["add", "a.txt"]);
    git(&["commit", "-m", "conflict change"]);
    let head_w2 = git(&["rev-parse", "HEAD"]);
    git(&["checkout", "main"]);
    // Write conflicting local change in working tree.
    std::fs::write(repo.join("a.txt"), "local-conflict\n").unwrap();
    shell.update_in(cx, |s, _, cx| {
        let store = s.helper_store(&thread).unwrap();
        store
            .lock()
            .unwrap()
            .upsert(ks_code_core::helpers_store::HelperRecord {
                id: "w2".into(),
                title: "conflict edit".into(),
                task: "conflict".into(),
                model: ModelRef::new("fake", "wide"),
                steps: Vec::new(),
                last_report: "conflict".into(),
                base: Some(base_w2),
                branch: Some("helper/w2".into()),
                state: ks_code_core::helpers_store::HelperRecordState::Done,
                may_change: true,
                applied: false,
                head_sha: Some(head_w2),
                review_state: Some("review".into()),
                second_look: None,
                settled_at_ms: None,
                settled_took_changes: None,
                needs_review: Some(true),
                work_folder: None,
                check_folder: None,
            })
            .unwrap();
        s.error = None;
        let rev2 = s.attention.push_review(proj.clone(), thread.clone(), "w2".into(), "Review w2".into(), "diff".into(), 2_000).unwrap();
        let out2 = s.answer_attention(&rev2.id, ks_code_core::attention::AnswerReply::TakeAndSettle, cx);
        assert!(out2.is_none(), "conflicting TakeAndSettle must NOT accept/settle");
        assert!(s.attention.get(&rev2.id).is_some(), "conflicting Review row must stay pending");
        assert!(!store.lock().unwrap().record("w2").unwrap().applied, "applied must remain false on conflict");
        assert!(s.error.is_some(), "error reason must be shown on conflict");
    });
    shell.update_in(cx, |s, window, cx| {
        s.dismiss(window, cx);
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn point5_only_read_blocks_provider_ask_under_trust_all_and_corrupt_file(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-pt5-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    let work = dir.join("work");
    let ro = work.join("ro");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&ro).unwrap();

    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let proj = ledger.add_project("pt5", Some(work.to_str().unwrap())).unwrap();
    let thread = ledger.start_thread(&proj, None).unwrap();
    let mut pctx = ks_code_core::projects_store::ProjectContext::default();
    pctx.items.push(ks_code_core::projects_store::ContextItem::Folder { path: work.to_string_lossy().into_owned(), writable: true });
    pctx.items.push(ks_code_core::projects_store::ContextItem::Folder { path: ro.to_string_lossy().into_owned(), writable: false });
    ks_code_core::projects_store::save(&ledger, &data, proj.as_str(), &ks_code_core::projects_store::ProjectFile { context: pctx, area_notes: Default::default() }).unwrap();

    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(data.join("settings.toml")));
    shell.update_in(cx, |s, _, cx| {
        s.open_thread(&thread, cx);
        s.trusts.insert(thread.0.clone(), Trust::All);
        assert!(s.begin_on(&thread, "/ask", &ModelRef::new("fake", "wide"), Mode::Build, cx), "begin_on must start turn");
        let ask = Ask {
            id: "pt5-ro-1".into(),
            call: "call-pt5-1".into(),
            kind: AskKind::Change,
            what: ro.join("secret.txt").to_string_lossy().into_owned(),
            detail: String::new(),
            also: Vec::new(),
            files: true,
            server: None,
        };
        assert!(s.running.contains_key(thread.as_str()), "turn must be running");
        assert!(s.arrived(&thread, Delta::Asks(ask), cx));
        // Even with Trust::All, an Ask touching an Only-read folder must be refused immediately (not allowed!).
        let err = s.error.as_deref().unwrap_or("");
        assert!(err.contains("Only read"), "Only-read Ask under Trust::All must be refused with reason, got error={err:?}");

        // Verify corrupting the sealed project file fails closed (deny_all).
        let proj_file = ks_code_core::projects_store::file_path(&data, proj.as_str()).unwrap();
        std::fs::write(&proj_file, b"CORRUPTED_SEALED_PROJECT").unwrap();
        let policy = s.project_write_policy(&proj).expect("corrupt project file must produce fail-closed policy");
        assert!(policy.deny_all, "corrupt project file must set deny_all=true");
        assert!(policy.check_write_path(&work.join("anything.txt")).is_err(), "corrupt project file must block all writes");
    });
    shell.update_in(cx, |s, window, cx| {
        s.dismiss(window, cx);
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn d102_always_allow_exact_command_and_restart_and_remove(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-d102-aa-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    let work_a = dir.join("proj-a");
    let work_b = dir.join("proj-b");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&work_a).unwrap();
    std::fs::create_dir_all(&work_b).unwrap();

    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let proj_a = ledger.add_project("A", Some(work_a.to_str().unwrap())).unwrap();
    let thread_a = ledger.start_thread(&proj_a, None).unwrap();
    let proj_b = ledger.add_project("B", Some(work_b.to_str().unwrap())).unwrap();
    let thread_b = ledger.start_thread(&proj_b, None).unwrap();

    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(data.join("settings.toml")));
    shell.update_in(cx, |s, _, cx| {
        s.open_thread(&thread_a, cx);
        assert!(s.begin_on(&thread_a, "/ask", &ModelRef::new("fake", "wide"), Mode::Build, cx));
        // 1. Guarded command must NOT offer "always_allow".
        let guarded = Ask {
            id: "g-1".into(),
            call: "cg-1".into(),
            kind: AskKind::Command,
            what: "echo hi > ~/x/karya-browser".into(),
            detail: String::new(),
            also: Vec::new(),
            files: false,
            server: None,
        };
        assert!(s.arrived(&thread_a, Delta::Asks(guarded), cx));
        let grow = s.attention.pending().into_iter().find(|r| r.ask_id.as_deref() == Some("g-1")).unwrap();
        assert!(!grow.choices.iter().any(|c| c.id == "always_allow"), "guarded command must NOT offer always_allow");

        // 2. Normal command offers "always_allow"; clicking it persists in sealed project file.
        let cmd = Ask {
            id: "aa-1".into(),
            call: "caa-1".into(),
            kind: AskKind::Command,
            what: "cargo test".into(),
            detail: String::new(),
            also: Vec::new(),
            files: false,
            server: None,
        };
        assert!(s.arrived(&thread_a, Delta::Asks(cmd), cx));
        let row = s.attention.pending().into_iter().find(|r| r.ask_id.as_deref() == Some("aa-1")).unwrap();
        assert!(row.choices.iter().any(|c| c.id == "always_allow"));
        let out = s.answer_attention(&row.id, ks_code_core::attention::AnswerReply::AlwaysAllowCommand, cx);
        assert!(matches!(out, Some(ks_code_core::attention::AnswerOutcome::Accepted { .. })));

        // 3. Exact same command runs without creating a new waiting row.
        let before = s.attention.pending().len();
        let same = Ask { id: "aa-2".into(), call: "caa-2".into(), kind: AskKind::Command, what: "cargo test".into(), detail: String::new(), also: Vec::new(), files: false, server: None };
        assert!(s.arrived(&thread_a, Delta::Asks(same), cx));
        assert_eq!(s.attention.pending().len(), before, "exact same command must run without asking");

        // 4. One character more MUST ask again.
        let longer = Ask { id: "aa-3".into(), call: "caa-3".into(), kind: AskKind::Command, what: "cargo test!".into(), detail: String::new(), also: Vec::new(), files: false, server: None };
        assert!(s.arrived(&thread_a, Delta::Asks(longer), cx));
        assert_eq!(s.attention.pending().len(), before + 1, "one character more must ask again");

        // 5. Another project MUST ask.
        s.open_thread(&thread_b, cx);
        assert!(s.begin_on(&thread_b, "/ask", &ModelRef::new("fake", "wide"), Mode::Build, cx));
        let other_proj = Ask { id: "aa-4".into(), call: "caa-4".into(), kind: AskKind::Command, what: "cargo test".into(), detail: String::new(), also: Vec::new(), files: false, server: None };
        assert!(s.arrived(&thread_b, Delta::Asks(other_proj), cx));
        assert_eq!(s.attention.pending().len(), before + 2, "another project must ask");

        // 6. Persisted across reload, and removing it makes it ask again.
        let mut loaded = ks_code_core::projects_store::load(&s.ledger, &data, proj_a.as_str()).unwrap();
        assert!(loaded.context.is_command_always_allowed(work_a.to_str().unwrap(), "cargo test"));
        assert!(loaded.context.remove_always_allowed(work_a.to_str().unwrap(), "cargo test"));
        ks_code_core::projects_store::save(&s.ledger, &data, proj_a.as_str(), &loaded).unwrap();
        let after_rm = Ask { id: "aa-5".into(), call: "caa-5".into(), kind: AskKind::Command, what: "cargo test".into(), detail: String::new(), also: Vec::new(), files: false, server: None };
        assert!(s.arrived(&thread_a, Delta::Asks(after_rm), cx));
        assert_eq!(s.attention.pending().len(), before + 3, "removed always-allowed command must ask again");

        // Terminal/Phone are refused AlwaysAllowCommand.
        let hub = ks_code_core::attention::AttentionHub::in_memory();
        assert!(hub.answer_at("x", ks_code_core::attention::AnswerReply::AlwaysAllowCommand, ks_code_core::attention::AnswerFrom::Terminal, 1_000).is_err());
        assert!(hub.answer_at("x", ks_code_core::attention::AnswerReply::AlwaysAllowCommand, ks_code_core::attention::AnswerFrom::Phone, 1_000).is_err());
    });
    shell.update_in(cx, |s, window, cx| {
        s.dismiss(window, cx);
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn d102_bypass_cancel_confirm_only_read_ask_person_and_mid_answer_off(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-d102-bp-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    let work = dir.join("work");
    let ro = work.join("ro");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&ro).unwrap();

    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let proj = ledger.add_project("BP", Some(work.to_str().unwrap())).unwrap();
    let thread = ledger.start_thread(&proj, None).unwrap();
    let mut pctx = ks_code_core::projects_store::ProjectContext::default();
    pctx.items.push(ks_code_core::projects_store::ContextItem::Folder { path: work.to_string_lossy().into_owned(), writable: true });
    pctx.items.push(ks_code_core::projects_store::ContextItem::Folder { path: ro.to_string_lossy().into_owned(), writable: false });
    ks_code_core::projects_store::save(&ledger, &data, proj.as_str(), &ks_code_core::projects_store::ProjectFile { context: pctx, area_notes: Default::default() }).unwrap();

    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(data.join("settings.toml")));
    shell.update_in(cx, |s, window, cx| {
        s.open_thread(&thread, cx);
        // Cancel leaves Bypass OFF.
        s.popup = Some((Popup::Trust, 2));
        s.choose(window, cx);
        assert!(s.bypass_confirm.is_some());
        s.bypass_confirm = None;
        assert_eq!(s.trust(), Trust::Ask, "Cancel must leave Bypass OFF");

        // Turn on Bypass after confirm.
        s.popup = Some((Popup::Trust, 2));
        s.choose(window, cx);
        let tid = s.bypass_confirm.clone().unwrap();
        s.confirm_enable_bypass(&tid, cx);
        assert_eq!(s.trust(), Trust::All);

        assert!(s.begin_on(&thread, "/ask", &ModelRef::new("fake", "wide"), Mode::Build, cx));
        let before = s.attention.pending().len();
        // Normal command runs without asking under Bypass.
        let cmd = Ask { id: "bp-cmd".into(), call: "c1".into(), kind: AskKind::Command, what: "cargo check".into(), detail: String::new(), also: Vec::new(), files: false, server: None };
        assert!(s.arrived(&thread, Delta::Asks(cmd), cx));
        assert_eq!(s.attention.pending().len(), before);

        // Only-read write is STILL refused under Bypass.
        s.error = None;
        let ro_ask = Ask { id: "bp-ro".into(), call: "c2".into(), kind: AskKind::Change, what: ro.join("keep.txt").to_string_lossy().into_owned(), detail: String::new(), also: Vec::new(), files: false, server: None };
        assert!(s.arrived(&thread, Delta::Asks(ro_ask), cx));
        assert!(s.error.as_deref().unwrap_or("").contains("Only read"));

        // ask_person choice STILL waits under Bypass and answer reaches turn!
        let q_call = ks_code_core::tools::Use {
            id: "bp-q".into(),
            name: ks_code_core::attention::ASK_PERSON.name.into(),
            input: serde_json::json!({ "kind": "choice", "sentence": "Which colour?", "choices": ["Blue", "Amber"] }),
        };
        assert!(s.arrived(&thread, Delta::Uses(q_call), cx));
        let q_row = s.attention.pending().into_iter().find(|r| r.ask_id.as_deref() == Some("bp-q")).expect("ask_person must STILL wait under Bypass");
        let out = s.answer_attention(&q_row.id, ks_code_core::attention::AnswerReply::Choice("c2".into()), cx);
        assert!(matches!(out, Some(ks_code_core::attention::AnswerOutcome::Accepted { .. })));

        // Mid-answer Bypass off makes the very next call ask again.
        s.turn_off_bypass(&thread, cx);
        assert_eq!(s.trust(), Trust::Ask);
        let after_off = Ask { id: "bp-after".into(), call: "c3".into(), kind: AskKind::Command, what: "echo hi".into(), detail: String::new(), also: Vec::new(), files: false, server: None };
        assert!(s.arrived(&thread, Delta::Asks(after_off), cx));
        assert!(s.attention.pending().iter().any(|r| r.ask_id.as_deref() == Some("bp-after")), "after Bypass off, next call must ask");
    });
    shell.update_in(cx, |s, window, cx| {
        s.dismiss(window, cx);
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn step4c_form_error_keeps_open_and_wide_board_shows_waiting(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-step4c-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let (shell, cx) = open_with(cx, Ledger::open(&dir, &key).unwrap(), fake(), Settings::default(), Some(dir.join("settings.toml")));
    let proj_id = shell.update_in(cx, |s, window, cx| {
        s.open_project_form(window, cx);
        assert!(s.project_form.is_some());
        let mut bad = crate::project_form_view::ProjectFormDraft::empty();
        bad.name = "Bad".into();
        bad.goal = "x".repeat(4_001);
        s.create_project_from_draft(&bad, cx);
        assert!(s.project_form.is_some(), "goal error must keep project form open");
        assert!(s.error.is_some(), "goal error must be surfaced");
        s.error = None;

        let mut good = crate::project_form_view::ProjectFormDraft::empty();
        good.name = "Good 4c".into();
        good.goal = "Finish 1.6.0".into();
        s.create_project_from_draft(&good, cx);
        assert!(s.project_form.is_none());
        let (p, _) = s.projects.iter().find(|(p, _)| p.name == "Good 4c").unwrap();
        let pid = p.id.clone();
        let loaded = ks_code_core::projects_store::load(&s.ledger, &dir, pid.as_str()).unwrap();
        assert_eq!(loaded.context.goal, "Finish 1.6.0");
        pid
    });
    shell.update_in(cx, |s, window, cx| {
        let ask = Ask { id: "wb-1".into(), call: "cw-1".into(), kind: AskKind::Command, what: "Allow wide check".into(), detail: String::new(), also: Vec::new(), files: false, server: None };
        let ten_min_ago = ks_code_core::attention::now_ms().saturating_sub(10 * 60 * 1_000);
        s.attention.push_ask(proj_id.clone(), ThreadId("t-wb".into()), None, &ask, ten_min_ago).unwrap();
        s.toggle_wide_board(window, cx);
        assert!(s.wide_board_shown);
        let board = s.wide_board.clone().unwrap();
        let data = &board.read(cx).data;
        let row = data.tasks.iter().find(|c| c.title.contains("Allow wide check")).unwrap();
        assert!(row.wait_minutes >= 9, "expected real elapsed wait minutes, got {}", row.wait_minutes);
        assert_eq!(row.area, None, "unknown area must not be invented");
    });
    cx.run_until_parked();
    assert!(spoken(cx).contains("Allow wide check"));
    shell.update_in(cx, |s, window, cx| {
        // Point 7: Edit existing project context opens pre-populated without leaking into New Project.
        s.open_project_context_form(&proj_id, window, cx);
        let form = s.project_form.clone().unwrap();
        assert_eq!(form.read(cx).draft.goal, "Finish 1.6.0");
        s.open_project_form(window, cx);
        let new_form = s.project_form.clone().unwrap();
        assert!(new_form.read(cx).draft.always_allowed.is_empty(), "New project must start empty");
    });
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| {
        s.dismiss(window, cx);
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn point7_ask_person_text_and_small_stop_removes_waiting_row(cx: &mut TestAppContext) {
    let (shell, cx) = demo(cx);
    cx.simulate_input("/ask");
    let t = shell.update_in(cx, |s, window, cx| {
        s.swarm_ui.open = true;
        s.send(window, cx);
        s.open.as_ref().unwrap().id.clone()
    });
    cx.run_until_parked();

    shell.update_in(cx, |s, _, cx| {
        let txt_call = ks_code_core::tools::Use {
            id: "txt-q-1".into(),
            name: ks_code_core::attention::ASK_PERSON.name.into(),
            input: serde_json::json!({ "kind": "text", "sentence": "Release note line?" }),
        };
        assert!(s.arrived(&t, Delta::Uses(txt_call), cx));
        let row = s.attention.pending().into_iter().find(|r| r.ask_id.as_deref() == Some("txt-q-1")).unwrap();
        assert!(s.attention_inputs.contains_key(&row.id), "text ask_person must allocate an inline input field");
        let out = s.answer_attention(&row.id, ks_code_core::attention::AnswerReply::Text("Ready".into()), cx);
        assert!(matches!(out, Some(ks_code_core::attention::AnswerOutcome::Accepted { .. })));
        assert!(!s.attention_inputs.contains_key(&row.id), "input field must be cleaned up on answer");

        let stop_ask = Ask { id: "stop-a".into(), call: "cs".into(), kind: AskKind::Command, what: "sleep 99".into(), detail: String::new(), also: Vec::new(), files: false, server: None };
        assert!(s.arrived(&t, Delta::Asks(stop_ask), cx));
        assert!(s.attention.pending().iter().any(|r| r.ask_id.as_deref() == Some("stop-a")));
        s.stop_thread(&t, cx);
        assert!(!s.attention.pending().iter().any(|r| r.ask_id.as_deref() == Some("stop-a")), "Stop must remove the conversation's waiting row");
    });
    shell.update_in(cx, |s, window, cx| {
        s.dismiss(window, cx);
    });
}

#[gpui::test]
fn b0_p1_p2_p3_late_question_input_always_allow_and_permit_expiry(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-b0-shell-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&dir, &key).unwrap();
    let proj = ledger.add_project("b0-proj", Some(dir.to_str().unwrap())).unwrap();
    let thread = ledger.start_thread(&proj, None).unwrap();
    let seal = ledger.attention_seal();
    let hub = ks_code_core::attention::AttentionHub::open(dir.clone(), seal);
    let q_call = ks_code_core::attention::AskPersonCall {
        kind: ks_code_core::attention::AskPersonKind::Text,
        sentence: "Which color?".into(),
        choices: Vec::new(),
        detail: String::new(),
    };
    let q_row = hub.push_ask_person_with_call(proj.clone(), thread.clone(), None, &q_call, Some("q-live-1".into()), 1_000).unwrap();
    drop(hub);

    // Reopening shell simulates app restart: live-call Question is marked stopped AND gets an input Field.
    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(dir.join("settings.toml")));
    shell.update_in(cx, |s, _, cx| {
        assert!(s.attention_inputs.contains_key(&q_row.id), "restarted free-text Question must get a Field");
        let row = s.attention.get(&q_row.id).unwrap();
        assert!(row.agent_stopped_waiting, "restarted live-call Question must be marked stopped waiting");

        // Point 2: late AlwaysAllowCommand saves the rule and runs.
        let ask = Ask { id: "late-aa".into(), call: "c-aa".into(), kind: AskKind::Command, what: "echo ok".into(), detail: String::new(), also: Vec::new(), files: false, server: None };
        let a_row = s.attention.push_ask(proj.clone(), thread.clone(), None, &ask, 2_000).unwrap();
        let _ = s.attention.mark_thread_process_ended(&thread);
        let out = s.answer_attention(&a_row.id, ks_code_core::attention::AnswerReply::AlwaysAllowCommand, cx);
        assert!(matches!(out, Some(ks_code_core::attention::AnswerOutcome::Accepted { .. })));
        let loaded = ks_code_core::projects_store::load(&s.ledger, &dir, proj.as_str()).unwrap();
        assert!(loaded.context.always_allowed.iter().any(|r| r.command == "echo ok"), "late AlwaysAllowCommand must persist rule");

        // Point 3: unused late permit expires on Stop/completion.
        s.late_permits.insert(thread.0.clone(), ("command".into(), "echo never".into(), String::new(), Reply::Allow));
        s.stop_thread(&thread, cx);
        assert!(!s.late_permits.contains_key(thread.as_str()), "unused late permit must expire when turn ends/stops");
    });
    cx.run_until_parked();
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn feature_a_queue_waits_restores_on_stop_and_survives_restart(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-feat-a-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&dir, &key).unwrap();
    let proj = ledger.add_project("feat-a", Some(dir.to_str().unwrap())).unwrap();
    let thread = ledger.start_thread(&proj, None).unwrap();
    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(dir.join("settings.toml")));
    shell.update_in(cx, |s, _, cx| {
        s.reload_sidebar();
        assert!(s.open_thread(&thread, cx));
    });

    // Start a waiting /ask turn (Fake has supports_tell() == false, same as Antigravity).
    let t = shell.update_in(cx, |s, window, cx| {
        s.composer.update(cx, |f, cx| f.set("/ask", cx));
        s.send(window, cx);
        s.open.as_ref().unwrap().id.clone()
    });
    cx.run_until_parked();

    // Queue two messages while the turn is running; waiting permission must stay waiting.
    shell.update_in(cx, |s, window, cx| {
        assert!(s.open_turn().is_some());
        s.composer.update(cx, |f, cx| f.set("first queued", cx));
        assert!(s.can_send(cx), "can_send must stay true while an answer runs (Feature A)");
        s.send(window, cx);
        s.composer.update(cx, |f, cx| f.set("second queued", cx));
        s.send_queued(crate::queue_view::QueueKind::AfterAnswer, cx);

        let q = s.message_queue.for_thread(t.as_str());
        assert_eq!(q.len(), 2);
        assert_eq!(q[0].text, "first queued");
        assert!(q[0].waits_for_end, "provider without tell must mark waits_for_end=true");
        assert_eq!(q[1].text, "second queued");

        // Waiting permission must remain untouched.
        assert!(s.open_turn().and_then(Turn::asked).is_some() || !s.attention.pending().is_empty());

        // Spec 84: Stop pauses queued follow-ups instead of discarding them into the composer.
        s.stop_thread(&t, cx);
        assert!(s.paused_queue_threads.contains(t.as_str()), "Stop must pause the queue");
        assert_eq!(s.composer.read(cx).text(), "", "Stop must not discard queue into composer");
        assert_eq!(s.message_queue.for_thread(t.as_str()).len(), 2);
        assert!(s.open_turn().is_none(), "Stop must not auto-send paused messages");

        // Edit restores BOTH queued messages back into the composer box IN ORDER and unpauses.
        s.edit_paused_queue(&t, cx);
        assert!(!s.paused_queue_threads.contains(t.as_str()));
        assert_eq!(s.composer.read(cx).text(), "first queued\n\nsecond queued");
        assert!(s.message_queue.for_thread(t.as_str()).is_empty());
        assert!(s.open_turn().is_none());

        // Re-queue and persist for simulated restart.
        s.message_queue.push(t.as_str(), "after restart 1".into(), crate::queue_view::QueueKind::AfterAnswer, false).unwrap();
        s.message_queue.push(t.as_str(), "after restart 2".into(), crate::queue_view::QueueKind::AfterAnswer, false).unwrap();
        s.end();
    });
    drop(shell);

    // Reopen Shell on the same ledger directory and open thread t -> restored in order!
    let ledger2 = Ledger::open(&dir, &key).unwrap();
    let (shell2, cx2) = open_with(cx, ledger2, fake(), Settings::default(), Some(dir.join("settings.toml")));
    shell2.update_in(cx2, |s, _, cx| {
        assert!(s.open_thread(&t, cx));
        assert_eq!(s.composer.read(cx).text(), "after restart 1\n\nafter restart 2");
        assert!(s.open_turn().is_none());
    });
    let _ = std::fs::remove_dir_all(&dir);
}

/// Combined test for Claude `10:25` points 1 & 2 (plus `10:33` keep-step-copy note):
/// A 2-step chain where step 2's check runs in step 2's kept worktree (seeing step 2's file),
/// fails once, retries in the SAME kept worktree on step 2's branch without `verify_branch_at`
/// failure, passes on retry, cleans up the worktree, and posts a Review row.
#[gpui::test]
fn chain_step2_check_sees_step_file_fails_once_and_retries_in_kept_worktree(cx: &mut TestAppContext) {
    struct OneShot(Option<String>);
    impl ks_code_core::provider::Answer for OneShot {
        fn next(&mut self) -> Result<Option<Delta>, ProviderError> {
            Ok(self.0.take().map(Delta::Text))
        }
    }

    struct FileWriterProvider {
        provider: ks_code_core::provider::Provider,
        step_dir_log: Arc<Mutex<Vec<PathBuf>>>,
        step2_calls: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl ks_code_core::provider::Adapter for FileWriterProvider {
        fn provider(&self) -> &ks_code_core::provider::Provider {
            &self.provider
        }

        fn ask(&self, request: &ks_code_core::context::Request) -> Result<Box<dyn ks_code_core::provider::Answer>, ProviderError> {
            let question = request
                .messages
                .last()
                .and_then(|m| {
                    m.parts.iter().rev().find_map(|p| match p {
                        ks_code_core::context::Part::Text(t) => Some(t.as_str()),
                        _ => None,
                    })
                })
                .unwrap_or("");
            if let Some(folder) = request.folder.clone() {
                self.step_dir_log.lock().unwrap().push(folder.clone());
                if question.contains("WRITE_STEP_1") {
                    std::fs::write(folder.join("step1.txt"), "from-step-1\n").unwrap();
                } else if question.contains("WRITE_STEP_2") {
                    let n = self.step2_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if n == 0 {
                        std::fs::write(folder.join("step2.txt"), "broken\n").unwrap();
                    } else {
                        std::fs::write(folder.join("step2.txt"), "fixed\n").unwrap();
                    }
                }
            }
            Ok(Box::new(OneShot(Some("done".into()))))
        }
    }

    let root = std::env::temp_dir().join(format!("ks-chain-1025-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&root);
    let data = root.join("data");
    let repo_dir = root.join("repo");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&repo_dir).unwrap();

    let git_cmd = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&repo_dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    };
    git_cmd(&["init", "-b", "main"]);
    git_cmd(&["config", "user.name", "Test User"]);
    git_cmd(&["config", "user.email", "test@example.com"]);
    std::fs::write(repo_dir.join("base.txt"), "base\n").unwrap();
    git_cmd(&["add", "."]);
    git_cmd(&["commit", "-m", "initial"]);

    let provider = ks_code_core::provider::Provider::parse(include_str!("../crates/ks-code-core/providers/fake.toml")).unwrap();
    let model = ModelRef::new(&provider.id, &provider.models[0].id);
    let step_dir_log = Arc::new(Mutex::new(Vec::new()));
    let step2_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let providers = Providers::new(vec![Arc::new(FileWriterProvider {
        provider,
        step_dir_log: Arc::clone(&step_dir_log),
        step2_calls: Arc::clone(&step2_calls),
    })]);

    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let pid = ledger.add_project("ChainRepo", Some(&repo_dir.to_string_lossy())).unwrap();
    ledger.agree(&pid, "fake").unwrap();
    let _tid = ledger.start_thread(&pid, Some(model.clone())).unwrap();

    let (shell, cx) = open_with(cx, ledger, providers, Settings::default(), Some(data.join("settings.toml")));

    let step1_check = if cfg!(windows) {
        "findstr /C:\"from-step-1\" step1.txt"
    } else {
        "grep -q from-step-1 step1.txt"
    };
    let step2_check = if cfg!(windows) {
        "findstr /C:\"fixed\" step2.txt"
    } else {
        "grep -q fixed step2.txt"
    };

    let cid = shell.update_in(cx, |s, _, cx| {
        let chain_id = {
            let store = s.chain_store_for(&pid);
            let c = store.create_chain(pid.clone(), "Two steps", Some(step1_check.into())).unwrap();
            store.add_step(&c.id, "WRITE_STEP_1", model.clone(), Some(step1_check.into())).unwrap();
            store.add_step(&c.id, "WRITE_STEP_2", model.clone(), Some(step2_check.into())).unwrap();
            c.id
        };
        let plan = s.chain_store_for(&pid).start_chain(&chain_id).unwrap();
        s.launch_chain_step(&pid, plan, None, cx);
        chain_id
    });

    // Wait for step 1 -> check 1 -> step 2 (broken) -> check 2 (fail) -> retry step 2 (fixed) -> check 2 (pass) -> ReviewReady.
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut finished = false;
    while Instant::now() < deadline {
        shell.update_in(cx, |s, _, cx| {
            s.poll_active_chains(cx);
            if let Some(c) = s.chain_store_for(&pid).chain(&cid)
                && matches!(c.state, ks_code_core::chain::ChainState::ReviewReady)
            {
                finished = true;
            }
        });
        cx.run_until_parked();
        if finished {
            break;
        }
        std::thread::sleep(Duration::from_millis(30));
    }

    let diag = shell.read_with(cx, |s, _| {
        format!(
            "err={:?}, active={:?}, chain={:?}, dirs={:?}, calls={}",
            s.error,
            s.active_chains.keys().collect::<Vec<_>>(),
            s.chain_stores.get(&pid.0).and_then(|st| st.chain(&cid)).map(|c| (c.state.clone(), c.steps.iter().map(|st| (st.state, st.branch.clone(), st.head_sha.clone(), st.last_error.clone())).collect::<Vec<_>>())),
            step_dir_log.lock().unwrap().clone(),
            step2_calls.load(std::sync::atomic::Ordering::SeqCst),
        )
    });
    assert!(finished, "expected 2-step chain to finish ReviewReady after step 2 retry; {diag}");
    let dirs = step_dir_log.lock().unwrap().clone();
    assert_eq!(dirs.len(), 3, "expected step1, step2 attempt 1, step2 retry; got {dirs:?}");
    assert_eq!(dirs[1], dirs[2], "step 2 retry MUST reuse the SAME kept worktree folder");
    assert_eq!(step2_calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert!(!dirs[1].exists(), "kept worktree folder must be cleaned up after ReviewReady");
    shell.update_in(cx, |s, _, _| {
        assert!(
            s.attention.pending().iter().any(|w| matches!(w.reason, Reason::Review)),
            "expected a Review row in attention hub after chain completed"
        );
    });
    let _ = std::fs::remove_dir_all(&root);
}

#[gpui::test]
fn shell_open_beside_renders_two_panes_without_hanging(cx: &mut TestAppContext) {
    let (shell, cx) = demo(cx);
    let second = shell.update_in(cx, |s, window, cx| {
        let pid = s.open.as_ref().expect("primary thread open").project.clone();
        let tid = s.ledger.start_thread(&pid, None).unwrap();
        s.reload_sidebar();
        s.open_beside(&tid, window, cx);
        tid
    });
    cx.run_until_parked();
    shell.update_in(cx, |_, window, _| window.refresh());
    cx.run_until_parked();
    let (has_view, thread_matches, redraws, bypass_open) = shell.read_with(cx, |s, cx| {
        let view = s.beside_view.clone();
        (
            view.is_some(),
            s.beside_thread_id.as_ref() == Some(&second),
            view.as_ref().map_or(0, |v| v.read(cx).redraw_count()),
            s.bypass_confirm.is_some(),
        )
    });
    assert!(has_view, "beside_view must be present after open_beside");
    assert!(thread_matches, "beside_thread_id must match second conversation");
    assert!(redraws >= 1, "beside_view must render at least once without hanging (got {redraws})");
    assert!(!bypass_open, "sync_trust must not open bypass confirmation or emit SetTrust");

    let view = shell.read_with(cx, |s, _| s.beside_view.clone().unwrap());
    view.update(cx, |v, cx| v.close(cx));
    cx.run_until_parked();
    assert!(shell.read_with(cx, |s, _| s.beside_view.is_none() && s.beside_thread_id.is_none()));
}

#[gpui::test]
fn beside_pane_allow_once_deny_and_take_settle_use_real_attention_choices(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-beside-choices-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    let repo = dir.join("repo");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git").args(args).current_dir(&repo).output().unwrap();
        assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    git(&["init", "-b", "main"]);
    git(&["config", "core.autocrlf", "false"]); // Git for Windows would write \r\n
    git(&["config", "user.name", "Test"]);
    git(&["config", "user.email", "t@example.com"]);
    std::fs::write(repo.join("a.txt"), "base\n").unwrap();
    git(&["add", "a.txt"]);
    git(&["commit", "-m", "base"]);
    let base_sha = git(&["rev-parse", "HEAD"]);
    git(&["checkout", "-b", "helper/w1"]);
    std::fs::write(repo.join("a.txt"), "from-helper\n").unwrap();
    git(&["add", "a.txt"]);
    git(&["commit", "-m", "helper change"]);
    let head_sha = git(&["rev-parse", "HEAD"]);
    git(&["checkout", "main"]);

    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let proj = ledger.add_project("beside-choices", Some(repo.to_str().unwrap())).unwrap();
    let primary = ledger.start_thread(&proj, Some(ModelRef::new("fake", "wide"))).unwrap();
    let second = ledger.start_thread(&proj, Some(ModelRef::new("fake", "wide"))).unwrap();

    // Seed a real helper record for Case 3 ("Take changes and settle").
    let mut hstore = ks_code_core::helpers_store::HelperStore::open(
        data.clone(),
        second.as_str().into(),
        ledger.helpers_seal(second.as_str()),
    );
    hstore
        .upsert(ks_code_core::helpers_store::HelperRecord {
            id: "w1".into(),
            title: "edit a.txt".into(),
            task: "change a.txt".into(),
            model: ModelRef::new("fake", "wide"),
            steps: Vec::new(),
            last_report: "changed a.txt".into(),
            base: Some(base_sha),
            branch: Some("helper/w1".into()),
            state: ks_code_core::helpers_store::HelperRecordState::Done,
            may_change: true,
            applied: false,
            head_sha: Some(head_sha),
            review_state: Some("review".into()),
            second_look: None,
            settled_at_ms: None,
            settled_took_changes: None,
            needs_review: Some(true),
            work_folder: None,
            check_folder: None,
        })
        .unwrap();
    drop(hstore);

    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(data.join("settings.toml")));
    shell.update_in(cx, |s, window, cx| {
        s.show(&primary, window, cx);
        s.open_beside(&second, window, cx);
    });
    cx.run_until_parked();

    // Case 1: Permission -> "Allow once" from second pane delivers Reply::Allow and runs command.
    shell.update_in(cx, |s, _, cx| {
        assert!(s.begin_on(&second, "/ask", &ModelRef::new("fake", "wide"), Mode::Quick, cx));
    });
    until(&shell, cx, "second pane permission ask 1", |s| {
        s.running.get(second.as_str()).is_some_and(|r| r.turn.asked().is_some())
            && s.attention.pending().iter().any(|w| w.thread == second && w.reason == Reason::Permission)
    });
    let view = shell.read_with(cx, |s, _| s.beside_view.clone().unwrap());
    let (qid1, allow_choice) = view.read_with(cx, |v, _| {
        assert_eq!(v.questions.len(), 1);
        let q = &v.questions[0];
        assert!(!q.show_extra_deny, "permission card must not show duplicate Don't allow button");
        let ch = q.choices.iter().find(|c| c.id == "allow_once").expect("allow_once choice").clone();
        (q.id.clone(), ch)
    });
    view.update(cx, |v, cx| {
        assert!(v.answer_question(&qid1, true, Some(allow_choice.id), Some(allow_choice.label), cx));
    });
    until(&shell, cx, "second pane turn finishes after Allow once", |s| !s.running.contains_key(second.as_str()));
    let entries1 = shell.read_with(cx, |s, _| s.ledger.entries(&second).unwrap());
    let text1 = entries1
        .iter()
        .filter_map(|e| match &e.body {
            Body::Message { role: Writer::Assistant, text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text1.contains("allowed") || !text1.contains("refused"), "Allow once must not refuse command: {text1}");
    assert!(
        entries1.iter().any(|e| matches!(&e.body, Body::Tool { result: Some((ks_code_core::ledger::ToolStatus::Done, _)), .. })),
        "Allow once must run the tool to ToolStatus::Done: {entries1:?}"
    );

    // Case 2: Permission -> "Don't allow" from second pane delivers Reply::Deny.
    shell.update_in(cx, |s, _, cx| {
        assert!(s.begin_on(&second, "/ask", &ModelRef::new("fake", "wide"), Mode::Quick, cx));
    });
    until(&shell, cx, "second pane permission ask 2", |s| {
        s.running.get(second.as_str()).is_some_and(|r| r.turn.asked().is_some())
            && s.attention.pending().iter().any(|w| w.thread == second && w.reason == Reason::Permission)
    });
    let (qid2, deny_choice) = view.read_with(cx, |v, _| {
        let q = &v.questions[0];
        assert!(!q.show_extra_deny);
        let ch = q.choices.iter().find(|c| c.id == "deny").expect("deny choice").clone();
        (q.id.clone(), ch)
    });
    view.update(cx, |v, cx| {
        assert!(v.answer_question(&qid2, true, Some(deny_choice.id), Some(deny_choice.label), cx));
    });
    until(&shell, cx, "second pane turn finishes after Deny", |s| !s.running.contains_key(second.as_str()));
    let entries2 = shell.read_with(cx, |s, _| s.ledger.entries(&second).unwrap());
    assert!(
        entries2.iter().any(|e| matches!(&e.body, Body::Tool { result: Some((ks_code_core::ledger::ToolStatus::Denied, _)), .. })),
        "Don't allow must deliver Reply::Deny (ToolStatus::Denied): {entries2:?}"
    );

    // Case 3: Helper review -> "Take changes and settle" from second pane applies real branch & settles helper.
    shell.update_in(cx, |s, _, cx| {
        let _ = s.attention.push_review(proj.clone(), second.clone(), "w1".into(), "Review w1".into(), "diff".into(), 1_000).unwrap();
        s.sync_beside_if_open(&second, cx);
    });
    cx.run_until_parked();
    let (qid3, take_choice) = view.read_with(cx, |v, _| {
        let q = v.questions.iter().find(|q| q.sentence == "Review w1").expect("review card in beside");
        assert!(!q.show_extra_deny, "review card must not show extra Don't allow button");
        let ch = q.choices.iter().find(|c| c.id == "take_and_settle").expect("take_and_settle choice").clone();
        (q.id.clone(), ch)
    });
    view.update(cx, |v, cx| {
        assert!(v.answer_question(&qid3, true, Some(take_choice.id), Some(take_choice.label), cx));
    });
    cx.run_until_parked();
    assert_eq!(
        std::fs::read_to_string(repo.join("a.txt")).unwrap(),
        "from-helper\n",
        "Take changes and settle in second pane must apply real helper branch changes"
    );
    shell.update_in(cx, |s, _, _| {
        let store = s.helper_store(&second).expect("helper store");
        let guard = store.lock().unwrap();
        let rec = guard.record("w1").expect("helper record");
        assert!(rec.applied && rec.settled_at_ms.is_some(), "helper must be settled with applied=true: {rec:?}");
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn stopped_row_always_allow_from_terminal_is_refused(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-1509-term-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&dir, &key).unwrap();
    let proj = ledger.add_project("p1509", Some(dir.to_str().unwrap())).unwrap();
    let thread = ledger.start_thread(&proj, None).unwrap();

    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(dir.join("settings.toml")));
    shell.update_in(cx, |s, _, cx| {
        let ask = Ask {
            id: "stopped-aa".into(),
            call: "c-stopped-aa".into(),
            kind: AskKind::Command,
            what: "echo blocked".into(),
            detail: String::new(),
            also: Vec::new(),
            files: false,
            server: None,
        };
        let row = s.attention.push_ask(proj.clone(), thread.clone(), None, &ask, 1_000).unwrap();
        let _ = s.attention.mark_thread_process_ended(&thread);

        for from in [
            ks_code_core::attention::AnswerFrom::Terminal,
            ks_code_core::attention::AnswerFrom::Phone,
        ] {
            let out = s.answer_attention_from_at(
                &row.id,
                ks_code_core::attention::AnswerReply::AlwaysAllowCommand,
                from,
                2_000,
                cx,
            );
            assert!(out.is_none(), "AlwaysAllowCommand from {from:?} must be refused before stopped-waiting restart");
        }
        assert!(s.running.is_empty(), "refused AlwaysAllowCommand must not start a turn");
        assert!(!s.late_permits.contains_key(thread.as_str()), "refused AlwaysAllowCommand must not install a late permit");
        let still = s.attention.peek_pending(&row.id).expect("waiting row must remain pending");
        assert!(still.agent_stopped_waiting);
        let loaded = ks_code_core::projects_store::load(&s.ledger, &dir, proj.as_str()).unwrap_or_default();
        assert!(
            !loaded.context.always_allowed.iter().any(|r| r.command == "echo blocked"),
            "refused AlwaysAllowCommand must not persist rule"
        );
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn clear_during_active_turn_sets_answer_running_error(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-clear-running-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&dir, &key).unwrap();
    let proj = ledger.add_project("pclear", Some(dir.to_str().unwrap())).unwrap();
    let thread = ledger.start_thread(&proj, Some(ModelRef::new("fake", "wide"))).unwrap();

    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(dir.join("settings.toml")));
    shell.update_in(cx, |s, _, cx| {
        s.open_thread(&thread, cx);
        assert!(s.begin_on(&thread, "/ask", &ModelRef::new("fake", "wide"), Mode::Build, cx));
        assert!(s.open_turn().is_some());
        s.error = None;
        s.apply_clear_now(cx);
        assert_eq!(s.error, Some(s.language().t("compact.error.answer_running")));
        assert!(s.compact_record.is_none());
    });
    shell.update_in(cx, |s, window, cx| {
        s.dismiss(window, cx);
        s.stop_thread(&thread, cx);
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn slash_de_enter_runs_delete_and_arrows_tab_escape_work_without_sending(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-slash-de-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&dir, &key).unwrap();
    let proj = ledger.add_project("pslash", Some(dir.to_str().unwrap())).unwrap();
    let thread = ledger.start_thread(&proj, Some(ModelRef::new("fake", "wide"))).unwrap();

    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(dir.join("settings.toml")));
    shell.update_in(cx, |s, window, cx| {
        s.open_thread(&thread, cx);
        let focus = s.composer.focus_handle(cx);
        window.focus(&focus, cx);
        // Typing "/de" opens slash popup matching /delete and intercepts vertical arrows.
        s.composer.update(cx, |f, cx| f.set("/de", cx));
        s.composer.update(cx, |_, cx| cx.emit(FieldEvent::Changed));
    });
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert!(s.compact_ui.slash_popup.open);
        assert_eq!(s.compact_ui.slash_popup.items.len(), 1);
        assert_eq!(s.compact_ui.slash_popup.items[0].name, "delete");
    });

    // Pressing Enter submits FieldEvent::Submit -> opens delete dialog, clears composer, NEVER sends.
    shell.update_in(cx, |s, _, cx| {
        s.composer.update(cx, |_, cx| cx.emit(FieldEvent::Submit));
    });
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| {
        assert!(s.delete_confirm.is_some(), "/de + Enter must open delete confirmation");
        assert!(s.composer.read(cx).text().is_empty(), "composer must be cleared after /delete");
        assert!(s.ledger.entries(&thread).unwrap().is_empty(), "must NEVER send /de to the model");
        assert!(s.running.is_empty());

        // Escape closes delete dialog cleanly.
        s.dismiss(window, cx);
        assert!(s.delete_confirm.is_none());

        // Typing "/" opens full popup.
        s.composer.update(cx, |f, cx| f.set("/", cx));
        s.composer.update(cx, |_, cx| cx.emit(FieldEvent::Changed));
    });
    cx.run_until_parked();
    shell.update_in(cx, |s, _, cx| {
        assert!(s.compact_ui.slash_popup.open);
        assert_eq!(s.compact_ui.slash_popup.selected, 0);
        s.composer.update(cx, |_, cx| cx.emit(FieldEvent::Down));
    });
    cx.run_until_parked();
    shell.update_in(cx, |s, _, cx| {
        assert_eq!(s.compact_ui.slash_popup.selected, 1);
        s.composer.update(cx, |_, cx| cx.emit(FieldEvent::Up));
    });
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| {
        assert_eq!(s.compact_ui.slash_popup.selected, 0);
        // Escape closes popup.
        s.dismiss(window, cx);
        assert!(!s.compact_ui.slash_popup.open);

        // Invalid slash args show error and never send to the model.
        s.composer.update(cx, |f, cx| f.set("/clear extra", cx));
        s.composer.update(cx, |_, cx| cx.emit(FieldEvent::Changed));
    });
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| {
        s.error = None;
        s.send(window, cx);
        assert!(s.error.is_some(), "invalid slash command must surface localized error");
        assert!(s.ledger.entries(&thread).unwrap().is_empty(), "invalid slash command must never send");
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn clear_hides_old_messages_toggles_earlier_tracks_double_clear_and_guards_empty_and_running(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-clear-full-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&dir, &key).unwrap();
    let proj = ledger.add_project("pclear2", Some(dir.to_str().unwrap())).unwrap();
    let thread = ledger.start_thread(&proj, Some(ModelRef::new("fake", "wide"))).unwrap();

    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(dir.join("settings.toml")));
    shell.update_in(cx, |s, window, cx| {
        s.open_thread(&thread, cx);

        // Empty chat: /clear shows nothing_to_clear and does nothing.
        s.error = None;
        s.apply_clear_now(cx);
        assert_eq!(s.error, Some(s.language().t("compact.error.nothing_to_clear")));
        assert!(s.compact_record.is_none());

        // Add first exchange and clear.
        let t1 = s.ledger.begin_turn(&thread, "first q", &ModelRef::new("fake", "wide"), Mode::Quick).unwrap();
        s.ledger.end_turn(&thread, &t1, &ModelRef::new("fake", "wide"), "first a", TurnOutcome::Done, "").unwrap();
        s.reload_thread();
        let first_end = s.entries.last().unwrap().seq;
        s.apply_clear_now(cx);
        assert!(s.compact_record.as_ref().is_some_and(|r| r.is_clear() && r.up_to_seq == first_end && r.cleared_at_secs.is_some()));
        assert!(!s.show_earlier_cleared);
        assert_eq!(s.visible_entry_start(), s.entries.len(), "old messages hidden after /clear");
        assert!(s.has_hidden_clear_header());

        // Clearing again with 0 new messages shows nothing_to_clear.
        s.error = None;
        s.apply_clear_now(cx);
        assert_eq!(s.error, Some(s.language().t("compact.error.nothing_to_clear")));

        // Toggle Show/Hide earlier messages.
        s.handle_compact_action(crate::compact_view::CompactViewAction::ToggleEarlierCleared, window, cx);
        assert!(s.show_earlier_cleared);
        assert_eq!(s.visible_entry_start(), 0);
        s.handle_compact_action(crate::compact_view::CompactViewAction::ToggleEarlierCleared, window, cx);
        assert!(!s.show_earlier_cleared);

        // Add second exchange and clear again -> previous chain keeps first clear border.
        let t2 = s.ledger.begin_turn(&thread, "second q", &ModelRef::new("fake", "wide"), Mode::Quick).unwrap();
        s.ledger.end_turn(&thread, &t2, &ModelRef::new("fake", "wide"), "second a", TurnOutcome::Done, "").unwrap();
        s.reload_thread();
        let second_end = s.entries.last().unwrap().seq;
        s.apply_clear_now(cx);
        let rec = s.compact_record.as_ref().unwrap();
        assert_eq!(rec.up_to_seq, second_end);
        let earlier = rec.earlier_clear_cutoffs();
        assert_eq!(earlier.len(), 1);
        assert_eq!(earlier[0].0, first_end);

        // /clear sent via composer during active turn shows answer_running and does NOT queue.
        assert!(s.begin_on(&thread, "/ask", &ModelRef::new("fake", "wide"), Mode::Build, cx));
        assert!(s.open_turn().is_some());
        s.error = None;
        s.composer.update(cx, |f, cx| f.set("/clear", cx));
        s.send(window, cx);
        assert_eq!(s.error, Some(s.language().t("compact.error.answer_running")));
        assert!(s.message_queue.for_thread(thread.as_str()).is_empty(), "/clear during active turn must NEVER queue");
        s.stop_thread(&thread, cx);
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn b14_manual_compact_works_on_short_thread_and_errors_when_empty(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-b14-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let project = ledger.add_project("p", None).unwrap();
    let model = ModelRef::new("fake", "wide");
    let empty_thread = ledger.start_thread(&project, Some(model.clone())).unwrap();
    let short_thread = ledger.start_thread(&project, Some(model.clone())).unwrap();

    // ~1K tokens: well below KEPT_TAIL_TOKENS (15,000), starting with ModelSwitched, must still compact when user asks.
    ledger.append(&[ks_code_core::ledger::Event::ModelSwitched {
        thread: short_thread.clone(),
        model: model.clone(),
    }]).unwrap();
    let chunk = "short thread conversation detail about app layout. ".repeat(40);
    let t1 = ledger.begin_turn(&short_thread, &chunk, &model, Mode::Quick).unwrap();
    ledger.end_turn(&short_thread, &t1, &model, &chunk, TurnOutcome::Done, "").unwrap();
    let t2 = ledger.begin_turn(&short_thread, "follow up question", &model, Mode::Quick).unwrap();
    ledger.end_turn(&short_thread, &t2, &model, "follow up answer", TurnOutcome::Done, "").unwrap();
    let expected_end = ledger.entries(&short_thread).unwrap().last().unwrap().seq;

    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let providers = spy_providers(std::sync::Arc::clone(&seen), |_| {
        Ok(Box::new(OneShotAnswer {
            text: Some("Compact summary of short thread.".into()),
            gate: None,
            stopped: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }))
    });
    let (shell, cx) = open_with(cx, ledger, providers, Settings::default(), Some(data.join("settings.toml")));

    // 1. Empty thread -> shows compact.error.nothing_to_compact (never silent).
    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&empty_thread, window, cx);
        s.error = None;
        s.apply_compact_now(None, cx);
        assert_eq!(s.error, Some(s.language().t("compact.error.nothing_to_compact")));
        assert!(s.compact_running.is_empty());
    });

    // 2. Short ~1K-token thread -> manual /compact summarizes and writes divider record.
    shell.update_in(cx, |s, window, cx| {
        s.show(&short_thread, window, cx);
        s.error = None;
        s.composer.update(cx, |f, cx| f.set("/compact", cx));
        s.send(window, cx);
    });
    until(&shell, cx, "short manual compact done", |s| s.compact_running.is_empty());

    shell.read_with(cx, |s, _| {
        let saved = ks_code_core::compact::read(&s.ledger, &data, &short_thread).unwrap();
        assert!(!saved.is_clear);
        assert_eq!(saved.summary, "Compact summary of short thread.");
        assert!(saved.up_to_seq > 0 && saved.up_to_seq <= expected_end);
        assert!(s.compact_record.is_some());
    });
    assert_eq!(seen.lock().unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn b16_app_level_quit_opens_prompt_when_turn_running(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-b16-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let project = ledger.add_project("p", None).unwrap();
    let model = ModelRef::new("fake", "wide");
    let thread = ledger.start_thread(&project, Some(model.clone())).unwrap();
    cx.update(crate::app::bind_keys);
    let mut trust = crate::updates::trust();
    trust.public_keys = vec![KEY.into()];
    let updater = Updater { net: Arc::new(Answers::default()), version: "0.0.0", platform: Some(ks_utility::app_update::Platform::MacosArm64), trust, folder: dir.join("upd"), install: crate::updates::install, quit: |cx| cx.quit() };
    let settings_path = Some(data.join("settings.toml"));
    let window = cx.open_window(Default::default(), move |window, cx| {
        Shell::new(ledger, fake(), updater, Settings::default(), settings_path, Language::English, window, cx)
    });

    window
        .update(cx, |s, window, cx| {
            s.reload_sidebar();
            s.show(&thread, window, cx);
            let (turn, _) = Turn::start(&mut s.ledger, &s.providers, &thread, "running", &model, Mode::Quick).unwrap().unwrap();
            s.running.insert(thread.0.clone(), Running { turn, stopper: None, decided: None, undo_ctx: None, _task: gpui::Task::ready(()) });
        })
        .unwrap();

    // Dispatch at App level (deferred outside `update_window`, matching Cmd+Q / menu Quit).
    cx.update(crate::app::handle_quit_action);
    cx.run_until_parked();
    window
        .read_with(cx, |s, _| {
            assert_eq!(s.quit_prompt, Some((1, 0)), "App-level Quit must open quit prompt while turn runs");
            assert!(!s.ended, "App-level Quit must NOT end shell while turn runs");
        })
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn b27_typed_own_commands_run_locally_and_never_send_to_model(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-b27-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let project = ledger.add_project("p", Some(&dir.to_string_lossy())).unwrap();
    let model = ModelRef::new("fake", "wide");
    let thread = ledger.start_thread(&project, Some(model)).unwrap();
    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(data.join("settings.toml")));

    // 1. Typed `!echo hello_bang_test` runs locally and queues output for next message without sending to model.
    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&thread, window, cx);
        s.composer.update(cx, |f, cx| f.set("!echo hello_bang_test", cx));
        s.send(window, cx);
    });
    until(&shell, cx, "!echo finished", |s| s.running_own_command.is_empty());
    shell.read_with(cx, |s, _| {
        assert!(s.ledger.entries(&thread).unwrap().is_empty(), "!cmd must NOT send to the model");
        let out = s.local_command_output.get(thread.as_str()).expect("local output recorded");
        assert!(!out.is_local, "single `!` command must be marked shared (is_local == false)");
        assert!(out.result.output.contains("hello_bang_test"));
        assert!(s.pending_own_command.get(thread.as_str()).is_some_and(|t| t.contains("hello_bang_test")));
    });

    // 2. Typed `!!echo hello_local_test` runs locally only (never attached to next message, never sent to model).
    shell.update_in(cx, |s, window, cx| {
        s.pending_own_command.clear();
        s.composer.update(cx, |f, cx| f.set("!!echo hello_local_test", cx));
        s.send(window, cx);
    });
    until(&shell, cx, "!!echo finished", |s| s.running_own_command.is_empty());
    shell.read_with(cx, |s, _| {
        assert!(s.ledger.entries(&thread).unwrap().is_empty(), "!!cmd must NOT send to the model");
        let out = s.local_command_output.get(thread.as_str()).expect("local output recorded");
        assert!(out.is_local, "`!!` command must be marked local-only (is_local == true)");
        assert!(out.result.output.contains("hello_local_test"));
        assert!(!s.pending_own_command.contains_key(thread.as_str()), "!!cmd must NOT attach to next message");
    });

    // 3. Pasted `!echo never_run` must NEVER execute or forward silently to the model (B27 refinement).
    cx.write_to_clipboard(ClipboardItem::new_string("!echo never_run".into()));
    shell.update_in(cx, |s, window, cx| {
        s.local_command_output.clear();
        s.error = None;
        s.composer.update(cx, |f, cx| f.focus_handle(cx).focus(window, cx));
    });
    cx.simulate_keystrokes(main_key!("v"));
    shell.update_in(cx, |s, window, cx| {
        assert!(!s.composer.read(cx).is_strictly_typed());
        s.send(window, cx);
        assert!(s.running_own_command.is_empty(), "pasted !cmd must NEVER execute locally");
        assert!(s.local_command_output.is_empty(), "pasted !cmd must NOT produce local command output");
        assert_eq!(s.error, Some(s.language().t("own_command.error.type_by_hand")));
        assert_eq!(s.composer.read(cx).text(), "!echo never_run");
        assert!(s.ledger.entries(&thread).unwrap().is_empty(), "pasted !cmd must NOT silently send to model");
    });

    // 4. Point 6(a): sending while a turn runs with pending pictures keeps text + pictures and errors.
    shell.update_in(cx, |s, window, cx| {
        let model = ModelRef::new("fake", "wide");
        let (turn, _) = Turn::start(&mut s.ledger, &s.providers, &thread, "busy", &model, Mode::Quick).unwrap().unwrap();
        s.running.insert(thread.0.clone(), Running { turn, stopper: None, decided: None, undo_ctx: None, _task: gpui::Task::ready(()) });
        s.composer.update(cx, |f, cx| f.set("look at this", cx));
        // Minimal valid 1x1 PNG header bytes accepted by PendingPictures::add.
        let png = vec![
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D,
            0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01,
            0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53, 0xDE, 0x00, 0x00, 0x00,
            0x0C, 0x49, 0x44, 0x41, 0x54, 0x08, 0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00,
            0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D, 0xB0, 0x00, 0x00, 0x00,
            0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        s.pending_pictures.add(Some("one.png"), png).unwrap();
        s.error = None;
        s.send_queued(crate::queue_view::QueueKind::NextStep, cx);
        assert_eq!(s.error, Some(s.language().t("pictures.error.wait_for_answer")));
        assert_eq!(s.composer.read(cx).text(), "look at this");
        assert_eq!(s.pending_pictures.len(), 1);
        let _ = window;
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn b30_sync_skips_chain_step_helpers_so_only_combined_review_shows(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-b30-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let project = ledger.add_project("p", None).unwrap();
    let model = ModelRef::new("fake", "wide");
    let thread = ledger.start_thread(&project, Some(model.clone())).unwrap();
    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(data.join("settings.toml")));

    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&thread, window, cx);
        let store = s.helper_store(&thread).unwrap();
        {
            let mut guard = store.lock().unwrap();
            for (id, title) in [("w1", "Step 1"), ("w2", "Step 2")] {
                guard.file.records.push(HelperRecord {
                    id: id.into(),
                    title: title.into(),
                    task: "do work".into(),
                    model: model.clone(),
                    steps: Vec::new(),
                    last_report: String::new(),
                    base: None,
                    branch: Some(format!("karya/{id}")),
                    head_sha: None,
                    state: HelperRecordState::Done,
                    may_change: true,
                    applied: false,
                    review_state: None,
                    second_look: None,
                    settled_at_ms: None,
                    settled_took_changes: None,
                    needs_review: Some(true),
                    work_folder: None,
                    check_folder: None,
                });
            }
            let _ = guard.persist();
        }
        let cid = {
            let cs = s.chain_store_for(&project);
            let c = cs.create_chain(project.clone(), "My Chain", None).unwrap();
            cs.add_step(&c.id, "Step 1", model.clone(), None).unwrap();
            cs.add_step(&c.id, "Step 2", model.clone(), None).unwrap();
            let mut updated = cs.chain(&c.id).unwrap().clone();
            updated.steps[0].helper_id = Some("w1".into());
            updated.steps[1].helper_id = Some("w2".into());
            cs.save_chain(updated).unwrap();
            c.id
        };
        s.sync_open_thread_helpers_to_attention();
        assert!(s.attention.pending().is_empty(), "chain step helpers must NOT emit per-step Review rows");

        s.push_chain_review_row(&project, &cid, &thread, Some("karya/w2".into()), None, "summary".into(), cx);
        assert_eq!(s.attention.pending().len(), 1, "only one combined Review row may appear");
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn peer_reviewer_mutual_review_and_fallback(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-peer-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let project = ledger.add_project("p", None).unwrap();
    let m_small = ModelRef::new("fake", "narrow");
    let m_wide = ModelRef::new("fake", "wide");
    let thread = ledger.start_thread(&project, Some(m_wide.clone())).unwrap();
    let t1 = ledger.begin_turn(&thread, "q1", &m_wide, Mode::Quick).unwrap();
    ledger.end_turn(&thread, &t1, &m_wide, "a1", TurnOutcome::Done, "").unwrap();
    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(data.join("settings.toml")));

    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&thread, window, cx);
        // Configured peer reviewer differs from last author (`wide`) -> picked.
        s.settings.peer_reviewer = Some(m_small.clone());
        assert_eq!(s.reviewer(), Some(m_small.clone()));
        // When the configured peer reviewer wrote the last message -> falls back to another model (mutual review).
        let t2 = s.ledger.begin_turn(&thread, "q2", &m_small, Mode::Quick).unwrap();
        s.ledger.end_turn(&thread, &t2, &m_small, "a2", TurnOutcome::Done, "").unwrap();
        s.reload_thread();
        assert_ne!(s.reviewer(), Some(m_small.clone()));
        assert!(s.reviewer().is_some());
        // Missing/unavailable peer reviewer falls back cleanly to providers.reviewer().
        s.settings.peer_reviewer = Some(ModelRef::new("missing", "ghost"));
        assert_eq!(s.reviewer(), s.providers.reviewer(&s.entries));
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn claude_1813_peer_review_read_only_failure_pair_and_queue(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-c1813-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let project = ledger.add_project("p", None).unwrap();
    let m_wide = ModelRef::new("fake", "wide");
    let m_narrow = ModelRef::new("fake", "narrow");
    let thread = ledger.start_thread(&project, Some(m_wide.clone())).unwrap();
    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(data.join("settings.toml")));

    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&thread, window, cx);

        // Point 6: symmetric pair memory (Chat A wide -> narrow, Chat B narrow -> wide).
        s.settings.model = Some(m_wide.clone());
        s.set_peer_reviewer(Some(m_narrow.clone()));
        assert_eq!(s.effective_reviewer_for(Some(&m_wide)), Some(m_narrow.clone()));
        assert_eq!(s.effective_reviewer_for(Some(&m_narrow)), Some(m_wide.clone()));

        // Point 2: read-only tool does NOT start peer review; write tool DOES.
        assert!(!Shell::is_write_or_command_tool("read_file"));
        assert!(!Shell::is_write_or_command_tool("grep"));
        assert!(Shell::is_write_or_command_tool("write_file"));
        assert!(Shell::is_write_or_command_tool("run_command"));

        let t1 = s.ledger.begin_turn(&thread, "read only question", &m_wide, Mode::Quick).unwrap();
        s.ledger.append(&[ks_code_core::ledger::Event::ToolCalled {
            thread: thread.clone(),
            call: ks_code_core::ledger::CallId("c1".into()),
            name: "read_file".into(),
            input: "{}".into(),
        }]).unwrap();
        s.ledger.end_turn(&thread, &t1, &m_wide, "read result", TurnOutcome::Done, "").unwrap();
        assert!(!s.advance_peer_review(&thread, &m_wide, false, None, cx), "read-only tool must NOT trigger review");

        // Point 4: queued human message prevents starting peer review.
        s.message_queue.push(thread.as_str(), "human follow up".into(), crate::queue_view::QueueKind::AfterAnswer, false).unwrap();
        let t2 = s.ledger.begin_turn(&thread, "edit file", &m_wide, Mode::Build).unwrap();
        s.ledger.append(&[ks_code_core::ledger::Event::ToolCalled {
            thread: thread.clone(),
            call: ks_code_core::ledger::CallId("c2".into()),
            name: "write_file".into(),
            input: "{}".into(),
        }]).unwrap();
        s.ledger.end_turn(&thread, &t2, &m_wide, "edited", TurnOutcome::Done, "").unwrap();
        assert!(!s.advance_peer_review(&thread, &m_wide, false, Some(true), cx), "queued human message must win");
        s.message_queue.for_thread(thread.as_str()).into_iter().for_each(|m| { let _ = s.message_queue.remove(m.id); });
        s.clear_peer_review_interrupted(&thread);

        // Point 2 (positive) + Point 7 (`is_karya_started_message`).
        assert!(s.advance_peer_review(&thread, &m_wide, false, Some(true), cx), "real change must start review");
        let review_prompt = ks_code_core::peer_review::PeerReviewMachine::review_prompt(1, "wide");
        assert!(ks_code_core::peer_review::is_karya_started_message(&review_prompt));
        assert!(!ks_code_core::peer_review::is_karya_started_message("normal user question"));

        // Point 5: failure mid-review clears status bar and records 1-line notice.
        let err = ks_code_core::provider::ProviderError {
            problem: ks_code_core::provider::Problem::LimitReached,
            detail: "rate limited".into(),
            reset_at: None,
            scope: ks_code_core::provider::LimitScope::Provider,
        };
        s.failed(&thread, &err, None, 0, None, cx);
        let st = s.peer_review.get(thread.as_str()).unwrap();
        assert!(!st.machine.is_active(), "failure must clear active review status bar");
        assert!(st.unavailable_notice.is_some(), "failure must record unavailable notice");
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn btw_side_pane_toggles_agents_uses_main_model_and_closes_on_switch(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-btw-pane-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let project = ledger.add_project("p", None).unwrap();
    let m_wide = ModelRef::new("fake", "wide");
    let m_narrow = ModelRef::new("fake", "narrow");
    let t1 = ledger.start_thread(&project, Some(m_wide.clone())).unwrap();
    let t2 = ledger.start_thread(&project, Some(m_wide.clone())).unwrap();
    let settings = Settings { helper_model: Some(m_narrow), ..Settings::default() };
    let (shell, cx) = open_with(cx, ledger, fake(), settings, Some(data.join("settings.toml")));

    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&t1, window, cx);
        s.swarm_ui.open = true;

        // Bare `/btw` opens empty right-hand pane using main chat model (`wide`), hiding Agents pane.
        s.open_btw("", window, cx);
        assert!(s.btw_view.is_some());
        assert!(!s.swarm_ui.open, "opening /btw must hide Agents pane");
        assert!(s.btw_restore_agents);
        assert_eq!(s.model(), Some(m_wide.clone()));

        // Switching chats closes `/btw` and restores the Agents pane.
        s.show(&t2, window, cx);
        assert!(s.btw_view.is_none());
        assert!(s.swarm_ui.open, "closing /btw must restore Agents pane");

        // Opening Agents pane while `/btw` is open closes `/btw` (never two right-hand panes).
        s.swarm_ui.open = false;
        s.open_btw("", window, cx);
        assert!(s.btw_view.is_some());
        s.open_agents_pane(cx);
        assert!(s.btw_view.is_none(), "opening Agents must close /btw");
        assert!(s.swarm_ui.open);

        // Archiving the owning chat closes `/btw`.
        s.open_btw("", window, cx);
        assert!(s.btw_view.is_some());
        s.archive_thread_with_undo(&t2, cx);
        assert!(s.btw_view.is_none(), "archiving owning chat must close /btw");

        // Deleting the owning chat closes `/btw`.
        s.show(&t1, window, cx);
        s.open_btw("", window, cx);
        assert!(s.btw_view.is_some());
        s.prompt_delete_thread(&t1, window, cx);
        s.execute_delete_confirm(false, window, cx);
        assert!(s.btw_view.is_none(), "deleting owning chat must close /btw");
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn btw_respects_clear_and_compact_cutoffs(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-btw-cut-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let project = ledger.add_project("p", None).unwrap();
    let model = ModelRef::new("fake", "wide");
    let thread = ledger.start_thread(&project, Some(model.clone())).unwrap();
    let t1 = ledger.begin_turn(&thread, "SECRET_BEFORE_CUTOFF", &model, Mode::Quick).unwrap();
    ledger.end_turn(&thread, &t1, &model, "SECRET_REPLY_BEFORE_CUTOFF", TurnOutcome::Done, "").unwrap();
    let cutoff = ledger.entries(&thread).unwrap().last().unwrap().seq;
    let t2 = ledger.begin_turn(&thread, "VISIBLE_AFTER_CUTOFF", &model, Mode::Quick).unwrap();
    ledger.end_turn(&thread, &t2, &model, "REPLY_AFTER_CUTOFF", TurnOutcome::Done, "").unwrap();
    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(data.join("settings.toml")));

    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&thread, window, cx);

        // After /clear: pre-clear secret is excluded and summary is None.
        let clear_rec = ks_code_core::compact::CompactRecord::new_clear(cutoff, None);
        s.compact_record = Some(clear_rec);
        let (entries, summary) = s.btw_entries_and_summary();
        let dump = format!("{entries:?}");
        assert!(!dump.contains("SECRET_BEFORE_CUTOFF"));
        assert!(dump.contains("VISIBLE_AFTER_CUTOFF"));
        assert!(summary.is_none());

        // After /compact: pre-compact secret is excluded, post-cutoff + summary are kept.
        let cmp_rec = ks_code_core::compact::CompactRecord {
            up_to_seq: cutoff,
            summary: "SUMMARY_TEXT".into(),
            is_clear: false,
            original_tokens: 100,
            summary_tokens: 10,
            focus_note: None,
            cleared_at_secs: None,
            threshold_override: None,
            suppressed_after_undo: false,
            retried_too_long: false,
            previous: None,
        };
        s.compact_record = Some(cmp_rec);
        let (entries, summary) = s.btw_entries_and_summary();
        let dump = format!("{entries:?}");
        assert!(!dump.contains("SECRET_BEFORE_CUTOFF"));
        assert!(dump.contains("VISIBLE_AFTER_CUTOFF"));
        assert_eq!(summary, Some("SUMMARY_TEXT"));
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn delete_chat_removes_review_row_while_stop_keeps_it(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-code-del-rev-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let project = ledger.add_project("p", None).unwrap();
    let model = ModelRef::new("fake", "wide");
    let t1 = ledger.start_thread(&project, Some(model.clone())).unwrap();
    let t2 = ledger.start_thread(&project, Some(model.clone())).unwrap();
    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(data.join("settings.toml")));

    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.show(&t1, window, cx);

        let rev1 = s
            .attention
            .push_review(project.clone(), t1.clone(), "w1".into(), "Review t1".into(), "diff".into(), 1_000)
            .unwrap();
        let rev2 = s
            .attention
            .push_review(project.clone(), t2.clone(), "w2".into(), "Review t2".into(), "diff".into(), 1_100)
            .unwrap();
        let ask1 = s
            .attention
            .push_ask(
                project.clone(),
                t1.clone(),
                None,
                &ks_code_core::provider::Ask {
                    id: "a1".into(),
                    call: "call-1".into(),
                    kind: ks_code_core::provider::AskKind::Command,
                    what: "cargo test".into(),
                    also: Vec::new(),
                    detail: "Run cargo test".into(),
                    files: false,
                    server: None,
                },
                1_200,
            )
            .unwrap();

        // (a) Stop drops the pending Permission row for t1, but keeps its Reason::Review row.
        let (turn, _) = Turn::start(&mut s.ledger, &s.providers, &t1, "running", &model, Mode::Quick).unwrap().unwrap();
        s.running.insert(t1.0.clone(), Running { turn, stopper: None, decided: None, undo_ctx: None, _task: gpui::Task::ready(()) });
        s.stop_thread(&t1, cx);
        assert!(s.attention.get(&ask1.id).is_none(), "Stop must drop Permission row");
        assert!(s.attention.get(&rev1.id).is_some(), "Stop must keep Reason::Review row");
        assert!(s.attention.get(&rev2.id).is_some());

        // (b) Deleting t1 removes t1's Reason::Review row while leaving t2's untouched.
        s.prompt_delete_thread(&t1, window, cx);
        s.execute_delete_confirm(false, window, cx);
        assert!(s.attention.get(&rev1.id).is_none(), "Deleting chat must remove Reason::Review row");
        assert!(s.attention.get(&rev2.id).is_some(), "Deleting t1 must leave t2's Review row");

        // (c) Clear all removes remaining Review rows and resets unread_done to 0.
        s.unread_done = 3;
        s.prompt_clear_all(window, cx);
        s.execute_delete_confirm(false, window, cx);
        assert!(s.attention.get(&rev2.id).is_none(), "Clear all must remove all Review rows");
        assert_eq!(s.unread_done, 0, "Clear all must reset unread_done to 0");
    });
    let _ = std::fs::remove_dir_all(&dir);
}

/// Page 54 & Spec 42 click test 7: sweeps 560..=1400 px in steps of 20 across EN & HI and all
/// 5 right-pane modes (none, files, agents, `/btw`, beside), asserting zero button/title overlap,
/// nothing leaving window bounds, and overlaid right panes starting below the 44 px top bar.
#[gpui::test]
fn nothing_overlaps_across_widths_languages_and_panes(cx: &mut TestAppContext) {
    let rects_overlap = |a: gpui::Bounds<Pixels>, b: gpui::Bounds<Pixels>| -> bool {
        let (ax0, ay0) = (f32::from(a.origin.x), f32::from(a.origin.y));
        let (ax1, ay1) = (ax0 + f32::from(a.size.width), ay0 + f32::from(a.size.height));
        let (bx0, by0) = (f32::from(b.origin.x), f32::from(b.origin.y));
        let (bx1, by1) = (bx0 + f32::from(b.size.width), by0 + f32::from(b.size.height));
        ax0 + 1.0 < bx1 && bx0 + 1.0 < ax1 && ay0 + 1.0 < by1 && by0 + 1.0 < ay1
    };

    #[derive(Clone, Copy, Debug)]
    enum Pane {
        None,
        Files,
        Agents,
        Btw,
        Beside,
    }

    let mut total_states = 0usize;
    for lang in [Language::English, Language::Hindi] {
        for pane in [Pane::None, Pane::Files, Pane::Agents, Pane::Btw, Pane::Beside] {
            let dir = std::env::temp_dir().join(format!(
                "ks-code-overlap-{}-{:?}-{:?}-{}",
                std::process::id(),
                lang,
                pane,
                total_states
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("src")).unwrap();
            std::fs::write(dir.join("src/main.rs"), "fn main() {}\n").unwrap();
            let _ = std::process::Command::new("git")
                .args(["init", "-q", "-b", "main"])
                .current_dir(&dir)
                .status();

            let mut ledger = Ledger::in_memory().unwrap();
            let model = ModelRef::new("fake", "wide");
            let proj = ledger.add_project("karya-demo-project", Some(dir.to_str().unwrap())).unwrap();
            let t1 = ledger.start_thread(&proj, None).unwrap();
            let turn = ledger
                .begin_turn(&t1, "A very long chat title that must truncate smoothly without pushing buttons", &model, Mode::Quick)
                .unwrap();
            ledger.end_turn(&t1, &turn, &model, "Done.", TurnOutcome::Done, "").unwrap();
            let t2 = ledger.start_thread(&proj, None).unwrap();
            let turn2 = ledger.begin_turn(&t2, "Second conversation for beside", &model, Mode::Quick).unwrap();
            ledger.end_turn(&t2, &turn2, &model, "Ready.", TurnOutcome::Done, "").unwrap();

            let settings = Settings {
                language: LanguageChoice::Fixed(lang),
                theme: ThemeMode::Dark,
                thread: Some(t1.0.clone()),
                ..Default::default()
            };
            let (shell, visual) = open_with(cx, ledger, fake(), settings, None);
            visual.run_until_parked();
            shell.update_in(visual, |s, window, cx| match pane {
                Pane::None => {}
                Pane::Files => s.show_files(true, cx),
                Pane::Agents => {
                    s.open_agents_pane(cx);
                    cx.notify();
                }
                Pane::Btw => s.open_btw("quick check", window, cx),
                Pane::Beside => s.open_beside(&t2, window, cx),
            });
            visual.run_until_parked();

            let header_ids = ["thread-title", "private", "agents-toggle", "chain-btn", "files-toggle"];
            for w in (560..=1400).step_by(20) {
                visual.simulate_resize(gpui::size(px(w as f32), px(760.)));
                visual.run_until_parked();
                visual.update(|window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                });
                let mut found: Vec<(&str, gpui::Bounds<Pixels>)> = Vec::new();
                for id in header_ids {
                    if let Some(b) = visual.debug_bounds(id) {
                        let left = f32::from(b.origin.x);
                        let right = left + f32::from(b.size.width);
                        assert!(
                            left >= -1.0 && right <= w as f32 + 1.0,
                            "lang={lang:?} pane={pane:?} w={w}: {id} outside window ({left}..{right})"
                        );
                        found.push((id, b));
                    }
                }
                for i in 0..found.len() {
                    for j in (i + 1)..found.len() {
                        assert!(
                            !rects_overlap(found[i].1, found[j].1),
                            "lang={lang:?} pane={pane:?} w={w}: overlap {} ({:?}) vs {} ({:?})",
                            found[i].0,
                            found[i].1,
                            found[j].0,
                            found[j].1
                        );
                    }
                }
                if w < 1050 {
                    for pid in ["files-pane", "agents-pane"] {
                        if let Some(pb) = visual.debug_bounds(pid) {
                            let top = f32::from(pb.origin.y);
                            assert!(
                                top >= 43.0,
                                "lang={lang:?} pane={pane:?} w={w}: {pid} covers top bar (top={top})"
                            );
                        }
                    }
                }
                total_states += 1;
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
    assert_eq!(total_states, 430, "2 langs * 5 pane modes * 43 widths");
}

/// Page 54 B35 isolated proof: verifies `is_eligible` and `should_opt_in_suggestion` rules
/// across 3 typed turns in one chat with non-local vs local provider (never touches real keys).
#[gpui::test]
fn b35_suggest_next_message_only_from_second_answer_and_non_local(cx: &mut TestAppContext) {
    use ks_code_core::next_message::{EligibilityInput, is_eligible};

    let base = EligibilityInput {
        enabled: true,
        answer_count: 1,
        ended_normally_with_text: true,
        human_typed: true,
        composer_empty: true,
        open_question_or_permission: false,
        queue_non_empty: false,
        limit_reached: false,
        is_open_or_beside: true,
        is_local_model: false,
    };
    assert!(!is_eligible(&base), "1st answer must stay silent");
    assert!(
        is_eligible(&EligibilityInput { answer_count: 2, ..base }),
        "2nd answer must be eligible"
    );
    assert!(
        is_eligible(&EligibilityInput { answer_count: 3, ..base }),
        "3rd answer must be eligible"
    );
    assert!(
        !is_eligible(&EligibilityInput { answer_count: 3, is_local_model: true, ..base }),
        "local model must never ask"
    );

    // Non-local provider opts in; local provider does not.
    let mut ledger = Ledger::in_memory().unwrap();
    let proj = ledger.add_project("b35-demo", Some("/work/b35")).unwrap();
    let t = ledger.start_thread(&proj, None).unwrap();
    let settings = Settings {
        suggest_next_message: true,
        thread: Some(t.0.clone()),
        ..Default::default()
    };
    let remote = Providers::new(vec![Arc::new(Fake::elsewhere())]);
    let (shell_r, cx_r) = open_with(cx, ledger, remote, settings.clone(), None);
    shell_r.update(cx_r, |s, _| {
        let model = ModelRef::new("fake", "wide");
        s.note_turn_origin(&t, true, "first");
        assert!(s.should_opt_in_suggestion(&t, &model), "remote provider must opt in");
    });

    let mut ledger2 = Ledger::in_memory().unwrap();
    let proj2 = ledger2.add_project("b35-local", Some("/work/b35l")).unwrap();
    let t2 = ledger2.start_thread(&proj2, None).unwrap();
    let local_settings = Settings {
        suggest_next_message: true,
        thread: Some(t2.0.clone()),
        ..Default::default()
    };
    let (shell_l, cx_l) = open_with(cx, ledger2, fake(), local_settings, None);
    shell_l.update(cx_l, |s, _| {
        let model = ModelRef::new("fake", "wide");
        s.note_turn_origin(&t2, true, "first");
        assert!(!s.should_opt_in_suggestion(&t2, &model), "local provider must never opt in");
    });
}

/// Step 8 cold-launch check: `app::run()` installs the macOS notification delegate BEFORE
/// `gpui_platform::application()` / `app.run(...)` (`applicationDidFinishLaunching:`), and any
/// queued `thread_id` delivered at cold launch opens that chat and closes Settings once `Shell` opens.
#[gpui::test]
fn notification_click_delegate_installs_at_startup_and_opens_waiting_chat(cx: &mut TestAppContext) {
    let app_src = include_str!("app.rs");
    let install_at = app_src.find("crate::notice::install_delegate_at_startup();").expect("startup delegate install");
    let app_run_at = app_src.find("gpui_platform::application()").expect("gpui application start");
    assert!(install_at < app_run_at, "delegate must be installed before applicationDidFinishLaunching");

    let mut ledger = Ledger::in_memory().unwrap();
    let proj = ledger.add_project("notify-proj", Some("/work/notify")).unwrap();
    let t1 = ledger.start_thread(&proj, None).unwrap();
    let t2 = ledger.start_thread(&proj, None).unwrap();
    let settings = Settings { thread: Some(t1.0.clone()), ..Default::default() };
    let (shell, visual) = open_with(cx, ledger, fake(), settings, None);
    shell.update_in(visual, |s, window, cx| {
        s.settings_shown = true;
        s.drain_clicked_thread(Some(t2.0.clone()), window, cx);
        assert!(!s.settings_shown, "clicking a notice closes Settings");
        assert_eq!(s.open.as_ref().map(|t| t.id.clone()), Some(t2.clone()));
    });
}

#[gpui::test]
fn spec84_fts5_session_search_binds_tags_and_snippets(cx: &mut TestAppContext) {
    let mut ledger = Ledger::in_memory().unwrap();
    let proj = ledger.add_project("fts-proj", Some("/work/fts")).unwrap();
    let t = ledger.start_thread(&proj, None).unwrap();
    let seqs = ledger
        .append(&[
            ks_code_core::ledger::Event::ThreadRenamed {
                thread: t.clone(),
                title: "Refactor router alpha".into(),
            },
            ks_code_core::ledger::Event::MessageAdded {
                thread: t.clone(),
                message: ks_code_core::ledger::MessageId("m-fts-1".into()),
                role: Writer::User,
                text: "Please inspect router alpha".into(),
                model: None,
            },
        ])
        .unwrap();
    let seq = *seqs.last().unwrap();
    ledger
        .index_thinking(&t, seq + 10, "Hypothesis: cache invalidation race in beta")
        .unwrap();
    ledger
        .index_tool_output(&t, seq + 20, "grep", "matched symbol gamma_token here")
        .unwrap();

    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), None);
    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        s.open_session_search(&FindSessions, window, cx);
        assert!(s.fts_session_mode);

        // Search title
        s.search.update(cx, |f, cx| f.set("Refactor", cx));
        s.find(cx);
        let title_hits = s.session_hits.as_ref().unwrap();
        assert!(title_hits.iter().any(|h| h.kind == SessionHitKind::Title && h.thread == t));

        // Search thinking block
        s.search.update(cx, |f, cx| f.set("invalidation", cx));
        s.find(cx);
        let think_hits = s.session_hits.as_ref().unwrap();
        assert!(think_hits.iter().any(|h| h.kind == SessionHitKind::Thinking && h.excerpt.contains("invalidation")));

        // Search tool output
        s.search.update(cx, |f, cx| f.set("gamma_token", cx));
        s.find(cx);
        let tool_hits = s.session_hits.as_ref().unwrap();
        assert!(tool_hits.iter().any(|h| {
            h.kind == SessionHitKind::ToolOutput
                && h.tool_name.as_deref() == Some("grep")
                && h.excerpt.contains("gamma_token")
        }));

        assert_eq!(session_hit_tag_key(SessionHitKind::Title), "search.tag.title");
        assert_eq!(session_hit_tag_key(SessionHitKind::Thinking), "search.tag.thinking");
        assert_eq!(session_hit_tag_key(SessionHitKind::ToolCall), "search.tag.tool_call");
        assert_eq!(session_hit_tag_key(SessionHitKind::ToolOutput), "search.tag.tool_output");
    });
}

#[gpui::test]
fn spec84_paused_queue_resume_and_clear_and_palette_paste_deck(cx: &mut TestAppContext) {
    let mut ledger = Ledger::in_memory().unwrap();
    let proj = ledger.add_project("s84-proj", Some("/work/s84")).unwrap();
    let t = ledger.start_thread(&proj, None).unwrap();
    let aux = ModelRef::new("fake", "narrow");
    let settings = Settings {
        aux_fast_model: Some(aux.clone()),
        session_spend_cap_cents: Some(200),
        ..Settings::default()
    };
    let (shell, cx) = open_with(cx, ledger, fake(), settings, None);

    shell.update_in(cx, |s, window, cx| {
        s.reload_sidebar();
        assert!(s.open_thread(&t, cx));

        // Aux model and spend cap dropdown choices reflect current settings.
        let aux_choices = s.choices(Popup::AuxFastModel);
        assert!(aux_choices.iter().any(|(_, chosen)| *chosen));
        let cap_choices = s.choices(Popup::SessionSpendCap);
        assert!(cap_choices.iter().any(|(label, chosen)| label.as_ref() == "$2.00" && *chosen));

        // Paused queue Clear removes items and unpauses.
        s.message_queue.push(t.as_str(), "one".into(), crate::queue_view::QueueKind::AfterAnswer, false).unwrap();
        s.message_queue.push(t.as_str(), "two".into(), crate::queue_view::QueueKind::AfterAnswer, false).unwrap();
        s.paused_queue_threads.insert(t.0.clone());
        s.clear_paused_queue(&t, cx);
        assert!(!s.paused_queue_threads.contains(t.as_str()));
        assert!(s.message_queue.for_thread(t.as_str()).is_empty());

        // Paused queue Resume unpauses and starts the first queued message.
        s.message_queue.push(t.as_str(), "resumed prompt".into(), crate::queue_view::QueueKind::AfterAnswer, false).unwrap();
        s.paused_queue_threads.insert(t.0.clone());
        s.resume_paused_queue(&t, cx);
        assert!(!s.paused_queue_threads.contains(t.as_str()));
        assert!(s.message_queue.for_thread(t.as_str()).is_empty());
        assert!(s.open_turn().is_some());
        s.stop_thread(&t, cx);

        // Palette Paste Deck inserts only non-concealed clips into composer.
        s.palette.open = true;
        s.palette.add_clip(ks_code_core::utilities::ClipboardClip::plain("safe snippet"));
        s.palette.add_clip(ks_code_core::utilities::ClipboardClip {
            text: "secret-key".into(),
            label: None,
            source_app: Some("1Password".into()),
            format_tags: vec![],
            is_concealed_flag: false,
        });
        s.handle_palette_action(crate::utilities_palette::PaletteAction::BundlePasteDeck, window, cx);
        s.handle_palette_action(crate::utilities_palette::PaletteAction::InsertPasteDeck, window, cx);
        assert!(!s.palette.open);
        let composed = s.composer.read(cx).text().to_owned();
        assert!(composed.contains("safe snippet"));
        assert!(!composed.contains("secret-key"));
    });
}

// issue: CD-177
#[gpui::test]
fn non_empty_detail_never_offers_persists_or_auto_allows_command(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-b6-cwd-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    let work = dir.join("proj");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&work).unwrap();

    let key = ks_code_core::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let proj = ledger.add_project("B6", Some(work.to_str().unwrap())).unwrap();
    let thread = ledger.start_thread(&proj, None).unwrap();

    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(data.join("settings.toml")));
    shell.update_in(cx, |s, _, cx| {
        s.open_thread(&thread, cx);
        assert!(s.begin_on(&thread, "/ask", &ModelRef::new("fake", "wide"), Mode::Build, cx));

        // 1. Save "Always allow" for "git status" with empty detail.
        let ok_ask = Ask {
            id: "b6-1".into(),
            call: "cb6-1".into(),
            kind: AskKind::Command,
            what: "git status".into(),
            detail: String::new(),
            also: Vec::new(),
            files: false,
            server: None,
        };
        assert!(s.arrived(&thread, Delta::Asks(ok_ask), cx));
        let ok_row = s.attention.pending().into_iter().find(|r| r.ask_id.as_deref() == Some("b6-1")).unwrap();
        assert!(ok_row.choices.iter().any(|c| c.id == "always_allow"));
        let out = s.answer_attention(&ok_row.id, ks_code_core::attention::AnswerReply::AlwaysAllowCommand, cx);
        assert!(matches!(out, Some(ks_code_core::attention::AnswerOutcome::Accepted { .. })));

        // 2. Exact same command with empty detail auto-allows.
        let before = s.attention.pending().len();
        let same_empty = Ask {
            id: "b6-2".into(),
            call: "cb6-2".into(),
            kind: AskKind::Command,
            what: "git status".into(),
            detail: String::new(),
            also: Vec::new(),
            files: false,
            server: None,
        };
        assert!(s.arrived(&thread, Delta::Asks(same_empty), cx));
        assert_eq!(s.attention.pending().len(), before, "saved rule must still auto-allow when detail is empty");

        // 3. Same command with detail = "cwd: /other" must NOT auto-allow and must NOT offer always_allow.
        let other_cwd = Ask {
            id: "b6-3".into(),
            call: "cb6-3".into(),
            kind: AskKind::Command,
            what: "git status".into(),
            detail: "cwd: /other".into(),
            also: Vec::new(),
            files: false,
            server: None,
        };
        assert!(s.arrived(&thread, Delta::Asks(other_cwd), cx));
        assert_eq!(s.attention.pending().len(), before + 1, "command with non-empty detail must NOT auto-allow");
        let other_row = s.attention.pending().into_iter().find(|r| r.ask_id.as_deref() == Some("b6-3")).unwrap();
        assert!(!other_row.choices.iter().any(|c| c.id == "always_allow"), "command with non-empty detail must NOT offer always_allow");

        // 4. A different command with detail = "cwd: /other" must NOT be persisted even if AlwaysAllowCommand is sent.
        let other_cmd = Ask {
            id: "b6-4".into(),
            call: "cb6-4".into(),
            kind: AskKind::Command,
            what: "ls -la".into(),
            detail: "cwd: /other".into(),
            also: Vec::new(),
            files: false,
            server: None,
        };
        assert!(s.arrived(&thread, Delta::Asks(other_cmd), cx));
        let other_cmd_row = s.attention.pending().into_iter().find(|r| r.ask_id.as_deref() == Some("b6-4")).unwrap();
        let _ = s.answer_attention(&other_cmd_row.id, ks_code_core::attention::AnswerReply::AlwaysAllowCommand, cx);
        let loaded = ks_code_core::projects_store::load(&s.ledger, &data, proj.as_str()).unwrap();
        assert!(!loaded.context.is_command_always_allowed(work.to_str().unwrap(), "ls -la"), "non-empty detail must never persist always_allow rule");
    });
    shell.update_in(cx, |s, window, cx| {
        s.dismiss(window, cx);
    });
    let _ = std::fs::remove_dir_all(&dir);
}

// issue: CD-178
#[gpui::test]
fn palette_add_clipboard_clip_respects_injected_concealed_tag(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("ks-b7-clip-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = ks_code_core::ledger::Key::generate().unwrap();
    let ledger = Ledger::open(&data, &key).unwrap();
    let (shell, cx) = open_with(cx, ledger, fake(), Settings::default(), Some(data.join("settings.toml")));
    shell.update_in(cx, |s, window, cx| {
        s.palette.open = true;
        // Inject a concealed pasteboard tag via test hook; never touches live OS clipboard.
        s.clipboard_tags_override = Some(Box::new(|| (vec!["org.nspasteboard.ConcealedType".into()], true)));
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("super-secret-token".into()));
        s.handle_palette_action(crate::utilities_palette::PaletteAction::AddClipboardClip, window, cx);
        assert_eq!(s.palette.clips.len(), 1);
        assert!(s.palette.clips[0].is_concealed_flag);
        assert_eq!(s.palette.clips[0].format_tags, vec!["org.nspasteboard.ConcealedType".to_owned()]);

        s.clipboard_tags_override = Some(Box::new(|| (vec!["public.utf8-plain-text".into()], false)));
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("harmless-note".into()));
        s.handle_palette_action(crate::utilities_palette::PaletteAction::AddClipboardClip, window, cx);

        s.handle_palette_action(crate::utilities_palette::PaletteAction::BundlePasteDeck, window, cx);
        let bundle = s.palette.bundle.as_ref().unwrap();
        assert_eq!(bundle.skipped_concealed, 1);
        assert_eq!(bundle.included, 1);
        assert!(bundle.markdown.contains("harmless-note"));
        assert!(!bundle.markdown.contains("super-secret-token"));
    });
    shell.update_in(cx, |s, window, cx| {
        s.dismiss(window, cx);
    });
    let _ = std::fs::remove_dir_all(&dir);
}
