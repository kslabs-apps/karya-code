//! Draws the real window with the system's fonts into pictures, without showing a window. With
//! `KS_CODE_PICTURES=<folder>` the pictures are kept, for a look by eye.
#![cfg(target_os = "macos")]

use std::sync::Arc;

use gpui::{AppContext, HeadlessAppContext, px, size};
use ks_code::extensions::{Chrome, Kind, Place};
use ks_code::settings::Settings;
use ks_code::shell::updates_view::Updater;
use ks_code::shell::Shell;
use ks_code::shell::settings_view::{Page, Section};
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
    l.add_note(&t, "The build scripts stay in build.sh and build.ps1; both must end with code 0.").unwrap();
    (l, t.0)
}

/// Two folders beside each other: what the optional programs have on the disk, and a Chrome that is nobody's. The
/// programs are a few bytes, put where Install puts them, as nothing is started here.
fn extensions(base: &std::path::Path, installed: bool) -> Place {
    let place = Place { data: base.join("data"), chrome: Chrome::Folder(base.join("Chrome")), look: |_, _| Ok(()), free: |_| None };
    for folder in [&place.data, &base.join("Chrome")] {
        std::fs::create_dir_all(folder).unwrap();
    }
    for kind in if installed { &Kind::ALL[..] } else { &[] } {
        let program = place.program(*kind);
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        std::fs::write(program, "runs").unwrap();
        std::fs::write(place.of(*kind).join("about.json"), format!("{{\"name\":\"karya-{}\",\"version\":\"1.0.0\"}}", kind.word())).unwrap();
        // Dictation, Connected Computers and Karya CodeSweep have no entry for a model.
        if !matches!(kind, Kind::Voice | Kind::Connected | Kind::CodeSweep) {
            place.enter(*kind).unwrap();
        }
    }
    if installed {
        let seen = place.state(Kind::Computer).server.unwrap();
        place.choose(&seen, &["--target-app", "com.example.notes"].map(String::from)).unwrap();
    }
    place
}

#[test]
fn the_window_is_drawn_in_both_languages_and_themes() {
    ks_code::notice::suppress_system_notices_for_tests();
    ks_code::sound::suppress_system_sounds_for_tests();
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
        ("en-light-helper", Language::English, ThemeMode::Light, (1080., 720.), "helper"),
        ("hi-dark-helper-small", Language::Hindi, ThemeMode::Dark, (560., 420.), "helper"),
        ("en-dark-logs", Language::English, ThemeMode::Dark, (1080., 720.), "logs"),
        ("hi-light-logs-small", Language::Hindi, ThemeMode::Light, (560., 420.), "logs"),
        ("en-light-files", Language::English, ThemeMode::Light, (1080., 720.), "files"),
        ("hi-dark-files-small", Language::Hindi, ThemeMode::Dark, (560., 420.), "files"),
        ("en-dark-leaves", Language::English, ThemeMode::Dark, (1080., 720.), "leaves"),
        ("hi-light-leaves-small", Language::Hindi, ThemeMode::Light, (560., 420.), "leaves"),
        ("hi-light-plan", Language::Hindi, ThemeMode::Light, (1080., 720.), "plan"),
        ("en-dark-mode", Language::English, ThemeMode::Dark, (1080., 720.), "tab tab enter"),
        ("hi-light-mode-small", Language::Hindi, ThemeMode::Light, (560., 420.), "tab tab enter"),
        ("en-dark-bypass-small", Language::English, ThemeMode::Dark, (560., 420.), "tab tab tab enter down down enter"),
        ("hi-light-bypass-small", Language::Hindi, ThemeMode::Light, (560., 420.), "tab tab tab enter down down enter"),
        ("hi-light-trust-small", Language::Hindi, ThemeMode::Light, (560., 420.), "tab tab tab enter"),
        ("hi-dark-plan-small", Language::Hindi, ThemeMode::Dark, (560., 420.), "plan"),
        ("en-light-spec", Language::English, ThemeMode::Light, (1080., 720.), "spec"),
        ("hi-dark-spec-small", Language::Hindi, ThemeMode::Dark, (560., 420.), "spec"),
        ("en-light-changes", Language::English, ThemeMode::Light, (1080., 720.), "changes"),
        ("hi-dark-changes-small", Language::Hindi, ThemeMode::Dark, (560., 420.), "changes"),
        ("hi-dark-revised-small", Language::Hindi, ThemeMode::Dark, (560., 420.), "revised"),
        ("en-light-locked", Language::English, ThemeMode::Light, (900., 640.), "locked"),
        ("en-light-settings", Language::English, ThemeMode::Light, (1080., 900.), "cmd-,"),
        ("hi-dark-settings-tall", Language::Hindi, ThemeMode::Dark, (1080., 1500.), "cmd-,"),
        ("hi-light-settings", Language::Hindi, ThemeMode::Light, (1080., 720.), "cmd-, tab"),
        // A DEV build has all four cards, a production build what it offers.
        ("en-light-extensions", Language::English, ThemeMode::Light, (1080., 1800.), "extensions"),
        ("hi-dark-extensions", Language::Hindi, ThemeMode::Dark, (1080., 1800.), "extensions"),
        ("hi-light-extensions-small", Language::Hindi, ThemeMode::Light, (560., 2000.), "extensions"),
        ("en-dark-extensions-small", Language::English, ThemeMode::Dark, (560., 2000.), "extensions"),
        ("en-light-installed", Language::English, ThemeMode::Light, (1080., 2900.), "installed"),
        ("hi-dark-installed", Language::Hindi, ThemeMode::Dark, (1080., 2900.), "installed"),
        ("hi-light-installed-small", Language::Hindi, ThemeMode::Light, (560., 3400.), "installed"),
        ("en-dark-installed-small", Language::English, ThemeMode::Dark, (560., 3400.), "installed"),
        // The page of each, as Configure opens it.
        ("en-light-installed-voice-page", Language::English, ThemeMode::Light, (1080., 1400.), "installed"),
        ("hi-dark-installed-computer-page", Language::Hindi, ThemeMode::Dark, (1080., 1400.), "installed"),
        ("hi-light-installed-browser-page-small", Language::Hindi, ThemeMode::Light, (560., 1600.), "installed"),
        ("en-dark-installed-connected-page", Language::English, ThemeMode::Dark, (1080., 1000.), "installed"),
        ("hi-light-installed-connected-page-small", Language::Hindi, ThemeMode::Light, (560., 1400.), "installed"),
        // Other sections, and the strip of a narrow window.
        ("en-light-models", Language::English, ThemeMode::Light, (1080., 1200.), "models"),
        ("hi-dark-models-small", Language::Hindi, ThemeMode::Dark, (560., 1400.), "models"),
        ("hi-light-updates-small", Language::Hindi, ThemeMode::Light, (560., 720.), "updates"),
        ("en-dark-first", Language::English, ThemeMode::Dark, (1080., 720.), "first"),
        ("hi-light-none", Language::Hindi, ThemeMode::Light, (1080., 720.), "none"),
        // The microphone on the prompt field, and while it listens.
        ("en-light-mic", Language::English, ThemeMode::Light, (1080., 720.), "mic"),
        ("en-dark-listening", Language::English, ThemeMode::Dark, (1080., 720.), "listening"),
        ("hi-light-listening-small", Language::Hindi, ThemeMode::Light, (560., 420.), "listening"),
    ] {
        let mut cx = HeadlessAppContext::with_platform(Arc::new(gpui_platform_apple::AppleTextSystem::new()), Arc::new(()), gpui_platform::current_headless_renderer);
        cx.update(ks_code::app::bind_keys);
        let (ledger, thread) = if keys == "first" { (Ledger::in_memory().unwrap(), None) } else { let (l, t) = filled(); (l, Some(t)) };
        let mut ledger = ledger;
        let mut thread = thread;
        let place = std::env::temp_dir().join(format!("ks-code-pictures-{}", std::process::id()));
        let project = place.join("project");
        if keys == "logs" {
            std::fs::create_dir_all(project.join("src")).unwrap();
            std::fs::write(project.join("src/cart.ts"), "function total(items) {\n  console.log(\"[karya 1] cart.ts:2 total() items:\", items);\n  //~ console.log(\"[karya 2] cart.ts:3 total() items.length:\", items.length);\n  return items.length;\n}\n").unwrap();
            std::fs::write(project.join("report.py"), "a = 1\nprint(\"[karya 1] report.py:2 a:\", a)\n").unwrap();
            let id = ledger.add_project("shop", project.to_str()).unwrap();
            thread = Some(ledger.start_thread(&id, None).unwrap().0);
        }
        if keys == "files" {
            std::fs::create_dir_all(project.join("src/cart")).unwrap();
            std::fs::create_dir_all(project.join("docs")).unwrap();
            for (path, text) in [("src/cart/total.rs", "/// What the person pays.\npub fn total(items: &[Item]) -> u64 {\n    items.iter().map(|i| i.price * i.count).sum()\n}\n\n// यहाँ कर जोड़ा जाता है।\npub fn with_tax(sum: u64) -> u64 {\n    sum + sum * 18 / 100\n}\n"), ("src/main.rs", ""), ("README.md", ""), ("a long file name that does not fit into the sidebar.txt", "")] {
                std::fs::write(project.join(path), text).unwrap();
            }
            let git = std::process::Command::new("git").args(["init", "-q", "-b", "main"]).current_dir(&project).status();
            assert!(git.unwrap().success());
            let id = ledger.add_project("cart", project.to_str()).unwrap();
            thread = Some(ledger.start_thread(&id, None).unwrap().0);
        }
        if keys == "helper" {
            std::fs::create_dir_all(&project).unwrap();
            for words in [&["init", "-q"][..], &["commit", "-q", "--allow-empty", "-m", "first"]] {
                let git = std::process::Command::new("git").args(["-c", "user.name=t", "-c", "user.email=t@localhost", "-c", "commit.gpgsign=false"]).args(words).current_dir(&project).status();
                assert!(git.unwrap().success());
            }
            let id = ledger.add_project("helper-demo", project.to_str()).unwrap();
            thread = Some(ledger.start_thread(&id, None).unwrap().0);
        }
        if keys == "plan" {
            let (t, model) = (ks_code_core::ledger::ThreadId(thread.clone().unwrap()), ModelRef::new("fake", "wide"));
            let turn = ledger.begin_turn(&t, "Make a plan", &model, Mode::Plan).unwrap();
            ledger.end_turn(&t, &turn, &model, "Goal: the build runs on both systems.\n\n1. build.sh: stop at the first fault.\n2. build.ps1: the same for Windows.\n\nCheck: both scripts end with code 0.", TurnOutcome::Done, "").unwrap();
        }
        if ["spec", "locked", "changes", "revised"].contains(&keys) {
            std::fs::create_dir_all(&project).unwrap();
            let (id, model) = (ledger.add_project("notes", project.to_str()).unwrap(), ModelRef::new("fake", "wide"));
            let t = ledger.start_thread(&id, None).unwrap();
            let turn = ledger.begin_turn(&t, "Turn this plan into a spec.", &model, Mode::Spec).unwrap();
            ledger.end_turn(&t, &turn, &model, "# Stop the build at the first fault\n\nGoal: the build ends at the first fault on both systems.\n\n1. build.sh ends with code 1. Check: `sh build.sh; echo $?` shows 1.", TurnOutcome::Done, "").unwrap();
            if keys != "spec" {
                ledger.lock_spec(&t).unwrap();
            }
            if ["changes", "revised"].contains(&keys) {
                let turn = ledger.begin_turn(&t, "विंडोज़ के लिए भी", &model, Mode::Spec).unwrap();
                ledger.end_turn(&t, &turn, &model, "# Stop the build at the first fault\n\nGoal: the build ends at the first fault on both systems.\n\n1. build.sh ends with code 2. Check: `sh build.sh; echo $?` shows 2.\n2. build.ps1 does the same. Check: `$LASTEXITCODE` is 2.", TurnOutcome::Done, "").unwrap();
            }
            thread = Some(t.0);
        }
        let providers = if keys == "cmd-," { Providers::of_this_build(&place) } else if keys == "none" { Providers::default() } else { Providers::new(vec![Arc::new(if keys == "leaves" { Fake::elsewhere() } else { Fake::instant() })]) };
        let mut settings = Settings { language: LanguageChoice::Fixed(language), theme, thread, ..Default::default() };
        let mut updater = Updater::of_this_build(&std::env::temp_dir().join("ks-code-pictures"));
        if keys == "update" {
            updater.version = "1.0.0";
            settings.updates = toml::from_str("show_at_start = true\n[found]\nversion = \"1.1.0\"\ntag = \"v1.1.0\"\nasset = \"a.dmg\"\nsummary = [\"Gemini answers too\", \"The app starts faster\"]").unwrap();
        }
        let window = cx.open_window(size(px(w), px(h)), |window, cx| cx.new(|cx| Shell::new(ledger, providers, updater, settings, ["helper", "logs"].contains(&keys).then(|| place.join("settings.toml")), Language::English, window, cx))).unwrap();
        cx.run_until_parked();
        if ["extensions", "installed"].contains(&keys) {
            let base = place.join(name);
            let at = extensions(&base, keys == "installed");
            window.update(&mut cx, |s, _, _| s.set_extensions_place(at)).unwrap();
            let page = [("browser", Page::Browser), ("computer", Page::Computer), ("voice", Page::Dictation), ("connected", Page::Connected)].into_iter().find(|(word, _)| name.contains(&format!("-{word}-page"))).map(|(_, page)| page);
            window.update(&mut cx, |s, window, cx| s.show_settings_at(Section::Extensions, page, window, cx)).unwrap();
            let begun = std::time::Instant::now();
            while !window.update(&mut cx, |s, _, _| s.extensions_ready()).unwrap() {
                assert!(begun.elapsed().as_secs() < 20, "the extensions are never read");
                std::thread::sleep(std::time::Duration::from_millis(5));
                cx.run_until_parked();
            }
        }
        if let Some(section) = [("models", Section::Models), ("updates", Section::Updates)].into_iter().find(|(word, _)| *word == keys).map(|(_, section)| section) {
            window.update(&mut cx, |s, window, cx| s.show_settings_at(section, None, window, cx)).unwrap();
            cx.run_until_parked();
        }
        if ["ask", "helper", "leaves"].contains(&keys) {
            cx.update_window(window.into(), |_, window, cx| {
                window.draw(cx).clear(cx);
                let typed: &[&str] = if keys == "leaves" { &["h", "i", "enter"] } else if keys == "ask" { &["/", "a", "s", "k", "enter"] } else { &["/", "h", "e", "l", "p", "e", "r", "-", "w", "r", "i", "t", "e", "s", "enter"] };
                for key in typed {
                    let mut keystroke = gpui::Keystroke::parse(key).unwrap();
                    keystroke.key_char = (*key != "enter").then(|| (*key).into());
                    window.dispatch_keystroke(keystroke, cx);
                }
            })
            .unwrap();
            cx.run_until_parked();
            // A helper works on a thread of its own; its copy goes when it is done.
            let begun = std::time::Instant::now();
            while keys == "helper" && std::fs::read_dir(project.join(".git/worktrees")).is_ok_and(|d| d.count() > 0) {
                assert!(begun.elapsed().as_secs() < 20, "the helper never ends");
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            for _ in 0..if keys == "helper" { 20 } else { 0 } {
                std::thread::sleep(std::time::Duration::from_millis(10));
                cx.run_until_parked();
            }
        }
        if ["mic", "listening"].contains(&keys) {
            window.update(&mut cx, |s, _, _| s.picture_dictation((keys == "listening").then_some(62))).unwrap();
            cx.run_until_parked();
        }
        if keys == "changes" {
            window.update(&mut cx, |s, _, cx| s.compare_spec(cx)).unwrap();
            cx.run_until_parked();
        }
        if keys == "files" {
            window.update(&mut cx, |s, _, cx| s.look_at_file("src/cart/total.rs", cx)).unwrap();
            let begun = std::time::Instant::now();
            while !window.update(&mut cx, |s, _, _| s.files_ready()).unwrap() {
                assert!(begun.elapsed().as_secs() < 20, "the files are never read");
                std::thread::sleep(std::time::Duration::from_millis(5));
                cx.run_until_parked();
            }
        }
        if keys == "logs" {
            // Through the program itself, as in the app.
            window.update(&mut cx, |s, window, cx| s.open_logs(window, cx)).unwrap();
            let begun = std::time::Instant::now();
            while !window.update(&mut cx, |s, _, _| s.logs_ready()).unwrap() {
                assert!(begun.elapsed().as_secs() < 20, "the log helper never answers");
                std::thread::sleep(std::time::Duration::from_millis(5));
                cx.run_until_parked();
            }
        }
        for key in keys.split(' ').filter(|k| !["", "first", "none", "update", "ask", "plan", "spec", "locked", "changes", "revised", "helper", "leaves", "logs", "files", "extensions", "installed", "models", "updates", "mic", "listening"].contains(k)) {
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
    let _ = std::fs::remove_dir_all(std::env::temp_dir().join(format!("ks-code-pictures-{}", std::process::id())));
}

/// A focus ring is a frame: a button without its own background keeps what is behind its text.
#[test]
fn a_focus_ring_does_not_cover_a_button_without_a_background() {
    use gpui::{Context, IntoElement, ParentElement, Render, Styled, Window, div, rgb};
    struct Ringed;
    impl Render for Ringed {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().p(px(20.)).bg(rgb(0xffffff)).child(
                div().w_full().h(px(30.)).rounded(px(6.)).border_1().border_color(rgb(0x008000)).shadow(ks_code::icons::focus_ring(rgb(0x008000).into())),
            )
        }
    }
    let mut cx = HeadlessAppContext::with_platform(Arc::new(gpui_platform_apple::AppleTextSystem::new()), Arc::new(()), gpui_platform::current_headless_renderer);
    let window = cx.open_window(size(px(200.), px(70.)), |_, cx| cx.new(|_| Ringed)).unwrap();
    cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
    let picture = cx.capture_screenshot(window.into()).unwrap();
    let scale = picture.width() as f32 / 200.;
    let at = |x: f32, y: f32| picture.get_pixel((x * scale) as u32, (y * scale) as u32).0;
    assert_eq!(at(100., 35.)[..3], [255, 255, 255], "the middle is free");
    assert_eq!(at(100., 18.)[..3], [255, 255, 255], "nothing outside");
    for y in [20.5, 21.5] {
        let [r, g, b, _] = at(100., y);
        assert!(r < 40 && b < 40 && g > 90, "the ring is 2 px wide, at {y}: {r} {g} {b}");
    }
}
