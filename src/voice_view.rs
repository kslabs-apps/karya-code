//! The window's part of dictation (`specs/karya-voice.md`): a button, a key, how loud it is, and the text in the field.
//! Nothing is started, read or loaded before the person asks for it, and nothing is ever sent by itself.

use std::collections::VecDeque;
use std::io;
use std::sync::Mutex;

use gpui::{Hsla, PathBuilder, canvas, point};
use ks_code_cli::voice;
use ks_code_voice_wire::client::Client;
use ks_code_voice_wire::model::{DETECTOR, Model};
use ks_code_voice_wire::protocol::{Command, Problem, Report, Why};
use ks_code_voice_wire::words::names;

use super::voice_settings::{Page, Wave, wave};
use super::*;

/// Kept for existing callers; inline mic sits beside the composer now (`Spec 42`).
#[allow(dead_code)]
pub(super) const MIC_ROOM: Pixels = px(36.);

/// The program holds the model in memory, so it ends when nobody has spoken for so long.
const RESTS: Duration = Duration::from_secs(300);
/// After so long with nothing louder than [`SOFT`] the line says that it is too quiet.
const QUIET: Duration = Duration::from_secs(4);
const SOFT: u8 = 20;
/// Messages whose names the engine is told to expect.
const MESSAGES: usize = 20;

pub(super) type Said = Box<dyn FnMut(Option<Report>) + Send>;
pub(super) type Tell = Box<dyn FnMut(&Command) -> io::Result<()> + Send>;
/// Starts the program. The tests have their own.
pub(super) type Start = Arc<dyn Fn(&Path, Said) -> io::Result<Tell> + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stage {
    Starting,
    /// The system asks the person whether it may listen; nothing is heard before the yes.
    Asking,
    Listening,
    /// It does not listen any more, and the rest of the text is on its way.
    Finishing,
}

struct Now {
    id: u64,
    /// Where the person began. The text goes there, also when another thread is open by then.
    thread: ThreadId,
    /// The names that were used there by then.
    names: Vec<String>,
    stage: Stage,
    /// How loud it is, and the loudest so far, in percent.
    level: (u8, u8),
    /// The last levels, for the waveform.
    wave: Wave,
    since: SystemTime,
}

#[derive(Default)]
pub(super) struct Dictation {
    tell: Option<Tell>,
    starting: bool,
    /// What the program was told to load, and whether it has.
    model: Option<(Model, bool)>,
    now: Option<Now>,
    said: Option<Notice>,
    last: u64,
    /// What was dictated into each thread and not sent yet. Never written down.
    heard: HashMap<String, String>,
    /// The words that the person added to the dictionary, as Settings shows them. None before they are read, or
    /// when the dictionary does not open.
    own: Option<Vec<String>>,
    /// Counts the programs, so that nothing of an ended one counts.
    program: u64,
    /// What the page in Settings holds besides the settings.
    pub page: Page,
    pub start: Option<Start>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Notice {
    NotThere,
    NoModel,
    Gone,
    Over(Why),
    Wrong(Problem),
}

impl Notice {
    fn text(self, l: Language) -> SharedString {
        l.t(match self {
            Notice::NotThere => "voice.not_there",
            Notice::NoModel | Notice::Wrong(Problem::NoModel | Problem::Model) => "voice.no_model",
            Notice::Over(Why::Limit) => "voice.limit",
            Notice::Over(_) => "voice.silence",
            Notice::Wrong(Problem::NotAllowed) => "voice.not_allowed",
            Notice::Wrong(Problem::NoMicrophone) => "voice.no_microphone",
            Notice::Wrong(Problem::Processor) => "voice.processor",
            Notice::Gone | Notice::Wrong(_) => "voice.failed",
        })
    }
}

/// Reports from the program's thread, until the window takes them.
#[derive(Default)]
struct Post {
    reports: VecDeque<Option<Report>>,
    waits: Option<Waker>,
}

fn start(program: &Path, said: Said) -> io::Result<Tell> {
    let mut client = Client::start(program, said)?;
    Ok(Box::new(move |command| client.tell(command)))
}

/// Where the page in Settings puts the program.
fn program(data: &Path) -> PathBuf {
    let folder = data.join("extensions").join("karya-voice");
    if cfg!(target_os = "macos") {
        folder.join(if cfg!(feature = "dev") { "Karya Voice DEV.app" } else { "Karya Voice.app" }).join("Contents/MacOS/karya-voice")
    } else {
        folder.join("karya-voice.exe")
    }
}

/// The text with what it needs to stand between these two.
fn between(before: &str, text: &str, after: &str) -> String {
    let front = if before.is_empty() || before.ends_with(char::is_whitespace) { "" } else { " " };
    let back = if after.starts_with(char::is_alphanumeric) { " " } else { "" };
    format!("{front}{text}{back}")
}

impl Shell {
    /// The button and the key: begins, or ends and keeps the text.
    pub(super) fn dictate(&mut self, _: &Dictate, window: &mut Window, cx: &mut Context<Self>) {
        match self.dictation.now.as_ref().map(|n| (n.id, n.stage)) {
            Some((id, Stage::Listening)) => {
                self.dictation.now.as_mut().expect("it is there").stage = Stage::Finishing;
                self.tell_voice(&Command::Stop { id });
            }
            Some((_, Stage::Starting | Stage::Asking)) => drop(self.cancel_dictation(cx)),
            Some((_, Stage::Finishing)) => {}
            None if self.settings.voice.is_on() && !self.voice_is_changing() && !self.settings_shown && !self.logs_page.shown && !self.providers.is_empty() => self.begin_dictation(window, cx),
            None => {}
        }
        cx.notify();
    }

    fn begin_dictation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(thread), Some(data)) = (self.open.as_ref().map(|t| t.id.clone()), self.data_folder()) else { return };
        self.dictation.said = None;
        let model = self.settings.voice.model;
        let models = voice::folder(&data).join("models");
        if [DETECTOR, model.file()].iter().any(|f| !std::fs::metadata(models.join(f.name)).is_ok_and(|m| m.len() == f.bytes)) {
            self.dictation.said = Some(Notice::NoModel);
            return;
        }
        self.dictation.last += 1;
        self.dictation.now = Some(Now { id: self.dictation.last, thread, names: self.words_here(), stage: Stage::Starting, level: (0, 0), wave: Wave::default(), since: SystemTime::now() });
        if self.dictation.tell.is_some() {
            return match self.dictation.model {
                Some((loaded, true)) if loaded == model => self.listen(),
                Some((loading, false)) if loading == model => {}
                _ => self.load_model(),
            };
        }
        if !std::mem::replace(&mut self.dictation.starting, true) {
            self.start_voice(&program(&data), window, cx);
        }
    }

    fn start_voice(&mut self, program: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let post: Arc<Mutex<Post>> = Arc::default();
        let (to, program) = (post.clone(), program.to_owned());
        let start = self.dictation.start.clone().unwrap_or_else(|| Arc::new(start));
        let said: Said = Box::new(move |report| {
            let Ok(mut post) = to.lock() else { return };
            post.reports.push_back(report);
            if let Some(waits) = post.waits.take() {
                waits.wake();
            }
        });
        self.dictation.program += 1;
        let number = self.dictation.program;
        let started = cx.background_executor().spawn(async move { if program.is_file() { start(&program, said).map_err(|_| Notice::Gone) } else { Err(Notice::NotThere) } });
        cx.spawn_in(window, async move |this, cx| {
            let started = started.await;
            let going_on = this.update(cx, |this, cx| {
                // The window ended it meanwhile.
                if this.dictation.program != number {
                    return false;
                }
                this.dictation.starting = false;
                cx.notify();
                match started {
                    Ok(tell) => {
                        this.dictation.tell = Some(tell);
                        this.load_model();
                        this.rest_voice(cx);
                        true
                    }
                    Err(why) => {
                        this.dictation.now = None;
                        this.dictation.said = Some(why);
                        false
                    }
                }
            });
            if !matches!(going_on, Ok(true)) {
                return;
            }
            loop {
                let report = std::future::poll_fn(|task| {
                    let Ok(mut post) = post.lock() else { return Poll::Ready(None) };
                    match post.reports.pop_front() {
                        Some(report) => Poll::Ready(report),
                        None => {
                            post.waits = Some(task.waker().clone());
                            Poll::Pending
                        }
                    }
                })
                .await;
                let last = report.is_none();
                let there = this.update_in(cx, |this, window, cx| {
                    let ours = this.dictation.program == number;
                    if ours {
                        this.voice_said(report, window, cx);
                    }
                    ours
                });
                if last || !matches!(there, Ok(true)) {
                    return;
                }
            }
        })
        .detach();
    }

    fn tell_voice(&mut self, command: &Command) {
        // When the program is gone, that is said by its last report.
        if let Some(tell) = &mut self.dictation.tell {
            let _ = tell(command);
        }
    }

    fn load_model(&mut self) {
        let Some(data) = self.data_folder() else { return };
        let model = self.settings.voice.model;
        let models = voice::folder(&data).join("models");
        self.dictation.model = Some((model, false));
        self.tell_voice(&Command::Load { model: models.join(model.file().name), detector: models.join(DETECTOR.name) });
    }

    fn listen(&mut self) {
        let Some((id, names)) = self.dictation.now.as_ref().filter(|n| n.stage == Stage::Starting).map(|n| (n.id, n.names.clone())) else { return };
        let words = self.data_folder().and_then(|data| voice::words(&self.ledger, &data).ok()).unwrap_or_default().prompt(&names);
        self.tell_voice(&Command::Start { id, language: self.settings.voice.language, words, chime: !self.settings.voice.no_chime });
    }

    /// The names that were used in the open thread, the latest first, and the project's.
    fn words_here(&self) -> Vec<String> {
        let messages = self.entries.iter().rev().filter_map(|e| if let Body::Message { text, .. } = &e.body { Some(text) } else { None });
        let mut all: Vec<String> = messages.take(MESSAGES).flat_map(|text| names(text)).collect();
        let project = self.open.as_ref().and_then(|t| self.projects.iter().find(|(p, _)| p.id == t.project)).map(|(p, _)| p.name.clone());
        all.extend(project);
        all
    }

    fn voice_said(&mut self, report: Option<Report>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(report) = report else {
            if self.dictation.now.is_some() {
                self.dictation.said = Some(Notice::Gone);
            }
            self.end_dictation();
            return cx.notify();
        };
        let ours = |now: &Option<Now>, id: u64| now.as_ref().is_some_and(|n| n.id == id);
        match report {
            Report::Ready => {
                if let Some((model, loaded)) = &mut self.dictation.model {
                    *loaded = true;
                    // The person chose another one while this one was loaded.
                    if *model == self.settings.voice.model { self.listen() } else { self.load_model() }
                }
            }
            Report::Asking { id } => {
                if let Some(now) = self.dictation.now.as_mut().filter(|n| n.id == id) {
                    now.stage = Stage::Asking;
                }
            }
            Report::Listening { id } => {
                if let Some(now) = self.dictation.now.as_mut().filter(|n| n.id == id) {
                    (now.stage, now.since) = (Stage::Listening, SystemTime::now());
                }
            }
            Report::Level { id, percent } => {
                if let Some(now) = self.dictation.now.as_mut().filter(|n| n.id == id) {
                    now.level = (percent, now.level.1.max(percent));
                    now.wave.push(percent);
                }
            }
            Report::Text { id, text } if ours(&self.dictation.now, id) => self.write_heard(&text, window, cx),
            Report::Done { id, why } if ours(&self.dictation.now, id) => {
                self.dictation.now = None;
                if matches!(why, Why::Silence | Why::Limit) {
                    self.dictation.said = Some(Notice::Over(why));
                }
                self.rest_voice(cx);
            }
            Report::Problem { id: Some(id), what } if ours(&self.dictation.now, id) => self.dictation.said = Some(Notice::Wrong(what)),
            Report::Problem { id: None, what } => {
                // It has no model then, and the next time begins anew.
                self.end_dictation();
                self.dictation.said = Some(Notice::Wrong(what));
            }
            _ => return,
        }
        cx.notify();
    }

    fn write_heard(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.dictation.now.as_ref().map(|n| n.thread.clone()) else { return };
        let mut words = self.data_folder().and_then(|data| voice::words(&self.ledger, &data).ok()).unwrap_or_default();
        let text = words.correct(text);
        let heard = self.dictation.heard.entry(thread.0.clone()).or_default();
        heard.push_str(&between(heard, &text, ""));
        if self.is_open(&thread) {
            self.composer.update(cx, |f, cx| {
                let (edit, at) = (f.edit(), f.edit().cursor());
                let text = between(&edit.text()[..at], &text, &edit.text()[at..]);
                f.insert(&text, window, cx);
            });
        } else {
            let draft = self.drafts.entry(thread.0).or_default();
            draft.push_str(&between(draft, &text, ""));
        }
    }

    /// A question was sent: what the person changed in the dictated words is learnt. Nothing of a private thread.
    pub(super) fn learn_words(&mut self, sent: &str, cx: &mut Context<Self>) {
        let Some((thread, private)) = self.open.as_ref().map(|t| (t.id.0.clone(), t.private)) else { return };
        let Some(heard) = self.dictation.heard.remove(&thread) else { return };
        if private || self.settings.voice.no_learning || !self.settings.voice.is_on() {
            return;
        }
        let Some(data) = self.data_folder() else { return };
        // A dictionary that does not open is never written over.
        if let Ok(mut words) = voice::words(&self.ledger, &data)
            && words.learn(&heard, sent) > 0
        {
            let kept = voice::keep_words(&self.ledger, &data, &words);
            if self.ok(kept).is_some() {
                self.connected_words(cx);
            }
        }
    }

    /// Escape. False when there is nothing to end or to close.
    pub(super) fn cancel_dictation(&mut self, cx: &mut Context<Self>) -> bool {
        let there = match self.dictation.now.take() {
            Some(now) => {
                self.tell_voice(&Command::Cancel { id: now.id });
                self.rest_voice(cx);
                true
            }
            None => self.dictation.said.take().is_some(),
        };
        if there {
            cx.notify();
        }
        there
    }

    /// Ends the program, so that its files can go. What is dictated and not sent stays.
    pub(super) fn end_dictation(&mut self) {
        let d = &mut self.dictation;
        (d.tell, d.now, d.model, d.starting) = (None, None, None, false);
        d.program += 1;
    }

    fn rest_voice(&mut self, cx: &mut Context<Self>) {
        let was = (self.dictation.program, self.dictation.last);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RESTS).await;
            let _ = this.update(cx, |this, _| {
                if this.dictation.now.is_none() && (this.dictation.program, this.dictation.last) == was {
                    this.end_dictation();
                }
            });
        })
        .detach();
    }

    /// For the pictures: dictation is on, and with `level` it listens, so loud, in the open thread.
    pub fn picture_dictation(&mut self, level: Option<u8>) {
        self.settings.voice.installed = true;
        self.settings.voice.off = false;
        let Some(level) = level else { return };
        let Some(thread) = self.open.as_ref().map(|t| t.id.clone()) else { return };
        self.dictation.last += 1;
        let mut wave = Wave::default();
        for n in 0..voice_settings::BARS {
            wave.push(level.saturating_sub(((n * 37) % 50) as u8));
        }
        self.dictation.now = Some(Now { id: self.dictation.last, thread, names: Vec::new(), stage: Stage::Listening, level: (level, level), wave, since: SystemTime::now() });
    }

    // ---- The person's own words ----

    /// For Settings: the words that the person added. Nothing of what was learnt is shown.
    pub(super) fn read_own_words(&mut self) {
        let Some(data) = self.data_folder().filter(|_| self.settings.voice.installed) else {
            self.dictation.own = None;
            return;
        };
        self.dictation.own = voice::words(&self.ledger, &data).ok().map(|w| w.own().into_iter().map(String::from).collect());
    }

    /// Changes the dictionary, which stays encrypted. One that does not open is never written over.
    fn change_words(&mut self, change: impl FnOnce(&mut ks_code_voice_wire::words::Words) -> Option<SharedString>, cx: &mut Context<Self>) -> bool {
        let Some(data) = self.data_folder() else { return false };
        let l = self.language();
        let said = match voice::words(&self.ledger, &data) {
            Err(_) => Some(l.t("extensions.voice.words_locked")),
            Ok(mut words) => {
                let said = change(&mut words);
                match voice::keep_words(&self.ledger, &data, &words) {
                    Ok(()) => {
                        self.connected_words(cx);
                        said
                    }
                    Err(e) => Some(l.with("error.save", "reason", &e.to_string())),
                }
            }
        };
        let done = said.is_none();
        self.extensions.said = said.map(|s| (crate::extensions::Kind::Voice, s));
        self.read_own_words();
        cx.notify();
        done
    }

    pub(super) fn add_voice_words(&mut self, cx: &mut Context<Self>) {
        let typed = self.voice_words.read(cx).text().to_owned();
        if typed.trim().is_empty() {
            return;
        }
        let l = self.language();
        let mut left = Vec::new();
        let kept = self.change_words(
            |words| {
                left = words.add_typed(&typed);
                (!left.is_empty()).then(|| l.with("extensions.voice.words_not", "words", &left.join(", ")))
            },
            cx,
        );
        // What was not taken stays in the field, to be put right.
        let rest = if kept || !left.is_empty() { left.join(", ") } else { typed };
        self.voice_words.update(cx, |f, cx| f.set(&rest, cx));
    }

    pub(super) fn remove_voice_word(&mut self, word: &str, cx: &mut Context<Self>) {
        self.change_words(
            |words| {
                words.remove_own(word);
                None
            },
            cx,
        );
    }

    /// Settings, Dictation: a field for words and names, and those that are there, each with a way to take it out.
    pub(super) fn own_words(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let own = self.dictation.own.clone().unwrap_or_default();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().child(text!(id = "voice-words-title", l.t("extensions.voice.words"))))
            .child(div().text_size(px(13.)).text_color(c.subtle).child(text!(id = "voice-words-how", l.t("extensions.voice.words_how"))))
            .child(
                div().flex().items_end().gap_2().child(div().flex_1().min_w_0().child(self.voice_words.clone())).child(
                    card_button("voice-words-add", l.t("extensions.voice.words_add"), c).on_click(cx.listener(|this, _, _, cx| this.add_voice_words(cx))),
                ),
            )
            .when(!own.is_empty(), |d| {
                d.child(div().id("voice-words-list").role(Role::List).aria_label(l.t("extensions.voice.words")).flex().flex_wrap().gap_2().children(own.into_iter().enumerate().map(|(n, word)| {
                    let label = l.with("extensions.voice.words_remove", "word", &word);
                    card_button(("voice-word", n), SharedString::from(format!("{word}  \u{d7}")), c).aria_label(label).on_click(cx.listener(move |this, _, _, cx| this.remove_voice_word(&word, cx)))
                })))
            })
    }

    // ---- Drawing ----

    /// The microphone that lies on the prompt field, at its right end, as in other chat apps: press to speak, press
    /// again to end and keep the text. While it listens it is filled and shows a square, which ends it.
    pub(super) fn mic_button(&self, l: Language, c: Colors, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let now = self.dictation.now.as_ref();
        if !self.settings.voice.is_on() && now.is_none() {
            return None;
        }
        let name = l.t(if now.is_some() { "voice.finish" } else { "voice.start" });
        let tip = SharedString::from(format!("{name}, Ctrl+Shift+Space"));
        let button = div()
            .id("dictate")
            .role(Role::Button)
            .aria_label(tip.clone())
            .tooltip(crate::icons::tooltip(tip, c))
            .focusable()
            .tab_stop(true)
            .flex_none()
            .size(px(30.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(7.))
            .border_1()
            .border_color(gpui::transparent_black())
            .cursor_pointer()
            .focus_visible(|s| s.border_color(c.accent).shadow(crate::icons::focus_ring(c.accent)))
            .on_click(cx.listener(|this, _, window, cx| {
                this.dictate(&Dictate, window, cx);
                this.focus_main(window, cx);
            }));
        Some(match now {
            Some(now) => button
                .bg(c.accent)
                .when(now.stage == Stage::Finishing, |b| b.opacity(0.6))
                .child(crate::icons::icon(crate::icons::Icon::Stop, 14.0, c.on_accent)),
            None => button
                .text_color(c.subtle)
                .hover(|s| s.bg(c.hairline).text_color(c.text))
                .child(crate::icons::icon(crate::icons::Icon::Mic, 16.0, c.subtle)),
        })
    }

    /// What it is doing, above the field.
    pub(super) fn dictation_line(&self, l: Language, c: Colors) -> Option<Stateful<Div>> {
        let now = self.dictation.now.as_ref();
        let said = match (now, self.dictation.said) {
            (Some(now), _) => l.t(match now.stage {
                Stage::Starting => "voice.starting",
                Stage::Asking => "voice.asking",
                Stage::Finishing => "voice.finishing",
                Stage::Listening if now.level.1 < SOFT && now.since.elapsed().is_ok_and(|d| d >= QUIET) => "voice.quiet",
                Stage::Listening => "voice.listening",
            }),
            (None, notice) => notice?.text(l),
        };
        let line = div().id("dictation").role(Role::Status).aria_label(said.clone()).flex().flex_wrap().items_center().gap_2().text_size(px(13.)).text_color(c.subtle);
        let line = line.child(div().min_w_0().child(text!(id = "dictation-text", said)));
        let level = now.filter(|n| n.stage == Stage::Listening).map(|n| n.wave);
        let not_allowed = now.is_none() && self.dictation.said == Some(Notice::Wrong(Problem::NotAllowed));
        Some(
            line.children(level.map(|w| wave(&w, l, c))).when(not_allowed, |d| {
                let page = if cfg!(windows) { "ms-settings:privacy-microphone" } else { "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone" };
                d.child(button("dictation-settings", l.t("voice.settings"), c).border_color(c.border).on_click(move |_, _, cx| cx.open_url(page)))
            }),
        )
    }
}

/// A microphone, drawn in lines of this colour: a capsule on a stand, 18 px square (a 24 px grid at 0.75).
#[allow(dead_code)]
fn mic(color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let s = bounds.size.width.min(bounds.size.height) / 24.;
            let at = |x: f32, y: f32| bounds.origin + point(s * x, s * y);
            let mut lines = PathBuilder::stroke(s * 2.);
            // The capsule: x 9 to 15, y 2 to 14, round at both ends.
            lines.move_to(at(9., 5.));
            lines.arc_to(point(s * 3., s * 3.), px(0.), false, true, at(15., 5.));
            lines.line_to(at(15., 11.));
            lines.arc_to(point(s * 3., s * 3.), px(0.), false, true, at(9., 11.));
            lines.close();
            // The bow under it, and the stand.
            lines.move_to(at(19., 10.));
            lines.line_to(at(19., 12.));
            lines.arc_to(point(s * 7., s * 7.), px(0.), false, true, at(5., 12.));
            lines.line_to(at(5., 10.));
            lines.move_to(at(12., 19.));
            lines.line_to(at(12., 22.));
            if let Ok(path) = lines.build() {
                window.paint_path(path, color);
            }
        },
    )
    .size(px(18.))
}

#[cfg(test)]
#[path = "voice_tests.rs"]
mod tests;
