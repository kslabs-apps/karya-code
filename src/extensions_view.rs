//! The window's part of [extensions](crate::extensions): one card for each on the page in Settings. What is on the
//! disk is read when that page is opened and after each change, beside the window, and never at the app's start.

use ks_code_voice::model::Model;

use super::servers_view::said as said_of_file;
use super::*;
use crate::extensions::{self, ACTIONS, Kind, Origin, Place, State, Trouble};
use crate::updates::{self, Progress};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Doing {
    /// With a number that goes up, and a button to stop it.
    Fetching,
    Short,
}

#[derive(Default)]
pub(super) struct ExtensionsPage {
    /// In the order of [`Kind::ALL`]. None until they were read.
    pub states: Option<Vec<State>>,
    pub doing: Option<(Kind, Doing)>,
    pub said: Option<(Kind, SharedString)>,
    progress: Arc<Progress>,
    /// The tests have their own.
    pub place: Option<Place>,
}

impl Shell {
    pub(super) fn place(&self) -> Option<Place> {
        self.extensions.place.clone().or_else(|| Some(Place::of_this_build(&self.data_folder()?)))
    }

    fn origin(&self, place: &Place) -> Origin {
        let u = &self.updating.updater;
        // A DEV build never takes what is released, and a released app has no way to an archive without a signature.
        let folder = cfg!(feature = "dev").then(|| place.data.join("archives"));
        Origin { net: u.net.clone(), version: u.version, public_keys: u.trust.public_keys.clone(), folder }
    }

    fn extension(&self, kind: Kind) -> Option<&State> {
        let at = Kind::ALL.iter().position(|k| *k == kind)?;
        self.extensions.states.as_ref()?.get(at)
    }

    /// Settings were opened.
    pub(super) fn look_at_extensions(&mut self, cx: &mut Context<Self>) {
        if self.extensions.doing.is_some() {
            return;
        }
        self.extensions.said = None;
        let Some(place) = self.place() else { return };
        let read = cx.background_executor().spawn(async move { Kind::ALL.map(|k| place.state(k)).to_vec() });
        cx.spawn(async move |this, cx| {
            let states = read.await;
            let _ = this.update(cx, |this, cx| {
                if this.extensions.doing.is_none() {
                    this.extensions.states = Some(states);
                    this.follow_voice();
                    this.read_own_words();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Does one thing at a time beside the window, and reads everything anew after it.
    fn with_extension(&mut self, kind: Kind, doing: Doing, job: impl FnOnce(&Place, &Origin, &Progress) -> Result<(), Trouble> + Send + 'static, done: impl FnOnce(&mut Shell) + 'static, cx: &mut Context<Self>) {
        let Some(place) = self.place().filter(|_| self.extensions.doing.is_none()) else { return };
        let (origin, progress) = (self.origin(&place), Arc::new(Progress::default()));
        self.extensions.progress = progress.clone();
        self.extensions.doing = Some((kind, doing));
        self.extensions.said = None;
        let work = cx.background_executor().spawn(async move {
            let result = job(&place, &origin, &progress);
            (result, Kind::ALL.map(|k| place.state(k)).to_vec())
        });
        cx.spawn(async move |this, cx| {
            let (result, states) = work.await;
            let _ = this.update(cx, |this, cx| {
                this.extensions.doing = None;
                this.extensions.states = Some(states);
                // Also when it failed: some steps may be done.
                this.follow_voice();
                match result {
                    Ok(()) => done(this),
                    Err(Trouble::Fetch(updates::Trouble::Stopped)) => {}
                    Err(why) => this.extensions.said = Some((kind, trouble(this.language(), &why))),
                }
                cx.notify();
            });
        })
        .detach();
        if doing == Doing::Fetching {
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_millis(250)).await;
                    let going_on = this.update(cx, |this, cx| {
                        cx.notify();
                        this.extensions.doing == Some((kind, doing))
                    });
                    if !matches!(going_on, Ok(true)) {
                        return;
                    }
                }
            })
            .detach();
        }
        cx.notify();
    }

    /// Its choices are in the app's settings and its program on the disk: the disk says whether it is installed.
    fn follow_voice(&mut self) {
        let there = self.extension(Kind::Voice).is_some_and(|s| s.version.is_some());
        if self.settings.voice.installed != there {
            // A new install takes the model of today, unless one is on the disk already: settings that were
            // written before name the model of their day without anybody choosing it.
            if there && self.extension(Kind::Voice).is_some_and(|s| s.models.is_empty()) {
                self.settings.voice.model = Model::default();
            }
            self.settings.voice.installed = there;
            // One that comes is off until the person turns it on.
            self.settings.voice.off |= there;
            self.save_settings();
        }
    }

    /// An answer may be using it. Its program cannot be taken away then.
    fn extension_is_used(&mut self, kind: Kind, cx: &mut Context<Self>) -> bool {
        let used = self.extension(kind).is_some_and(State::is_on) && (!self.running.is_empty() || self.elsewhere);
        if used {
            self.extensions.said = Some((kind, self.language().t("extensions.busy")));
            cx.notify();
        }
        used
    }

    /// Dictation runs by itself and not for an answer. Its program ends before its files change.
    fn let_go_of_voice(&mut self, kind: Kind) {
        if kind == Kind::Voice && self.extensions.doing.is_none() {
            self.end_dictation();
        }
    }

    /// Its files are changing: it cannot be started now.
    pub(super) fn voice_is_changing(&self) -> bool {
        self.extensions.doing.is_some_and(|(kind, _)| kind == Kind::Voice)
    }

    pub(super) fn install_extension(&mut self, kind: Kind, cx: &mut Context<Self>) {
        if self.extension_is_used(kind, cx) {
            return;
        }
        self.let_go_of_voice(kind);
        self.with_extension(kind, Doing::Fetching, move |place, origin, progress| place.install(kind, origin, progress), |_| {}, cx);
    }

    pub(super) fn uninstall_extension(&mut self, kind: Kind, cx: &mut Context<Self>) {
        if self.extension_is_used(kind, cx) {
            return;
        }
        self.let_go_of_voice(kind);
        let done = move |this: &mut Shell| {
            if kind == Kind::Voice {
                this.settings.voice = Default::default();
                this.save_settings();
            }
            let left = match kind {
                Kind::Browser => "extensions.browser.gone",
                Kind::Computer if cfg!(target_os = "macos") => "extensions.computer.gone",
                _ => return,
            };
            this.extensions.said = Some((kind, this.language().t(left)));
        };
        self.with_extension(kind, Doing::Short, move |place, _, _| place.uninstall(kind), done, cx);
    }

    pub(super) fn switch_extension(&mut self, kind: Kind, cx: &mut Context<Self>) {
        if kind == Kind::Voice {
            let has_model = self.extension(kind).is_some_and(|s| s.models.contains(&self.settings.voice.model));
            if self.settings.voice.off && !has_model {
                self.extensions.said = Some((kind, self.language().t("extensions.voice.no_model")));
            } else {
                self.settings.voice.off ^= true;
                self.let_go_of_voice(kind);
                self.save_settings();
            }
            return cx.notify();
        }
        let Some(seen) = self.extension(kind).filter(|s| s.version.is_some() && s.trouble.is_none()).map(|s| s.server.clone()) else { return };
        let language = if self.language() == Language::Hindi { "hi" } else { "en" };
        // The answer that is being written keeps it to its end; the next one counts.
        let was_on = seen.as_ref().is_some_and(|s| s.enabled);
        let later = was_on && !self.running.is_empty();
        let (tell, told) = std::sync::mpsc::channel();
        let done = move |this: &mut Shell| {
            if later {
                this.extensions.said = Some((kind, this.language().t("extensions.later")));
            } else if let Ok(permission) = told.try_recv() {
                this.extensions.said = Some((kind, permitted(this.language(), &permission)));
            }
        };
        let job = move |place: &Place, _: &Origin, _: &Progress| {
            // The person took its entry out of the file: it is written again, and this turns it on.
            let seen = seen.map_or_else(|| place.enter(kind), Ok)?;
            place.switch(kind, &seen, language)?;
            // It is on either way; what macOS still needs from the person is said at once.
            if cfg!(target_os = "macos") && kind == Kind::Computer && !was_on && let Ok(permission) = place.permission(&seen.args) {
                let _ = tell.send(permission);
            }
            Ok(())
        };
        self.with_extension(kind, Doing::Short, job, done, cx);
    }

    fn check_permission(&mut self, cx: &mut Context<Self>) {
        let Some(seen) = self.extension(Kind::Computer).and_then(|s| s.server.clone()) else { return };
        let (tell, told) = std::sync::mpsc::channel();
        let done = move |this: &mut Shell| this.extensions.said = told.try_recv().ok().map(|p| (Kind::Computer, permitted(this.language(), &p)));
        let job = move |place: &Place, _: &Origin, _: &Progress| place.permission(&seen.args).map(|p| drop(tell.send(p)));
        self.with_extension(Kind::Computer, Doing::Short, job, done, cx);
    }

    /// Other arguments for karya-computer.
    fn choose_for_computer(&mut self, change: impl FnOnce(&[String]) -> Vec<String>, cx: &mut Context<Self>) {
        let Some(seen) = self.extension(Kind::Computer).and_then(|s| s.server.clone()) else { return };
        let args = change(&seen.args);
        self.with_extension(Kind::Computer, Doing::Short, move |place, _, _| place.choose(&seen, &args), |_| {}, cx);
    }

    /// `app` is its whole entry, not what is shown of it.
    pub(super) fn take_app_off(&mut self, app: String, cx: &mut Context<Self>) {
        self.choose_for_computer(|args| extensions::without_app(args, &app), cx);
    }

    pub(super) fn grant_app(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(seen) = self.extension(Kind::Computer).and_then(|s| s.server.clone()) else { return };
        let job = move |place: &Place, _: &Origin, _: &Progress| place.choose(&seen, &extensions::with_app(&seen.args, &place.app_at(&path)?));
        self.with_extension(Kind::Computer, Doing::Short, job, |_| {}, cx);
    }

    fn pick_app(&mut self, cx: &mut Context<Self>) {
        // An app of the Mac is a folder that the system shows as a file.
        let answer = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some(self.language().t("extensions.computer.choose")) });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = answer.await else { return };
            let _ = this.update(cx, |this, cx| paths.into_iter().next().map(|path| this.grant_app(path, cx)));
        })
        .detach();
    }

    pub(super) fn fetch_voice_model(&mut self, cx: &mut Context<Self>) {
        let model = self.settings.voice.model;
        // Another model goes when the new one is there.
        self.let_go_of_voice(Kind::Voice);
        self.with_extension(Kind::Voice, Doing::Fetching, move |place, origin, progress| place.fetch_model(&*origin.net, model, progress), |_| {}, cx);
    }

    /// For the pictures: files that are not this computer's.
    pub fn set_extensions_place(&mut self, place: Place) {
        self.extensions.place = Some(place);
    }

    /// What is on the disk was read.
    pub fn extensions_ready(&self) -> bool {
        self.extensions.states.is_some() && self.extensions.doing.is_none()
    }

    // ---- Drawing ----

    /// A card for what this version offers, and for what is here in any case or was just done with it.
    fn has_card(&self, kind: Kind) -> bool {
        let here = self.extension(kind).is_some_and(|s| s.version.is_some() || s.left);
        let word = self.extensions.doing.is_some_and(|(k, _)| k == kind) || self.extensions.said.as_ref().is_some_and(|(k, _)| *k == kind);
        kind.is_offered() || here || word
    }

    /// What the section says of the cards that it has.
    pub(super) fn extensions_text(&self) -> &'static str {
        if Kind::ALL.into_iter().any(Kind::is_offered) {
            "extensions.text"
        } else if Kind::ALL.into_iter().any(|kind| self.has_card(kind)) {
            "extensions.text.installed"
        } else {
            "extensions.text.none"
        }
    }

    pub(super) fn extension_cards(&self, l: Language, c: Colors, cx: &Context<Self>) -> Vec<Div> {
        let Some(place) = self.place() else { return Vec::new() };
        Kind::ALL.into_iter().filter(|kind| self.has_card(*kind)).map(|kind| self.extension_card(kind, &place, l, c, cx)).collect()
    }

    fn extension_card(&self, kind: Kind, place: &Place, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let word = kind.word();
        let (name, about) = match kind {
            Kind::Browser => (l.t("extensions.browser"), l.t("extensions.browser.about")),
            Kind::Computer => (l.t("extensions.computer"), l.t("extensions.computer.about")),
            Kind::Voice => (l.t("extensions.voice"), l.t("extensions.voice.about")),
        };
        let id = |what: &str| ElementId::Name(format!("{word}-{what}").into());
        let small = |what: &str, said: SharedString| div().text_size(px(13.)).text_color(c.subtle).child(text!(id = id(what), said));
        // Three cards have the same words on their buttons: a screen reader also says whose they are.
        let act = |what: &str, key: &str| card_button(id(what), l.t(key), c).aria_label(SharedString::from(format!("{}: {name}", l.t(key))));
        let row = || div().flex().flex_wrap().items_center().gap_2();
        let state = self.extension(kind);
        let there = state.filter(|s| s.version.is_some());
        let on = match kind {
            Kind::Voice => self.settings.voice.is_on(),
            _ => state.is_some_and(State::is_on),
        };
        let left = state.is_some_and(|s| s.left);
        let free = self.extensions.doing.is_none();
        let doing = self.extensions.doing.filter(|(k, _)| *k == kind).map(|(_, doing)| doing);
        let switch_id = match kind {
            Kind::Browser => "extension-browser",
            Kind::Computer => "extension-computer",
            Kind::Voice => "extension-voice",
        };
        let title = div().flex().items_center().justify_between().gap_4().child(div().flex_1().min_w_0().child(text!(id = id("name"), name.clone()))).when(there.is_some_and(|s| s.trouble.is_none()), |d| {
            d.child(switch(switch_id, l.with("extensions.use", "name", &name), on, c).when(free, |d| d.on_click(cx.listener(move |this, _, _, cx| this.switch_extension(kind, cx)))))
        });
        let size = match there {
            Some(s) => l.with("extensions.there", "size", &format!("{:.1}", (s.bytes as f64 / 1e6).max(0.1))),
            None if !kind.is_offered() => l.t("extensions.error.not_there"),
            None => l.with(if kind == Kind::Voice { "extensions.voice.size" } else { "extensions.size" }, "size", &kind.about_mb().to_string()),
        };
        // Of another version than the app: the person decides when.
        let version = there.and_then(|s| s.version.clone()).filter(|v| v != self.updating.updater.version);
        let body = div().flex().flex_col().gap_2().pt_4().child(title).child(small("about", about)).child(small("size", size));
        // Before the person installs it.
        let body = body.when(kind == Kind::Browser && kind.is_offered() && !place.chrome.may_be_told(), |d| d.child(small("windows", l.t("extensions.browser.windows")).text_color(c.warning)));
        let body = body.when(left, |d| d.child(small("left", l.t("extensions.left"))));
        let body = body.children(state.and_then(|s| s.trouble.as_ref()).map(|why| small("trouble", trouble(l, why)).text_color(c.warning)));
        let body = match there {
            None => body,
            Some(_) if kind == Kind::Browser => self.browser_choices(body, place, state, l, c, cx),
            Some(s) if kind == Kind::Computer => self.computer_choices(body, s, on, free, l, c, cx),
            Some(s) => self.voice_choices(body, s, free, l, c, cx),
        };
        let body = body.children(version.as_ref().map(|v| small("version", l.with("extensions.version", "version", v))));
        let said = self.extensions.said.as_ref().filter(|(k, _)| *k == kind).map(|(_, said)| said.clone());
        let progress = doing.map(|d| if d == Doing::Fetching { l.with("extensions.fetching", "percent", &self.extensions.progress.percent().to_string()) } else { l.t("extensions.moment") });
        let buttons = row()
            .when(free && state.is_some() && there.is_none() && kind.is_offered(), |d| d.child(act("install", "extensions.install").on_click(cx.listener(move |this, _, _, cx| this.install_extension(kind, cx)))))
            .when(free && version.is_some() && kind.is_offered(), |d| d.child(act("update", "extensions.update").on_click(cx.listener(move |this, _, _, cx| this.install_extension(kind, cx)))))
            .when(free && (there.is_some() || left), |d| d.child(act("uninstall", "extensions.remove").on_click(cx.listener(move |this, _, _, cx| this.uninstall_extension(kind, cx)))))
            .when(doing == Some(Doing::Fetching), |d| d.child(act("stop", "extensions.stop").on_click(cx.listener(|this, _, _, _| this.extensions.progress.stop()))));
        body.child(buttons).children(said.or(progress).map(|said| div().id(id("said")).role(Role::Status).aria_label(said.clone()).child(text!(id = id("said-text"), said))))
    }

    fn browser_choices(&self, body: Div, place: &Place, state: Option<&State>, l: Language, c: Colors, _: &Context<Self>) -> Div {
        if !place.chrome.may_be_told() {
            return body; // Nothing that the person does in Chrome would help.
        }
        let small = |n: usize, said: SharedString| div().text_size(px(13.)).text_color(c.subtle).child(text!(id = ("browser-step", n), said));
        let folder = place.for_chrome();
        let path = folder.display().to_string();
        let steps = ["extensions.browser.step1", "extensions.browser.step2", "extensions.browser.step3", "extensions.browser.step4"];
        let steps = steps.into_iter().enumerate().map(|(n, key)| small(n + 1, l.t(key)));
        body.when(state.is_some_and(|s| !s.chrome), |d| d.child(small(0, l.t("extensions.browser.no_chrome")).text_color(c.warning)))
            .children(steps)
            .when(cfg!(feature = "dev") && cfg!(not(windows)), |d| d.child(small(9, l.with("extensions.browser.dev", "folder", &place.data.join("chrome-for-tests").display().to_string()))))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(card_button("browser-folder", l.t("extensions.browser.folder"), c).on_click(move |_, _, cx| cx.reveal_path(&folder)))
                    .child(card_button("browser-path", l.t("extensions.browser.path"), c).on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(path.clone())))),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn computer_choices(&self, body: Div, state: &State, on: bool, free: bool, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let Some(server) = &state.server else { return body };
        let small = |id: &'static str, said: SharedString| div().text_size(px(13.)).text_color(c.subtle).child(text!(id = id, said));
        let change = free && !on;
        let apps = extensions::granted(&server.args);
        let none = apps.is_empty();
        let lines = apps.into_iter().enumerate().map(|(n, app)| {
            let (whole, app) = (app.to_owned(), extensions::app_id(app));
            div().flex().items_center().justify_between().gap_4().child(div().flex_1().min_w_0().child(text!(id = ("computer-app-name", n), app_name(app))).child(div().text_size(px(13.)).text_color(c.subtle).child(text!(id = ("computer-app", n), SharedString::from(app.to_owned()))))).when(change, |d| {
                d.child(card_button(("computer-remove", n), l.t("extensions.computer.remove"), c).aria_label(l.with("extensions.computer.remove_app", "app", app)).on_click(cx.listener(move |this, _, _, cx| this.take_app_off(whole.clone(), cx))))
            })
        });
        let may = server.args.iter().any(|a| a == ACTIONS);
        let actions = switch("computer-actions", l.t("extensions.computer.actions"), may, c).when(change, |d| d.on_click(cx.listener(move |this, _, _, cx| this.choose_for_computer(move |args| extensions::with_actions(args, !may), cx))));
        body.child(small("computer-warning", l.t("extensions.computer.warning")))
            .when(none, |d| d.child(small("computer-none", l.t("extensions.computer.none"))))
            .children(lines)
            .child(div().flex().items_center().justify_between().gap_4().child(div().flex_1().min_w_0().child(l.t("extensions.computer.actions"))).child(actions))
            .when(on, |d| d.child(small("computer-first-off", l.t("extensions.computer.first_off"))))
            .when(change, |d| d.child(div().flex().child(card_button("computer-choose", l.t("extensions.computer.choose"), c).on_click(cx.listener(|this, _, _, cx| this.pick_app(cx))))))
            .when(cfg!(target_os = "macos"), |d| {
                let app = Kind::Computer.bundle().unwrap_or_default();
                d.child(small("computer-mac", l.with("extensions.computer.mac", "app", app))).child(small("computer-bypass", l.with("extensions.computer.bypass", "app", app))).child(
                    div().flex().flex_wrap().items_center().gap_2().when(free, |d| d.child(card_button("computer-check", l.t("extensions.computer.check"), c).on_click(cx.listener(|this, _, _, cx| this.check_permission(cx))))).child(card_button("computer-settings", l.t("extensions.computer.settings"), c).on_click(|_, _, cx| cx.open_url("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"))),
                )
            })
    }

    fn voice_choices(&self, body: Div, state: &State, free: bool, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let small = |id: &'static str, said: SharedString| div().text_size(px(13.)).text_color(c.subtle).child(text!(id = id, said));
        let line = |key: &'static str, control: Div| div().flex().items_center().justify_between().gap_4().child(div().flex_1().min_w_0().child(text!(id = key, l.t(key)))).child(control);
        let voice = self.settings.voice;
        let ready = state.models.contains(&voice.model);
        body.child(line("extensions.voice.language", self.drop_down(Popup::VoiceLanguage, voice_language(l, voice.language), cx)))
            .child(line("extensions.voice.model", self.drop_down(Popup::VoiceModel, voice_model(l, voice.model), cx)))
            .child(small("voice-model-state", l.t(if ready { "extensions.voice.ready" } else { "extensions.voice.from" })))
            .when(free && !ready, |d| d.child(div().flex().child(card_button("voice-fetch", l.t("extensions.voice.fetch"), c).on_click(cx.listener(|this, _, _, cx| this.fetch_voice_model(cx))))))
            .when(voice.is_on() && ready, |d| d.child(small("voice-how", l.t("extensions.voice.how"))))
            .child(self.own_words(l, c, cx))
    }
}

/// Its words stay in one line: a width that is rounded down would otherwise break Hindi words where there is room.
pub(super) fn card_button(id: impl Into<ElementId>, label: SharedString, c: Colors) -> Stateful<Div> {
    button(id, label, c).whitespace_nowrap().border_color(c.border)
}

pub(super) const VOICE_LANGUAGES: [ks_code_voice::protocol::Language; 4] = {
    use ks_code_voice::protocol::Language::*;
    [Auto, English, Hindi, Hinglish]
};

pub(super) fn voice_language(l: Language, language: ks_code_voice::protocol::Language) -> SharedString {
    use ks_code_voice::protocol::Language::*;
    l.t(match language {
        Auto => "extensions.voice.auto",
        English => "extensions.voice.english",
        Hindi => "extensions.voice.hindi",
        Hinglish => "extensions.voice.hinglish",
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

fn permitted(l: Language, permission: &extensions::Permission) -> SharedString {
    match permission.missing() {
        None => l.t("extensions.computer.not_allowed"),
        Some(apps) if apps.is_empty() => l.t("extensions.computer.allowed"),
        Some(apps) => l.with("extensions.computer.not_all", "apps", &apps.join(", ")),
    }
}

/// What a person calls it, from its id or path.
fn app_name(app: &str) -> SharedString {
    let last = if app.contains(['\\', '/']) { app.rsplit(['\\', '/']).next().unwrap_or(app).trim_end_matches(".exe") } else { app.rsplit('.').next().unwrap_or(app) };
    SharedString::from(last.to_owned())
}

/// In plain words. Only what the system itself said is repeated.
fn trouble(l: Language, why: &Trouble) -> SharedString {
    use updates::Trouble as Update;
    match why {
        Trouble::NotThere if cfg!(feature = "dev") => l.t("extensions.error.not_there_dev"),
        Trouble::NotThere => l.t("extensions.error.not_there"),
        Trouble::Fetch(Update::Download(_) | Update::Stopped) => l.t("extensions.error.download"),
        Trouble::Fetch(_) | Trouble::Archive(_) => l.t("extensions.error.refused"),
        Trouble::NoRoom(size) => l.with("extensions.error.no_room", "size", &size.to_string()),
        Trouble::DoesNotRun => l.t("extensions.error.does_not_run"),
        Trouble::File(wrong) => said_of_file(l, wrong),
        Trouble::Taken => l.t("extensions.error.taken"),
        Trouble::Changed => l.t("extensions.error.changed"),
        Trouble::Link(path) => l.with("extensions.error.link", "path", path),
        Trouble::Files(reason) => l.with("extensions.error.files", "reason", reason),
        Trouble::NoApp => l.t("extensions.computer.none"),
        Trouble::NotAnApp => l.t("extensions.error.no_app"),
        Trouble::Never => l.t("extensions.error.never"),
    }
}
