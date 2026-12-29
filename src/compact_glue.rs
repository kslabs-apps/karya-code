//! Glue connecting `compact_view.rs`, `compact.rs`, `context_view.rs`, `slash.rs`, and `rules.rs`
//! into `Shell` without bloating `shell.rs`.

use ks_code_core::compact::{self, CompactRecord};
use ks_code_core::context_view::{self, ContextInput, ContextView, FileOrToolItem};
use ks_code_core::rules::{self, ConsentStore, ProjectRules};
use ks_code_core::slash::{CommandKind, SlashCommand};

use crate::compact_view::{self, CompactViewAction, DividerState};

use super::*;

impl Shell {
    pub(in crate::shell) fn load_compact_for(&mut self, thread: &ThreadId) {
        self.show_earlier_cleared = false;
        let Some(data) = self.data_folder() else {
            self.compact_record = None;
            return;
        };
        let Ok(Some(meta)) = self.ledger.thread(thread) else {
            self.compact_record = None;
            return;
        };
        match compact::resolve_cutoff_for_thread(&self.ledger, &data, &meta) {
            Ok(rec) => self.compact_record = rec,
            Err(msg) => {
                self.compact_record = None;
                self.error = Some(self.language().with("compact.error.corrupt", "reason", &msg));
            }
        }
    }

    pub(in crate::shell) fn bump_compact_gen(&mut self, thread: &ThreadId) -> u64 {
        let g = self.compact_gen.entry(thread.0.clone()).or_insert(0);
        *g = g.wrapping_add(1);
        *g
    }

    pub(in crate::shell) fn save_compact_for(&mut self, thread: &ThreadId, record: &CompactRecord) {
        self.bump_compact_gen(thread);
        if let Some(data) = self.data_folder() {
            if let Err(e) = compact::save(&self.ledger, &data, thread, record) {
                // It holds until the app ends; after the next start the chat would be whole again.
                self.error = Some(self.language().with("compact.error.failed", "reason", &e.to_string()));
            }
        }
        if self.is_open(thread) {
            self.compact_record = Some(record.clone());
        }
    }

    pub(in crate::shell) fn current_context_view(&self) -> ContextView {
        match self.open.as_ref() {
            Some(t) => self.context_view_for_thread(&t.id, &self.entries, self.compact_record.as_ref()),
            None => context_view::compute(&ContextInput {
                model_window: 128_000,
                max_output: 4_000,
                messages: 0,
                files_and_tools: Vec::new(),
                summary: 0,
                helper_reports: 0,
                locked_spec: 0,
                project_rules: 0,
                memory: 0,
                karya_instructions_and_tools: 1_000,
                provider_reported_total: None,
                last_question: None,
                global_threshold: self.settings.global_compact_threshold(),
                thread_threshold_override: None,
            }),
        }
    }

    pub(in crate::shell) fn context_view_for_thread(
        &self,
        thread: &ThreadId,
        entries: &[Entry],
        record: Option<&CompactRecord>,
    ) -> ContextView {
        let model_ref = self
            .ledger
            .thread(thread)
            .ok()
            .flatten()
            .and_then(|t| t.model)
            .or_else(|| self.model());
        let model_desc = model_ref.and_then(|m| self.providers.find(&m).map(|(_, d)| d.clone()));
        let (model_window, max_output) = model_desc.map_or((128_000, 4_000), |d| (d.context_window, d.max_output));
        let mut messages = 0u32;
        let mut files_and_tools = Vec::new();
        let visible_entries: Vec<&Entry> = match record.filter(|r| r.is_clear() || !r.summary.is_empty()) {
            Some(rec) => compact::entries_after_cutoff(entries, rec),
            None => entries.iter().collect(),
        };
        for entry in visible_entries {
            match &entry.body {
                Body::Message { text, .. } => {
                    messages = messages.saturating_add(ks_code_core::context::estimate(text));
                }
                Body::Tool { name, input, result, .. } => {
                    let out = result.as_ref().map_or(0, |(_, o)| ks_code_core::context::estimate(o));
                    let tok = ks_code_core::context::estimate(input).saturating_add(out);
                    if tok > 0 {
                        files_and_tools.push(FileOrToolItem { name: name.clone(), tokens: tok });
                    }
                }
                _ => {}
            }
        }
        let summary = record
            .filter(|r| !r.is_clear() && !r.summary.is_empty())
            .map_or(0, |r| r.summary_tokens);
        let override_t = record
            .and_then(|r| r.threshold_override)
            .or_else(|| self.compact_override.get(thread.as_str()).copied());
        context_view::compute(&ContextInput {
            model_window,
            max_output,
            messages,
            files_and_tools,
            summary,
            helper_reports: 0,
            locked_spec: 0,
            project_rules: 0,
            memory: 0,
            karya_instructions_and_tools: 1_000,
            provider_reported_total: None,
            last_question: None,
            global_threshold: self.settings.global_compact_threshold(),
            thread_threshold_override: override_t,
        })
    }

    pub(in crate::shell) fn handle_compact_action(&mut self, action: CompactViewAction, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            CompactViewAction::SelectSlash(kind) => {
                self.compact_ui.slash_popup.dismiss();
                self.composer.update(cx, |f, cx| {
                    f.set("", cx);
                    f.set_intercept_arrows(self.mention_popup.is_some());
                });
                match kind {
                    CommandKind::Clear => self.apply_clear_now(cx),
                    CommandKind::New => self.new_chat_same_project_and_model(window, cx),
                    CommandKind::Compact => self.apply_compact_now(None, cx),
                    CommandKind::Archive => {
                        if let Some(tid) = self.open.as_ref().map(|t| t.id.clone()) {
                            self.archive_thread_with_undo(&tid, cx);
                        }
                    }
                    CommandKind::Delete => {
                        if let Some(tid) = self.open.as_ref().map(|t| t.id.clone()) {
                            self.prompt_delete_thread(&tid, window, cx);
                        }
                    }
                    CommandKind::Swarm => {
                        self.composer.update(cx, |f, cx| f.set("/swarm", cx));
                        self.send(window, cx);
                    }
                    CommandKind::Problem => {
                        self.open_report_problem(window, cx);
                    }
                    CommandKind::Journal => {
                        self.open_journal_card(None, window, cx);
                    }
                    CommandKind::Btw => {
                        self.composer.update(cx, |f, cx| f.set("/btw ", cx));
                        let handle = self.composer.focus_handle(cx);
                        window.focus(&handle, cx);
                    }
                }
            }
            CompactViewAction::RunSlash(cmd) => {
                self.compact_ui.slash_popup.dismiss();
                self.composer.update(cx, |f, _| f.set_intercept_arrows(self.mention_popup.is_some()));
                match cmd {
                    SlashCommand::Clear => self.apply_clear_now(cx),
                    SlashCommand::ClearAll => self.prompt_clear_all(window, cx),
                    SlashCommand::New(_) => self.new_chat_same_project_and_model(window, cx),
                    SlashCommand::Compact { focus } => self.apply_compact_now(focus.as_deref(), cx),
                    SlashCommand::Archive => {
                        if let Some(tid) = self.open.as_ref().map(|t| t.id.clone()) {
                            self.archive_thread_with_undo(&tid, cx);
                        }
                    }
                    SlashCommand::Delete => {
                        if let Some(tid) = self.open.as_ref().map(|t| t.id.clone()) {
                            self.prompt_delete_thread(&tid, window, cx);
                        }
                    }
                    SlashCommand::Problem { note } => {
                        if let Some(n) = note {
                            self.journal_note.update(cx, |f, cx| f.set(&n, cx));
                        }
                        self.open_report_problem(window, cx);
                    }
                    SlashCommand::Journal { sentence } => {
                        self.open_journal_card(sentence, window, cx);
                    }
                    SlashCommand::Btw { question } => {
                        self.open_btw(question.as_deref().unwrap_or(""), window, cx);
                    }
                    SlashCommand::Swarm { .. } => {}
                }
            }
            CompactViewAction::ToggleEarlierCleared => {
                self.show_earlier_cleared = !self.show_earlier_cleared;
                self.sync_visible_list();
            }
            CompactViewAction::UndoClear | CompactViewAction::UndoCompact => {
                if let (Some(thread), Some(rec)) = (self.open.as_ref().map(|t| t.id.clone()), self.compact_record.clone()) {
                    self.stop_compact(&thread, cx);
                    self.show_earlier_cleared = false;
                    let undone = rec.undo();
                    self.save_compact_for(&thread, &undone);
                    self.sync_visible_list();
                }
            }
            CompactViewAction::OpenSummaryModal => {
                if let Some(rec) = &self.compact_record {
                    self.compact_ui.summary_modal.open_with(&rec.summary);
                }
            }
            CompactViewAction::CloseSummaryModal => {
                self.compact_ui.summary_modal.close();
            }
            CompactViewAction::SaveEditedSummary(text) => {
                if let (Some(thread), Some(mut rec)) = (self.open.as_ref().map(|t| t.id.clone()), self.compact_record.clone()) {
                    self.stop_compact(&thread, cx);
                    let capped = compact::cap_summary(&text, compact::MAX_SUMMARY_TOKENS);
                    rec.summary_tokens = ks_code_core::context::estimate(&capped);
                    rec.summary = capped;
                    self.save_compact_for(&thread, &rec);
                }
                self.compact_ui.summary_modal.close();
            }
            CompactViewAction::ToggleContextPanel => {
                self.compact_ui.toggle_context_panel();
            }
            CompactViewAction::CloseContextPanel => {
                self.compact_ui.context_open = false;
            }
            CompactViewAction::SetCompactThreshold(threshold) => {
                self.settings.set_compact_threshold(threshold);
                self.save_settings();
                if let Some(thread) = self.open.as_ref().map(|t| t.id.clone()) {
                    self.stop_compact(&thread, cx);
                    self.compact_override.insert(thread.0.clone(), threshold);
                    if let Some(mut rec) = self.compact_record.clone() {
                        rec.threshold_override = Some(threshold);
                        self.save_compact_for(&thread, &rec);
                    } else {
                        self.bump_compact_gen(&thread);
                    }
                }
            }
            CompactViewAction::CompactNow => {
                self.apply_compact_now(None, cx);
            }
        }
        cx.notify();
    }

    pub(in crate::shell) fn apply_clear_now(&mut self, cx: &mut Context<Self>) {
        if self.open_turn().is_some() {
            self.error = Some(self.language().t("compact.error.answer_running"));
            cx.notify();
            return;
        }
        let Some(thread) = self.open.as_ref().map(|t| t.id.clone()) else { return };
        let last_seq = self.entries.last().map_or(0, |e| e.seq);
        let already_at_end = self
            .compact_record
            .as_ref()
            .is_some_and(|r| r.is_clear() && r.up_to_seq >= last_seq);
        if self.entries.is_empty() || already_at_end {
            self.error = Some(self.language().t("compact.error.nothing_to_clear"));
            cx.notify();
            return;
        }
        self.stop_compact(&thread, cx);
        self.error = None;
        self.show_earlier_cleared = false;
        self.chat_selection.borrow_mut().clear();
        let rec = CompactRecord::new_clear(last_seq, self.compact_record.as_ref());
        self.save_compact_for(&thread, &rec);
        self.sync_visible_list();
        cx.notify();
    }

    /// Opens the Spec 34 §8 journal review card from `/journal <sentence>`.
    pub(in crate::shell) fn open_journal_card(&mut self, sentence: Option<String>, _window: &mut Window, cx: &mut Context<Self>) {
        let draft = ks_code_core::journal_entry::draft_from_sentence(sentence.as_deref().unwrap_or(""));
        self.open_journal_card_draft(draft, cx);
    }

    /// Opens the Spec 34 §8 journal review card with a pre-filled [`ks_code_core::journal_entry::JournalDraft`].
    pub(in crate::shell) fn open_journal_card_draft(
        &mut self,
        draft: ks_code_core::journal_entry::JournalDraft,
        cx: &mut Context<Self>,
    ) {
        let card = cx.new(|cx| crate::journal_card_view::JournalCardView::new(draft, cx));
        cx.subscribe(&card, |this, card, event, cx| match event {
            crate::journal_card_view::JournalCardEvent::Cancelled => {
                this.journal_card = None;
                cx.notify();
            }
            crate::journal_card_view::JournalCardEvent::SaveRequested(draft) => {
                let Some(data) = this.data_folder() else {
                    return;
                };
                let now = ks_code_core::journal::now_secs();
                if let Err(err) = ks_code_core::journal_entry::record_journal_card_in(&data, &this.ledger, draft, now) {
                    let msg = this.language().t(err.i18n_key());
                    card.update(cx, |v, cx| v.set_error(msg, cx));
                    return;
                }
                this.journal_card = None;
                this.reload_journal_cache();
                if this.settings.journal_mirror_enabled
                    && let (Some(folder), Some(remote)) = (
                        this.settings.journal_mirror_folder.clone(),
                        this.settings.journal_mirror_remote.clone(),
                    )
                {
                    let draft_bg = draft.clone();
                    let cfg = ks_code_core::journal_entry::MirrorConfig {
                        folder: PathBuf::from(folder),
                        confirmed_remote: remote,
                    };
                    cx.spawn(async move |this, cx| {
                        let res = cx
                            .background_executor()
                            .spawn(async move {
                                ks_code_core::journal_entry::mirror_journal_draft_default(&draft_bg, &cfg, now)
                            })
                            .await;
                        let _ = this.update(cx, |this, cx| {
                            match res {
                                Ok(ks_code_core::journal_entry::MirrorOutcome::SavedAndPushed { .. }) => {
                                    this.settings.journal_mirror_pending_push = false;
                                }
                                Ok(ks_code_core::journal_entry::MirrorOutcome::SavedNotPushed { reason, .. }) => {
                                    this.settings.journal_mirror_pending_push = true;
                                    this.error = Some(this.language().with("journal.mirror.saved_not_pushed", "reason", &reason));
                                }
                                Err(err) => {
                                    this.settings.journal_mirror_pending_push = true;
                                    this.error = Some(this.language().with("journal.mirror.saved_not_pushed", "reason", &err.to_string()));
                                }
                            }
                            this.save_settings();
                            cx.notify();
                        });
                    })
                    .detach();
                }
                cx.notify();
            }
        })
        .detach();
        self.journal_card = Some(card);
        cx.notify();
    }

    pub(in crate::shell) fn apply_compact_now(&mut self, focus: Option<&str>, cx: &mut Context<Self>) {
        let Some(thread) = self.open.as_ref().map(|t| t.id.clone()) else { return };
        let _ = self.start_compact_for(&thread, focus, false, None, true, cx);
    }

    pub(in crate::shell) fn stop_compact(&mut self, thread: &ThreadId, cx: &mut Context<Self>) {
        if let Some(mut job) = self.compact_running.remove(thread.as_str()) {
            self.bump_compact_gen(thread);
            job.stopped.store(true, std::sync::atomic::Ordering::Release);
            drop(job.stopper.take());
            cx.notify();
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::shell) fn start_compact_for(
        &mut self,
        thread: &ThreadId,
        focus: Option<&str>,
        retried_too_long: bool,
        retry_after: Option<(String, ModelRef, Mode)>,
        user_requested: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.compact_running.contains_key(thread.as_str()) {
            return false;
        }
        let thread_meta = match self.ledger.thread(thread) {
            Ok(Some(meta)) => meta,
            _ => return false,
        };
        let model = thread_meta.model.clone().or_else(|| self.model());
        let Some(model) = model else {
            if user_requested && self.is_open(thread) {
                self.error = Some(self.language().t("compact.error.no_model"));
            }
            cx.notify();
            return false;
        };
        // Check provider consent BEFORE sending any conversation text to an external provider.
        // Manual `/compact` asks consent tied to this conversation; auto-compact skips silently.
        match Turn::untold(&self.ledger, &self.providers, thread, &model) {
            Ok(Some((project, provider))) => {
                if user_requested {
                    self.set_telling(Telling {
                        thread: thread.clone(),
                        project,
                        provider: (provider.known_as(), provider.name.clone()),
                        question: String::new(),
                        model,
                        mode: self.mode(),
                        handover: Some(HandOverTarget::Compact { focus: focus.map(str::to_owned) }),
                    });
                    cx.notify();
                }
                return false;
            }
            Ok(None) => {}
            Err(e) => {
                if user_requested && self.is_open(thread) {
                    self.error = Some(self.language().with("compact.error.failed", "reason", &e.to_string()));
                }
                cx.notify();
                return false;
            }
        }
        let entries = match self.ledger.entries(thread) {
            Ok(e) => e,
            Err(e) => {
                if user_requested && self.is_open(thread) {
                    self.error = Some(self.language().with("compact.error.failed", "reason", &e.to_string()));
                }
                cx.notify();
                return false;
            }
        };
        let prior = match self.data_folder() {
            Some(data) => match compact::resolve_cutoff_for_thread(&self.ledger, &data, &thread_meta) {
                Ok(rec) => rec,
                Err(msg) => {
                    if user_requested && self.is_open(thread) {
                        self.error = Some(self.language().with("compact.error.corrupt", "reason", &msg));
                    }
                    cx.notify();
                    return false;
                }
            },
            None => None,
        };
        // An undone record (`!is_clear && summary.is_empty()`) carries suppression/threshold only,
        // never a cutoff. Only entries strictly after an active `/clear` or summary go into `/compact`.
        let active_prior = prior.as_ref().filter(|p| p.is_clear() || !p.summary.is_empty());
        let visible_entries: Vec<Entry> = match active_prior {
            Some(rec) => compact::entries_after_cutoff(&entries, rec).into_iter().cloned().collect(),
            None => entries,
        };
        // Never carry a previous summary across a `/clear` line.
        let existing_summary = active_prior
            .filter(|p| !p.is_clear() && !p.summary.trim().is_empty())
            .map(|p| p.summary.clone());
        let split = compact::split_for_compaction(&visible_entries, compact::KEPT_TAIL_TOKENS);
        let (up_to_seq, to_summarize): (Seq, Vec<Entry>) = match split.up_to_seq {
            Some(seq) => (seq, split.to_summarize.into_iter().cloned().collect()),
            None if user_requested => {
                let zero_split = compact::split_for_compaction(&visible_entries, 0);
                if let Some(seq) = zero_split.up_to_seq {
                    (seq, zero_split.to_summarize.into_iter().cloned().collect())
                } else if let Some(last) = visible_entries.last() {
                    (last.seq, visible_entries.clone())
                } else {
                    if self.is_open(thread) {
                        self.error = Some(self.language().t("compact.error.nothing_to_compact"));
                    }
                    cx.notify();
                    return false;
                }
            }
            None => return false,
        };
        let to_summarize_refs: Vec<&Entry> = to_summarize.iter().collect();
        if compact::build_summary_chunks(&to_summarize_refs, "", 128_000).is_empty() {
            if user_requested && self.is_open(thread) {
                self.error = Some(self.language().t("compact.error.nothing_to_compact"));
                cx.notify();
            }
            return false;
        }
        let mut before_tokens = compact::token_stats(&to_summarize_refs, "").0;
        if let Some(prev) = &existing_summary {
            before_tokens = before_tokens.saturating_add(ks_code_core::context::estimate(prev));
        }
        let Some((adapter, desc)) = self.providers.find(&model).map(|(a, d)| (a.clone(), d.clone())) else {
            if user_requested && self.is_open(thread) {
                self.error = Some(self.language().t("compact.error.no_model"));
            }
            cx.notify();
            return false;
        };
        let model_budget = ks_code_core::provider::Model {
            context_window: desc.context_window.min(compact::MAX_EFFECTIVE_WINDOW),
            ..desc.clone()
        }
        .input_budget();
        let summary_cap = compact::MAX_SUMMARY_TOKENS.min((model_budget / 3).max(64));
        let max_output = compact::summary_budget(desc.max_output).min(summary_cap);
        let start_gen = self.compact_gen.get(thread.as_str()).copied().unwrap_or(0);
        let start_state = prior.as_ref().map(|p| (p.up_to_seq, p.is_clear, p.threshold_override));
        let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.compact_running.insert(
            thread.0.clone(),
            CompactJob { stopper: None, stopped: Arc::clone(&stopped) },
        );
        let thread = thread.clone();
        let focus_owned = focus.map(str::to_owned);
        let threshold_override = prior
            .as_ref()
            .and_then(|p| p.threshold_override)
            .or_else(|| self.compact_override.get(thread.as_str()).copied());
        let previous = active_prior.map(|p| Box::new(p.snapshot()));
        cx.notify();

        cx.spawn(async move |this, cx| {
            let background = cx.background_executor().clone();
            let mut rolling_summary = existing_summary;
            let mut err_detail: Option<String> = None;

            // Pre-build initial ordered chunks, shortening old tool outputs and splitting any
            // oversized history so every provider request fits inside `model_budget`.
            let init_prompt = compact::build_incremental_summary_prompt(rolling_summary.as_deref(), focus_owned.as_deref());
            let mut queue: std::collections::VecDeque<String> = {
                let refs: Vec<&Entry> = to_summarize.iter().collect();
                compact::build_summary_chunks(&refs, &init_prompt, model_budget).into()
            };

            while let Some(chunk) = queue.pop_front() {
                if stopped.load(std::sync::atomic::Ordering::Acquire) {
                    break;
                }
                let system = compact::build_incremental_summary_prompt(rolling_summary.as_deref(), focus_owned.as_deref());
                // Re-slice if a growing `rolling_summary` made `system + chunk` exceed `model_budget`.
                let reserve = ks_code_core::context::estimate(&system).saturating_add(32);
                let avail = model_budget.saturating_sub(reserve).max(16);
                let piece_text = if ks_code_core::context::estimate(&chunk) > avail {
                    let mut sub = compact::slice_to_token_budget(&chunk, avail);
                    let first = sub.remove(0);
                    for extra in sub.into_iter().rev() {
                        queue.push_front(extra);
                    }
                    first
                } else {
                    chunk
                };
                let request = ks_code_core::context::Request {
                    model: model.clone(),
                    max_output,
                    system,
                    messages: vec![ks_code_core::context::Message {
                        role: Writer::User,
                        parts: vec![ks_code_core::context::Part::Text(piece_text)],
                    }],
                    folder: None,
                    may_change: false,
                    connectors: false,
                    tools: Vec::new(),
                    write_policy: None,
                };
                let adapter_call = adapter.clone();
                let asked = background.spawn(async move { adapter_call.ask(&request) }).await;
                let mut answer = match asked {
                    Ok(answer) => answer,
                    Err(e) => {
                        err_detail = Some(e.detail);
                        break;
                    }
                };
                let stopper = answer.stopper();
                let keep_going = this.update(cx, |this, _| {
                    if this.ended || stopped.load(std::sync::atomic::Ordering::Acquire) {
                        return false;
                    }
                    if let Some(job) = this.compact_running.get_mut(thread.as_str()) {
                        job.stopper = stopper;
                        true
                    } else {
                        false
                    }
                });
                if !matches!(keep_going, Ok(true)) {
                    return;
                }
                let mut chunk_raw = String::new();
                loop {
                    if stopped.load(std::sync::atomic::Ordering::Acquire) {
                        break;
                    }
                    let (same, piece) = background
                        .spawn(async move {
                            let piece = answer.next();
                            (answer, piece)
                        })
                        .await;
                    answer = same;
                    match piece {
                        Ok(Some(Delta::Text(t))) => chunk_raw.push_str(&t),
                        Ok(Some(_)) => {}
                        Ok(None) => break,
                        Err(e) => {
                            err_detail = Some(e.detail);
                            break;
                        }
                    }
                }
                if err_detail.is_some() || stopped.load(std::sync::atomic::Ordering::Acquire) {
                    break;
                }
                let trimmed = compact::cap_summary(chunk_raw.trim(), summary_cap);
                if trimmed.is_empty() {
                    rolling_summary = Some(String::new());
                    break;
                }
                rolling_summary = Some(trimmed);
            }

            let _ = this.update(cx, |this, cx| {
                let job_removed = this.compact_running.remove(thread.as_str());
                if job_removed.is_none() || this.ended || stopped.load(std::sync::atomic::Ordering::Acquire) {
                    cx.notify();
                    return;
                }
                // Stale-save guard: discard result if `/clear`, Undo, threshold change, or an
                // external write altered this thread's compact state while the summary was running.
                let cur_gen = this.compact_gen.get(thread.as_str()).copied().unwrap_or(0);
                let cur_state = this
                    .data_folder()
                    .and_then(|d| {
                        this.ledger.thread(&thread).ok().flatten().and_then(|m| {
                            compact::resolve_cutoff_for_thread(&this.ledger, &d, &m).ok().flatten()
                        })
                    })
                    .map(|r| (r.up_to_seq, r.is_clear, r.threshold_override));
                if cur_gen != start_gen || cur_state != start_state {
                    cx.notify();
                    return;
                }
                if let Some(reason) = err_detail {
                    if this.is_open(&thread) {
                        this.error = Some(this.language().with("compact.error.failed", "reason", &reason));
                    }
                    cx.notify();
                    return;
                }
                let capped = rolling_summary
                    .map(|s| compact::cap_summary(s.trim(), compact::MAX_SUMMARY_TOKENS))
                    .unwrap_or_default();
                if capped.is_empty() {
                    if this.is_open(&thread) {
                        this.error = Some(this.language().t("compact.error.empty"));
                    }
                    cx.notify();
                    return;
                }
                let summary_tokens = ks_code_core::context::estimate(&capped);
                let candidate = CompactRecord {
                    up_to_seq,
                    summary: capped,
                    is_clear: false,
                    original_tokens: before_tokens,
                    summary_tokens,
                    focus_note: focus_owned,
                    cleared_at_secs: None,
                    threshold_override,
                    suppressed_after_undo: false,
                    retried_too_long,
                    previous,
                };
                match compact::guard_apply(Some(candidate), false, before_tokens, summary_tokens) {
                    compact::ApplyOutcome::Applied(rec) => {
                        this.save_compact_for(&thread, &rec);
                        if let Some((q, m, mode)) = retry_after {
                            this.begin_on(&thread, &q, &m, mode, cx);
                        }
                    }
                    compact::ApplyOutcome::KeptPrevious { reason: compact::KeepReason::NotSmaller } => {
                        if this.is_open(&thread) {
                            this.error = Some(this.language().t("compact.error.not_smaller"));
                        }
                    }
                    compact::ApplyOutcome::KeptPrevious { .. } => {}
                }
                cx.notify();
            });
        })
        .detach();
        true
    }

    pub(in crate::shell) fn try_auto_compact(
        &mut self,
        thread: &ThreadId,
        retry_after: Option<(String, ModelRef, Mode)>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Ok(Some(meta)) = self.ledger.thread(thread) else {
            return false;
        };
        let Ok(entries) = self.ledger.entries(thread) else {
            return false;
        };
        let record = match self.data_folder() {
            Some(data) => match compact::resolve_cutoff_for_thread(&self.ledger, &data, &meta) {
                Ok(rec) => rec,
                Err(msg) => {
                    if self.is_open(thread) {
                        self.error = Some(self.language().with("compact.error.corrupt", "reason", &msg));
                    }
                    return false;
                }
            },
            None => None,
        };
        let is_too_long_retry = retry_after.is_some();
        if record.as_ref().is_some_and(|r| r.suppressed_after_undo) && !is_too_long_retry {
            return false;
        }
        if is_too_long_retry && record.as_ref().is_some_and(|r| r.retried_too_long) {
            return false;
        }
        let view = self.context_view_for_thread(thread, &entries, record.as_ref());
        let Some(limit) = view.threshold_tokens else {
            // `CompactThreshold::Never` never auto-compacts.
            return false;
        };
        if !is_too_long_retry && view.used < limit {
            return false;
        }
        self.start_compact_for(thread, None, is_too_long_retry, retry_after, false, cx)
    }

    pub(in crate::shell) fn compact_running_banner(&self, l: Language, c: Colors, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let open_id = self.open.as_ref().map(|t| t.id.clone())?;
        if !self.compact_running.contains_key(open_id.as_str()) {
            return None;
        }
        let msg = l.t("compact.running");
        Some(
            div()
                .id("compact-running")
                .role(Role::Status)
                .aria_label(msg.clone())
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .py_2()
                .rounded(px(8.))
                .border_1()
                .border_color(c.border)
                .bg(c.raised)
                .child(div().text_size(px(13.)).child(text!(msg)))
                .child(
                    button("compact-stop", l.t("compact.stop"), c)
                        .border_color(c.border)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.stop_compact(&open_id, cx);
                        })),
                ),
        )
    }

    pub(in crate::shell) fn context_pill_and_panel(&self, l: Language, c: Colors, cx: &Context<Self>) -> (AnyElement, Option<AnyElement>) {
        let view = self.current_context_view();
        let shell_weak = cx.entity().downgrade();
        let on_action = move |action: CompactViewAction, window: &mut Window, app: &mut App| {
            let _ = shell_weak.update(app, |this, cx| this.handle_compact_action(action, window, cx));
        };
        let pill = compact_view::render_context_pill(&view, self.compact_ui.context_open, c, l, on_action.clone());
        let panel = self
            .compact_ui
            .context_open
            .then(|| compact_view::render_context_panel(&view, c, l, on_action));
        (pill, panel)
    }

    pub(in crate::shell) fn slash_popup_element(&self, l: Language, c: Colors, cx: &Context<Self>) -> Option<AnyElement> {
        let shell_weak = cx.entity().downgrade();
        let on_action = move |action: CompactViewAction, window: &mut Window, app: &mut App| {
            let _ = shell_weak.update(app, |this, cx| this.handle_compact_action(action, window, cx));
        };
        compact_view::render_slash_popup(&self.compact_ui.slash_popup, c, l, on_action)
    }

    pub(in crate::shell) fn compact_divider_element(&self, l: Language, c: Colors, cx: &Context<Self>) -> Option<AnyElement> {
        let rec = self.compact_record.as_ref()?;
        let divider = if rec.is_clear() {
            DividerState::clear_with(rec.up_to_seq, rec.cleared_at_secs, self.show_earlier_cleared, true)
        } else {
            DividerState::from_record(rec)?
        };
        Some(self.compact_divider_for_state(&divider, l, c, cx))
    }

    pub(in crate::shell) fn compact_divider_for_state(&self, divider: &DividerState, l: Language, c: Colors, cx: &Context<Self>) -> AnyElement {
        let shell_weak = cx.entity().downgrade();
        let on_action = move |action: CompactViewAction, window: &mut Window, app: &mut App| {
            let _ = shell_weak.update(app, |this, cx| this.handle_compact_action(action, window, cx));
        };
        compact_view::render_divider(divider, c, l, on_action)
    }

    pub(in crate::shell) fn summary_modal_element(&self, l: Language, c: Colors, cx: &Context<Self>) -> Option<AnyElement> {
        let shell_weak = cx.entity().downgrade();
        let on_action = move |action: CompactViewAction, window: &mut Window, app: &mut App| {
            let _ = shell_weak.update(app, |this, cx| this.handle_compact_action(action, window, cx));
        };
        compact_view::render_summary_modal(&self.compact_ui.summary_modal, c, l, on_action)
    }

    /// Loads approved project/parent rules for `thread`, or returns `Err(rules)` when first-use
    /// consent must be asked before sending.
    pub(in crate::shell) fn check_project_rules(&self, thread: &ThreadId) -> Result<Vec<ks_code_core::rules::RuleDoc>, Box<(ProjectId, ProjectRules)>> {
        let Some(data) = self.data_folder() else {
            return Ok(Vec::new());
        };
        let Some(proj_id) = self.ledger.thread(thread).ok().flatten().map(|t| t.project) else {
            return Ok(Vec::new());
        };
        let Some(folder) = self
            .projects
            .iter()
            .find(|(p, _)| p.id == proj_id)
            .and_then(|(p, _)| p.folder.as_deref())
        else {
            return Ok(Vec::new());
        };
        let found = rules::load_project_rules(Path::new(folder));
        if found.is_empty() {
            return Ok(Vec::new());
        }
        let store = ConsentStore::open(&self.ledger, &data);
        let key = proj_id.as_str();
        if store.needs_consent(key, &found) {
            return Err(Box::new((proj_id, found)));
        }
        Ok(store.approved_rules(key, &found).into_iter().cloned().collect())
    }

    pub(in crate::shell) fn rules_consent_panel(&self, l: Language, c: Colors, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let open_id = self.open.as_ref().map(|t| t.id.as_str())?;
        let (_, found, t) = self.rules_pending.get(open_id)?;
        if t.thread.as_str() != open_id {
            return None;
        }
        let files: String = found.all().iter().map(|d| d.label.as_str()).collect::<Vec<_>>().join(", ");
        let msg = l.with("rules.consent.text", "files", &files);
        Some(
            div()
                .id("rules-consent")
                .role(Role::Alert)
                .aria_label(msg.clone())
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded(px(8.))
                .border_1()
                .border_color(c.accent)
                .bg(c.raised)
                .child(div().child(text!(msg)))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(primary("rules-allow", l.t("rules.consent.allow"), c).on_click(cx.listener(|this, _, window, cx| {
                            this.answer_rules_consent(true, window, cx);
                        })))
                        .child(button("rules-skip", l.t("rules.consent.skip"), c).border_color(c.border).on_click(cx.listener(|this, _, window, cx| {
                            this.answer_rules_consent(false, window, cx);
                        }))),
                ),
        )
    }

    pub(in crate::shell) fn answer_rules_consent(&mut self, include: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open_id) = self.open.as_ref().map(|t| t.id.0.clone()) else { return };
        let Some((proj_id, found, t)) = self.rules_pending.remove(&open_id) else { return };
        if t.thread.0 != open_id {
            return;
        }
        if include
            && let Some(data) = self.data_folder()
        {
            let mut store = ConsentStore::open(&self.ledger, &data);
            let _ = store.approve(&self.ledger, &data, proj_id.as_str(), &found, found.parent.is_some());
        } else if !include {
            self.rules_skipped.insert(proj_id.0.clone());
        }
        // Always send the current text in the input field (if the user edited it while the prompt was open).
        let current = self.composer.read(cx).text().to_owned();
        let question = if current.trim().is_empty() { t.question.clone() } else { current };
        if self.begin(&question, &t.model, t.mode, window, cx) {
            self.composer.update(cx, |f, cx| f.set("", cx));
        }
        cx.notify();
    }
}
