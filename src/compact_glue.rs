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
        let branch_at = self.ledger.thread(thread).ok().flatten().and_then(|t| t.branch.map(|(_, seq)| seq));
        self.compact_record = self
            .data_folder()
            .and_then(|data| compact::read_for_branch(&self.ledger, &data, thread, branch_at));
    }

    pub(in crate::shell) fn save_compact_for(&mut self, thread: &ThreadId, record: &CompactRecord) {
        if let Some(data) = self.data_folder() {
            let _ = compact::save(&self.ledger, &data, thread, record);
        }
        self.compact_record = Some(record.clone());
    }

    pub(in crate::shell) fn current_context_view(&self) -> ContextView {
        let model_desc = self.model().and_then(|m| self.providers.find(&m).map(|(_, d)| d.clone()));
        let (model_window, max_output) = model_desc.map_or((128_000, 4_000), |d| (d.context_window, d.max_output));
        let mut messages = 0u32;
        let mut files_and_tools = Vec::new();
        let visible_entries: Vec<&Entry> = match self.compact_record.as_ref().filter(|r| r.is_clear() || !r.summary.is_empty()) {
            Some(rec) => compact::entries_after_cutoff(&self.entries, rec),
            None => self.entries.iter().collect(),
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
        let summary = self
            .compact_record
            .as_ref()
            .filter(|r| !r.is_clear() && !r.summary.is_empty())
            .map_or(0, |r| r.summary_tokens);
        let override_t = self
            .open
            .as_ref()
            .and_then(|t| self.compact_record.as_ref().and_then(|r| r.threshold_override).or_else(|| self.compact_override.get(t.id.as_str()).copied()));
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
        let split = compact::split_for_compaction(&self.entries, compact::KEPT_TAIL_TOKENS);
        let Some(up_to_seq) = split.up_to_seq else {
            return;
        };
        let deduped = compact::dedup_file_reads(&split.to_summarize);
        let before_tokens: u32 = split
            .to_summarize
            .iter()
            .map(|e| match &e.body {
                Body::Message { text, .. } => ks_code_core::context::estimate(text),
                Body::Tool { input, result, .. } => {
                    ks_code_core::context::estimate(input)
                        .saturating_add(result.as_ref().map_or(0, |(_, o)| ks_code_core::context::estimate(o)))
                }
                _ => 0,
            })
            .fold(0, u32::saturating_add);
        let mut lines = Vec::new();
        if let Some(note) = focus.map(str::trim).filter(|s| !s.is_empty()) {
            lines.push(format!("Focus: {note}"));
        }
        for e in &deduped {
            match &e.body {
                Body::Message { role, text, .. } => {
                    let who = if *role == Writer::User { "User" } else { "Assistant" };
                    let snippet: String = text.lines().next().unwrap_or("").chars().take(160).collect();
                    if !snippet.is_empty() {
                        lines.push(format!("- {who}: {snippet}"));
                    }
                }
                Body::Tool { name, .. } => {
                    lines.push(format!("- Tool: {name}"));
                }
                _ => {}
            }
        }
        let summary = compact::cap_summary(&lines.join("\n"), compact::MAX_SUMMARY_TOKENS);
        let summary_tokens = ks_code_core::context::estimate(&summary);
        let rec = CompactRecord {
            up_to_seq,
            summary,
            is_clear: false,
            original_tokens: before_tokens,
            summary_tokens,
            focus_note: focus.map(str::to_owned),
            threshold_override: self.compact_override.get(thread.as_str()).copied(),
            suppressed_after_undo: false,
            retried_too_long: false,
            previous: self.compact_record.as_ref().map(|p| Box::new(p.snapshot())),
        };
        if summary_tokens < before_tokens {
            self.save_compact_for(&thread, &rec);
        }
        cx.notify();
    }

    pub(in crate::shell) fn try_auto_compact(&mut self, thread: &ThreadId, cx: &mut Context<Self>) -> bool {
        if self.compact_record.as_ref().is_some_and(|r| r.suppressed_after_undo) {
            return false;
        }
        let view = self.current_context_view();
        let Some(limit) = view.threshold_tokens else {
            return false;
        };
        if view.used < limit {
            return false;
        }
        let before = self.compact_record.as_ref().map(|r| r.up_to_seq);
        self.apply_compact_now(None, cx);
        let after = self.compact_record.as_ref().map(|r| r.up_to_seq);
        let _ = thread;
        after != before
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
