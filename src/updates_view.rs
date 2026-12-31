//! The window's part of [updates](crate::updates): the section in Settings and the pop-up.


use super::*;
use crate::updates::{self, Answer, Net, Progress, Trouble};
use ks_code_core::ledger::Proof;
use ks_utility::app_update::install::Trust;
use ks_utility::app_update::{Platform, remove_installed_downloads};

/// What the updater works with. Tests have their own network, version and keys.
#[derive(Clone)]
pub struct Updater {
    pub net: Arc<dyn Net>,
    /// The version that counts; `0.0.0` never updates.
    pub version: &'static str,
    pub platform: Option<Platform>,
    pub trust: Trust,
    /// The folder of the downloaded installer, emptied before each.
    pub folder: PathBuf,
    /// Installs a verified update, and ends the app so that it can be replaced.
    pub install: fn(&updates::Verified, &Trust, Option<&Proof>) -> Result<updates::Handed, Trouble>,
    pub quit: fn(&mut App),
}

impl Updater {
    pub fn of_this_build(data: &std::path::Path) -> Updater {
        // A DEV image gets a release's version while it is being made; it is still no production app.
        let version = if cfg!(feature = "dev") { "0.0.0" } else { updates::VERSION };
        Updater { net: Arc::new(updates::Curl::new()), version, platform: Platform::current(), trust: updates::trust(), folder: data.join("updates"), install: updates::install, quit: |cx| cx.quit() }
    }
}

/// What the updater is doing, or how the last thing ended.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) enum Step {
    #[default]
    Idle,
    Checking,
    UpToDate,
    CouldNotCheck,
    DevBuild,
    Downloading,
    /// The app is being replaced, or the installer opened: nothing can stop that.
    Installing,
    Handed(&'static str),
    Failed(Trouble),
}

impl Step {
    /// The app ends in a moment: no way back, and nothing new begins.
    pub(super) fn is_final(&self) -> bool {
        matches!(self, Step::Installing | Step::Handed(_))
    }
}

pub(super) struct Updating {
    pub(super) updater: Updater,
    pub(super) step: Step,
    pub(super) popup: bool,
    /// A person pressed "Check for updates" while this check runs: its answer is said and shown.
    asked: bool,
    /// A check runs; `work` may also be a download that was stopped and is still ending.
    checking: bool,
    rolled_back: Option<String>,
    pub(super) progress: Arc<Progress>,
    /// "Not now", "Release notes" and "Install": Tab stays among them.
    buttons: [FocusHandle; 3],
    pub(super) work: Option<Task<()>>,
    /// Chosen: "Install when finished".
    pub(super) when_finished: bool,
    /// Since when nothing runs, while an update waits for that.
    pub(super) idle_since: Option<Instant>,
    ticks: Option<Task<()>>,
}

impl Updating {
    pub(super) fn new(updater: Updater, cx: &mut Context<Shell>) -> Updating {
        let buttons = std::array::from_fn(|_| cx.focus_handle());
        Updating { updater, step: Step::Idle, popup: false, asked: false, checking: false, rolled_back: None, progress: Arc::default(), buttons, work: None, when_finished: false, idle_since: None, ticks: None }
    }
}

impl Shell {
    fn version(&self) -> &'static str {
        self.updating.updater.version
    }

    /// The app was opened: one check if it is due, and an update that was put off until now.
    pub(super) fn updates_at_start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        remove_installed_downloads(&self.updating.updater.folder, self.version());
        if updates::is_dev_build(self.version()) {
            return;
        }
        self.updating.rolled_back = updates::rolled_back();
        if self.settings.updates.show_at_start && self.settings.updates.known(self.version()).is_some() {
            self.show_update(window, cx);
        } else if self.settings.updates.is_due(self.version(), SystemTime::now()) {
            self.look_for_updates(false, window, cx);
        }
    }

    /// The pop-up, unless an answer is being written: then at the next start.
    fn show_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let busy = self.works() || self.background.is_some();
        if self.settings.updates.show_at_start != busy {
            self.settings.updates.show_at_start = busy;
            self.save_settings();
        }
        if !busy {
            self.open_update(window, cx);
        }
    }

    fn open_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.updating.step.is_final() {
            return;
        }
        if self.popup.is_some() {
            self.close_popup(window, cx);
        }
        if self.updating.step != Step::Downloading {
            self.updating.step = Step::Idle;
        }
        // The person chooses anew.
        self.updating.when_finished = false;
        self.updating.popup = true;
        // Not "Install": Enter for something else must not start it.
        window.focus(&self.updating.buttons[0], cx);
        cx.notify();
    }

    /// `asked`: by the person, with "Check for updates".
    pub(super) fn look_for_updates(&mut self, asked: bool, window: &mut Window, cx: &mut Context<Self>) {
        if updates::is_dev_build(self.version()) {
            self.updating.step = Step::DevBuild;
            return cx.notify();
        }
        if self.updating.step == Step::Downloading || self.updating.step.is_final() {
            return;
        }
        if asked {
            // A check that is already running, also one the app started by itself, answers the person.
            self.updating.asked = true;
            self.updating.step = Step::Checking;
            self.take_saved_answer();
            cx.notify();
        }
        if self.updating.checking {
            return;
        }
        // A stopped download that is still ending is dropped: it changes nothing any more.
        self.updating.checking = true;
        let u = self.updating.updater.clone();
        let memory = self.settings.updates.clone();
        let check = cx.background_executor().spawn(async move { updates::check(&*u.net, &memory, u.version, u.platform, asked, SystemTime::now()) });
        self.updating.work = Some(cx.spawn_in(window, async move |this, cx| {
            let learned = check.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.updating.work = None;
                this.updating.checking = false;
                let asked = std::mem::take(&mut this.updating.asked);
                let answer = learned.answer;
                this.settings.updates.learn(learned);
                this.save_settings();
                if asked {
                    this.updating.step = match answer {
                        Answer::Available => Step::Idle,
                        Answer::UpToDate => Step::UpToDate,
                        Answer::CouldNotCheck => Step::CouldNotCheck,
                    };
                }
                match answer {
                    Answer::Available if asked => this.open_update(window, cx),
                    Answer::Available => this.show_update(window, cx),
                    _ => {}
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// What another window of the app learned since this one opened: the settings file is newer then. Without it a
    /// `304` would keep this window's older answer.
    fn take_saved_answer(&mut self) {
        let Some(path) = &self.settings_path else { return };
        let saved = Settings::load(path).updates;
        let mine = &mut self.settings.updates;
        if saved.last_success > mine.last_success {
            (mine.last_success, mine.found, mine.seen) = (saved.last_success, saved.found, saved.seen);
            mine.last_attempt = mine.last_attempt.max(saved.last_attempt);
        }
    }

    /// Closes the pop-up; a download in progress ends.
    pub(super) fn not_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.updating.step.is_final() {
            return;
        }
        self.updating.progress.stop();
        self.updating.popup = false;
        self.updating.when_finished = false;
        self.updating.step = Step::Idle;
        if self.settings.updates.show_at_start {
            self.settings.updates.show_at_start = false;
            self.save_settings();
        }
        self.focus_main(window, cx);
        cx.notify();
    }

    /// "Install when finished": the pop-up goes, and [`install_when_finished`](Self::install_when_finished) does it.
    pub(super) fn wait_with_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.updating.when_finished = true;
        self.updating.idle_since = None;
        self.updating.popup = false;
        self.focus_main(window, cx);
        cx.notify();
    }

    /// Whether installing now would cut something off, or lose a question that waits.
    fn holds_update(&self) -> bool {
        self.works() || self.waiting_questions() > 0
    }

    /// Every second: installs the update that waits once nothing has run for a moment.
    pub(super) fn install_when_finished(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.updating.when_finished || self.updating.work.is_some() {
            return;
        }
        // Nobody has just pressed a button here, so text that was not sent counts too.
        if self.holds_update() || self.unsent(cx) {
            self.updating.idle_since = None;
        } else if self.updating.idle_since.get_or_insert_with(Instant::now).elapsed() >= background_view::INSTALL_AFTER {
            self.updating.popup = true;
            self.install_update(false, window, cx);
        }
    }

    /// Downloads, checks and installs the update; the app then ends. `stop`: also when that cuts off answers.
    pub(super) fn install_update(&mut self, stop: bool, window: &mut Window, cx: &mut Context<Self>) {
        // A download that was stopped may still be ending; it finds out within a moment.
        if self.updating.step == Step::Downloading || self.updating.step.is_final() {
            return;
        }
        let Some(found) = self.settings.updates.known(self.version()).cloned() else { return };
        if !stop && self.holds_update() {
            return self.wait_with_update(window, cx);
        }
        self.updating.when_finished = false;
        let (u, progress) = (self.updating.updater.clone(), Arc::new(Progress::default()));
        let quit = u.quit;
        self.updating.progress = progress.clone();
        self.updating.step = Step::Downloading;
        // A check that still runs is dropped with its task below.
        (self.updating.checking, self.updating.asked) = (false, false);
        let now = progress.clone();
        let proof = self.ledger.proof().ok().flatten();
        let work = cx.background_executor().spawn(async move {
            updates::download(&*u.net, &found, &u.folder, &u.trust.public_keys, &progress).map(|update| (update, u, proof))
        });
        // The number moves while it runs.
        self.updating.ticks = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                let going_on = this.update(cx, |this, cx| {
                    cx.notify();
                    this.updating.step == Step::Downloading
                });
                if !matches!(going_on, Ok(true)) {
                    return;
                }
            }
        }));
        self.updating.work = Some(cx.spawn_in(window, async move |this, cx| {
            let result = match work.await {
                Ok((update, u, proof)) => {
                    // An answer that began during the download, as from the terminal, is not cut off either.
                    let goes_on = this.update_in(cx, |this, window, cx| {
                        // "Not now" as the last byte came.
                        if now.is_stopped() {
                            this.updating.work = None;
                            return false;
                        }
                        if !stop && this.holds_update() {
                            this.updating.step = Step::Idle;
                            this.wait_with_update(window, cx);
                            this.updating.work = None;
                            return false;
                        }
                        this.updating.step = Step::Installing;
                        cx.notify();
                        true
                    });
                    if !matches!(goes_on, Ok(true)) {
                        return;
                    }
                    cx.background_executor().spawn(async move { (u.install)(&update, &u.trust, proof.as_ref()) }).await
                }
                Err(why) => Err(why),
            };
            let _ = this.update(cx, |this, cx| {
                // This very task: it ends at its next wait, so nothing may follow here. A stopped download
                // leaves nothing behind either, or "Check for updates" would do nothing until the app restarts.
                this.updating.work = None;
                if now.is_stopped() && result.is_err() {
                    return;
                }
                cx.notify();
                match result {
                    Ok(handed) => {
                        this.updating.popup = true;
                        this.updating.step = Step::Handed(handed.said);
                        // The answers end and the thread is kept before the app is replaced.
                        this.end();
                        // A task of its own, which nothing can drop: the update waits for the app to end.
                        cx.spawn(async move |_, cx| {
                            if !handed.quit_after.is_zero() {
                                cx.background_executor().timer(handed.quit_after).await;
                            }
                            cx.update(quit);
                        })
                        .detach();
                    }
                    Err(why) => this.updating.step = Step::Failed(why),
                }
            });
        }));
        cx.notify();
    }

    /// Tab in the pop-up.
    pub(super) fn step_update_focus(&mut self, by: usize, window: &mut Window, cx: &mut Context<Self>) {
        let buttons = &self.updating.buttons;
        let at = buttons.iter().position(|b| b.is_focused(window)).map_or(0, |at| (at + by) % buttons.len());
        window.focus(&buttons[at], cx);
        cx.notify();
    }

    /// What the updater has to say now, for Settings and for the pop-up.
    pub(super) fn update_status(&self, l: Language) -> Option<SharedString> {
        let news = self.settings.updates.known(self.version());
        Some(match &self.updating.step {
            Step::Idle if self.updating.when_finished => l.t("update.waits"),
            Step::Idle => l.with("common.appUpdate.availableShort", "version", &news?.version),
            Step::Checking => l.t("common.appUpdate.checking"),
            Step::UpToDate => l.t("common.appUpdate.upToDateShort"),
            Step::CouldNotCheck => l.t("common.appUpdate.couldNotCheck"),
            Step::DevBuild => l.t("update.dev_build"),
            Step::Downloading => l.with("common.appUpdate.progress", "percent", &self.updating.progress.percent().to_string()),
            Step::Installing => l.with("common.appUpdate.installing", "app", APP_NAME),
            Step::Handed(said) => l.with(said, "app", APP_NAME),
            Step::Failed(Trouble::Stopped) => return None,
            Step::Failed(Trouble::Download(detail)) => l.with("common.appUpdate.downloadFailed", "detail", detail),
            Step::Failed(Trouble::Damaged) => l.t("common.appUpdate.damaged"),
            Step::Failed(Trouble::NotVerified) => l.t("common.appUpdate.refused"),
            Step::Failed(Trouble::Open(detail)) => l.with("common.appUpdate.openFailed", "detail", detail),
        })
    }

    pub(super) fn updates_section(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let automatic = self.settings.updates.automatic;
        let label = l.t("common.appUpdate.auto");
        let switch = switch("updates-automatic", label.clone(), automatic, c).on_click(cx.listener(|this, _, _, cx| {
            this.settings.updates.automatic = !this.settings.updates.automatic;
            this.settings.updates.show_at_start &= this.settings.updates.automatic;
            this.save_settings();
            cx.notify();
        }));
        let check = button("updates-check", l.t("common.appUpdate.checkButton"), c)
            .border_color(c.border)
            .on_click(cx.listener(|this, _, window, cx| this.look_for_updates(true, window, cx)));
        let show = self.settings.updates.known(self.version()).is_some();
        let status = self.update_status(l).map(|said| div().id("updates-status").role(Role::Status).aria_label(said.clone()).flex_1().min_w_0().child(said));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_6()
            .child(heading("updates-title", l.t("common.appUpdate.title")))
            .child(div().text_color(c.subtle).child(text!(l.with("common.appUpdate.version", "version", updates::VERSION))))
            .child(div().flex().items_center().justify_between().gap_4().child(div().flex_1().min_w_0().child(label)).child(switch))
            .child(div().text_size(px(13.)).text_color(c.subtle).child(text!(l.t("common.appUpdate.autoHint"))))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .child(check)
                    .when(show, |d| d.child(button("updates-show", l.t("common.appUpdate.install"), c).border_color(c.border).on_click(cx.listener(|this, _, window, cx| this.open_update(window, cx)))))
                    .children(status),
            )
            .children(self.updating.rolled_back.as_ref().map(|version| {
                let said = l.with("common.appUpdate.rolledBack", "version", version);
                div().flex().items_center().gap_3().child(div().id("updates-rolled-back").role(Role::Alert).aria_label(said.clone()).flex_1().min_w_0().child(said)).child(
                    button("updates-rolled-back-ok", l.t("common.appUpdate.dismiss"), c).border_color(c.border).on_click(cx.listener(|this, _, _, cx| {
                        ks_utility::app_update::confirm::clear_failed_update(crate::settings::APP_ID);
                        this.updating.rolled_back = None;
                        cx.notify();
                    })),
                )
            }))
    }

    pub(super) fn update_popup(&self, l: Language, c: Colors, cx: &Context<Self>) -> Option<AnyElement> {
        if !self.updating.popup {
            return None;
        }
        let found = self.settings.updates.known(self.version())?;
        let title = l.with("common.appUpdate.popupTitle", "version", &found.version);
        let step = &self.updating.step;
        let status = if *step == Step::Idle { None } else { self.update_status(l) };
        let notes = found.notes_url();
        let [not_now, release_notes, install] = &self.updating.buttons;
        let handed = step.is_final();
        let busy = *step == Step::Idle && self.holds_update();
        let body = div()
            .id("update-popup")
            .role(Role::Dialog)
            .aria_label(title.clone())
            .occlude()
            .w_full()
            .max_w(px(480.))
            .max_h_full()
            .overflow_y_scroll()
            .p_5()
            .flex()
            .flex_col()
            .gap_3()
            .rounded(px(12.))
            .border_1()
            .border_color(c.border)
            .bg(c.surface)
            .shadow_md()
            .child(heading("update-title", title))
            .when(!found.summary.is_empty(), |d| {
                d.child(div().text_color(c.subtle).child(text!(l.t("common.appUpdate.whatsNew"))))
                    .children(found.summary.iter().enumerate().map(|(n, line)| div().flex().gap_2().child("\u{2022}").child(div().flex_1().min_w_0().child(text!(id = ("update-news", n), line.clone())))))
            })
            .children(status.map(|said| div().id("update-status").role(Role::Status).aria_label(said.clone()).child(said)))
            .when(busy, |d| d.child(div().id("update-busy").role(Role::Status).child(text!(l.t("update.busy")))))
            .when(!handed, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .justify_end()
                        .gap_2()
                        .child(button("update-not-now", l.t("common.appUpdate.notNow"), c).track_focus(not_now).border_color(c.border).on_click(cx.listener(|this, _, window, cx| this.not_now(window, cx))))
                        .child(if busy {
                            button("update-stop", l.t("update.stop_and_install"), c).track_focus(release_notes).border_color(c.border).on_click(cx.listener(|this, _, window, cx| this.install_update(true, window, cx)))
                        } else {
                            button("update-notes", l.t("common.appUpdate.releaseNotes"), c).track_focus(release_notes).border_color(c.border).on_click(move |_, _, cx| cx.open_url(&notes))
                        })
                        .child(
                            primary("update-install", if busy { l.t("update.when_finished") } else { l.t("common.appUpdate.install") }, c)
                                .track_focus(install)
                                .on_click(cx.listener(|this, _, window, cx| this.install_update(false, window, cx))),
                        ),
                )
            });
        // Everything behind it waits.
        Some(div().id("update-shade").absolute().inset_0().occlude().flex().items_center().justify_center().p_6().bg(gpui::black().opacity(0.45)).child(body).into_any_element())
    }
}
