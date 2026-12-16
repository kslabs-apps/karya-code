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

use gpui::{AnyWindowHandle, AsyncApp, KeyUpEvent, Keystroke, PlatformInput, QuitMode, WindowHandle, WindowingRequest, size};
use ks_utility::selftest::{Config, Report, Sandbox};

use super::*;
use crate::app::{self, Showing};
use crate::place::{Place, Shape};

const PART: &str = "KS_CODE_SELFTEST_PART";
const FOLDER: &str = "KS_CODE_SELFTEST_FOLDER";
/// Set to 1 by CI on Windows, where a window that was never shown has no place to come back to:
/// there it is shown, without taking the focus. Without this the self-test does not start on
/// Windows, so it never puts a window over someone's work.
const SHOW: &str = "KS_CODE_SELFTEST_SHOW";
/// What a part prints: `ok <step>`, or `no <step> <reason>`.
const OK: &str = "ok ";
const NO: &str = "no ";

const HINDI: &str = "क्षत्रिय और टिप्पणी कैसे लिखें?";
/// Where the window is before the first start. Small enough for any display the test may run on.
const FIRST_PLACE: Place = Place { display: None, x: 60.0, y: 70.0, width: 700.0, height: 500.0, shape: Shape::Window };
const RESIZED: (f32, f32) = (760.0, 540.0);

type Step<T = ()> = Result<T, String>;

/// None when nobody asked for the self-test; else the exit code.
pub fn run() -> Option<i32> {
    if let (Some(part), Some(folder)) = (std::env::var_os(PART), std::env::var_os(FOLDER)) {
        return Some(part_main(&part.to_string_lossy(), folder.into()));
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
    for part in ["first", "second", "crash", "after"] {
        let mut part = Part::start(part, &folder).map_err(|e| fail(part, &e))?;
        let before = saved();
        part.watch(report, end)?;
        // A window that grows or moves a little with every start would show here.
        if part.name == "second" && saved() != before {
            return Err(fail("restart-window", &format!("{before:?} became {:?}", saved())));
        }
    }
    step(report, "no-focus")?;
    sandbox.close().map_err(|e| fail("clean-up", &e))?;
    step(report, "clean-up")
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
    fn start(name: &'static str, folder: &Path) -> std::io::Result<Part> {
        let mut child = Command::new(std::env::current_exe()?).env(PART, name).env(FOLDER, folder).stdin(Stdio::null()).stdout(Stdio::piped()).spawn()?;
        let out = child.stdout.take().expect("stdout is piped");
        let (send, lines) = channel();
        std::thread::spawn(move || BufReader::new(out).lines().map_while(Result::ok).take_while(|l| send.send(l.clone()).is_ok()).count());
        Ok(Part { name, child, lines })
    }

    /// Takes the steps down until the part ends. The part `crash` is killed at its one step.
    fn watch(&mut self, report: &mut Report, end: Instant) -> Result<(), Failed> {
        let part = || format!("part-{}", self.name);
        loop {
            match self.lines.recv_timeout(end.saturating_duration_since(Instant::now())) {
                Ok(line) => {
                    if let Some(id) = line.strip_prefix(OK) {
                        step(report, id)?;
                        if self.name == "crash" {
                            return Ok(());
                        }
                    } else if let Some((id, reason)) = line.strip_prefix(NO).and_then(|l| l.split_once(' ')) {
                        return Err((id.into(), reason.into()));
                    }
                }
                Err(RecvTimeoutError::Timeout) => return Err((part(), "the time is over".into())),
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        match self.child.wait() {
            Ok(status) if status.success() => Ok(()),
            Ok(status) => Err((part(), format!("ended with {status}"))),
            Err(e) => Err((part(), e.to_string())),
        }
    }
}

// ---- One part: the app ----

fn part_main(part: &str, folder: PathBuf) -> i32 {
    let part = part.to_owned();
    // Headless is "no Dock icon, no menu bar, never in front" on macOS and nothing elsewhere; the
    // window is a real one in both cases, only never shown.
    gpui_platform::application().with_quit_mode(QuitMode::LastWindowClosed).with_windowing(WindowingRequest::Headless).run(move |cx| {
        app::start(Ok(folder.clone()), if may_show() { Showing::NotInFront } else { Showing::Hidden }, cx);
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
        self.window = Some(self.find_window().await?);
        match part {
            "first" => self.first().await,
            "second" => self.second().await,
            "crash" => self.crash().await,
            "after" => self.after().await,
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
        for _ in 0..200 {
            let found = self.cx.update(|cx| cx.windows().first().and_then(AnyWindowHandle::downcast::<Shell>));
            if let Some(window) = found {
                return Ok(window);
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

        // From the composer to the model button, and the second model of the list.
        self.keys("tab enter down enter")?;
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
        self.passed("search", "themes")?;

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

        self.window_do(|_, window, _| window.resize(size(px(RESIZED.0), px(RESIZED.1))))?;
        self.until("the new size", |s| s.settings.window.as_ref().is_some_and(|w| (w.width, w.height) == RESIZED)).await?;
        self.passed("window-resized", "end")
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

        let again = Ledger::open(&self.folder.join("ledger.db"));
        check(matches!(again, Err(ks_code_core::ledger::LedgerError::InUse)), "a second copy is refused")?;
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
        self.at = "crash-recovered";
        let (recovered, last) = self.shell(|s, _, _| (s.ledger.recovered(), s.entries.last().map(|e| e.body.clone())))?;
        check(recovered == 1 && matches!(last, Some(Body::TurnEnded { outcome: TurnOutcome::Interrupted, .. })), (recovered, &last))?;
        let before = self.messages()?.len();
        self.ask("once more").await?;
        let said = self.messages()?;
        check(said.len() == before + 2 && said[before].0 == "once more", &said)?;
        self.passed("crash-recovered", "end")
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
