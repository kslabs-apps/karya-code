//! Draws the real window with the system's fonts into pictures, without showing a window. With
//! `KS_CODE_PICTURES=<folder>` the pictures are kept, for a look by eye.
#![cfg(target_os = "macos")]

use std::sync::Arc;

use gpui::{AppContext, HeadlessAppContext, px, size};
use ks_code::settings::Settings;
use ks_code::shell::updates_view::Updater;
use ks_code::shell::Shell;
use ks_code::strings::{Language, LanguageChoice};
use ks_code_core::ledger::{Ledger, Mode, ModelRef, ToolStatus, TurnOutcome};
use ks_code_core::provider::Providers;
use ks_code_core::provider::Fake;
use ks_utility::theme::ThemeMode;

const ANSWER: &str = "`clippy` हर चेतावनी को गलती मानता है। स्क्रिप्ट में क्षमता और टिप्पणी जैसे शब्द भी हैं:\n\n```rust\n// टिप्पणी: हिन्दी में\nfn main() {\n    println!(\"नमस्ते\");\n}\n```\n\nThat is all it needs. The next step is to run it for both systems.";

fn filled() -> (Ledger, String) {
    let mut l = Ledger::in_memory().unwrap();
    let model = ModelRef::new("fake", "wide");
    let folder = l.add_project("notes-app", Some("/work/notes-app")).unwrap();
    let other = l.add_project("website", Some("/work/website")).unwrap();
    for (project, question) in [(&folder, "Why does the build stop?"), (&folder, "ऐप की भाषा कैसे बदलें और सेटिंग्स कहां रखें?"), (&other, "Make the first page load faster on a slow connection")] {
        let t = l.start_thread(project, None).unwrap();
        let turn = l.begin_turn(&t, question, &model, Mode::Quick).unwrap();
        l.end_turn(&t, &turn, &model, "Yes.", TurnOutcome::Done, "").unwrap();
    }
    let t = l.start_thread(&folder, None).unwrap();
    let turn = l.begin_turn(&t, "बिल्ड स्क्रिप्ट ठीक करें", &model, Mode::Quick).unwrap();
    let call = l.call_tool(&t, &model, "I will look at the file first.", "read_file", "{\"path\": \"build.sh\"}").unwrap();
    l.finish_tool(&t, &call, ToolStatus::NotRun, "This version does not run tools.").unwrap();
    l.end_turn(&t, &turn, &model, ANSWER, TurnOutcome::Done, "").unwrap();
    let turn = l.begin_turn(&t, "And on Windows?", &model, Mode::Quick).unwrap();
    l.end_turn(&t, &turn, &model, "On Windows the", TurnOutcome::Failed, "unreachable: no route").unwrap();
    (l, t.0)
}

#[test]
fn the_window_is_drawn_in_both_languages_and_themes() {
    let folder = std::env::var_os("KS_CODE_PICTURES").map(std::path::PathBuf::from);
    for (name, language, theme, (w, h), keys) in [
        ("en-light", Language::English, ThemeMode::Light, (1080., 720.), ""),
        ("hi-dark", Language::Hindi, ThemeMode::Dark, (1080., 720.), ""),
        ("hi-light-small", Language::Hindi, ThemeMode::Light, (560., 420.), ""),
        ("en-dark-model", Language::English, ThemeMode::Dark, (1080., 720.), "tab enter"),
        ("en-dark-update", Language::English, ThemeMode::Dark, (1080., 720.), "update"),
        ("hi-light-update-small", Language::Hindi, ThemeMode::Light, (560., 420.), "update"),
        ("en-light-ask", Language::English, ThemeMode::Light, (1080., 720.), "ask"),
        ("hi-dark-ask-small", Language::Hindi, ThemeMode::Dark, (560., 420.), "ask"),
        ("hi-light-plan", Language::Hindi, ThemeMode::Light, (1080., 720.), "plan"),
        ("en-dark-mode", Language::English, ThemeMode::Dark, (1080., 720.), "tab tab enter"),
        ("en-light-settings", Language::English, ThemeMode::Light, (1080., 900.), "cmd-,"),
        ("hi-light-settings", Language::Hindi, ThemeMode::Light, (1080., 720.), "cmd-, tab"),
        ("en-dark-first", Language::English, ThemeMode::Dark, (1080., 720.), "first"),
        ("hi-light-none", Language::Hindi, ThemeMode::Light, (1080., 720.), "none"),
    ] {
        let mut cx = HeadlessAppContext::with_platform(Arc::new(gpui_platform_apple::AppleTextSystem::new()), Arc::new(()), gpui_platform::current_headless_renderer);
        cx.update(ks_code::app::bind_keys);
        let (ledger, thread) = if keys == "first" { (Ledger::in_memory().unwrap(), None) } else { let (l, t) = filled(); (l, Some(t)) };
        let mut ledger = ledger;
        if keys == "plan" {
            let (t, model) = (ks_code_core::ledger::ThreadId(thread.clone().unwrap()), ModelRef::new("fake", "wide"));
            let turn = ledger.begin_turn(&t, "Make a plan", &model, Mode::Plan).unwrap();
            ledger.end_turn(&t, &turn, &model, "Goal: the build runs on both systems.\n\n1. build.sh: stop at the first fault.\n2. build.ps1: the same for Windows.\n\nCheck: both scripts end with code 0.", TurnOutcome::Done, "").unwrap();
        }
        let providers = if keys == "none" { Providers::default() } else { Providers::new(vec![Arc::new(Fake::instant())]) };
        let mut settings = Settings { language: LanguageChoice::Fixed(language), theme, thread, ..Default::default() };
        let mut updater = Updater::of_this_build(&std::env::temp_dir().join("ks-code-pictures"));
        if keys == "update" {
            updater.version = "1.0.0";
            settings.updates = toml::from_str("show_at_start = true\n[found]\nversion = \"1.1.0\"\ntag = \"v1.1.0\"\nasset = \"a.dmg\"\nsummary = [\"Gemini answers too\", \"The app starts faster\"]").unwrap();
        }
        let window = cx.open_window(size(px(w), px(h)), |window, cx| cx.new(|cx| Shell::new(ledger, providers, updater, settings, None, Language::English, window, cx))).unwrap();
        cx.run_until_parked();
        if keys == "ask" {
            cx.update_window(window.into(), |_, window, cx| {
                window.draw(cx).clear(cx);
                for key in ["/", "a", "s", "k", "enter"] {
                    let mut keystroke = gpui::Keystroke::parse(key).unwrap();
                    keystroke.key_char = (key != "enter").then(|| key.into());
                    window.dispatch_keystroke(keystroke, cx);
                }
            })
            .unwrap();
            cx.run_until_parked();
        }
        for key in keys.split(' ').filter(|k| !["", "first", "none", "update", "ask", "plan"].contains(k)) {
            cx.update_window(window.into(), |_, window, cx| {
                window.draw(cx).clear(cx);
                let keystroke = gpui::Keystroke::parse(key).unwrap();
                window.dispatch_keystroke(keystroke.clone(), cx);
                window.dispatch_event(gpui::PlatformInput::KeyUp(gpui::KeyUpEvent { keystroke }), cx);
            })
            .unwrap();
            cx.run_until_parked();
        }
        cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
        let picture = cx.capture_screenshot(window.into()).unwrap();
        let mut colors: Vec<[u8; 4]> = picture.pixels().map(|p| p.0).collect();
        colors.sort_unstable();
        colors.dedup();
        assert!(colors.len() > 50, "{name}: only {} colours, so nothing was drawn", colors.len());
        if let Some(folder) = &folder {
            picture.save(folder.join(format!("{name}.png"))).unwrap();
        }
    }
}
