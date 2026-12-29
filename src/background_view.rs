//! The work goes on without the window (`specs/shell.md`, "Without the window"): closing hides it as long as
//! something runs, the app ends by itself afterwards, an update waits for the last answer, and a chat that was
//! cut off goes on with one click.

use super::*;

/// How long everything has to be finished before the app without a window ends.
pub(in crate::shell) const LEAVE_AFTER: Duration = Duration::from_secs(30);
/// How long everything has to be finished before a waiting update is installed: between two answers of a chain
/// or a review nothing runs for a moment.
pub(in crate::shell) const INSTALL_AFTER: Duration = Duration::from_secs(3);

/// The window was closed while something ran.
#[derive(Debug, Default)]
pub(in crate::shell) struct Background {
    /// The window has been out of front since then. Until that is so, "in front" is only the moment of closing.
    gone: bool,
    /// Since when nothing runs and nobody is waited for.
    idle_since: Option<Instant>,
}

#[cfg(test)]
thread_local!(static MINIMISED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

/// Whether the person has the window before them. "Active" alone does not say it: when Karya is the only open
/// window of Windows, it stays active while it is minimised.
pub(in crate::shell) fn in_front(window: &Window) -> bool {
    // gpui lets no test outside of it hide a window.
    #[cfg(test)]
    if MINIMISED.get() {
        return false;
    }
    window.is_window_active() && window.visibility().is_visible()
}

/// The window of a test cannot do either.
#[cfg(test)]
fn take_away(_: &Window, _: &mut App) {}

#[cfg(not(test))]
fn take_away(window: &Window, cx: &mut App) {
    if cfg!(target_os = "macos") {
        // The app stays in the Dock. Later: hiding tells the window at once that it is behind.
        cx.defer(|cx| cx.hide());
    } else {
        window.minimize_window();
    }
}

impl Shell {
    /// Whether something runs that ends with the app. The numbers for the question are in
    /// [`busy_for_quit`](Shell::busy_for_quit); this also knows work between two answers.
    pub(in crate::shell) fn works(&self) -> bool {
        self.busy_for_quit() != (0, 0)
            || !self.compact_running.is_empty()
            || !self.active_chains.is_empty()
            || self.peer_review.values().any(|r| r.machine.is_active() && !r.interrupted)
    }

    /// Whether something goes on without the person. An answer that waits for them lets the computer sleep.
    fn works_alone(&self) -> bool {
        self.running.values().any(|r| r.turn.asked().is_none())
            || self.busy_for_quit().1 > 0
            || !self.compact_running.is_empty()
            || self.active_chains.values().any(|c| c.checking)
    }

    /// The window's close button. True: it closes, and the app ends with it.
    pub(in crate::shell) fn close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.works() {
            return self.request_quit(cx);
        }
        // Closed once more while it is away, as from the task bar: then the person means the app.
        if self.background.is_some() {
            window.activate_window();
            return self.request_quit(cx);
        }
        self.go_to_background(window, cx);
        false
    }

    /// Takes the window away; what runs goes on.
    pub(in crate::shell) fn go_to_background(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.quit_prompt = None;
        // Nobody sees any more that it listens.
        self.end_dictation();
        let _ = self.message_queue.persist_now();
        self.save_settings();
        self.background = Some(Background { gone: !in_front(window), idle_since: None });
        self.stay_awake();
        let body = self.language().t("background.notice");
        crate::notice::notify_message(!self.settings.notices_off, false, crate::notice::DEFAULT_TITLE, &body);
        take_away(window, cx);
        cx.notify();
    }

    /// The window came to the front or went behind. Also asked every second: coming back is not always said.
    pub(in crate::shell) fn background_activation(&mut self, in_front: bool) {
        match &mut self.background {
            Some(b) if !in_front => b.gone = true,
            Some(b) if b.gone => self.background = None,
            _ => {}
        }
    }

    /// Every second.
    pub(in crate::shell) fn look_at_background(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.stay_awake();
        self.background_activation(in_front(window));
        self.install_when_finished(window, cx);
        if self.background.is_none() {
            return;
        }
        let waits_for_person = self.attention.total_count() > 0;
        // Without notices only the window itself can say it.
        if waits_for_person && self.settings.notices_off {
            self.background = None;
            window.activate_window();
            cx.activate(true);
            return;
        }
        let written = !self.composer.read(cx).text().trim().is_empty() || self.drafts.values().any(|d| !d.trim().is_empty());
        let finished = !self.works() && !waits_for_person && !written && self.updating.work.is_none();
        let Some(background) = &mut self.background else { return };
        if !finished {
            background.idle_since = None;
            return;
        }
        if background.idle_since.get_or_insert_with(Instant::now).elapsed() < LEAVE_AFTER {
            return;
        }
        self.background = None;
        self.end();
        cx.defer(self.updating.updater.quit);
    }

    #[cfg(any(test, feature = "ks-selftest"))]
    pub(in crate::shell) fn finished_long_ago(&mut self) {
        let before = Instant::now().checked_sub(LEAVE_AFTER);
        if let Some(b) = &mut self.background {
            b.idle_since = before;
        }
        self.updating.idle_since = before;
    }

    fn stay_awake(&mut self) {
        let wanted = self.works_alone() && !self.ended;
        // To measure what it is worth.
        #[cfg(feature = "ks-selftest")]
        let wanted = wanted && std::env::var_os("KS_CODE_SELFTEST_SLEEPY").is_none();
        if wanted != self.awake.is_some() {
            self.awake = if wanted { ks_code_cli::awake::Awake::start() } else { None };
        }
    }

    // ---- A chat that was cut off ----

    /// Goes on with the open chat whose last answer was cut off when the app ended.
    pub(in crate::shell) fn continue_cut_off(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_cut_off() {
            return;
        }
        let Some(model) = self.model() else { return };
        let question = self.language().t("turn.continue_question").to_string();
        self.begin(&question, &model, self.mode(), window, cx);
        cx.notify();
    }

    /// Whether the open chat ends with an answer that the end of the app cut off, and nothing runs in it.
    pub(in crate::shell) fn is_cut_off(&self) -> bool {
        self.open_turn().is_none()
            && self.open.as_ref().is_some_and(ks_code_core::deleted_store::allow_new_question)
            && self.model().is_some()
            && !self.elsewhere
            && matches!(self.entries.last().map(|e| &e.body), Some(Body::TurnEnded { outcome: TurnOutcome::Interrupted, .. }))
    }
}

#[cfg(test)]
#[path = "background_test.rs"]
mod background_test;
