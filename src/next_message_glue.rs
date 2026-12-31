//! Window glue for Spec 31 ("Karya suggests your next message (Tab)", D109).
//!
//! Keeps ALL state strictly in memory — zero disk storage, zero ledger entries, zero logs.
//! When `settings.suggest_next_message` is `false` (default), NO request, NO timer, and
//! NO copy of the conversation is kept.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{Context, Focusable, SharedString, Window};
use ks_code_core::ledger::{Body, ModelRef, Role as Writer, ThreadId};
use ks_code_core::next_message::{
    self, BackoffTracker, EligibilityInput, SUGGESTION_TIMEOUT, Strategy, SuggestionResult,
    SuggestionWaiter, WholeSnapshot,
};
use ks_code_core::provider::{Adapter, Usage};

use crate::shell::{Shell};
use crate::strings::Texts;

/// Ephemeral in-memory state owned by `Shell`. Cleared completely when the switch is turned off.
#[derive(Default)]
pub(in crate::shell) struct NextMessageState {
    backoff: HashMap<String, BackoffTracker>,
    shown: HashMap<String, String>,
    pending_cancel: HashMap<String, Arc<AtomicBool>>,
    /// Threads whose currently active turn was started by a human typing in the composer.
    human_typed_turn: HashSet<String>,
    /// Last human message per thread (kept ONLY while the switch is ON for duplicate rejection).
    last_user_msg: HashMap<String, String>,
}

impl NextMessageState {
    pub fn clear_all(&mut self) {
        for flag in self.pending_cancel.values() {
            flag.store(true, Ordering::Release);
        }
        self.pending_cancel.clear();
        self.shown.clear();
        self.human_typed_turn.clear();
        self.last_user_msg.clear();
    }

    pub fn cancel_thread(&mut self, thread: &str) {
        if let Some(flag) = self.pending_cancel.remove(thread) {
            flag.store(true, Ordering::Release);
        }
        self.shown.remove(thread);
    }

    /// Cancels any in-flight suggestion request for `thread` while keeping `shown`
    /// so backoff can still classify the upcoming send as taken vs missed.
    pub fn cancel_pending_only(&mut self, thread: &str) {
        if let Some(flag) = self.pending_cancel.remove(thread) {
            flag.store(true, Ordering::Release);
        }
    }
}

impl Shell {
    /// Handles `/suggest on` and `/suggest off` typed in the message box (`Spec 31 §3`).
    pub(in crate::shell) fn try_intercept_suggest_slash(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        let trimmed = text.trim();
        let on = match trimmed {
            "/suggest on" => true,
            "/suggest off" => false,
            _ => return false,
        };
        self.set_suggest_next_message(on, cx);
        true
    }

    /// Toggles the `"Suggest my next message"` setting.
    /// Turning it off immediately hides any grey text, cancels running calls, and drops copies.
    pub(in crate::shell) fn set_suggest_next_message(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.suggest_next_message = on;
        self.save_settings();
        if !on {
            self.next_message.clear_all();
            self.composer.update(cx, |f, cx| {
                f.clear_suggestion(cx);
            });
            if let Some(beside) = self.beside_view.clone() {
                beside.update(cx, |v, cx| v.clear_suggestion(cx));
            }
        }
        cx.notify();
    }

    /// Records whether the turn about to start on `thread` was directly typed by the person.
    pub(in crate::shell) fn note_turn_origin(&mut self, thread: &ThreadId, human_typed: bool, text: &str) {
        self.next_message.cancel_thread(thread.as_str());
        if !self.settings.suggest_next_message {
            self.next_message.human_typed_turn.remove(thread.as_str());
            self.next_message.last_user_msg.remove(thread.as_str());
            return;
        }
        if human_typed {
            self.next_message.human_typed_turn.insert(thread.0.clone());
            self.next_message.last_user_msg.insert(thread.0.clone(), text.to_owned());
        } else {
            self.next_message.human_typed_turn.remove(thread.as_str());
        }
    }

    /// Called right when a human sends a message: updates backoff (`taken` vs `missed`) and cancels pending.
    pub(in crate::shell) fn on_user_sent_for_suggestion(&mut self, thread: &ThreadId, sent_text: &str, cx: &mut Context<Self>) {
        if let Some(shown) = self.next_message.shown.remove(thread.as_str()) {
            let tracker = self.next_message.backoff.entry(thread.0.clone()).or_default();
            if BackoffTracker::is_taken(sent_text, &shown) {
                tracker.record_taken();
            } else {
                tracker.record_missed();
            }
        }
        self.cancel_suggestion_for(thread.as_str(), cx);
    }

    /// Cancels any in-flight suggestion call and hides grey text on the composer when the person
    /// types, while keeping `shown` until send / Esc / conversation switch / self-started turn.
    pub(in crate::shell) fn on_composer_typed_for_suggestion(&mut self, thread: &str, cx: &mut Context<Self>) {
        self.next_message.cancel_pending_only(thread);
        if self.open.as_ref().is_some_and(|t| t.id.as_str() == thread) {
            self.composer.update(cx, |f, cx| {
                f.clear_suggestion(cx);
            });
        }
        if let Some(beside) = self.beside_view.clone()
            && beside.read(cx).thread_id().as_str() == thread
        {
            beside.update(cx, |v, cx| v.clear_suggestion(cx));
        }
    }

    /// Cancels any active suggestion call and hides grey text for `thread`.
    pub(in crate::shell) fn cancel_suggestion_for(&mut self, thread: &str, cx: &mut Context<Self>) {
        self.next_message.cancel_thread(thread);
        if self.open.as_ref().is_some_and(|t| t.id.as_str() == thread) {
            self.composer.update(cx, |f, cx| {
                f.clear_suggestion(cx);
            });
        }
        if let Some(beside) = self.beside_view.clone()
            && beside.read(cx).thread_id().as_str() == thread
        {
            beside.update(cx, |v, cx| v.clear_suggestion(cx));
        }
    }

    /// Whether `Shell::ask` should call `adapter.ask_with_suggestion` for this turn.
    /// Always `false` while the switch is off (zero extra flags, zero extra wait, zero copy).
    pub(in crate::shell) fn should_opt_in_suggestion(&self, thread: &ThreadId, model: &ModelRef) -> bool {
        if !self.settings.suggest_next_message {
            return false;
        }
        if self.providers.elsewhere(model).is_none() {
            // Local/loopback model (Ollama, LM Studio, llama.cpp): never asked.
            return false;
        }
        if !self.next_message.human_typed_turn.contains(thread.as_str()) {
            return false;
        }
        self.is_open_or_beside_thread(thread)
    }

    fn is_open_or_beside_thread(&self, thread: &ThreadId) -> bool {
        self.is_open(thread)
            || self.beside_view_thread_id().is_some_and(|id| id == *thread)
    }

    fn beside_view_thread_id(&self) -> Option<ThreadId> {
        // Tracked via `beside_thread_id` helper stored in `Shell`? Read safely via helper below.
        self.beside_thread_id.clone()
    }

    /// Hides the suggestion on the focused composer/beside box before `Esc` does anything else.
    pub(in crate::shell) fn dismiss_focused_suggestion(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        if self.composer.focus_handle(cx).is_focused(window)
            && self.composer.update(cx, |f, cx| f.clear_suggestion(cx))
        {
            if let Some(tid) = self.open.as_ref().map(|t| t.id.0.clone()) {
                self.next_message.shown.remove(&tid);
            }
            return true;
        }
        if let Some(beside) = self.beside_view.clone()
            && beside.read(cx).composer_is_focused(window, cx)
            && beside.update(cx, |v, cx| v.clear_suggestion(cx))
        {
            let tid = beside.read(cx).thread_id().0.clone();
            self.next_message.shown.remove(&tid);
            return true;
        }
        false
    }

    /// Takes the suggestion into the main composer via `insert_untyped` when focused + empty + showing.
    pub(in crate::shell) fn accept_composer_suggestion(&mut self, cx: &mut Context<Self>) -> bool {
        self.composer.update(cx, |f, cx| f.accept_suggestion(cx))
    }

    /// Takes the suggestion into the beside pane's composer via `insert_untyped` when focused + empty + showing.
    pub(in crate::shell) fn accept_beside_suggestion_if_focused(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let Some(beside) = self.beside_view.clone() else {
            return false;
        };
        if !beside.read(cx).composer_is_focused(window, cx) {
            return false;
        }
        beside.update(cx, |v, cx| v.accept_suggestion(cx))
    }

    /// Applies validated suggestion text to the open composer and/or beside pane (never sends).
    fn display_suggestion(&mut self, thread: &ThreadId, text: String, cx: &mut Context<Self>) {
        if !self.settings.suggest_next_message {
            return;
        }
        let l = self.language();
        let pill = l.t("suggest.tab_pill");
        let a11y = l.with("suggest.a11y", "text", &text);
        let s = SharedString::from(text.clone());
        let mut shown = false;
        if self.is_open(thread) && self.composer.read(cx).text().is_empty() {
            self.composer.update(cx, |f, cx| {
                f.set_suggestion(Some(s.clone()), pill.clone(), a11y.clone(), cx);
            });
            shown = true;
        }
        if let Some(beside) = self.beside_view.clone()
            && beside.read(cx).thread_id() == thread
            && beside.read(cx).composer_is_empty(cx)
        {
            beside.update(cx, |v, cx| {
                v.set_suggestion(Some(s), pill, a11y, cx);
            });
            shown = true;
        }
        if shown {
            self.next_message.shown.insert(thread.0.clone(), text);
            cx.notify();
        }
    }

    /// Counts suggestion token usage in display & fallback limits (never written to ledger or logs).
    fn record_suggestion_usage(&mut self, thread: &ThreadId, model: &ModelRef, usage: Option<Usage>) {
        let Some(u) = usage else { return };
        let delta = u.billable_tokens();
        if delta == 0 {
            return;
        }
        let list = self.effective_fallback(thread).to_vec();
        if !list.is_empty() {
            let fb = self.fallback_states.entry(thread.0.clone()).or_default();
            fb.record_usage(model, delta);
            let pending = self.pending_fallback_usage.entry(thread.0.clone()).or_default();
            let entry = pending.entry(model.clone()).or_insert(0);
            *entry = entry.saturating_add(delta);
            self.flush_fallback_usage(thread);
        }
    }

    /// Evaluates Spec 31 §3 rules after a normal answer finishes and launches at most one
    /// background suggestion call (<= 15 s, silent on error, cancelled on any user action).
    #[allow(clippy::too_many_arguments)]
    pub(in crate::shell) fn maybe_start_suggestion(
        &mut self,
        thread: &ThreadId,
        adapter: Arc<dyn Adapter>,
        model: ModelRef,
        waiter: Option<Box<dyn SuggestionWaiter>>,
        whole_snapshot: Option<WholeSnapshot>,
        ended_normally_with_text: bool,
        limit_reached: bool,
        cx: &mut Context<Self>,
    ) {
        let human_typed = self.next_message.human_typed_turn.remove(thread.as_str());
        if !self.settings.suggest_next_message {
            // Drop any waiter/snapshot immediately so zero subprocess lingers or copy stays.
            drop(waiter);
            drop(whole_snapshot);
            return;
        }
        let entries = self.ledger.entries_without_tool_texts(thread).unwrap_or_default();
        let answer_count = entries
            .iter()
            .filter(|e| matches!(&e.body, Body::Message { role: Writer::Assistant, text, .. } if !text.trim().is_empty()))
            .count();
        let composer_empty = if self.is_open(thread) {
            self.composer.read(cx).text().is_empty()
        } else if let Some(beside) = &self.beside_view
            && beside.read(cx).thread_id() == thread
        {
            beside.read(cx).composer_is_empty(cx)
        } else {
            false
        };
        let open_question = self
            .attention
            .pending()
            .iter()
            .any(|w| &w.thread == thread && !w.agent_stopped_waiting);
        let queue_non_empty = !self.message_queue.for_thread(thread.as_str()).is_empty();
        let is_local = self.providers.elsewhere(&model).is_none();
        let fb_limit = {
            let list = self.effective_fallback(thread).to_vec();
            !list.is_empty()
                && self
                    .fallback_states
                    .get(thread.as_str())
                    .and_then(|fb| fb.token_limit_reached(&model, &list))
                    .is_some()
        };
        let eligible = next_message::is_eligible(&EligibilityInput {
            enabled: self.settings.suggest_next_message,
            answer_count,
            ended_normally_with_text,
            human_typed,
            composer_empty,
            open_question_or_permission: open_question,
            queue_non_empty,
            limit_reached: limit_reached || fb_limit,
            is_open_or_beside: self.is_open_or_beside_thread(thread),
            is_local_model: is_local,
        });
        if !eligible {
            drop(waiter);
            drop(whole_snapshot);
            return;
        }
        let should_ask = self
            .next_message
            .backoff
            .entry(thread.0.clone())
            .or_default()
            .should_ask();
        if !should_ask {
            drop(waiter);
            drop(whole_snapshot);
            return;
        }

        // Snapshot minimal data needed for fallback/validation (never stored to disk or logs).
        let last_user_msg = self
            .next_message
            .last_user_msg
            .get(thread.as_str())
            .cloned()
            .or_else(|| {
                entries.iter().rev().find_map(|e| match &e.body {
                    Body::Message { role: Writer::User, text, .. } => Some(text.clone()),
                    _ => None,
                })
            })
            .unwrap_or_default();
        let user_messages: Vec<String> = entries
            .iter()
            .filter_map(|e| match &e.body {
                Body::Message { role: Writer::User, text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect();
        let last_answer = entries
            .iter()
            .rev()
            .find_map(|e| match &e.body {
                Body::Message { role: Writer::Assistant, text, .. } => Some(text.clone()),
                _ => None,
            })
            .unwrap_or_default();

        let (had_cache, last_tokens) = whole_snapshot
            .as_ref()
            .map_or((false, u32::MAX), |s| (s.had_cache, s.last_tokens));
        let strategy = next_message::choose_strategy(
            &model.provider,
            is_local,
            waiter.is_some(),
            whole_snapshot.is_some(),
            had_cache,
            last_tokens,
        );
        if strategy == Strategy::Skip {
            return;
        }

        let short_model = next_message::smaller_model(adapter.provider(), &model);
        let short_req = {
            let refs: Vec<&str> = user_messages.iter().map(String::as_str).collect();
            next_message::build_short_question(&refs, &last_answer, short_model)
        };

        // Cancel any previous in-flight suggestion for this thread (one at a time).
        self.next_message.cancel_thread(thread.as_str());
        let cancel = Arc::new(AtomicBool::new(false));
        self.next_message.pending_cancel.insert(thread.0.clone(), Arc::clone(&cancel));
        let tid = thread.clone();
        let cancel_bg = Arc::clone(&cancel);

        let bg = cx.background_executor().spawn(async move {
            match strategy {
                Strategy::ClaudeBuiltIn | Strategy::CodexBuiltIn => run_builtin_with_fallback(
                    waiter,
                    SUGGESTION_TIMEOUT,
                    &cancel_bg,
                    || next_message::run_short_question(&adapter, &short_req, SUGGESTION_TIMEOUT, &cancel_bg),
                ),
                Strategy::WholeConversation => match whole_snapshot {
                    Some(snap) => adapter.ask_whole_suggestion(&snap, &last_answer, &cancel_bg),
                    None => None,
                },
                Strategy::ShortQuestion => {
                    next_message::run_short_question(&adapter, &short_req, SUGGESTION_TIMEOUT, &cancel_bg)
                }
                Strategy::Skip => None,
            }
        });

        cx.spawn(async move |this, cx| {
            let result = bg.await;
            let _ = this.update(cx, |this, cx| {
                // Ignore if cancelled, replaced, or turned off while waiting.
                let still_current = this
                    .next_message
                    .pending_cancel
                    .get(tid.as_str())
                    .is_some_and(|f| Arc::ptr_eq(f, &cancel));
                if !still_current || cancel.load(Ordering::Acquire) || !this.settings.suggest_next_message {
                    return;
                }
                this.next_message.pending_cancel.remove(tid.as_str());
                let Some(res) = result else { return };
                this.record_suggestion_usage(&tid, &model, res.usage);
                let Some(valid) = next_message::validate_reply(&res.text, &last_user_msg) else {
                    return;
                };
                if !this.is_open_or_beside_thread(&tid) {
                    return;
                }
                this.display_suggestion(&tid, valid, cx);
            });
        })
        .detach();
    }
}

/// Waits on a built-in provider suggestion stream (`ClaudeBuiltIn` or `CodexBuiltIn`) and, when
/// the waiter returns `None` without cancellation, falls back once to `fallback` (`ShortQuestion`).
/// Never calls `fallback` when the waiter returned a suggestion or when cancelled.
pub(crate) fn run_builtin_with_fallback<F>(
    waiter: Option<Box<dyn SuggestionWaiter>>,
    timeout: std::time::Duration,
    cancel: &Arc<AtomicBool>,
    fallback: F,
) -> Option<SuggestionResult>
where
    F: FnOnce() -> Option<SuggestionResult>,
{
    let result = waiter.and_then(|w| w.wait(timeout, Arc::clone(cancel)));
    if result.is_some() || cancel.load(Ordering::Acquire) {
        result
    } else {
        fallback()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    struct StubWaiter(Option<SuggestionResult>);

    impl SuggestionWaiter for StubWaiter {
        fn wait(self: Box<Self>, _timeout: Duration, _cancel: Arc<AtomicBool>) -> Option<SuggestionResult> {
            self.0
        }
    }

    #[test]
    fn builtin_fallback_runs_once_only_when_waiter_returns_none_and_not_cancelled() {
        let cancel = Arc::new(AtomicBool::new(false));
        let calls = AtomicUsize::new(0);
        let fallback_res = SuggestionResult {
            text: "Run tests next?".to_owned(),
            usage: Some(Usage { input_tokens: Some(10), output_tokens: Some(4), ..Default::default() }),
        };

        // Case 1: Claude/Codex built-in waiter returns None -> falls back once.
        let got = run_builtin_with_fallback(Some(Box::new(StubWaiter(None))), Duration::from_millis(5), &cancel, || {
            calls.fetch_add(1, Ordering::Relaxed);
            Some(fallback_res.clone())
        });
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(got.as_ref().map(|r| r.text.as_str()), Some("Run tests next?"));

        // Case 2: waiter returns a built-in suggestion -> fallback never called.
        calls.store(0, Ordering::Relaxed);
        let builtin_res = SuggestionResult {
            text: "Check logs".to_owned(),
            usage: Some(Usage::default()),
        };
        let got2 = run_builtin_with_fallback(
            Some(Box::new(StubWaiter(Some(builtin_res)))),
            Duration::from_millis(5),
            &cancel,
            || {
                calls.fetch_add(1, Ordering::Relaxed);
                Some(fallback_res.clone())
            },
        );
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        assert_eq!(got2.as_ref().map(|r| r.text.as_str()), Some("Check logs"));

        // Case 3: cancelled while waiting -> fallback never called.
        calls.store(0, Ordering::Relaxed);
        let cancelled = Arc::new(AtomicBool::new(true));
        let got3 = run_builtin_with_fallback(Some(Box::new(StubWaiter(None))), Duration::from_millis(5), &cancelled, || {
            calls.fetch_add(1, Ordering::Relaxed);
            Some(fallback_res.clone())
        });
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        assert!(got3.is_none());
    }
}
