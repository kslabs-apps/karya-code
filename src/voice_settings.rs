//! Dictation's page in Settings and its live waveform (1.3.0, `specs/karya-voice.md`). Everything new that dictation
//! shows is here, behind two entry points, so that a page of Settings that is laid out another way only calls them:
//!
//! - [`Shell::dictation_settings`]: the whole of Extensions → Dictation below its name, size and switch: the
//!   first-run card, the language, the model, the chime, the person's words, and export and import of them.
//! - [`wave`]: the 11 bars above the prompt field while it listens.
//!
//! Nothing here runs by itself: no timer, no reading at the app's start. The waveform moves only when a level comes
//! from the program, about ten times a second while it listens; the files are read only when the person asks.

use ks_code_cli::voice;
use ks_code_voice_wire::exchange::{self, Refused, Tally};
use ks_code_voice_wire::model::Model;
use ks_code_voice_wire::protocol::Language as Spoken;

use super::*;
use crate::extensions::{Kind, State};

/// Bars of the waveform.
pub(super) const BARS: usize = 11;
/// Their height in pixels, from silence to the loudest.
const LOW: f32 = 3.;
const HIGH: f32 = 18.;
/// The outer bars are lower, so that the bars look like a voice and not like a meter.
const SHAPE: [f32; BARS] = [0.45, 0.6, 0.72, 0.84, 0.94, 1.0, 0.94, 0.84, 0.72, 0.6, 0.45];

/// The last [`BARS`] levels, the newest at the right end.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Wave([u8; BARS]);

impl Wave {
    /// A level came: every bar moves one to the left.
    pub fn push(&mut self, percent: u8) {
        self.0.rotate_left(1);
        self.0[BARS - 1] = percent.min(100);
    }

    /// The height of each bar in pixels.
    pub fn heights(&self) -> [f32; BARS] {
        std::array::from_fn(|i| LOW + (HIGH - LOW) * f32::from(self.0[i]) / 100. * SHAPE[i])
    }
}

/// The waveform, drawn from what it holds: it changes only when a level comes.
pub(super) fn wave(wave: &Wave, l: Language, c: Colors) -> Stateful<Div> {
    div()
        .id("dictation-wave")
        .aria_label(l.t("voice.level"))
        .flex_none()
        .h(px(HIGH))
        .flex()
        .items_center()
        .gap(px(2.))
        .children(wave.heights().into_iter().map(|h| div().w(px(3.)).h(px(h)).rounded_full().bg(c.accent)))
}

/// In the order of the list.
pub(super) const VOICE_LANGUAGES: [Spoken; 6] = Spoken::ALL;

pub(super) fn voice_language(l: Language, language: Spoken) -> SharedString {
    l.t(match language {
        Spoken::Auto => "extensions.voice.auto",
        Spoken::English => "extensions.voice.english",
        Spoken::Hindi => "extensions.voice.hindi",
        Spoken::Hinglish => "extensions.voice.hinglish",
        Spoken::Sanskrit => "extensions.voice.sanskrit",
        Spoken::Any => "extensions.voice.any",
    })
}

pub(super) fn voice_model(l: Language, model: Model) -> SharedString {
    let key = match model {
        Model::Turbo => "extensions.voice.turbo",
        Model::Turbo8 => "extensions.voice.turbo8",
        Model::Small => "extensions.voice.small",
    };
    l.with(key, "size", &(model.file().bytes / 1_000_000).to_string())
}

/// For this computer, by the rule of [`Model::recommended`].
pub(super) fn recommended() -> Model {
    Model::recommended(std::thread::available_parallelism().map_or(1, |n| n.get()), cfg!(target_os = "macos"))
}

/// A file that was chosen for import, and what it would bring. Nothing is written before the person agrees.
pub(super) struct Pending {
    file: Vec<u8>,
    pub(super) tally: Tally,
}

/// What the page holds besides the settings.
#[derive(Default)]
pub(super) struct Page {
    pub(super) import: Option<Pending>,
}

/// How a file that is refused whole is named.
fn refused(l: Language, why: Refused) -> SharedString {
    match why {
        Refused::TooLarge => l.t("extensions.voice.import_large"),
        Refused::NotOurs => l.t("extensions.voice.import_not_ours"),
        Refused::Version(v) => l.with("extensions.voice.import_version", "version", &v.to_string()),
    }
}

fn tally_text(l: Language, t: Tally) -> SharedString {
    let text = l.t("extensions.voice.preview").replace("{new}", &t.new.to_string()).replace("{duplicates}", &t.duplicates.to_string()).replace("{invalid}", &t.invalid.to_string());
    let full = if t.full > 0 { format!(" {}", l.with("extensions.voice.preview_full", "full", &t.full.to_string())) } else { String::new() };
    SharedString::from(format!("{text}{full}"))
}

impl Shell {
    fn tell_voice_page(&mut self, said: SharedString, cx: &mut Context<Self>) {
        self.extensions.said = Some((Kind::Voice, said));
        cx.notify();
    }

    // ---- The first-run card ----

    /// Settings found a new install: the card is shown once, there and nowhere else.
    pub(super) fn voice_was_installed(&mut self) {
        self.settings.voice.first_run = true;
    }

    pub(super) fn close_voice_card(&mut self, cx: &mut Context<Self>) {
        self.settings.voice.first_run = false;
        self.save_settings();
        cx.notify();
    }

    fn use_recommended(&mut self, ready: bool, cx: &mut Context<Self>) {
        self.settings.voice.model = recommended();
        self.save_settings();
        if !ready {
            self.fetch_voice_model(cx);
        }
        cx.notify();
    }

    // ---- Export and import ----

    fn export_voice_words(&mut self, cx: &mut Context<Self>) {
        let Some(data) = self.data_folder() else { return };
        let l = self.language();
        let file = match voice::export_words(&self.ledger, &data) {
            Ok(file) => file,
            Err(_) => return self.tell_voice_page(l.t("extensions.voice.words_locked"), cx),
        };
        let home = std::env::home_dir().unwrap_or_default();
        let answer = cx.prompt_for_new_path(&home, Some(exchange::NAME));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = answer.await else { return };
            let written = cx.background_executor().spawn({
                let path = path.clone();
                async move {
                    ks_utility::atomic::write_atomic(&path, file.as_bytes())?;
                    #[cfg(unix)]
                    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
                    std::io::Result::Ok(())
                }
            });
            let written = written.await;
            let _ = this.update(cx, |this, cx| {
                let said = match written {
                    Ok(()) => l.with("extensions.voice.exported", "path", &path.display().to_string()),
                    Err(e) => l.with("error.save", "reason", &e.to_string()),
                };
                this.tell_voice_page(said, cx);
            });
        })
        .detach();
    }

    fn choose_voice_words(&mut self, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some(self.language().t("extensions.voice.import")) });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = answer.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let read = cx.background_executor().spawn(async move {
                use std::io::Read;
                let mut file = Vec::new();
                // One byte more than a file may have, to know that it has more.
                std::fs::File::open(&path)?.take(exchange::LARGEST as u64 + 1).read_to_end(&mut file)?;
                std::io::Result::Ok(file)
            });
            let read = read.await;
            let _ = this.update(cx, |this, cx| this.preview_voice_words(read, cx));
        })
        .detach();
    }

    /// Shows what the file would bring, and writes nothing.
    pub(super) fn preview_voice_words(&mut self, read: std::io::Result<Vec<u8>>, cx: &mut Context<Self>) {
        let l = self.language();
        self.dictation.page.import = None;
        let Some(data) = self.data_folder() else { return };
        let file = match read {
            Ok(file) => file,
            Err(e) => return self.tell_voice_page(l.with("extensions.voice.import_read", "reason", &e.to_string()), cx),
        };
        match voice::try_import(&self.ledger, &data, &file) {
            Err(_) => self.tell_voice_page(l.t("extensions.voice.words_locked"), cx),
            Ok(Err(why)) => self.tell_voice_page(refused(l, why), cx),
            Ok(Ok(tally)) => {
                self.extensions.said = None;
                self.dictation.page.import = Some(Pending { file, tally });
                cx.notify();
            }
        }
    }

    /// The person agreed: the dictionary is read again, the file taken in, and all kept encrypted at once.
    pub(super) fn import_voice_words(&mut self, cx: &mut Context<Self>) {
        let (Some(pending), Some(data)) = (self.dictation.page.import.take(), self.data_folder()) else { return };
        let l = self.language();
        // One that does not open is never written over; `import_words` refuses it too.
        let said = match voice::words(&self.ledger, &data).and_then(|_| voice::import_words(&self.ledger, &data, &pending.file)) {
            Err(_) if voice::words(&self.ledger, &data).is_err() => l.t("extensions.voice.words_locked"),
            Err(e) => l.with("error.save", "reason", &e.to_string()),
            Ok(Err(why)) => refused(l, why),
            Ok(Ok(tally)) => l.with("extensions.voice.imported", "new", &tally.new.to_string()),
        };
        self.read_own_words();
        self.tell_voice_page(said, cx);
    }

    // ---- Drawing ----

    /// Extensions → Dictation, below the card's name, size and switch, for an installed dictation. `free`: nothing
    /// else is being done on the page, so its buttons may be pressed.
    pub(super) fn dictation_settings(&self, body: Div, state: &State, free: bool, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let small = |id: &'static str, said: SharedString| div().text_size(px(13.)).text_color(c.subtle).child(text!(id = id, said));
        let line = |key: &'static str, control: Div| div().flex().items_center().justify_between().gap_4().child(div().flex_1().min_w_0().child(text!(id = key, l.t(key)))).child(control);
        let voice = self.settings.voice;
        let ready = state.models.contains(&voice.model);
        let card = voice.first_run;
        let chime = switch("voice-chime", l.t("extensions.voice.chime"), !voice.no_chime, c).on_click(cx.listener(|this, _, _, cx| {
            this.settings.voice.no_chime ^= true;
            this.save_settings();
            cx.notify();
        }));
        body.when(card, |d| d.child(self.voice_card(state, free, l, c, cx)))
            .child(line("extensions.voice.language", self.drop_down(Popup::VoiceLanguage, voice_language(l, voice.language), cx)))
            .when(voice.language == Spoken::Any, |d| d.child(small("voice-any", l.t("extensions.voice.any_note"))))
            .when(voice.language == Spoken::Sanskrit, |d| d.child(small("voice-sanskrit", l.t("extensions.voice.sanskrit_note"))))
            .child(line("extensions.voice.model", self.drop_down(Popup::VoiceModel, voice_model(l, voice.model), cx)))
            .child(small("voice-model-state", l.t(if ready { "extensions.voice.ready" } else { "extensions.voice.from" })))
            .when(free && !ready && !card, |d| d.child(div().flex().child(card_button("voice-fetch", l.t("extensions.voice.fetch"), c).on_click(cx.listener(|this, _, _, cx| this.fetch_voice_model(cx))))))
            .when(voice.is_on() && ready, |d| d.child(small("voice-how", l.t("extensions.voice.how"))))
            .child(line("extensions.voice.chime", div().child(chime)))
            .child(small("voice-chime-how", l.t("extensions.voice.chime_how")))
            // The card has the words field while it is shown; an element is drawn in one place only.
            .when(!card, |d| d.child(self.own_words(l, c, cx)))
            .child(self.voice_exchange(l, c, cx))
    }

    /// Once after install: the model for this computer, and the words, which may stay empty.
    fn voice_card(&self, state: &State, free: bool, l: Language, c: Colors, cx: &Context<Self>) -> Stateful<Div> {
        let small = |id: &'static str, said: SharedString| div().text_size(px(13.)).text_color(c.subtle).child(text!(id = id, said));
        let best = recommended();
        let ready = state.models.contains(&best);
        let chosen = self.settings.voice.model == best && ready;
        div()
            .id("voice-card")
            .role(Role::Group)
            .aria_label(l.t("extensions.voice.setup"))
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .rounded_md()
            .border_1()
            .border_color(c.border)
            .child(div().child(text!(id = "voice-card-title", l.t("extensions.voice.setup"))))
            .child(small("voice-card-model", l.with("extensions.voice.setup_model", "model", &voice_model(l, best))))
            .when(best == Model::Small, |d| d.child(small("voice-card-small", l.t("extensions.voice.setup_small"))))
            .when(free && !chosen, |d| d.child(div().flex().child(card_button("voice-card-use", l.t("extensions.voice.setup_use"), c).on_click(cx.listener(move |this, _, _, cx| this.use_recommended(ready, cx))))))
            .child(small("voice-card-words", l.t("extensions.voice.setup_words")))
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(self.voice_words.clone()))
                    .child(card_button("voice-words-add", l.t("extensions.voice.words_add"), c).on_click(cx.listener(|this, _, _, cx| this.add_voice_words(cx)))),
            )
            .child(div().flex().child(card_button("voice-card-done", l.t("extensions.voice.setup_done"), c).on_click(cx.listener(|this, _, _, cx| this.close_voice_card(cx)))))
    }

    /// Export, import, and the preview of an import with its two answers.
    fn voice_exchange(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let small = |id: &'static str, said: SharedString| div().text_size(px(13.)).text_color(c.subtle).child(text!(id = id, said));
        let pending = self.dictation.page.import.as_ref().map(|p| p.tally);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(small("voice-exchange-how", l.t("extensions.voice.exchange_how")))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(card_button("voice-export", l.t("extensions.voice.export"), c).on_click(cx.listener(|this, _, _, cx| this.export_voice_words(cx))))
                    .child(card_button("voice-import", l.t("extensions.voice.import"), c).on_click(cx.listener(|this, _, _, cx| this.choose_voice_words(cx)))),
            )
            .children(pending.map(|tally| {
                div()
                    .id("voice-preview")
                    .role(Role::Status)
                    .aria_label(tally_text(l, tally))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(text!(id = "voice-preview-text", tally_text(l, tally)))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .when(tally.new > 0, |d| d.child(card_button("voice-import-go", l.with("extensions.voice.import_go", "new", &tally.new.to_string()), c).on_click(cx.listener(|this, _, _, cx| this.import_voice_words(cx)))))
                            .child(card_button("voice-import-cancel", l.t("extensions.voice.import_cancel"), c).on_click(cx.listener(|this, _, _, cx| {
                                this.dictation.page.import = None;
                                cx.notify();
                            }))),
                    )
            }))
    }
}
