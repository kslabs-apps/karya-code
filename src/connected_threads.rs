//! The threads of the paired computers in the window (`specs/connected-computers.md`, "Live view" and "One
//! writer"; CD-165 to CD-168): in the sidebar, marked with the computer's name; open for reading only, with the
//! text that arrives while it answers there; Stop, "Continue here" and "Continue a copy here".
//!
//! Only what the person asks for writes into this ledger: [`Connected::continue_here`] and
//! [`Connected::copy_here`]. Nothing here has a timer of its own. The one look that waits for an answer to
//! "Continue here" is [`Shell::connected_look_later`], at the time [`Connected::next_look`] gives, and only while
//! a handover waits.

use std::time::Instant;

use ks_code_connected_wire::receipts::ReceiptState;
use ks_code_connected_wire::{Bytes32, Outcome, Refusal};
use ks_code_core::connected::{Connected, Notice};

use super::connected_view::{Handover, ThreadThere, Viewing};
use super::*;

/// The text of an answer that runs here goes to the other computers at most this often.
const LIVE_EVERY: Duration = Duration::from_millis(100);

fn refusal_key(why: Refusal) -> &'static str {
    match why {
        Refusal::Unknown => "connected.refusal.unknown",
        Refusal::NotHolder => "connected.refusal.not_holder",
        Refusal::Running => "connected.refusal.running",
        Refusal::Different => "connected.refusal.different",
        Refusal::Busy => "connected.refusal.busy",
    }
}

/// The name of a computer beside a thread: small, and cut short when it is long.
fn marker(name: SharedString, c: Colors) -> Div {
    div().flex_none().max_w(px(96.)).truncate().text_size(px(12.)).text_color(c.subtle).child(name)
}

impl Shell {
    fn sync(&self) -> Option<&Connected> {
        self.connected.running.runner.as_ref()?.sync.as_ref()
    }

    /// The name of a paired computer; "another computer" for one that is not paired any more.
    pub(super) fn computer_name(&self, key: &Bytes32) -> SharedString {
        let paired = self.connected.computers.iter().find(|p| p.key == *key).map(|p| p.name.clone());
        let kept = || self.connected.running.runner.as_ref()?.kept.computers.iter().find(|c| c.key == *key).map(|c| SharedString::from(c.name.clone()));
        paired.or_else(kept).unwrap_or_else(|| self.language().t("connected.thread.another"))
    }

    /// Reads the other computers' threads again, and which of this ledger's are written elsewhere now.
    pub(super) fn read_threads_there(&mut self) {
        self.connected.threads = self.connected.running.runner.as_ref().map(|r| r.threads(&self.ledger)).unwrap_or_default();
        self.read_elsewhere();
    }

    pub(super) fn read_elsewhere(&mut self) {
        self.connected.elsewhere = self.ledger.written_elsewhere().map(|w| w.into_iter().collect()).unwrap_or_default();
    }

    /// The threads of the other computers whose project there has this name.
    pub(super) fn threads_there_in<'a>(&'a self, project: &'a str) -> impl Iterator<Item = &'a ThreadThere> + 'a {
        self.connected.threads.iter().filter(move |t| t.project == project)
    }

    /// The sidebar's rows for threads of other computers.
    pub(super) fn there_rows<'a>(&self, threads: impl Iterator<Item = &'a ThreadThere>, l: Language, c: Colors, cx: &Context<Self>) -> Vec<AnyElement> {
        let open = self.connected.viewing.as_ref().map(|v| &v.thread.id);
        threads
            .map(|t| {
                let (peer, id, title) = (t.peer, t.thread.id.clone(), self.title_of(&t.thread.title));
                let label = l.with("connected.thread.on", "title", &title).replace("{name}", &t.computer);
                let answering = self.sync().is_some_and(|s| s.is_answering(peer, &id));
                row(ElementId::Name(format!("there-{}", id.as_str()).into()), label.into(), open == Some(&t.thread.id), c)
                    .on_click(cx.listener(move |this, _, window, cx| this.show_there(Some(peer), &id, window, cx)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().min_w_0().truncate().child(title))
                            .when(answering, |d| d.child(div().flex_none().size(px(8.)).rounded_full().bg(c.accent)))
                            .child(marker(t.computer.clone(), c)),
                    )
                    .into_any_element()
            })
            .collect()
    }

    /// The other computers' threads whose project has no project of the same name here, under their project's name.
    pub(super) fn there_groups(&self, l: Language, c: Colors, cx: &Context<Self>) -> Vec<AnyElement> {
        let mut names: Vec<&str> = self.connected.threads.iter().map(|t| t.project.as_str()).filter(|name| !self.projects.iter().any(|(p, _)| p.name == *name)).collect();
        names.sort_unstable();
        names.dedup();
        let mut rows = Vec::new();
        for (n, name) in names.into_iter().enumerate() {
            let heading = SharedString::from(name.to_owned());
            rows.push(div().id(("there-project", n)).role(Role::Heading).aria_label(heading.clone()).pt_2().pl_3().truncate().text_size(px(13.)).text_color(c.subtle).child(heading).into_any_element());
            rows.extend(self.there_rows(self.threads_there_in(name), l, c, cx));
        }
        rows
    }

    /// The name beside a thread of this ledger that another computer writes in now.
    pub(super) fn elsewhere_marker(&self, thread: &ThreadId, c: Colors) -> Option<(SharedString, Div)> {
        let name = self.computer_name(self.connected.elsewhere.get(thread)?);
        Some((name.clone(), marker(name, c)))
    }

    // ---- A thread that is open for reading only ----

    /// Opens a thread that another computer writes in: from `copy`, the copy of that computer, or from this
    /// ledger.
    pub(super) fn show_there(&mut self, copy: Option<Bytes32>, id: &ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        if self.open_there(copy, id, cx) {
            self.set_title(window);
            self.focus_main(window, cx);
        }
        cx.notify();
    }

    /// What is shown of it: the thread, its entries and the name of its project. Never a private thread of a copy.
    fn read_there(&self, copy: Option<Bytes32>, id: &ThreadId) -> Option<(Thread, Vec<Entry>, String)> {
        let ledger = match copy {
            Some(peer) => self.sync()?.copy_of(peer)?,
            None => &self.ledger,
        };
        let thread = ledger.thread(id).ok()??;
        if thread.private && copy.is_some() {
            return None;
        }
        let project = ledger.projects().ok()?.into_iter().find(|p| p.id == thread.project).map(|p| p.name).unwrap_or_default();
        let entries = ledger.entries(id).ok()?;
        Some((thread, entries, project))
    }

    /// Whether the copy of `peer` has the thread.
    pub(super) fn has_copy(&self, peer: Bytes32, id: &ThreadId) -> bool {
        self.sync().and_then(|s| s.copy_of(peer)).is_some_and(|l| l.thread(id).is_ok_and(|t| t.is_some_and(|t| !t.private)))
    }

    /// The same without a window. False when there is nothing to show.
    pub(super) fn open_there(&mut self, copy: Option<Bytes32>, id: &ThreadId, cx: &mut Context<Self>) -> bool {
        let Some((thread, _, project)) = self.read_there(copy, id) else { return false };
        if let Some(before) = &self.open {
            let draft = self.composer.read(cx).text().to_owned();
            self.drafts.insert(before.id.0.clone(), draft);
        }
        if self.connected.handover.as_ref().is_some_and(|(_, t, _)| t != id) {
            self.connected.handover = None;
        }
        self.connected.stop_first = false;
        self.open = None;
        self.sync_btw_owner(cx);
        self.parent = None;
        self.entries.clear();
        self.list.reset(0);
        self.connected.viewing = Some(Viewing { copy, thread, project });
        if let Some(peer) = copy
            && let Some(sync) = self.connected.running.runner.as_mut().and_then(|r| r.sync.as_mut())
        {
            sync.prefer_thread(peer, Some(id.clone()));
        }
        self.reload_there();
        self.list.set_follow_mode(FollowMode::Tail);
        self.list.scroll_to_end();
        self.settings_shown = false;
        self.logs_page.shown = false;
        self.files.preview = None;
        self.popup = None;
        true
    }

    /// Reads the open thread of another computer again: something came, or its live text changed.
    pub(super) fn reload_there(&mut self) {
        let Some(viewing) = self.connected.viewing.clone() else { return };
        match self.read_there(viewing.copy, &viewing.thread.id) {
            Some((thread, entries, project)) => {
                let same = self.entries.iter().zip(&entries).take_while(|(a, b)| a == b).count();
                self.entries = entries;
                self.connected.viewing = Some(Viewing { copy: viewing.copy, thread, project });
                let rows = self.rows();
                self.list.splice(same..self.list.item_count(), rows - same);
                self.list.remeasure_items(self.entries.len()..rows);
            }
            // Not in the copy any more: what this ledger has of it, if anything.
            None if viewing.copy.is_some() && self.ledger.thread(&viewing.thread.id).is_ok_and(|t| t.is_some()) => {
                self.connected.viewing = Some(Viewing { copy: None, ..viewing });
                self.reload_there();
            }
            None => self.close_there(),
        }
    }

    pub(super) fn close_there(&mut self) {
        self.connected.viewing = None;
        self.connected.handover = None;
        self.connected.stop_first = false;
        self.entries.clear();
        self.list.reset(0);
    }

    /// The text that arrives there while it answers.
    pub(super) fn live_there(&self) -> Option<&str> {
        let viewing = self.connected.viewing.as_ref()?;
        self.sync()?.live_of(viewing.copy?, &viewing.thread.id)
    }

    /// The computer that writes in the open thread of another computer.
    pub(super) fn holder_there(&self) -> Option<Bytes32> {
        let viewing = self.connected.viewing.as_ref()?;
        let id = &viewing.thread.id;
        let offered = viewing.copy.and_then(|peer| self.sync()?.lease_of(peer, id)).map(|l| l.holder);
        offered.or_else(|| self.connected.elsewhere.get(id).copied()).or(viewing.copy)
    }

    fn answering_there(&self) -> bool {
        let Some(viewing) = &self.connected.viewing else { return false };
        viewing.copy.is_some_and(|peer| self.sync().is_some_and(|s| s.is_answering(peer, &viewing.thread.id)))
    }

    /// The computer is connected and offers the thread now, and nobody else has it: "Continue here" can ask it.
    fn can_continue_there(&self) -> bool {
        let (Some(viewing), Some(runner)) = (&self.connected.viewing, &self.connected.running.runner) else { return false };
        let Some(peer) = viewing.copy.filter(|p| runner.is_online(p)) else { return false };
        let Some(lease) = runner.sync.as_ref().and_then(|s| s.lease_of(peer, &viewing.thread.id)) else { return false };
        // Held there, or given to this computer and not taken yet; not a third computer's.
        lease.holder == peer || !runner.kept.computers.iter().any(|c| c.key == lease.holder)
    }

    fn handover_here(&self) -> Option<Handover> {
        let viewing = self.connected.viewing.as_ref()?;
        self.connected.handover.as_ref().filter(|(_, t, _)| *t == viewing.thread.id).map(|(_, _, h)| *h)
    }

    /// "Continue a copy here": for a thread whose computer is off or gone, and after a handover was refused.
    fn can_copy_there(&self) -> bool {
        match self.handover_here() {
            Some(Handover::Stopping | Handover::Waiting) => false,
            Some(Handover::Refused(_)) => true,
            None => !self.can_continue_there(),
        }
    }

    /// The project here for a thread of another computer: the one with the same name, or a new one without a
    /// folder, as a project's folder is never synced. None when this window may not write now.
    fn place_for(&mut self, name: &str) -> Option<ProjectId> {
        if let Some((p, _)) = self.projects.iter().find(|(p, _)| p.name == name) {
            return Some(p.id.clone());
        }
        if !self.may_write() {
            return None;
        }
        let added = self.ledger.add_project(name, None);
        let id = self.ok(added)?;
        self.reload_sidebar();
        Some(id)
    }

    /// "Continue here". A running answer there is stopped first, after a question.
    pub(super) fn continue_there(&mut self, cx: &mut Context<Self>) {
        if self.answering_there() {
            self.connected.stop_first = true;
            return cx.notify();
        }
        self.hand_over(cx);
        self.connected_said(cx);
    }

    fn command_number(&self) -> u64 {
        use std::hash::{BuildHasher, Hasher};
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(1);
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
        h.finish()
    }

    /// The person said yes to the question: the answer there is stopped, and the thread asked for once it has.
    pub(super) fn stop_and_continue(&mut self, cx: &mut Context<Self>) {
        self.connected.stop_first = false;
        let Some((peer, id)) = self.connected.viewing.as_ref().and_then(|v| Some((v.copy?, v.thread.id.clone()))) else { return };
        let number = self.command_number();
        let Some(runner) = &mut self.connected.running.runner else { return };
        if let Some(sync) = &mut runner.sync
            && sync.stop_numbered(peer, &id, number).is_ok()
        {
            self.connected.handover = Some((peer, id, Handover::Stopping));
            runner.pump(&mut self.ledger, peer);
        }
        self.connected_said(cx);
    }

    /// Stop: the computer that writes is asked to stop its answer. It decides; the thread stays there.
    pub(super) fn stop_there(&mut self, cx: &mut Context<Self>) {
        let Some((peer, id)) = self.connected.viewing.as_ref().and_then(|v| Some((v.copy?, v.thread.id.clone()))) else { return };
        let number = self.command_number();
        let Some(runner) = &mut self.connected.running.runner else { return };
        if let Some(sync) = &mut runner.sync {
            let _ = sync.stop_numbered(peer, &id, number);
            runner.pump(&mut self.ledger, peer);
        }
        self.connected_said(cx);
    }

    /// Asks for the open thread ([`Connected::continue_here`]). What comes of it is a notice: here, or refused.
    fn hand_over(&mut self, cx: &mut Context<Self>) {
        let Some(viewing) = self.connected.viewing.clone() else { return };
        let Some(peer) = viewing.copy else { return };
        let id = viewing.thread.id.clone();
        // A thread that was here before goes back to its project; another one to the project of its name.
        let place = match self.ledger.thread(&id) {
            Ok(Some(own)) => Some(own.project),
            _ => self.place_for(&viewing.project),
        };
        let Some(place) = place else { return cx.notify() };
        let l = self.language();
        let Some(runner) = &mut self.connected.running.runner else { return };
        let Some(sync) = &mut runner.sync else { return };
        match sync.continue_here(&self.ledger, peer, &id, Some(place)) {
            Ok(()) => {
                self.connected.handover = Some((peer, id, Handover::Waiting));
                self.connected.note = None;
                runner.pump(&mut self.ledger, peer);
            }
            Err(e) => {
                self.connected.handover = None;
                self.connected.note = Some((id, l.with("connected.thread.cannot", "reason", &e.to_string())));
            }
        }
        cx.notify();
    }

    /// The person does not wait any longer. A thread that was given meanwhile stays given, and asking again
    /// brings it.
    pub(super) fn stop_waiting(&mut self, cx: &mut Context<Self>) {
        if let Some((peer, id, _)) = self.connected.handover.take()
            && let Some(sync) = self.connected.running.runner.as_mut().and_then(|r| r.sync.as_mut())
        {
            sync.no_longer_continue(peer, &id);
        }
        self.connected_look_later(cx);
        cx.notify();
    }

    /// "Continue a copy here": a new thread with new ids, here, with what is known of the open one. Both stay.
    pub(super) fn copy_there(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(viewing) = self.connected.viewing.clone() else { return };
        if !self.may_write() {
            return cx.notify();
        }
        let place = match viewing.copy {
            Some(_) => self.place_for(&viewing.project),
            None => Some(viewing.thread.project.clone()),
        };
        let Some(place) = place else { return cx.notify() };
        let id = &viewing.thread.id;
        let sync = self.connected.running.runner.as_mut().and_then(|r| r.sync.as_mut());
        let made = match (sync, viewing.copy) {
            (Some(sync), copy) => sync.copy_here(&mut self.ledger, copy, id, &place),
            // Without the program a thread of this ledger can still be copied: no copy of another computer is read.
            (None, None) => Connected::new(&self.data_folder().unwrap_or_default(), Bytes32([0; 32])).copy_here(&mut self.ledger, None, id, &place),
            (None, Some(_)) => return cx.notify(),
        };
        match made {
            Ok(new) => {
                self.close_there();
                self.reload_sidebar();
                self.read_threads_there();
                self.connected.note = Some((new.clone(), self.language().t("connected.thread.copied")));
                self.show(&new, window, cx);
                self.connected_look(cx);
            }
            Err(e) => {
                self.connected.note = Some((id.clone(), self.language().with("connected.thread.cannot", "reason", &e.to_string())));
                cx.notify();
            }
        }
    }

    // ---- What comes from the other computers ----

    /// Takes what [`Connected`] said for the window.
    pub(super) fn connected_notices(&mut self, notices: Vec<(Bytes32, Notice)>, stale: bool, cx: &mut Context<Self>) {
        let l = self.language();
        // Live text alone, up to 10 times a second, changes no list.
        if stale || notices.iter().any(|(_, n)| !matches!(n, Notice::Live(_) | Notice::Words { .. })) {
            self.reload_sidebar();
            self.read_threads_there();
        }
        let viewed = self.connected.viewing.as_ref().map(|v| v.thread.id.clone());
        let waits_for = |this: &Shell, id: &ThreadId| this.connected.handover.as_ref().is_some_and(|(_, t, _)| t == id);
        let mut again = false;
        for (peer, notice) in notices {
            match notice {
                Notice::Offers | Notice::Words { .. } | Notice::Arrived(_) => {}
                Notice::Thread(id) | Notice::Live(id) => again |= viewed.as_ref() == Some(&id),
                // The other computer asks to stop the answer that runs here (legacy v1).
                Notice::StopAsked(id) => self.stop_thread(&id, cx),
                // Numbered stop for a specific turn (C9): never stops a later turn, records durable outcome.
                Notice::DoStop { number, thread, turn } => {
                    let matches_turn = self.running.get(thread.as_str()).is_some_and(|r| r.turn.id() == &turn);
                    let state = if matches_turn {
                        self.stop_thread(&thread, cx);
                        ReceiptState::Done
                    } else {
                        ReceiptState::NotFound
                    };
                    if let Some(runner) = &mut self.connected.running.runner {
                        if let Some(receipts) = &mut runner.receipts {
                            let _ = receipts.record(peer, number, state);
                        }
                        if let Some(sync) = &mut runner.sync {
                            let _ = sync.answer_done(peer, number, state.to_outcome());
                        }
                        runner.pump(&mut self.ledger, peer);
                    }
                }
                Notice::HowAsked { .. } => {}
                Notice::CommandDone { thread, how: Outcome::Unknown, .. } => {
                    if let Some(id) = thread {
                        self.connected.note = Some((id, l.with("connected.thread.stop_unknown", "name", &self.computer_name(&peer))));
                    }
                }
                Notice::CommandDone { .. } => {}
                // Given away: here it can only be read from now on.
                Notice::Given(id) => {
                    if self.is_open(&id) {
                        self.open_thread(&id, cx);
                    }
                }
                Notice::Here(id) => {
                    if waits_for(self, &id) {
                        self.connected.handover = None;
                    }
                    self.connected.note = Some((id.clone(), l.t("connected.thread.here")));
                    if viewed.as_ref() == Some(&id) {
                        self.open_thread(&id, cx);
                    }
                }
                Notice::Refused(id, why) => {
                    if waits_for(self, &id) {
                        self.connected.handover = Some((peer, id, Handover::Refused(why)));
                    }
                }
                Notice::Bad(id, why) => {
                    if waits_for(self, &id) {
                        self.connected.handover = None;
                    }
                    self.connected.note = Some((id, l.with("connected.thread.bad", "reason", why)));
                }
                Notice::Overtaken(id) => self.connected.note = Some((id, l.with("connected.thread.overtaken", "name", &self.computer_name(&peer)))),
            }
        }
        // The answer that was stopped has ended there: now the thread is asked for.
        if let Some((peer, id, Handover::Stopping)) = self.connected.handover.clone()
            && !self.sync().is_some_and(|s| s.is_answering(peer, &id))
        {
            self.hand_over(cx);
        }
        if again && self.connected.viewing.is_some() {
            self.reload_there();
        }
        cx.notify();
    }

    /// The one look that waits for an answer to "Continue here", at the time [`Connected::next_look`] gives.
    /// Nothing while no handover waits.
    pub(super) fn connected_look_later(&mut self, cx: &mut Context<Self>) {
        let at = self.connected.running.runner.as_ref().and_then(|r| r.next_look());
        let running = &mut self.connected.running;
        match at {
            None => running.look = None,
            Some(at) if running.look.as_ref().is_some_and(|(when, _)| *when == at) => {}
            Some(at) => {
                let task = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(at.saturating_duration_since(Instant::now())).await;
                    let _ = this.update(cx, |this, cx| {
                        if this.connected.running.look.as_ref().is_some_and(|(when, _)| *when == at) {
                            // This task itself: let go of without stopping it.
                            if let Some((_, task)) = this.connected.running.look.take() {
                                task.detach();
                            }
                            this.connected_look(cx);
                            this.connected_look_later(cx);
                        }
                    });
                });
                running.look = Some((at, task));
            }
        }
    }

    // ---- What goes to the other computers ----

    /// The text of the answer that runs here in `thread`, at most 10 times a second.
    pub(super) fn connected_live(&mut self, thread: &ThreadId, cx: &mut Context<Self>) {
        let now = Instant::now();
        if self.connected.running.live_at.get(thread).is_some_and(|at| now.saturating_duration_since(*at) < LIVE_EVERY) {
            return;
        }
        let Some(running) = self.running.get(thread.as_str()) else { return };
        let Some(runner) = self.connected.running.runner.as_mut().filter(|r| r.any_online()) else { return };
        let (turn, text) = (running.turn.id().clone(), running.turn.text.clone());
        runner.live(&mut self.ledger, thread, Some((&turn, &text)));
        self.connected.running.live_at.insert(thread.clone(), now);
        self.connected_said(cx);
    }

    /// The answer here has ended: its text is taken back there; the events say the rest.
    pub(super) fn connected_quiet(&mut self, thread: &ThreadId, cx: &mut Context<Self>) {
        if self.running.contains_key(thread.as_str()) || self.connected.running.live_at.remove(thread).is_none() {
            return;
        }
        let Some(runner) = self.connected.running.runner.as_mut() else { return };
        runner.live(&mut self.ledger, thread, None);
        self.connected_said(cx);
    }

    // ---- The open thread of another computer ----

    pub(super) fn thread_there_page(&self, viewing: &Viewing, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let title = self.title_of(&viewing.thread.title);
        let holder = self.holder_there();
        let name = holder.map_or_else(|| l.t("connected.thread.another"), |h| self.computer_name(&h));
        let answering = self.answering_there();
        let online = viewing.copy.is_some_and(|p| self.connected.running.runner.as_ref().is_some_and(|r| r.is_online(&p)));
        let state = l.with(if answering { "connected.thread.running" } else { "connected.thread.written" }, "name", &name);
        let small = |id: &'static str, text: SharedString| div().id(id).role(Role::Status).aria_label(text.clone()).text_size(px(13.)).text_color(c.subtle).child(text!(text));
        let handover = self.handover_here();
        let waiting = matches!(handover, Some(Handover::Stopping | Handover::Waiting));
        let stop = (answering && online && !waiting).then(|| button("there-stop", l.t("connected.thread.stop"), c).border_color(c.border).on_click(cx.listener(|this, _, _, cx| this.stop_there(cx))));
        let go_on = (self.can_continue_there() && !waiting && !self.connected.stop_first)
            .then(|| primary("there-continue", l.t("connected.thread.continue"), c).on_click(cx.listener(|this, _, window, cx| {
                this.continue_there(cx);
                this.focus_main(window, cx);
            })));
        let copy = self.can_copy_there().then(|| button("there-copy", l.t("connected.thread.copy"), c).border_color(c.border).on_click(cx.listener(|this, _, window, cx| this.copy_there(window, cx))));
        let said = match handover {
            Some(Handover::Stopping) => Some(l.with("connected.thread.stopping", "name", &name)),
            Some(Handover::Waiting) => Some(l.with("connected.thread.waiting", "name", &name)),
            Some(Handover::Refused(why)) => Some(l.with("connected.thread.refused", "name", &name).replace("{reason}", &l.t(refusal_key(why))).into()),
            None if viewing.copy.is_some() && !online => Some(l.with("connected.thread.off", "name", &name)),
            None => None,
        };
        let note = self.connected.note.as_ref().filter(|(t, _)| *t == viewing.thread.id).map(|(_, said)| said.clone());
        let question = self.connected.stop_first.then(|| {
            let text = l.with("connected.thread.stop_first", "name", &name);
            div()
                .id("there-stop-first")
                .role(Role::Alert)
                .aria_label(text.clone())
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded(px(8.))
                .border_1()
                .border_color(c.accent)
                .bg(c.raised)
                .child(div().child(text!(text)))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(primary("there-stop-continue", l.t("connected.thread.stop_and_continue"), c).on_click(cx.listener(|this, _, window, cx| {
                            this.stop_and_continue(cx);
                            this.focus_main(window, cx);
                        })))
                        .child(button("there-let-run", l.t("connected.thread.let_run"), c).border_color(c.border).on_click(cx.listener(|this, _, window, cx| {
                            this.connected.stop_first = false;
                            this.focus_main(window, cx);
                            cx.notify();
                        }))),
                )
        });
        let header = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(c.hairline)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().id("thread-title").role(Role::Heading).aria_label(title.clone()).flex_1().min_w_0().truncate().text_size(px(16.)).child(title)),
            )
            .child(small("there-state", state))
            .children(said.map(|said| small("there-handover", said)))
            .children(note.map(|note| small("there-note", note)))
            .children(question)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(stop)
                    .children(go_on)
                    .children(copy)
                    .when(waiting, |d| d.child(button("there-stop-waiting", l.t("connected.thread.stop_waiting"), c).border_color(c.border).on_click(cx.listener(|this, _, _, cx| this.stop_waiting(cx))))),
            );
        let middle = div().id("conversation").role(Role::Log).aria_label(l.t("thread.conversation")).flex_1().min_h_0();
        let middle = if self.rows() == 0 {
            middle.flex().items_center().justify_center().p_4().text_color(c.subtle).child(text!(l.t("thread.empty")))
        } else {
            middle.child(list(self.list.clone(), cx.processor(|this, n: usize, window, cx| this.entry(n, window, cx))).size_full())
        };
        div().flex().flex_col().size_full().child(header).child(middle)
    }
}

#[cfg(test)]
#[path = "connected_threads_test.rs"]
mod tests;
