//! Glue connecting `compact_view.rs`, `compact.rs`, `context_view.rs`, `slash.rs`, and `rules.rs`
//! into `Shell` without bloating `shell.rs`.

use ks_code_core::compact::{self, CompactRecord, CompactThreshold};
use ks_code_core::context_view::{self, ContextInput, ContextView, FileOrToolItem};
use ks_code_core::rules::{self, ConsentStore, ProjectRules};
use ks_code_core::slash::{self, CommandKind, SlashCommand};

use crate::compact_view::{self, CompactViewAction, DividerState};

use super::*;

impl Shell {
    pub(in crate::shell) fn load_compact_for(&mut self, thread: &ThreadId) {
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

    pub(in crate::shell) fn save_compact_for(&mut self, thread: &ThreadId, record: &CompactRecord) {
        if let Some(data) = self.data_folder() {
            let _ = compact::save(&self.ledger, &data, thread, record);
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
                global_threshold: CompactThreshold::Auto80,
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
            global_threshold: CompactThreshold::Auto80,
            thread_threshold_override: override_t,
        })
    }

    pub(in crate::shell) fn handle_compact_action(&mut self, action: CompactViewAction, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            CompactViewAction::SelectSlash(kind) => {
                self.compact_ui.slash_popup.dismiss();
                match kind {
                    CommandKind::Clear => self.apply_clear_now(cx),
                    CommandKind::Compact => self.apply_compact_now(None, cx),
                    CommandKind::Swarm => {
                        self.composer.update(cx, |f, cx| f.set("/swarm", cx));
                        self.send(window, cx);
                    }
                    CommandKind::Problem => {
                        self.show_settings_at(Section::Updates, None, window, cx);
                    }
                    _ => {
                        let cmd = format!("/{:?}", kind).to_lowercase();
                        self.composer.update(cx, |f, cx| f.set(&cmd, cx));
                    }
                }
            }
            CompactViewAction::RunSlash(cmd) => {
                self.compact_ui.slash_popup.dismiss();
                match cmd {
                    SlashCommand::Clear => self.apply_clear_now(cx),
                    SlashCommand::Compact { focus } => self.apply_compact_now(focus.as_deref(), cx),
                    SlashCommand::Problem { note } => {
                        if let Some(n) = note {
                            self.journal_note.update(cx, |f, cx| f.set(&n, cx));
                        }
                        self.show_settings_at(Section::Updates, None, window, cx);
                    }
                    _ => {}
                }
            }
            CompactViewAction::UndoClear | CompactViewAction::UndoCompact => {
                if let (Some(thread), Some(rec)) = (self.open.as_ref().map(|t| t.id.clone()), self.compact_record.clone()) {
                    let undone = rec.undo();
                    self.save_compact_for(&thread, &undone);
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
                if let Some(thread) = self.open.as_ref().map(|t| t.id.clone()) {
                    self.compact_override.insert(thread.0.clone(), threshold);
                    if let Some(mut rec) = self.compact_record.clone() {
                        rec.threshold_override = Some(threshold);
                        self.save_compact_for(&thread, &rec);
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
            return;
        }
        let Some(thread) = self.open.as_ref().map(|t| t.id.clone()) else { return };
        let last_seq = self.entries.last().map_or(0, |e| e.seq);
        let rec = CompactRecord::new_clear(last_seq, self.compact_record.as_ref());
        self.save_compact_for(&thread, &rec);
        cx.notify();
    }

    pub(in crate::shell) fn apply_compact_now(&mut self, focus: Option<&str>, cx: &mut Context<Self>) {
        let Some(thread) = self.open.as_ref().map(|t| t.id.clone()) else { return };
        let _ = self.start_compact_for(&thread, focus, false, None, cx);
    }

    pub(in crate::shell) fn stop_compact(&mut self, thread: &ThreadId, cx: &mut Context<Self>) {
        if let Some(mut job) = self.compact_running.remove(thread.as_str()) {
            job.stopped.store(true, std::sync::atomic::Ordering::Release);
            drop(job.stopper.take());
            cx.notify();
        }
    }

    pub(in crate::shell) fn start_compact_for(
        &mut self,
        thread: &ThreadId,
        focus: Option<&str>,
        retried_too_long: bool,
        retry_after: Option<(String, ModelRef, Mode)>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.compact_running.contains_key(thread.as_str()) {
            return false;
        }
        let thread_meta = match self.ledger.thread(thread) {
            Ok(Some(meta)) => meta,
            _ => return false,
        };
        let entries = match self.ledger.entries(thread) {
            Ok(e) => e,
            Err(e) => {
                if self.is_open(thread) {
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
                    if self.is_open(thread) {
                        self.error = Some(self.language().with("compact.error.corrupt", "reason", &msg));
                    }
                    cx.notify();
                    return false;
                }
            },
            None => None,
        };
        // Only entries strictly after the last `/clear` or summary cutoff ever go into `/compact`.
        let visible_entries: Vec<Entry> = match prior.as_ref() {
            Some(rec) => compact::entries_after_cutoff(&entries, rec).into_iter().cloned().collect(),
            None => entries,
        };
        // Never carry a previous summary across a `/clear` line.
        let existing_summary = prior
            .as_ref()
            .filter(|p| !p.is_clear() && !p.summary.trim().is_empty())
            .map(|p| p.summary.clone());
        let split = compact::split_for_compaction(&visible_entries, compact::KEPT_TAIL_TOKENS);
        let Some(up_to_seq) = split.up_to_seq else {
            return false;
        };
        let deduped = compact::dedup_file_reads(&split.to_summarize);
        let transcript = format_entries_for_summary(&deduped);
        if transcript.trim().is_empty() {
            return false;
        }
        let mut before_tokens = compact::token_stats(&split.to_summarize, "").0;
        if let Some(prev) = &existing_summary {
            before_tokens = before_tokens.saturating_add(ks_code_core::context::estimate(prev));
        }
        let model = thread_meta.model.clone().or_else(|| self.model());
        let Some(model) = model else {
            if self.is_open(thread) {
                self.error = Some(self.language().t("compact.error.no_model"));
            }
            cx.notify();
            return false;
        };
        let Some((adapter, desc)) = self.providers.find(&model).map(|(a, d)| (a.clone(), d.clone())) else {
            if self.is_open(thread) {
                self.error = Some(self.language().t("compact.error.no_model"));
            }
            cx.notify();
            return false;
        };
        let system = compact::build_incremental_summary_prompt(existing_summary.as_deref(), focus);
        let request = ks_code_core::context::Request {
            model: model.clone(),
            max_output: compact::summary_budget(desc.max_output),
            system,
            messages: vec![ks_code_core::context::Message {
                role: Writer::User,
                parts: vec![ks_code_core::context::Part::Text(transcript)],
            }],
            folder: None,
            may_change: false,
            connectors: false,
            tools: Vec::new(),
        };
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
        let previous = prior.as_ref().map(|p| Box::new(p.snapshot()));
        cx.notify();

        cx.spawn(async move |this, cx| {
            let background = cx.background_executor().clone();
            let asked = background.spawn(async move { adapter.ask(&request) }).await;
            let mut answer = match asked {
                Ok(answer) => answer,
                Err(e) => {
                    let _ = this.update(cx, |this, cx| {
                        this.compact_running.remove(thread.as_str());
                        if !this.ended && !stopped.load(std::sync::atomic::Ordering::Acquire) && this.is_open(&thread) {
                            this.error = Some(this.language().with("compact.error.failed", "reason", &e.detail));
                        }
                        cx.notify();
                    });
                    return;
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
            let mut summary_raw = String::new();
            let mut err_detail: Option<String> = None;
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
                    Ok(Some(Delta::Text(chunk))) => summary_raw.push_str(&chunk),
                    Ok(Some(_)) => {}
                    Ok(None) => break,
                    Err(e) => {
                        err_detail = Some(e.detail);
                        break;
                    }
                }
            }
            let _ = this.update(cx, |this, cx| {
                let job_removed = this.compact_running.remove(thread.as_str());
                if job_removed.is_none() || this.ended || stopped.load(std::sync::atomic::Ordering::Acquire) {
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
                let capped = compact::cap_summary(summary_raw.trim(), compact::MAX_SUMMARY_TOKENS);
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
        self.start_compact_for(thread, None, is_too_long_retry, retry_after, cx)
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

    pub(in crate::shell) fn try_intercept_slash(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(Ok(cmd)) = slash::parse(text) else {
            return false;
        };
        match cmd {
            SlashCommand::Clear | SlashCommand::Compact { .. } | SlashCommand::Problem { .. } => {
                self.handle_compact_action(CompactViewAction::RunSlash(cmd), window, cx);
                true
            }
            _ => false,
        }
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
        let divider = DividerState::from_record(rec)?;
        let shell_weak = cx.entity().downgrade();
        let on_action = move |action: CompactViewAction, window: &mut Window, app: &mut App| {
            let _ = shell_weak.update(app, |this, cx| this.handle_compact_action(action, window, cx));
        };
        Some(compact_view::render_divider(&divider, c, l, on_action))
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

fn format_entries_for_summary(entries: &[Entry]) -> String {
    let mut lines = Vec::new();
    for e in entries {
        match &e.body {
            Body::Message { role, text, .. } => {
                let who = if *role == Writer::User { "User" } else { "Assistant" };
                lines.push(format!("{who}: {text}"));
            }
            Body::Tool { name, input, result, .. } => {
                let out = result.as_ref().map_or("", |(_, o)| o.as_str());
                if out.is_empty() {
                    lines.push(format!("Tool {name}({input})"));
                } else {
                    lines.push(format!("Tool {name}({input}) -> {out}"));
                }
            }
            Body::Spec { text, .. } => {
                lines.push(format!("Locked spec: {text}"));
            }
            _ => {}
        }
    }
    lines.join("\n\n")
}
