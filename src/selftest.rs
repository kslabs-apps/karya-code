//! The built-in self-test of a DEV build (`specs/self-test.md`): the real app on this system, with a
//! real ledger in a temporary folder and a real window that is never shown and never takes the focus.
//!
//! The first process only watches. It starts this program again for each part, so closing, starting
//! again and being killed in the middle of an answer are the real thing.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use gpui::{AnyWindowHandle, AsyncApp, KeyUpEvent, Keystroke, PlatformInput, QuitMode, WindowHandle, WindowingRequest};
use ks_code_core::ledger::{FILE, Key, Ledger, Locked};
use ks_utility::selftest::{Config, Report, Sandbox};

use super::*;
use crate::app::{self, Showing, Trouble};
use crate::keys::{Keys, Memory};
use crate::place::{Place, Shape};

const PART: &str = "KS_CODE_SELFTEST_PART";
const FOLDER: &str = "KS_CODE_SELFTEST_FOLDER";
/// The key of the ledger, as `<id> <hex>`. The first part makes it and says it with [`KEY`], the watching
/// process keeps it in memory and gives it to the next parts: the real key store is never touched.
const GIVEN_KEY: &str = "KS_CODE_SELFTEST_KEY";
/// Set to 1 by CI on Windows, where a window that was never shown has no place to come back to:
/// there it is shown, without taking the focus. Without this the self-test does not start on
/// Windows, so it never puts a window over someone's work.
const SHOW: &str = "KS_CODE_SELFTEST_SHOW";
/// Makes the parts go wrong, so the tests can see that the self-test fails then: `no-window` refuses
/// the window, `silent` ends each part at once and without an error.
const FAULT: &str = "KS_CODE_SELFTEST_FAULT";

/// Each start of the app, and the steps it must report, in this order. The app can end without an
/// error and without having done anything, so the steps count and not how it ended.
const PARTS: [(&str, &[&str]); 6] = [
    ("first", &["start", "project", "hindi-answer", "model-switch", "search", "handover-popup", "themes", "languages", "window-resized"]),
    ("second", &["restart-threads", "restart-look", "restart-window", "one-copy"]),
    ("crash", &[CUT]),
    ("after", &["cut-off-continued", "crash-recovered"]),
    ("away", &["closed-goes-on", "closed-ends-itself"]),
    (LOST_KEY, &[LOST_KEY]),
];
/// Not one of [`PARTS`]: started by hand with a folder of its own, it shows a real window in front, closes it in
/// the middle of a long answer and says each second how much was written, until the app ends by itself.
const AWAY_LIVE: &str = "away-live";
/// Not one of [`PARTS`] either: started by hand, it opens the agents pane, stays idle for 30 s and then has one
/// answer run for 20 s. Processor time is measured from outside between the lines it prints.
const PANE_LIVE: &str = "pane-live";
/// The step at which the app is killed.
const CUT: &str = "crash-cut";
/// The part that is started without the key.
const LOST_KEY: &str = "lost-key";
/// What the watching process itself looks at.
const WATCHED: [&str; 3] = ["nothing-readable", "no-focus", "clean-up"];
/// What a part prints: `ok <step>`, `no <step> <reason>`, or `key <id> <hex>`.
const OK: &str = "ok ";
const NO: &str = "no ";
const KEY: &str = "key ";

const HINDI: &str = "क्षत्रिय और टिप्पणी कैसे लिखें?";
/// Where the window is before the first start. Small enough for any display the test may run on.
const FIRST_PLACE: Place = Place { display: None, x: 60.0, y: 70.0, width: 700.0, height: 500.0, shape: Shape::Window };
const RESIZED: (f32, f32) = (760.0, 540.0);

type Step<T = ()> = Result<T, String>;

/// Set to 1, the DEV build checks the system's real key store instead, which the self-test never touches:
/// one process makes a key and a ledger, a second one reads both and then removes the key.
const KEY_STORE: &str = "KS_CODE_KEY_STORE_CHECK";
const KEY_STORE_PARTS: [&str; 2] = ["key-store-new", "key-store-again"];

/// None when nobody asked for the self-test; else the exit code.
pub fn run() -> Option<i32> {
    if let (Some(part), Some(folder)) = (std::env::var_os(PART), std::env::var_os(FOLDER)) {
        if KEY_STORE_PARTS.iter().any(|p| part == *p) {
            return Some(key_store_part(part == KEY_STORE_PARTS[0], folder.into()));
        }
        return Some(part_main(&part.to_string_lossy(), folder.into()));
    }
    if std::env::var_os(KEY_STORE).is_some_and(|v| v == "1") {
        return Some(key_store());
    }
    if let Ok(screen) = std::env::var("KS_SCREENSHOT_SCREEN") {
        let dark = std::env::var("KS_SCREENSHOT_THEME").is_ok_and(|t| t == "dark");
        return Some(screenshot_main(screen, dark));
    }
    let config = Config::from_env(None)?;
    let mut report = match Report::new("ks-code", env!("CARGO_PKG_VERSION")) {
        Ok(report) => report,
        Err(e) => {
            eprintln!("self-test: {e}");
            return Some(1);
        }
    };
    if let Err((step, reason)) = watch(&mut report, Instant::now() + config.timeout) {
        eprintln!("self-test: {step}: {reason}");
        // An id the line cannot carry gives no line at all, and the runner reports that.
        let _ = report.fail(&step, &reason);
    }
    let published = report.publish(config.out.as_deref());
    Some(i32::from(!(report.passed() && published.is_ok())))
}

fn screenshot_main(screen: String, dark: bool) -> i32 {
    let dir = std::env::temp_dir().join(format!("karya-shot-{}-{}", screen, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(&dir);
    let app = gpui_platform::application();
    app.run(move |cx| {
        cx.spawn(async move |cx| {
            let key = match Key::generate() {
                Ok(k) => k,
                Err(e) => {
                    eprintln!("shot key err: {e}");
                    std::process::exit(1);
                }
            };
            let mut ledger = match Ledger::open(&dir, &key) {
                Ok(l) => l,
                Err(e) => {
                    eprintln!("shot ledger err: {e}");
                    std::process::exit(1);
                }
            };
            let p1 = ledger.add_project("Karya Code", Some("/Users/demo/Projects/karya-code")).ok();
            let p2 = ledger.add_project("Griha Hub", Some("/Users/demo/Projects/griha-hub")).ok();
            let t1 = p1.as_ref().and_then(|p| ledger.start_thread(p, None).ok());
            let t2 = if screen == "side-by-side" {
                p1.as_ref().and_then(|p| ledger.start_thread(p, None).ok())
            } else {
                None
            };
            if screen == "side-by-side"
                && let (Some(th1), Some(th2)) = (&t1, &t2)
            {
                let _ = ledger.append(&[
                    ks_code_core::ledger::Event::ThreadRenamed { thread: th1.clone(), title: "Groups & sidebar layout".into() },
                    ks_code_core::ledger::Event::ThreadRenamed { thread: th2.clone(), title: "BesideView isolation tests".into() },
                    ks_code_core::ledger::Event::MessageAdded {
                        thread: th1.clone(),
                        message: ks_code_core::ledger::MessageId("shot-m1".into()),
                        role: Writer::User,
                        text: "Organize conversations into collapsible groups and keep ungrouped chats below.".into(),
                        model: None,
                    },
                    ks_code_core::ledger::Event::MessageAdded {
                        thread: th1.clone(),
                        message: ks_code_core::ledger::MessageId("shot-m2".into()),
                        role: Writer::Assistant,
                        text: "Done. Groups are saved in each project's sealed file with collapse state, rename, remove, and move controls. Older 1.5.0 builds open the file unchanged.".into(),
                        model: Some(ModelRef::new("claude", "claude-opus-4-7")),
                    },
                ]);
            }
            let settings = Settings {
                theme: if dark { ThemeMode::Dark } else { ThemeMode::Light },
                thread: t1.as_ref().map(|t| t.0.clone()),
                ..Default::default()
            };
            let mut pctx = ks_code_core::projects_store::ProjectContext::default();
            let _ = pctx.set_goal("Ship 1.6.0 with clean UI, live terminal, and tasks in order");
            pctx.items.push(ks_code_core::projects_store::ContextItem::Folder { path: "/Users/demo/Projects/karya-code".into(), writable: true });
            pctx.items.push(ks_code_core::projects_store::ContextItem::Folder { path: "/Users/demo/Projects/karya-code/docs".into(), writable: false });
            pctx.items.push(ks_code_core::projects_store::ContextItem::GithubLink { url: "github.com/kslabs-apps/karya-code".into() });
            if screen == "side-by-side"
                && let (Some(th1), Some(th2)) = (&t1, &t2)
                && let Ok(gid) = pctx.create_group("Release 1.6.0")
            {
                pctx.move_thread_to_group(&th1.0, Some(&gid));
                pctx.move_thread_to_group(&th2.0, Some(&gid));
            }
            if let Some(p) = &p1 {
                let _ = ks_code_core::projects_store::save(&ledger, &dir, p.as_str(), &ks_code_core::projects_store::ProjectFile { context: pctx, area_notes: Default::default() });
            }
            let providers = Providers::new(Vec::new());
            let opts = gpui::WindowOptions {
                window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::new(
                    gpui::point(px(80.), px(80.)),
                    gpui::size(px(1220.), px(780.)),
                ))),
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some(gpui::SharedString::from(format!("KaryaShot-{screen}"))),
                    ..Default::default()
                }),
                focus: false,
                show: true,
                ..Default::default()
            };
            let title_pid = std::process::id();
            let shot_dir = dir.clone();
            let opened = cx.update(|cx| {
                app::bind_keys(cx);
                cx.set_global(Look::new(Language::English, dark));
                cx.open_window(opts, move |window, cx| {
                    cx.new(move |cx| {
                    let updater = Updater::of_this_build(&shot_dir);
                    let mut shell = Shell::new(ledger, providers, updater, settings, Some(shot_dir.join("settings.toml")), Language::English, window, cx);
                    if screen == "new-project" {
                        let models = vec![
                            ("claude::claude-opus-4-7".into(), "Claude Opus 4.7".into()),
                            ("openai::nvidia/llama-3.3-70b".into(), "NVIDIA: Llama 3.3 70B".into()),
                        ];
                        let form = cx.new(|cx| {
                            let mut f = crate::project_form_view::ProjectFormView::for_new(models, dark, Language::English, cx);
                            f.draft.name = "Karya Code".into();
                            f.draft.goal = "Build a fast, calm workspace for daily coding.".into();
                            f.name_field(cx).update(cx, |t, cx| t.set("Karya Code", cx));
                            f.goal_field(cx).update(cx, |t, cx| t.set("Build a fast, calm workspace for daily coding.", cx));
                            f.draft.items.push(crate::project_form_view::FormItem {
                                kind: crate::project_form_view::FormItemKind::Folder,
                                value: "~/Projects/karya-code".into(),
                                writable: true,
                            });
                            f.draft.items.push(crate::project_form_view::FormItem {
                                kind: crate::project_form_view::FormItemKind::Folder,
                                value: "~/Projects/karya-code/docs".into(),
                                writable: false,
                            });
                            f.draft.items.push(crate::project_form_view::FormItem {
                                kind: crate::project_form_view::FormItemKind::Github,
                                value: "github.com/kslabs-apps/karya-code".into(),
                                writable: false,
                            });
                            f
                        });
                        shell.project_form = Some(form);
                    } else if screen == "wide-view" {
                        let tasks = vec![
                            crate::wide_view::WideTaskRow {
                                id: 1,
                                thread_id: t1.as_ref().map(|t| t.0.clone()).unwrap_or_default(),
                                helper_id: None,
                                project_id: p1.as_ref().map(|p| p.0.clone()).unwrap_or_default(),
                                project_name: "Karya Code".into(),
                                area: None,
                                title: "Run cargo test for attention queue".into(),
                                model: "Claude Opus 4.7".into(),
                                bucket: crate::wide_view::WideBucket::Waiting,
                                reason: Some(crate::wide_view::WideReason::Permission),
                                wait_minutes: 14,
                                step_done: 0,
                                step_total: 0,
                                now_doing: None,
                                ask: Some("Allow command `cargo test -p ks-code-core`?".into()),
                                summary: None,
                            },
                            crate::wide_view::WideTaskRow {
                                id: 2,
                                thread_id: t1.as_ref().map(|t| t.0.clone()).unwrap_or_default(),
                                helper_id: Some("h-ui".into()),
                                project_id: p2.as_ref().map(|p| p.0.clone()).unwrap_or_default(),
                                project_name: "Griha Hub".into(),
                                area: Some(crate::birds_view::AreaKind::Player),
                                title: "Review smooth seeking changes".into(),
                                model: "Llama 3.3 70B".into(),
                                bucket: crate::wide_view::WideBucket::Waiting,
                                reason: Some(crate::wide_view::WideReason::Review),
                                wait_minutes: 4,
                                step_done: 4,
                                step_total: 4,
                                now_doing: None,
                                ask: None,
                                summary: Some("2 files changed, +48/-12".into()),
                            },
                            crate::wide_view::WideTaskRow {
                                id: 3,
                                thread_id: t1.as_ref().map(|t| t.0.clone()).unwrap_or_default(),
                                helper_id: Some("h-term".into()),
                                project_id: p1.as_ref().map(|p| p.0.clone()).unwrap_or_default(),
                                project_name: "Karya Code".into(),
                                area: None,
                                title: "Build live terminal status line".into(),
                                model: "Claude Sonnet".into(),
                                bucket: crate::wide_view::WideBucket::Running,
                                reason: None,
                                wait_minutes: 0,
                                step_done: 2,
                                step_total: 4,
                                now_doing: Some("Wrapping Devanagari lines".into()),
                                ask: None,
                                summary: None,
                            },
                            crate::wide_view::WideTaskRow {
                                id: 4,
                                thread_id: t1.as_ref().map(|t| t.0.clone()).unwrap_or_default(),
                                helper_id: Some("h-done".into()),
                                project_id: p1.as_ref().map(|p| p.0.clone()).unwrap_or_default(),
                                project_name: "Karya Code".into(),
                                area: Some(crate::birds_view::AreaKind::Tests),
                                title: "Fix late answer restart prompt".into(),
                                model: "Claude Opus 4.7".into(),
                                bucket: crate::wide_view::WideBucket::Settled,
                                reason: None,
                                wait_minutes: 0,
                                step_done: 3,
                                step_total: 3,
                                now_doing: None,
                                ask: None,
                                summary: Some("All 3 tests passing".into()),
                            },
                        ];
                        let data = crate::wide_view::WideViewData {
                            open_project_id: p1.as_ref().map(|p| p.0.clone()),
                            project_name: "Karya Code".into(),
                            project_goal: "Ship 1.6.0 with clean UI, live terminal, and tasks in order".into(),
                            queued_count: 1,
                            thread_count: 4,
                            has_other_projects: true,
                            filter_to_open_project: false,
                            tasks,
                        };
                        let view = cx.new(|_| crate::wide_view::WideView::new(data, dark, Language::English));
                        shell.wide_board = Some(view);
                        shell.wide_board_shown = true;
                    } else if screen == "terminal" {
                        let c = Colors::new(dark);
                        let bg = if dark { gpui::rgb(0x1e1e1e) } else { gpui::rgb(0xfafaf8) };
                        let bar_bg = if dark { gpui::rgb(0x303030) } else { gpui::rgb(0xe8e8e4) };
                        let accent = if dark { gpui::rgb(0x5fd7af) } else { gpui::rgb(0x005f5f) };
                        let warn = if dark { gpui::rgb(0xffaf00) } else { gpui::rgb(0xaf5f00) };
                        let dim = if dark { gpui::rgb(0x8a8a8a) } else { gpui::rgb(0x6c6c6c) };
                        let fg = if dark { gpui::rgb(0xe4e4e4) } else { gpui::rgb(0x262626) };
                        let _ = c;
                        let term = cx.new(|_| TerminalPreview { bg, bar_bg, accent, warn, dim, fg });
                        shell.terminal_preview = Some(term);
                    } else if screen == "side-by-side"
                        && let Some(th2) = &t2
                    {
                        shell.reload_group_files();
                        let models = vec![
                            ("claude::claude-opus-4-7".into(), "Claude Opus 4.7".into()),
                            ("openai::nvidia/llama-3.3-70b".into(), "NVIDIA: Llama 3.3 70B".into()),
                        ];
                        let tid2 = th2.clone();
                        let beside = cx.new(|cx| {
                            let mut v = crate::beside_view::BesideView::new(tid2, "BesideView isolation tests", dark, Language::English, cx);
                            v.set_models(models, Some("claude::claude-opus-4-7".into()), "Claude Opus 4.7", cx);
                            v.set_trust(crate::beside_view::BesideTrust::Files, cx);
                            v.set_focused_side(true, cx);
                            v.set_messages(
                                vec![
                                    crate::beside_view::BesideMessage {
                                        role: crate::beside_view::BesideRole::User,
                                        text: "Check that Enter, Stop, Allow, and Bypass act only on this pane.".into(),
                                        model_badge: None,
                                    },
                                    crate::beside_view::BesideMessage {
                                        role: crate::beside_view::BesideRole::Assistant,
                                        text: "Verified: beside_enter_stop_allow_bypass_act_only_on_own_side passes, divider clamps to 0.25..=0.75, and windows under 1,000 px show the single-pane switch.".into(),
                                        model_badge: Some("Claude Opus 4.7".into()),
                                    },
                                ],
                                cx,
                            );
                            v.set_questions(
                                vec![crate::beside_view::BesideQuestion {
                                    id: "q-shot-1".into(),
                                    ask_id: Some("ask-shot-1".into()),
                                    sentence: "Allow command `cargo test -p ks-code --lib beside_view`?".into(),
                                    detail: "Runs unit tests in karya-integrate-160".into(),
                                    choices: Vec::new(),
                                    show_extra_deny: false,
                                }],
                                cx,
                            );
                            v
                        });
                        shell.beside_view = Some(beside);
                        shell.side_layout.select_pane(crate::beside_view::ActivePane::Beside);
                    }
                    shell
                })
                })
            });
            match opened.await {
                Ok(_) => println!("SHOT_OPENED ok"),
                Err(e) => eprintln!("SHOT_OPEN_ERR: {e:#}"),
            }
            cx.background_executor().timer(Duration::from_millis(900)).await;
            println!("SHOT_READY pid={title_pid}");
            cx.background_executor().timer(Duration::from_secs(12)).await;
            let _ = std::fs::remove_dir_all(&dir);
            std::process::exit(0);
        })
        .detach();
    });
    0
}

pub(in crate::shell) struct TerminalPreview {
    bg: gpui::Rgba,
    bar_bg: gpui::Rgba,
    accent: gpui::Rgba,
    warn: gpui::Rgba,
    dim: gpui::Rgba,
    fg: gpui::Rgba,
}

impl Render for TerminalPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let status = ks_code_cli::view::format_status_plain("Karya Code", "Claude Opus 4.7", "Ask", "joined", 88);
        let font = crate::theme::code_font();
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(self.bg)
            .text_color(self.fg)
            .font(font)
            .text_size(px(14.))
            .line_height(relative(1.5))
            .p_6()
            .gap_2()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(div().font_weight(gpui::FontWeight::BOLD).text_color(self.accent).child("karya"))
                    .child(div().text_color(self.dim).child("joined live session · Ctrl+C leaves · Esc stops")),
            )
            .child(div().text_color(self.dim).child("──────────────────────────────────────────────────────────────────────────────"))
            .child(div().pt_2().font_weight(gpui::FontWeight::BOLD).child("You:"))
            .child(div().pl_3().child("Check the waiting queue and wrap Hindi lines cleanly in the terminal view."))
            .child(div().pt_2().font_weight(gpui::FontWeight::BOLD).text_color(self.accent).child("Claude Opus 4.7:"))
            .child(div().pl_3().child("I updated the terminal view with grapheme-safe wrapping for Devanagari:"))
            .child(div().pl_3().child("हिन्दी और English दोनों लाइनें साफ़ तरीके से जुड़ती हैं।"))
            .child(div().pt_1().pl_3().text_color(self.dim).child("• cargo test -p ks-code-cli view  -> 3 passed (0.01s)"))
            .child(div().pl_3().text_color(self.dim).child("• cargo test -p ks-code-core door -> 8 passed (0.54s)"))
            .child(
                div()
                    .mt_4()
                    .p_3()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(self.warn)
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().font_weight(gpui::FontWeight::BOLD).text_color(self.warn).child("Waiting for you (Permission)"))
                    .child(div().child("Run command: cargo clippy --workspace -- -D warnings"))
                    .child(div().text_color(self.dim).child("[1] Allow once    [2] Allow files    [3] Don't allow")),
            )
            .child(div().flex_1())
            .child(
                div()
                    .w_full()
                    .px_3()
                    .py_2()
                    .rounded(px(4.))
                    .bg(self.bar_bg)
                    .text_color(self.fg)
                    .text_size(px(13.))
                    .child(format!("{status}     Esc stop  ^C leave")),
            )
    }
}

// ---- The real key store ----

fn key_store() -> i32 {
    let run = || -> Step {
        let sandbox = Sandbox::new("ks-code").map_err(|e| e.to_string())?;
        let folder = sandbox.resolve("data").map_err(|e| e.to_string())?;
        sandbox.create_dir_all("data").map_err(|e| e.to_string())?;
        for part in KEY_STORE_PARTS {
            let status = std::env::current_exe().and_then(|exe| Command::new(exe).env(PART, part).env(FOLDER, &folder).status());
            check(status.as_ref().is_ok_and(|s| s.success()), (part, &status))?;
        }
        sandbox.close().map_err(|e| e.to_string())
    };
    let result = run();
    println!("KEY_STORE {}", result.as_ref().err().map_or("PASS", |e| e));
    i32::from(result.is_err())
}

fn key_store_part(new: bool, folder: PathBuf) -> i32 {
    let app = gpui_platform::application();
    let app = if cfg!(target_os = "macos") { app.with_windowing(WindowingRequest::Headless) } else { app };
    app.run(move |cx| {
        cx.spawn(async move |cx| {
            let result = key_store_steps(new, &folder, cx).await;
            if let Err(e) = &result {
                println!("{e}");
            }
            std::process::exit(i32::from(result.is_err()));
        })
        .detach();
    });
    0
}

async fn key_store_steps(new: bool, folder: &Path, cx: &AsyncApp) -> Step {
    let said = |e: crate::keys::NoKey| format!("{e:?}");
    let open = || Locked::open(folder).map_err(|e| e.to_string());
    let start = Instant::now();
    let locked = open()?;
    check(locked.key_id().is_none() == new, "a key id only the second time")?;
    let key = Keys::System.key_for(&locked, async || {}, cx).await.map_err(said)?;
    println!("the key took {} ms", start.elapsed().as_millis());
    let mut ledger = locked.unlock(&key).map_err(|e| e.to_string())?;
    if new {
        model_key_steps(&ledger, folder)?;
        return ledger.add_project("key store", None).map(|_| ()).map_err(|e| e.to_string());
    }
    let projects = ledger.projects().map_err(|e| e.to_string());
    drop(ledger);
    // Whatever was found, the key does not stay behind.
    Keys::System.forget(key.id(), cx).await.map_err(said)?;
    check(projects?.len() == 1, "the project of the first process")?;
    let gone = Keys::System.key_for(&open()?, async || {}, cx).await.err();
    check(gone == Some(crate::keys::NoKey::Missing), gone)
}

/// A model's key is kept, comes back for its own address only, and is gone when the model is removed.
fn model_key_steps(ledger: &Ledger, folder: &Path) -> Step {
    use ks_code_core::provider::{Kind, Secret, Source};
    let source = |address: &str, id: &str| Source::new(id, Kind::OpenAi, address, "test", "32000", true).map_err(|e| format!("{e:?}"));
    let id = crate::keys::new_model_id()?;
    let (right, other) = (source("https://one.example/v1", &id)?, source("https://two.example/v1", &id)?);
    crate::keys::keep_model_key(ledger, folder, &right, &Secret::new("sk-test-4711").ok_or("a key")?)?;
    let elsewhere = crate::keys::model_key(ledger, folder, &other).is_some();
    let kept = crate::keys::model_key(ledger, folder, &right).is_some_and(|k| k.reveal() == "sk-test-4711");
    crate::keys::forget_model_key(folder, &right)?;
    check(kept && !elsewhere, "the model's key for its own address only")?;
    check(crate::keys::model_key(ledger, folder, &right).is_none(), "no key after it was removed")
}

// ---- The process that watches ----

type Failed = (String, String);

fn may_show() -> bool {
    cfg!(windows) && std::env::var_os(SHOW).is_some_and(|v| v == "1")
}

fn watch(report: &mut Report, end: Instant) -> Result<(), Failed> {
    let fail = |step: &str, e: &dyn std::fmt::Display| (step.to_owned(), e.to_string());
    if cfg!(windows) && !may_show() {
        return Err(fail("start", &format!("{SHOW}=1 is needed on Windows: the window is shown there, without taking the focus")));
    }
    let sandbox = Sandbox::new("ks-code").map_err(|e| fail("start", &e))?;
    let folder = sandbox.resolve("data").map_err(|e| fail("start", &e))?;
    sandbox.create_dir_all("data").map_err(|e| fail("start", &e))?;
    sandbox.create_dir_all("data/demo project").map_err(|e| fail("start", &e))?;
    let settings = Settings { window: Some(FIRST_PLACE), language: LanguageChoice::Fixed(Language::English), theme: ThemeMode::Light, ..Default::default() };
    settings.save(&folder.join("settings.toml")).map_err(|e| fail("start", &e))?;

    let saved = || Settings::load(&folder.join("settings.toml")).window;
    let mut key = None;
    for (part, steps) in PARTS {
        let ledger = || std::fs::read(folder.join(FILE)).unwrap_or_default();
        let sealed = ledger();
        let mut part = Part::start(part, &folder, key.as_deref()).map_err(|e| fail(part, &e))?;
        let before = saved();
        part.watch(steps, &mut key, report, end)?;
        // A window that grows or moves a little with every start would show here.
        if part.name == "second" && saved() != before {
            return Err(fail("restart-window", &format!("{before:?} became {:?}", saved())));
        }
        if part.name == LOST_KEY && ledger() != sealed {
            return Err(fail(LOST_KEY, &"the ledger was changed"));
        }
        if steps.ends_with(&[CUT]) {
            drop(part); // killed: its WAL is still there
            nothing_readable(&folder).map_err(|e| fail(WATCHED[0], &e))?;
            step(report, WATCHED[0])?;
        }
    }
    step(report, WATCHED[1])?;
    sandbox.close().map_err(|e| fail("clean-up", &e))?;
    step(report, WATCHED[2])
}

/// Looks for what was typed and answered in every file of the app's folder, the WAL included.
fn nothing_readable(folder: &Path) -> Step {
    let mut seen = Vec::new();
    for file in std::fs::read_dir(folder).map_err(|e| e.to_string())? {
        let path = file.map_err(|e| e.to_string())?.path();
        if path.is_file() {
            let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
            for text in [HINDI, "टिप्पणी", "यह टेस्ट जवाब है", "demo project", "And in English?", "An unrelated thread", "test answer"] {
                check(!bytes.windows(text.len()).any(|w| w == text.as_bytes()), (text, "is readable in", &path))?;
            }
            seen.push((path.file_name().unwrap_or_default().to_string_lossy().into_owned(), bytes.len()));
        }
    }
    let there = |name: String| seen.iter().any(|(n, size)| *n == name && *size > 1000);
    check(there(FILE.into()) && there(format!("{FILE}-wal")), &seen)
}

fn step(report: &mut Report, id: &str) -> Result<(), Failed> {
    report.step(id).map_err(|e| (id.to_owned(), e.to_string()))
}

/// This program, running one part. It is killed when this value is dropped.
struct Part {
    name: &'static str,
    child: Child,
    lines: Receiver<String>,
}

impl Drop for Part {
    fn drop(&mut self) {
        // It may have ended by itself; both calls then say so, which is fine.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Part {
    fn start(name: &'static str, folder: &Path, key: Option<&str>) -> std::io::Result<Part> {
        let mut command = Command::new(std::env::current_exe()?);
        command.env(PART, name).env(FOLDER, folder).env_remove(GIVEN_KEY);
        if let Some(key) = key.filter(|_| name != LOST_KEY) {
            command.env(GIVEN_KEY, key);
        }
        let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).spawn()?;
        let out = child.stdout.take().expect("stdout is piped");
        let (send, lines) = channel();
        std::thread::spawn(move || BufReader::new(out).lines().map_while(Result::ok).take_while(|l| send.send(l.clone()).is_ok()).count());
        Ok(Part { name, child, lines })
    }

    /// Takes the steps down until the part ends, or kills it in the middle of an answer.
    fn watch(&mut self, steps: &[&str], key: &mut Option<String>, report: &mut Report, end: Instant) -> Result<(), Failed> {
        let next = || {
            let line = self.lines.recv_timeout(end.saturating_duration_since(Instant::now()))?;
            if let Some(new) = line.strip_prefix(KEY) {
                *key = Some(new.into());
            }
            Ok(line)
        };
        take_steps(steps, next, report)?;
        if steps.ends_with(&[CUT]) {
            return Ok(());
        }
        let part = || format!("part-{}", self.name);
        match self.child.wait() {
            Ok(status) if status.success() => Ok(()),
            Ok(status) => Err((part(), format!("ended with {status}"))),
            Err(e) => Err((part(), e.to_string())),
        }
    }
}

/// Reads what a part says until it has ended, or until the step at which it is killed. Every step has
/// to come, in order; the first one that does not is the one that failed.
fn take_steps(steps: &[&str], mut next_line: impl FnMut() -> Result<String, RecvTimeoutError>, report: &mut Report) -> Result<(), Failed> {
    let mut left = steps.iter();
    let mut waiting = left.next();
    loop {
        let at = || waiting.map_or("part-end", |s| *s).to_owned();
        match next_line() {
            Ok(line) => {
                if let Some(id) = line.strip_prefix(OK) {
                    if waiting != Some(&id) {
                        return Err((at(), format!("the app reported {id} instead")));
                    }
                    step(report, id)?;
                    if id == CUT {
                        return Ok(());
                    }
                    waiting = left.next();
                } else if let Some((id, reason)) = line.strip_prefix(NO).and_then(|l| l.split_once(' ')) {
                    return Err((id.into(), reason.into()));
                }
            }
            Err(RecvTimeoutError::Timeout) => return Err((at(), "the time is over".into())),
            Err(RecvTimeoutError::Disconnected) => {
                return if waiting.is_none() { Ok(()) } else { Err((at(), "the app ended without this step".into())) };
            }
        }
    }
}

/// What a part says when the app has no window; the app then ends itself.
pub(crate) fn no_window(reason: &str) {
    println!("{NO}start no window: {}", reason.replace('\n', " "));
}

// ---- One part: the app ----

fn part_main(part: &str, folder: PathBuf) -> i32 {
    let part = part.to_owned();
    let fault = std::env::var(FAULT).unwrap_or_default();
    let live = part == AWAY_LIVE;
    let showing = match fault.as_str() {
        "silent" => return 0,
        _ if live => Showing::InFront,
        "no-window" => Showing::Refused,
        _ if may_show() => Showing::NotInFront,
        _ => Showing::Hidden,
    };
    let given: Vec<Key> = std::env::var(GIVEN_KEY).ok().and_then(|k| read_key(&k)).into_iter().collect();
    let keys = Keys::Memory(Memory { kept: given.into(), told: Some(|key| println!("{KEY}{}", write_key(key))), ..Default::default() });
    app::end_when_graphics_fail(Some(folder.clone()), showing);
    let app = gpui_platform::application().with_quit_mode(QuitMode::LastWindowClosed);
    // On macOS headless means "no Dock icon, no menu bar, never in front", with real windows all the
    // same. On Windows it means that no window can be opened at all, whatever gpui's documentation of
    // `with_windowing` says.
    // issue: CD-002
    let app = if cfg!(target_os = "macos") && !live { app.with_windowing(WindowingRequest::Headless) } else { app };
    app.run(move |cx| {
        app::start(Ok(folder.clone()), keys, showing, cx);
        cx.spawn(async move |cx| {
            let mut drive = Drive { cx: cx.clone(), window: None, folder, at: "start" };
            match drive.part(&part).await {
                Ok(()) => cx.update(|cx| cx.quit()),
                Err(reason) => {
                    println!("{NO}{} {}", drive.at, reason.replace('\n', " "));
                    std::process::exit(1);
                }
            }
        })
        .detach();
    });
    0
}

fn write_key(key: &Key) -> String {
    format!("{} {}", key.id(), key.secret().iter().map(|b| format!("{b:02x}")).collect::<String>())
}

fn read_key(text: &str) -> Option<Key> {
    let (id, hex) = text.split_once(' ')?;
    let secret: Option<Vec<u8>> = (0..hex.len() / 2).map(|i| u8::from_str_radix(hex.get(2 * i..2 * i + 2)?, 16).ok()).collect();
    Key::new(id, &secret?)
}

struct Drive {
    cx: AsyncApp,
    window: Option<WindowHandle<Shell>>,
    folder: PathBuf,
    /// The step that is running.
    at: &'static str,
}

fn check(good: bool, what: impl std::fmt::Debug) -> Step {
    if good { Ok(()) } else { Err(format!("not as expected: {what:?}")) }
}

impl Drive {
    async fn part(&mut self, part: &str) -> Step {
        if part == LOST_KEY {
            return self.lost_key().await;
        }
        self.window = Some(self.find_window().await?);
        if part == AWAY_LIVE {
            return self.away_live().await;
        }
        if part == PANE_LIVE {
            return self.pane_live().await;
        }
        match part {
            "first" => self.first().await,
            "second" => self.second().await,
            "crash" => self.crash().await,
            "after" => self.after().await,
            // The app has ended itself; there is no window left to look at.
            "away" => return self.away().await,
            other => Err(format!("no part {other}")),
        }?;
        self.not_in_front()
    }

    fn passed(&mut self, id: &'static str, next: &'static str) -> Step {
        self.not_in_front()?;
        println!("{OK}{id}");
        self.at = next;
        Ok(())
    }

    /// The window is not in front, and the keys of the person at the computer do not go to it.
    fn not_in_front(&mut self) -> Step {
        let (active, front) = self.window_do(|_, window, cx| (window.is_window_active(), cx.active_window().is_some()))?;
        check(!active && !front, ("the window took the focus", active, front))
    }

    async fn find_window(&mut self) -> Step<WindowHandle<Shell>> {
        // A first start may have to set up software graphics.
        for _ in 0..1200 {
            let found = self.cx.update(|cx| cx.windows().first().and_then(AnyWindowHandle::downcast::<Shell>));
            if let Some(window) = found {
                return Ok(window);
            }
            if !self.cx.update(|cx| cx.windows().is_empty()) {
                let key = self.trouble().map(|t| t.0);
                return Err(format!("the app shows why it cannot open the ledger, not its window: {key:?}"));
            }
            self.wait().await;
        }
        Err("no window".into())
    }

    async fn wait(&self) {
        self.cx.background_executor().timer(Duration::from_millis(25)).await;
    }

    /// Draws the window, so the keys and the focus are up to date, and does something with it.
    fn window_do<R>(&mut self, f: impl FnOnce(&Entity<Shell>, &mut Window, &mut App) -> R) -> Step<R> {
        let window = self.window.ok_or("no window")?;
        let shell = window.entity(&self.cx).map_err(|e| e.to_string())?;
        self.cx
            .update_window(window.into(), |_, window, cx| {
                window.draw(cx).clear(cx);
                f(&shell, window, cx)
            })
            .map_err(|e| e.to_string())
    }

    fn shell<R>(&mut self, f: impl FnOnce(&mut Shell, &mut Window, &mut Context<Shell>) -> R) -> Step<R> {
        self.window_do(|shell, window, cx| shell.update(cx, |s, cx| f(s, window, cx)))
    }

    fn keys(&mut self, keys: &str) -> Step {
        for key in keys.split(' ') {
            let keystroke = Keystroke::parse_with_os(key, self.cx.update(|cx| cx.platform_info().os)).map_err(|e| e.to_string())?;
            self.window_do(|_, window, cx| {
                window.dispatch_keystroke(keystroke.clone(), cx);
                window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
            })?;
        }
        Ok(())
    }

    /// Types letter by letter through the system's text input.
    fn type_text(&mut self, text: &str) -> Step {
        for c in text.chars() {
            let key = if c == ' ' { "space".into() } else { c.to_string() };
            let keystroke = Keystroke { key, key_char: Some(c.to_string()), ..Default::default() };
            self.window_do(|_, window, cx| window.dispatch_keystroke(keystroke, cx))?;
        }
        Ok(())
    }

    async fn until(&mut self, what: &str, done: impl Fn(&Shell) -> bool) -> Step {
        for _ in 0..1200 {
            if self.shell(|s, _, _| done(s))? {
                return Ok(());
            }
            self.wait().await;
        }
        Err(format!("waited too long for {what}"))
    }

    async fn ask(&mut self, question: &str) -> Step {
        self.type_text(question)?;
        let written = self.shell(|s, _, cx| s.composer.read(cx).text().to_owned())?;
        check(written == question, (&written, question))?;
        self.keys("enter")?;
        self.until("the answer", |s| s.running.is_empty()).await
    }

    async fn first(&mut self) -> Step {
        let title = self.shell(|s, _, _| s.projects.is_empty() && s.open.is_none() && s.ledger.recovered() == 0)?;
        check(title, "a first start has no thread")?;
        let place = self.window_do(|_, window, cx| place::current(window, cx))?;
        check((place.width, place.height) == (FIRST_PLACE.width, FIRST_PLACE.height), &place)?;
        self.passed("start", "project")?;

        // The system's folder dialog cannot be answered by a program; this is what follows it.
        let project = self.folder.join("demo project");
        self.shell(|s, window, cx| s.add_folder(project, window, cx))?;
        check(self.shell(|s, _, _| s.error.is_none() && s.open.is_some() && s.projects.len() == 1 && s.projects[0].0.name == "demo project")?, "one project with one thread")?;
        self.passed("project", "hindi-answer")?;

        self.ask(HINDI).await?;
        let said = self.messages()?;
        check(said.len() == 2 && said[0].0 == HINDI && said[1].0.starts_with("यह टेस्ट जवाब है।") && said[1].1.as_deref() == Some("wide"), &said)?;
        self.passed("hindi-answer", "model-switch")?;

        // Focus the real model button directly (independent of preceding composer toolbar items),
        // then open the list and pick the second model with the keyboard.
        self.shell(|s, window, cx| window.focus(&s.model_focus, cx))?;
        self.keys("enter down enter")?;
        self.shell(|s, window, cx| window.focus(&s.composer.focus_handle(cx), cx))?;
        self.ask("And in English?").await?;
        let said = self.messages()?;
        check(said.len() == 4 && said[1].1.as_deref() == Some("wide") && said[3].1.as_deref() == Some("narrow"), &said)?;
        check(self.shell(|s, _, _| s.entries.iter().filter(|e| matches!(e.body, Body::ModelSwitched { .. })).count())? == 1, "one model switch in the thread")?;
        self.passed("model-switch", "search")?;

        self.keys("secondary-n")?;
        self.ask("An unrelated thread").await?;
        self.keys("secondary-f")?;
        self.type_text("टिप्पणी")?;
        check(self.shell(|s, _, _| s.hits.as_ref().map(Vec::len))? == Some(1), "one thread is found")?;
        self.keys("enter")?;
        check(self.messages()?.first().is_some_and(|m| m.0 == HINDI), "the thread that was found is open")?;
        self.keys("secondary-f escape")?;
        self.passed("search", "handover-popup")?;

        // Verify the drawn Popup::HandOver panel actually exists in the rendered dispatch tree
        // (context_stack contains "Popup" and MenuDown moves the selection), and Escape removes it.
        // Seeded purely in memory so ledger message counts stay unchanged for `second()`.
        self.shell(|s, window, cx| {
            s.thread_helpers = vec![ks_code_core::workers::Helper {
                id: "w-selftest".into(),
                title: "waiting".into(),
                task: String::new(),
                model: ModelRef::new("fake", "wide"),
                state: ks_code_core::workers::HelperState::Waiting,
                reset_at: None,
                handed_over_to: None,
                branch: None,
                base: None,
                head_sha: None,
                files: String::new(),
                applied: false,
                steps: Vec::new(),
                usage: None,
                tool: None,
                context: None,
                current_action: String::new(),
                started_at_ms: 0,
                ended_at_ms: None,
                report: String::new(),
                changed_stats: Vec::new(),
                redirects: Vec::new(),
                is_swarm: false,
            }];
            s.open_handover_picker(HandOverTarget::Helper("w-selftest".into()), window, cx);
        })?;
        let (popup_open, has_popup_context, has_options) = self.window_do(|shell, window, cx| {
            let s = shell.read(cx);
            let opts = s.choices(Popup::HandOver);
            let ctxs = window.context_stack();
            let in_tree = ctxs.iter().any(|c| c.contains("Popup"));
            (
                s.popup == Some((Popup::HandOver, 0))
                    && s.handover_target == Some(HandOverTarget::Helper("w-selftest".into())),
                in_tree,
                opts.iter().any(|(name, _)| name.contains("Test Narrow")),
            )
        })?;
        check(
            popup_open && has_popup_context && has_options,
            ("drawn Popup::HandOver must be in dispatch tree with model options", popup_open, has_popup_context, has_options),
        )?;
        self.keys("down")?;
        let moved = self.shell(|s, _, _| s.popup == Some((Popup::HandOver, 1)))?;
        check(moved, "MenuDown on drawn Popup::HandOver must advance selection from 0 to 1")?;
        self.keys("escape")?;
        let (closed, ctx_gone) = self.window_do(|shell, window, cx| {
            let s = shell.update(cx, |s, _| {
                s.thread_helpers.clear();
                s.popup.is_none() && s.handover_target.is_none()
            });
            let ctxs = window.context_stack();
            (s, !ctxs.iter().any(|c| c.contains("Popup")))
        })?;
        check(closed && ctx_gone, ("Escape must close drawn Popup::HandOver and clear handover_target", closed, ctx_gone))?;
        self.passed("handover-popup", "themes")?;

        self.keys("secondary-,")?;
        for (keys, theme, dark) in [("down enter", ThemeMode::Dark, true), ("up enter", ThemeMode::Light, false), ("down enter", ThemeMode::Dark, true)] {
            self.shell(|s, window, cx| s.open_popup(Popup::Theme, window, cx))?;
            self.keys(keys)?;
            let (now, colors) = self.shell(|s, _, cx| (s.settings.theme, cx.global::<Look>().colors))?;
            check(now == theme && colors == Colors::new(dark), now)?;
        }
        self.passed("themes", "languages")?;

        for (keys, language, title) in [("down enter", Language::Hindi, "सेटिंग्स"), ("up enter", Language::English, "Settings"), ("down enter", Language::Hindi, "सेटिंग्स")] {
            self.shell(|s, window, cx| s.open_popup(Popup::Language, window, cx))?;
            self.keys(keys)?;
            let now = self.shell(|s, _, cx| (s.language(), cx.global::<Look>().language.t("settings.title")))?;
            check(now == (language, title.into()), now)?;
        }
        self.keys("escape")?;
        self.passed("languages", "window-resized")?;

        self.resize().await?;
        self.until("the new size", |s| s.settings.window.as_ref().is_some_and(|w| (w.width, w.height) == RESIZED)).await?;
        self.passed("window-resized", "end")
    }

    #[cfg(not(windows))]
    async fn resize(&mut self) -> Step {
        self.window_do(|_, window, _| window.resize(gpui::size(px(RESIZED.0), px(RESIZED.1))))
    }

    /// Like a person with the mouse: from outside the app, and without giving it the focus. gpui's own
    /// `resize`, which the app never uses, calls `SetWindowPos` without `SWP_NOACTIVATE` and so takes
    /// the focus.
    // issue: CD-003
    #[cfg(windows)]
    async fn resize(&mut self) -> Step {
        use std::os::windows::process::CommandExt;
        /// A console program started by an app with a window gets a console window, in front.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let (now, scale) = self.window_do(|_, window, cx| (place::current(window, cx), window.scale_factor()))?;
        let more = |want: f32, have: f32| ((want - have) * scale).round() as i32;
        let script = resize_script(std::process::id(), more(RESIZED.0, now.width), more(RESIZED.1, now.height));
        let mut command = Command::new("powershell.exe");
        command.args(["-NoProfile", "-NonInteractive", "-Command", &script]).stdin(Stdio::null()).creation_flags(CREATE_NO_WINDOW);
        // The modules of a newer PowerShell this may have been started from do not load in this one.
        command.env_remove("PSModulePath");
        // Not on this thread: the window has to answer while it is resized.
        let done = self.cx.background_executor().spawn(async move { command.output() }).await.map_err(|e| format!("powershell: {e}"))?;
        check(done.status.success(), (done.status.code(), String::from_utf8_lossy(&done.stderr)))
    }

    async fn second(&mut self) -> Step {
        self.at = "restart-threads";
        let said = self.messages()?;
        check(said.len() == 4 && said[0].0 == HINDI, &said)?;
        check(self.shell(|s, _, _| (s.ledger.recovered(), s.projects.len(), s.projects[0].1.len()))? == (0, 1, 2), "two threads in one project")?;
        self.passed("restart-threads", "restart-look")?;

        let look = self.shell(|_, _, cx| *cx.global::<Look>())?;
        check(look.language == Language::Hindi && look.colors == Colors::new(true), look.language)?;
        self.passed("restart-look", "restart-window")?;

        let (saved, now) = self.window_do(|shell, window, cx| (shell.read(cx).settings.window.clone(), place::current(window, cx)))?;
        check(saved.as_ref() == Some(&now) && (now.width, now.height) == RESIZED, (&saved, &now))?;
        self.passed("restart-window", "one-copy")?;

        check(matches!(Locked::open(&self.folder), Ok(second) if second.has_owner()), "a second copy is refused")?;
        self.passed("one-copy", "end")
    }

    /// Stays in the middle of a long answer until it is killed.
    async fn crash(&mut self) -> Step {
        self.at = "crash-cut";
        self.type_text("/long")?;
        self.keys("enter")?;
        self.until("the beginning of the answer", |s| s.open_turn().is_some_and(|t| t.text.len() > 100)).await?;
        self.passed("crash-cut", "crash-cut")?;
        self.until("being killed", |_| false).await
    }

    async fn after(&mut self) -> Step {
        self.at = "cut-off-continued";
        let (recovered, last) = self.shell(|s, _, _| (s.ledger.recovered(), s.entries.last().map(|e| e.body.clone())))?;
        check(recovered == 1 && matches!(last, Some(Body::TurnEnded { outcome: TurnOutcome::Interrupted, .. })), (recovered, &last))?;
        let before = self.messages()?.len();
        self.shell(|s, window, cx| {
            s.continue_cut_off(window, cx);
            s.continue_cut_off(window, cx);
        })?;
        self.until("the answer goes on", |s| s.running.is_empty()).await?;
        check(self.messages()?.len() == before + 2 && !self.shell(|s, _, _| s.is_cut_off())?, "one question and one answer")?;
        self.passed("cut-off-continued", "crash-recovered")?;

        let before = self.messages()?.len();
        self.ask("once more").await?;
        let said = self.messages()?;
        check(said.len() == before + 2 && said[before].0 == "once more", &said)?;
        self.passed("crash-recovered", "end")
    }

    async fn away(&mut self) -> Step {
        self.at = "closed-goes-on";
        let before = self.messages()?.len();
        self.type_text("while I am away")?;
        self.keys("enter")?;
        let closed = self.shell(|s, window, cx| {
            s.settings.notices_off = true;
            s.close_window(window, cx)
        })?;
        check(!closed && self.shell(|s, _, _| !s.ended && s.background.is_some() && !s.running.is_empty())?, "it is away and works")?;
        self.until("the answer", |s| s.running.is_empty()).await?;
        check(self.messages()?.len() == before + 2, "the whole answer is there")?;
        self.passed("closed-goes-on", "closed-ends-itself")?;

        // As if it had been finished for long; the look that comes each second does the rest. The step is said
        // at the end itself: on Windows nothing of this runs any more afterwards.
        self.shell(|s, _, _| {
            s.updating.updater.quit = |cx| {
                println!("{OK}closed-ends-itself");
                cx.quit();
            };
            s.finished_long_ago();
        })?;
        for _ in 0..400 {
            self.wait().await;
        }
        Err("the app is still there".into())
    }

    async fn away_live(&mut self) -> Step {
        self.at = AWAY_LIVE;
        let project = self.folder.join("demo project");
        std::fs::create_dir_all(&project).map_err(|e| e.to_string())?;
        self.shell(|s, window, cx| s.add_folder(project, window, cx))?;
        let start = Instant::now();
        let (mut written, mut busy) = (0, true);
        for second in 0.. {
            if second == 0 || (second == 40 && std::env::var_os("KS_CODE_SELFTEST_ONCE").is_none()) {
                self.shell(|s, window, cx| s.begin("/long", &ModelRef::new("fake", "wide"), Mode::Quick, window, cx))?;
            }
            if second == 10 {
                let closed = self.shell(|s, window, cx| s.close_window(window, cx))?;
                println!("closed: {closed}");
            }
            // Only while something runs: how little the idle app needs is measured from outside.
            let speed = (second % 5 == 0 && busy).then(|| std::thread::spawn(speed));
            self.cx.background_executor().timer(Duration::from_secs(1)).await;
            if let Some(speed) = speed.and_then(|s| s.join().ok()) {
                println!("{second:3} s, {speed}");
            }
            // Without drawing the window: that would be most of what an idle app does.
            let window = self.window.ok_or("no window")?;
            let (all, runs, away, awake, active) = window
                .update(&mut self.cx, |s, window, _| {
                    let open = s.open_turn().map_or(0, |t| t.text.len());
                    (open, s.running.len(), s.background.is_some(), s.awake.is_some(), in_front(window))
                })
                .map_err(|e| e.to_string())?;
            println!("{second:3} s, really {:6.2} s: +{:4} letters, runs {runs}, away {away}, awake {awake}, in front {active}", start.elapsed().as_secs_f32(), all.saturating_sub(written));
            (written, busy) = (all, runs > 0);
        }
        Ok(())
    }

    async fn pane_live(&mut self) -> Step {
        self.at = PANE_LIVE;
        let project = self.folder.join("demo project");
        std::fs::create_dir_all(&project).map_err(|e| e.to_string())?;
        self.shell(|s, window, cx| {
            s.add_folder(project, window, cx);
            s.open_agents_pane(cx);
        })?;
        self.cx.background_executor().timer(Duration::from_secs(5)).await;
        println!("idle");
        self.cx.background_executor().timer(Duration::from_secs(30)).await;
        self.shell(|s, window, cx| s.begin("/long", &ModelRef::new("fake", "wide"), Mode::Quick, window, cx))?;
        println!("running");
        self.cx.background_executor().timer(Duration::from_secs(20)).await;
        let runs = self.shell(|s, _, _| s.running.len())?;
        println!("done, runs {runs}");
        Ok(())
    }

    /// The window that says why there are no conversations: its text, and whether it took the focus.
    fn trouble(&mut self) -> Option<(&'static str, bool)> {
        let window = self.cx.update(|cx| cx.windows().first().and_then(AnyWindowHandle::downcast::<Trouble>))?;
        window.update(&mut self.cx, |t, window, cx| (t.key, window.is_window_active() || cx.active_window().is_some())).ok()
    }

    /// Without its key the ledger is not opened, and the window says so. That the file stays the same is
    /// looked at from outside.
    async fn lost_key(&mut self) -> Step {
        self.at = LOST_KEY;
        for _ in 0..1200 {
            if let Some(shown) = self.trouble() {
                check(shown == ("error.key_missing", false), shown)?;
                println!("{OK}{LOST_KEY}");
                return Ok(());
            }
            self.wait().await;
        }
        Err("no window".into())
    }

    /// The messages of the open thread, with the model that wrote them.
    fn messages(&mut self) -> Step<Vec<(String, Option<String>)>> {
        self.shell(|s, _, _| {
            let message = |e: &Entry| match &e.body {
                Body::Message { text, model, .. } => Some((text.clone(), model.as_ref().map(|m| m.model.clone()))),
                _ => None,
            };
            s.entries.iter().filter_map(message).collect()
        })
    }
}

/// How long this takes now: a wait of 25 ms (the test model waits so between two words), a fixed amount of
/// computing here, and computing in a program that was started from here, as an agent is.
fn speed() -> String {
    let millis = |from: Instant| from.elapsed().as_secs_f32() * 1000.0;
    let from = Instant::now();
    (0..8).for_each(|_| std::thread::sleep(Duration::from_millis(25)));
    let wait = millis(from) / 8.0;
    let from = Instant::now();
    std::hint::black_box((0..40_000_000u64).fold(1u64, |a, n| std::hint::black_box(a.wrapping_mul(31).wrapping_add(n))));
    let here = millis(from);
    let from = Instant::now();
    let child = Command::new("/usr/bin/perl").args(["-e", "my $a = 1; for (1..1500000) { $a = ($a * 31 + $_) % 1000003 }"]).stdin(Stdio::null()).status();
    let child = if child.is_ok_and(|s| s.success()) { format!("{:.0} ms", millis(from)) } else { "not measured".into() };
    format!("a wait of 25 ms: {wait:.1} ms, computing here: {here:.0} ms, in a child: {child}")
}

/// Makes the window of a process larger by so many pixels of the display. The process itself has no
/// safe way to say `SWP_NOACTIVATE`.
#[cfg(any(windows, test))]
fn resize_script(process: u32, width: i32, height: i32) -> String {
    const SWP_NOMOVE: u32 = 0x2;
    const SWP_NOZORDER: u32 = 0x4;
    const SWP_NOACTIVATE: u32 = 0x10;
    const SWP_NOOWNERZORDER: u32 = 0x200;
    let flags = SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER;
    // -4 is "per monitor, version 2": without it Windows scales the numbers for PowerShell.
    format!(
        r#"$ErrorActionPreference = 'Stop'
try {{
  Add-Type -Namespace KsCode -Name Win -MemberDefinition '
    [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll", SetLastError = true)] public static extern bool GetWindowRect(IntPtr window, [Out] int[] rect);
    [DllImport("user32.dll", SetLastError = true)] public static extern bool SetWindowPos(IntPtr window, IntPtr after, int x, int y, int width, int height, uint flags);'
  [void][KsCode.Win]::SetThreadDpiAwarenessContext([IntPtr](-4))
  $window = (Get-Process -Id {process}).MainWindowHandle
  if ($window -eq [IntPtr]::Zero) {{ throw 'the app has no window' }}
  $rect = New-Object 'int[]' 4
  if (-not [KsCode.Win]::GetWindowRect($window, $rect)) {{ throw 'GetWindowRect failed' }}
  if (-not [KsCode.Win]::SetWindowPos($window, [IntPtr]::Zero, 0, 0, $rect[2] - $rect[0] + {width}, $rect[3] - $rect[1] + {height}, {flags})) {{ throw 'SetWindowPos failed' }}
}} catch {{ [Console]::Error.Write($_.Exception.Message); exit 1 }}"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resizing_from_outside_never_activates() {
        let script = resize_script(42, 60, -40);
        assert!(script.contains("-Id 42)") && script.contains("$rect[0] + 60,") && script.contains("$rect[1] + -40, 534)"), "{script}");
        assert_ne!(534 & 0x10, 0, "SWP_NOACTIVATE");
    }

    /// The steps of a run in which the parts say `lines` and then end, or the step that failed.
    fn run(steps: &[&str], lines: &[&str]) -> Result<(), String> {
        let mut report = Report::new("ks-code", "0.0.0").unwrap();
        let mut lines = lines.iter();
        take_steps(steps, || lines.next().map(|l| l.to_string()).ok_or(RecvTimeoutError::Disconnected), &mut report).map_err(|(step, reason)| format!("{step}: {reason}"))
    }

    // issue: CD-002
    #[test]
    fn a_part_passes_only_with_all_its_steps() {
        let steps = ["start", "project"];
        assert_eq!(run(&steps, &["ok start", "other output", "ok project"]), Ok(()));
        assert_eq!(run(&steps, &[]), Err("start: the app ended without this step".into()));
        assert_eq!(run(&steps, &["ok start"]), Err("project: the app ended without this step".into()));
        assert_eq!(run(&steps, &["ok project"]), Err("start: the app reported project instead".into()));
        assert_eq!(run(&steps, &["ok start", "ok project", "ok project"]), Err("part-end: the app reported project instead".into()));
        assert_eq!(run(&steps, &["no start no window: refused"]), Err("start: no window: refused".into()));
        assert_eq!(run(&[CUT], &["ok crash-cut"]), Ok(()));
        let mut report = Report::new("ks-code", "0.0.0").unwrap();
        assert_eq!(take_steps(&steps, || Err(RecvTimeoutError::Timeout), &mut report), Err(("start".into(), "the time is over".into())));
    }

    /// The list the runner checks and the steps the parts must report are the same.
    #[test]
    fn every_required_step_belongs_to_a_part() {
        let mut required: Vec<&str> = include_str!("../selftest-required.json").split('"').skip(1).step_by(2).collect();
        let mut reported: Vec<&str> = PARTS.iter().flat_map(|(_, steps)| *steps).copied().chain(WATCHED).collect();
        required.sort();
        reported.sort();
        assert_eq!(required, reported);
    }
}
