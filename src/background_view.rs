//! The work goes on without the window (`specs/shell.md`, "Without the window"): closing hides it as long as
//! something runs, the app ends by itself afterwards, an update waits for the last answer, and a chat that was
//! cut off goes on with one click.

use super::*;

/// How long everything has to be finished before the app without a window ends.
pub(in crate::shell) const LEAVE_AFTER: Duration = Duration::from_secs(30);
/// How long everything has to be finished before a waiting update is installed: between two answers of a chain
/// or a review nothing runs for a moment.
pub(in crate::shell) const INSTALL_AFTER: Duration = Duration::from_secs(3);
/// How long hiding may take. In front after that means that the person is there.
const HIDING: Duration = Duration::from_secs(2);

/// The window was closed while something ran.
#[derive(Debug)]
pub(in crate::shell) struct Background {
    since: Instant,
    /// The window has been out of front since then. Until that is so, "in front" is only the moment of closing.
    gone: bool,
    /// How many questions the person knew of when they left; the window does not come back for those.
    seen: usize,
    /// How many of the questions outside of the "needs you" list were said with a notice.
    told: usize,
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
            || self.side_work()
            // The app is being replaced.
            || self.updating.step == updates_view::Step::Installing
    }

    /// What runs beside the answers: the look at the changed files before a review, CodeSweep, an extension that
    /// is installed, and the person's own `!` commands.
    fn side_work(&self) -> bool {
        self.reviews_to_come > 0
            || !self.codesweep_runs.is_empty()
            || self.extensions.doing.is_some()
            || self.extensions.batch.is_some()
            || !self.running_own_command.is_empty()
    }

    /// Questions that are only kept in memory and not in the "needs you" list: may this provider get the text,
    /// may the project's rules be used.
    fn open_questions(&self) -> usize {
        usize::from(self.telling.is_some()) + self.background_consents.len() + self.rules_pending.len()
    }

    /// Every question that waits for the person.
    pub(in crate::shell) fn waiting_questions(&self) -> usize {
        self.attention.total_count() + self.open_questions()
    }

    /// Text that was written and not sent, or that waits in the queue and did not start by itself. No work: it
    /// must not hold up quitting, but nothing ends by itself over it.
    pub(in crate::shell) fn unsent(&self, cx: &App) -> bool {
        !self.composer.read(cx).text().trim().is_empty()
            || self.drafts.values().any(|d| !d.trim().is_empty())
            || self.message_queue.thread_ids().iter().any(|t| !self.unrestored_queue_threads.contains(t))
    }

    /// Whether something goes on without the person. An answer that waits for them lets the computer sleep.
    fn works_alone(&self) -> bool {
        self.running.values().any(|r| r.turn.asked().is_none())
            || self.busy_for_quit().1 > 0
            || !self.compact_running.is_empty()
            || self.active_chains.values().any(|c| c.checking)
            || self.side_work()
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
        self.background = Some(Background {
            since: Instant::now(),
            gone: !in_front(window),
            seen: self.waiting_questions(),
            told: self.open_questions(),
            idle_since: None,
        });
        // Windows does not say it when its only open window is minimised, and an answer may end at once.
        self.window_focused = false;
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
            // Also when the window could not be taken away.
            Some(b) if b.gone || b.since.elapsed() >= HIDING => self.background = None,
            _ => {}
        }
    }

    /// Shows the window again: the person asked for it, or something needs them.
    pub(in crate::shell) fn come_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // At once, not when the system says that it is in front.
        self.background = None;
        window.activate_window();
        cx.activate(true);
    }

    /// Every second.
    pub(in crate::shell) fn look_at_background(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.stay_awake();
        self.background_activation(in_front(window));
        self.install_when_finished(window, cx);
        let (waiting, open, works) = (self.waiting_questions(), self.open_questions(), self.works());
        let Some(background) = &mut self.background else { return };
        background.seen = background.seen.min(waiting);
        let news = waiting > background.seen;
        let say = open > std::mem::replace(&mut background.told, open);
        // Without notices only the window itself can say it.
        if self.settings.notices_off && waiting > 0 && (news || !works) {
            return self.come_back(window, cx);
        }
        if say {
            self.say_open_question(cx);
        }
        let finished = !works && waiting == 0 && !self.unsent(cx) && self.updating.work.is_none();
        let Some(background) = &mut self.background else { return };
        if !finished || !background.gone {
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

    /// The "needs you" list says its own; these questions are not in it.
    fn say_open_question(&mut self, cx: &mut Context<Self>) {
        self.unread_done = self.unread_done.saturating_add(1);
        self.refresh_needs_you_badge();
        self.sync_badge_title(cx);
        let thread = self.background_consents.keys().chain(self.rules_pending.keys()).next().cloned();
        let thread = thread.or_else(|| self.telling.as_ref().map(|t| t.thread.0.clone()));
        crate::notice::notify_message_for_thread(!self.settings.notices_off, false, crate::notice::DEFAULT_TITLE, crate::notice::NEEDS_YOU_BODY, thread.as_deref());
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
