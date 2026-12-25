//! Read-only quick side question modal (`/btw`, `Spec 09 §5`, `Spec 38 A13`).
//!
//! Compiles a snapshot of the open conversation without mutating `entries` or writing anything
//! to the ledger, strips all tool/folder/write capabilities, and streams the answer in an
//! independent GPUI entity that works even while a main turn is running.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::prelude::FluentBuilder;
use gpui::{
    ClipboardItem, Context, EventEmitter, FocusHandle, Focusable, FontWeight,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use ks_code_core::context::{self, CompileError, Request};
use ks_code_core::ledger::{Body, Entry, MessageId, ModelRef, Role as LedgerRole};
use ks_code_core::provider::{Adapter, Delta, Model, Stopper};

use crate::strings::{Language, Texts};
use crate::theme::{BODY_LINE, COMPACT_LINE, Colors};

/// Fallback system instruction used when the caller passes an empty `system_note`.
pub const DEFAULT_BTW_SYSTEM_NOTE: &str = "This is a quick read-only side question (/btw) about the conversation. You have no tools, cannot change any files, and this exchange will not be saved. Answer briefly and directly.";

/// Prefix added to the synthetic side-question message when the conversation currently ends with
/// an unanswered user message or an in-flight tool call, so the model answers only the `/btw`
/// question instead of executing the running main turn.
pub const SIDE_QUESTION_PREFIX: &str = "[Quick side question (/btw) — answer only this, briefly:]";

/// Picks the model for `/btw`: prefers `"Model for helpers"` when configured, otherwise falls
/// back to the conversation's open model.
pub fn pick_btw_model(
    helper_model: Option<&ModelRef>,
    open_model: Option<&ModelRef>,
) -> Option<ModelRef> {
    helper_model.or(open_model).cloned()
}

/// Builds a strictly read-only [`Request`] for a `/btw` side question from the conversation's
/// entries without mutating `entries` or writing anything to the ledger.
pub fn build_btw_request(
    entries: &[Entry],
    model_desc: &Model,
    model_ref: &ModelRef,
    question: &str,
    system_note: &str,
) -> Result<Request, CompileError> {
    build_btw_request_with_summary(entries, model_desc, model_ref, question, system_note, None)
}

/// Same as [`build_btw_request`], additionally passing an optional compacted conversation summary
/// into `context::compile_with_summary`.
pub fn build_btw_request_with_summary(
    entries: &[Entry],
    model_desc: &Model,
    model_ref: &ModelRef,
    question: &str,
    system_note: &str,
    summary: Option<&str>,
) -> Result<Request, CompileError> {
    let trimmed = question.trim();
    if trimmed.is_empty() {
        return Err(CompileError::NoQuestion);
    }

    let mut snapshot: Vec<Entry> = entries.to_vec();
    let has_inflight_turn = entries
        .iter()
        .rev()
        .find(|e| !matches!(e.body, Body::ModelSwitched { .. } | Body::Spec { .. }))
        .is_some_and(|e| {
            matches!(
                e.body,
                Body::Message { role: LedgerRole::User, .. } | Body::Tool { result: None, .. }
            )
        });
    let side_text = if has_inflight_turn {
        format!("{SIDE_QUESTION_PREFIX}\n{trimmed}")
    } else {
        trimmed.to_owned()
    };
    let next_seq = entries.last().map_or(1, |e| e.seq.saturating_add(1));
    snapshot.push(Entry {
        seq: next_seq,
        at_ms: 0,
        inherited: false,
        body: Body::Message {
            id: MessageId("btw-side-question".into()),
            role: LedgerRole::User,
            text: side_text,
            model: None,
        },
    });

    // Compile with `tools: false` so no historical `Part::ToolCall` / `Part::ToolResult` parts
    // are emitted into a request that has an empty `tools` list.
    let read_only_model = Model {
        tools: false,
        ..model_desc.clone()
    };
    let system = if system_note.trim().is_empty() {
        DEFAULT_BTW_SYSTEM_NOTE
    } else {
        system_note
    };

    let compiled = context::compile_with_summary(
        &snapshot,
        &read_only_model,
        model_ref,
        system,
        None,
        summary,
    )?;

    let mut request = compiled.request;
    // Enforce zero side effects unconditionally.
    request.folder = None;
    request.may_change = false;
    request.connectors = false;
    request.tools = Vec::new();
    request.write_policy = None;
    Ok(request)
}

/// Lifecycle state of a `/btw` side question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BtwStatus {
    Loading,
    Streaming,
    Done,
    Failed(String),
}

/// Events emitted by [`BtwModalView`] so `Shell` can unmount the modal cleanly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BtwEvent {
    Closed,
}

/// Headless state backing [`BtwModalView`]. Separated so state transitions can be tested without
/// spinning up a GPUI window.
pub struct BtwState {
    pub question: String,
    pub model_label: String,
    pub answer: String,
    pub status: BtwStatus,
    pub copied: bool,
    pub stopper: Option<Stopper>,
    pub stopped: Arc<AtomicBool>,
    pub generation: u64,
}

impl BtwState {
    pub fn new(question: impl Into<String>, model_label: impl Into<String>) -> Self {
        Self {
            question: question.into(),
            model_label: model_label.into(),
            answer: String::new(),
            status: BtwStatus::Loading,
            copied: false,
            stopper: None,
            stopped: Arc::new(AtomicBool::new(false)),
            generation: 0,
        }
    }

    /// Cancels any active request and prepares a fresh generation for streaming.
    pub fn begin_generation(&mut self) -> (u64, Arc<AtomicBool>) {
        self.stop_in_flight();
        self.generation = self.generation.wrapping_add(1);
        let stopped = Arc::new(AtomicBool::new(false));
        self.stopped = Arc::clone(&stopped);
        self.answer.clear();
        self.copied = false;
        self.status = BtwStatus::Loading;
        (self.generation, stopped)
    }

    /// Appends a streamed text piece if `generation` is still current.
    pub fn append_text(&mut self, generation: u64, chunk: &str) -> bool {
        if generation != self.generation || self.stopped.load(Ordering::Acquire) {
            return false;
        }
        if !chunk.is_empty() {
            self.answer.push_str(chunk);
            self.status = BtwStatus::Streaming;
        }
        true
    }

    /// Marks the active generation finished.
    pub fn finish(&mut self, generation: u64) -> bool {
        if generation != self.generation || self.stopped.load(Ordering::Acquire) {
            return false;
        }
        self.stopper = None;
        self.status = BtwStatus::Done;
        true
    }

    /// Records a failure for the active generation.
    pub fn fail(&mut self, generation: u64, detail: impl Into<String>) -> bool {
        if generation != self.generation {
            return false;
        }
        self.stopper = None;
        self.status = BtwStatus::Failed(detail.into());
        true
    }

    /// Signals and drops any running provider stopper.
    pub fn stop_in_flight(&mut self) {
        self.stopped.store(true, Ordering::Release);
        drop(self.stopper.take());
    }

    pub fn is_active(&self) -> bool {
        matches!(self.status, BtwStatus::Loading | BtwStatus::Streaming)
    }

    /// Text placed on the clipboard when the user clicks `"Copy"`.
    pub fn clipboard_text(&self) -> Option<&str> {
        (!self.answer.is_empty()).then_some(self.answer.as_str())
    }

    pub fn mark_copied(&mut self) {
        if !self.answer.is_empty() {
            self.copied = true;
        }
    }
}

/// Independent modal entity displaying a `/btw` side question and its streaming/final answer.
///
/// Never touches `Shell.running`, `Shell.entries`, or the ledger.
pub struct BtwModalView {
    state: BtwState,
    focus_handle: FocusHandle,
    language: Language,
    colors: Colors,
}

impl BtwModalView {
    pub fn new(
        question: impl Into<String>,
        model_label: impl Into<String>,
        language: Language,
        colors: Colors,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            state: BtwState::new(question, model_label),
            focus_handle: cx.focus_handle(),
            language,
            colors,
        }
    }

    pub fn state(&self) -> &BtwState {
        &self.state
    }

    pub fn set_look(&mut self, language: Language, colors: Colors, cx: &mut Context<Self>) {
        self.language = language;
        self.colors = colors;
        cx.notify();
    }

    /// Shows an immediate error without starting a provider call.
    pub fn set_failed(&mut self, detail: impl Into<String>, cx: &mut Context<Self>) {
        self.state.stop_in_flight();
        self.state.status = BtwStatus::Failed(detail.into());
        cx.notify();
    }

    /// Sets a completed answer directly (for tests or precomputed messages).
    pub fn set_answer(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.state.stop_in_flight();
        self.state.answer = text.into();
        self.state.status = BtwStatus::Done;
        self.state.copied = false;
        cx.notify();
    }

    /// Starts streaming `request` through `adapter` on a background executor.
    /// Any tool deltas emitted by a misbehaving provider are ignored.
    pub fn start_stream(
        &mut self,
        adapter: Arc<dyn Adapter>,
        mut request: Request,
        cx: &mut Context<Self>,
    ) {
        // Re-assert read-only guarantees right before dispatch.
        request.folder = None;
        request.may_change = false;
        request.connectors = false;
        request.tools = Vec::new();
        request.write_policy = None;

        let (generation, stopped) = self.state.begin_generation();
        cx.notify();

        cx.spawn(async move |this, cx| {
            let background = cx.background_executor().clone();
            let ask_adapter = Arc::clone(&adapter);
            let asked = background
                .spawn(async move { ask_adapter.ask(&request) })
                .await;

            let mut answer = match asked {
                Ok(answer) => answer,
                Err(err) => {
                    let _ = this.update(cx, |this, cx| {
                        if this.state.fail(generation, err.detail) {
                            cx.notify();
                        }
                    });
                    return;
                }
            };

            let stopper = answer.stopper();
            let keep_going = this.update(cx, |this, _| {
                if this.state.generation != generation || stopped.load(Ordering::Acquire) {
                    return false;
                }
                this.state.stopper = stopper;
                true
            });
            if !matches!(keep_going, Ok(true)) {
                return;
            }

            loop {
                if stopped.load(Ordering::Acquire) {
                    return;
                }
                let (same, piece) = background
                    .spawn(async move {
                        let piece = answer.next();
                        (answer, piece)
                    })
                    .await;
                answer = same;

                if stopped.load(Ordering::Acquire) {
                    return;
                }

                match piece {
                    Ok(Some(Delta::Text(chunk))) => {
                        let updated = this.update(cx, |this, cx| {
                            if this.state.append_text(generation, &chunk) {
                                cx.notify();
                                true
                            } else {
                                false
                            }
                        });
                        if !matches!(updated, Ok(true)) {
                            return;
                        }
                    }
                    Ok(Some(_)) => {
                        // Read-only side question: ignore any unexpected tool deltas.
                    }
                    Ok(None) => {
                        let _ = this.update(cx, |this, cx| {
                            if this.state.finish(generation) {
                                cx.notify();
                            }
                        });
                        return;
                    }
                    Err(err) => {
                        let _ = this.update(cx, |this, cx| {
                            if this.state.fail(generation, err.detail) {
                                cx.notify();
                            }
                        });
                        return;
                    }
                }
            }
        })
        .detach();
    }

    /// Copies the current answer text to the clipboard if non-empty.
    pub fn copy_answer(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.state.clipboard_text().map(str::to_owned) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.state.mark_copied();
            cx.notify();
        }
    }

    /// Stops any in-flight stream and emits [`BtwEvent::Closed`].
    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.state.stop_in_flight();
        cx.emit(BtwEvent::Closed);
        cx.notify();
    }

    fn current_look(&self, cx: &Context<Self>) -> (Language, Colors) {
        cx.try_global::<crate::shell::Look>()
            .map(|look| (look.language, look.colors))
            .unwrap_or((self.language, self.colors))
    }

    fn modal_button(
        id: &'static str,
        label: SharedString,
        primary_style: bool,
        c: Colors,
    ) -> gpui::Stateful<gpui::Div> {
        let (bg, fg, border) = if primary_style {
            (c.accent, c.on_accent, c.accent)
        } else {
            (c.raised, c.text, c.border)
        };
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(label.clone())
            .px_3()
            .py_1()
            .rounded(px(6.))
            .border_1()
            .border_color(border)
            .bg(bg)
            .text_size(px(13.))
            .line_height(px(13. * COMPACT_LINE))
            .text_color(fg)
            .cursor_pointer()
            .child(label)
    }
}

impl Drop for BtwModalView {
    fn drop(&mut self) {
        self.state.stop_in_flight();
    }
}

impl EventEmitter<BtwEvent> for BtwModalView {}

impl Focusable for BtwModalView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for BtwModalView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (l, c) = self.current_look(cx);
        let title = l.t("btw.title");
        let note = l.t("btw.note");
        let can_copy = self.state.clipboard_text().is_some();
        let copy_label = if self.state.copied {
            l.t("btw.copied")
        } else {
            l.t("btw.copy")
        };

        let answer_body = match &self.state.status {
            BtwStatus::Loading => div()
                .id("btw-loading")
                .role(Role::Status)
                .text_size(px(13.))
                .line_height(px(13. * BODY_LINE))
                .text_color(c.subtle)
                .child(l.t("btw.thinking"))
                .into_any_element(),
            BtwStatus::Streaming => div()
                .id("btw-answer-streaming")
                .role(Role::Status)
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_size(px(13.))
                        .line_height(px(13. * BODY_LINE))
                        .text_color(c.text)
                        .child(SharedString::from(self.state.answer.clone())),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(12. * COMPACT_LINE))
                        .text_color(c.subtle)
                        .child(l.t("btw.thinking")),
                )
                .into_any_element(),
            BtwStatus::Done => div()
                .id("btw-answer-done")
                .text_size(px(13.))
                .line_height(px(13. * BODY_LINE))
                .text_color(c.text)
                .child(SharedString::from(self.state.answer.clone()))
                .into_any_element(),
            BtwStatus::Failed(reason) => {
                let msg = l.with("btw.error.failed", "reason", reason);
                div()
                    .id("btw-answer-error")
                    .role(Role::Alert)
                    .aria_label(msg.clone())
                    .text_size(px(13.))
                    .line_height(px(13. * BODY_LINE))
                    .text_color(c.warning)
                    .child(msg)
                    .into_any_element()
            }
        };

        let model_pill = (!self.state.model_label.is_empty()).then(|| {
            let text = l.with("btw.model_label", "model", &self.state.model_label);
            div()
                .px_2()
                .py(px(2.))
                .rounded(px(4.))
                .border_1()
                .border_color(c.hairline)
                .bg(c.raised)
                .text_size(px(11.))
                .line_height(px(11. * COMPACT_LINE))
                .text_color(c.subtle)
                .child(text)
        });

        div()
            .id("btw-modal")
            .role(Role::Dialog)
            .aria_label(title.clone())
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.close(cx);
                    cx.stop_propagation();
                }
            }))
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .w(px(560.))
            .max_w(px(640.))
            .rounded(px(10.))
            .border_1()
            .border_color(c.border)
            .bg(c.surface)
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .min_w_0()
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_size(px(15.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .line_height(px(15. * COMPACT_LINE))
                                            .text_color(c.text)
                                            .child(title),
                                    )
                                    .children(model_pill),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .line_height(px(12. * COMPACT_LINE))
                                    .text_color(c.subtle)
                                    .child(note),
                            ),
                    )
                    .child(
                        Self::modal_button("btw-close-top", l.t("btw.close"), false, c)
                            .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(12. * COMPACT_LINE))
                            .text_color(c.subtle)
                            .child(l.t("btw.question_label")),
                    )
                    .child(
                        div()
                            .id("btw-question")
                            .p_2()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(c.hairline)
                            .bg(c.bg)
                            .text_size(px(13.))
                            .line_height(px(13. * BODY_LINE))
                            .text_color(c.text)
                            .child(SharedString::from(self.state.question.clone())),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(12. * COMPACT_LINE))
                            .text_color(c.subtle)
                            .child(l.t("btw.answer_label")),
                    )
                    .child(
                        div()
                            .id("btw-answer-scroll")
                            .min_h(px(64.))
                            .max_h(px(360.))
                            .overflow_y_scroll()
                            .p_3()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(c.hairline)
                            .bg(c.bg)
                            .child(answer_body),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(12. * COMPACT_LINE))
                            .text_color(c.subtle)
                            .child(l.t("btw.hint.esc")),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when(can_copy, |row| {
                                row.child(
                                    Self::modal_button("btw-copy", copy_label, true, c)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.copy_answer(cx);
                                        })),
                                )
                            })
                            .child(
                                Self::modal_button("btw-close", l.t("btw.close"), false, c)
                                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ks_code_core::context::Part;
    use ks_code_core::ledger::{CallId, MessageId, ToolStatus};

    fn test_model_desc(tools: bool) -> Model {
        Model {
            id: "helper-mini".into(),
            name: "Helper Mini".into(),
            context_window: 128_000,
            max_output: 4_096,
            tools,
            sees: false,
            tier: ks_code_core::provider::Tier::Fast,
        }
    }

    fn user_entry(seq: i64, text: &str) -> Entry {
        Entry {
            seq,
            at_ms: seq * 1000,
            inherited: false,
            body: Body::Message {
                id: MessageId(format!("m-{seq}")),
                role: LedgerRole::User,
                text: text.into(),
                model: None,
            },
        }
    }

    fn assistant_entry(seq: i64, text: &str) -> Entry {
        Entry {
            seq,
            at_ms: seq * 1000,
            inherited: false,
            body: Body::Message {
                id: MessageId(format!("m-{seq}")),
                role: LedgerRole::Assistant,
                text: text.into(),
                model: Some(ModelRef::new("main", "big")),
            },
        }
    }

    fn message_text(req: &Request) -> String {
        req.messages
            .iter()
            .flat_map(|m| m.parts.iter())
            .filter_map(|p| match p {
                Part::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn enforces_zero_side_effects_and_does_not_mutate_entries() {
        let entries = vec![
            user_entry(1, "Please refactor auth.rs"),
            assistant_entry(2, "Sure, I updated auth.rs."),
            Entry {
                seq: 3,
                at_ms: 3000,
                inherited: false,
                body: Body::Tool {
                    id: CallId("c-1".into()),
                    name: "edit_file".into(),
                    input: "{\"path\":\"auth.rs\"}".into(),
                    result: Some((ToolStatus::Done, "updated".into())),
                },
            },
            assistant_entry(4, "Done refactoring auth.rs."),
        ];
        let original = entries.clone();
        let target = ModelRef::new("helper", "mini");
        let req = build_btw_request(
            &entries,
            &test_model_desc(true),
            &target,
            "What does auth.rs return on expired token?",
            "",
        )
        .expect("btw request should compile");

        assert_eq!(entries, original, "entries slice must remain untouched");
        assert!(req.tools.is_empty(), "btw must send zero tools");
        assert!(!req.may_change, "btw must never allow changes");
        assert!(req.folder.is_none(), "btw must never attach project folder");
        assert!(!req.connectors, "btw must disable connectors");
        assert!(req.write_policy.is_none(), "btw must have no write policy");
        assert_eq!(req.model, target);
        assert!(
            req.system.starts_with(DEFAULT_BTW_SYSTEM_NOTE),
            "system prompt should start with btw default note, got: {}",
            req.system
        );

        // No structured ToolCall/ToolResult parts even when the underlying model supports tools.
        assert!(
            req.messages
                .iter()
                .flat_map(|m| m.parts.iter())
                .all(|p| matches!(p, Part::Text(_)))
        );
        let text = message_text(&req);
        assert!(text.contains("Please refactor auth.rs"));
        assert!(text.contains("What does auth.rs return on expired token?"));
    }

    #[test]
    fn works_while_main_turn_is_running() {
        let entries = vec![
            user_entry(1, "Run full test suite and fix failures"),
            assistant_entry(2, "Running tests now..."),
            Entry {
                seq: 3,
                at_ms: 3000,
                inherited: false,
                body: Body::Tool {
                    id: CallId("c-running".into()),
                    name: "run_command".into(),
                    input: "{\"cmd\":\"cargo test\"}".into(),
                    result: None,
                },
            },
        ];
        let target = ModelRef::new("helper", "mini");
        let req = build_btw_request(
            &entries,
            &test_model_desc(true),
            &target,
            "Which crate is slowest?",
            "Custom read-only note",
        )
        .expect("btw must compile even with an in-flight tool call");

        assert!(
            req.system.starts_with("Custom read-only note"),
            "system prompt should start with custom note, got: {}",
            req.system
        );
        assert!(req.tools.is_empty());
        assert!(!req.may_change);
        assert!(req.folder.is_none());
        let text = message_text(&req);
        assert!(text.contains(SIDE_QUESTION_PREFIX));
        assert!(text.contains("Which crate is slowest?"));
    }

    #[test]
    fn rejects_empty_or_whitespace_question() {
        let entries = vec![user_entry(1, "Hello"), assistant_entry(2, "Hi!")];
        let target = ModelRef::new("helper", "mini");
        let desc = test_model_desc(false);

        assert_eq!(
            build_btw_request(&entries, &desc, &target, "", "note"),
            Err(CompileError::NoQuestion)
        );
        assert_eq!(
            build_btw_request(&entries, &desc, &target, "   \n\t  ", "note"),
            Err(CompileError::NoQuestion)
        );
    }

    #[test]
    fn pick_btw_model_prefers_helper_model_and_falls_back_to_open_model() {
        let helper = ModelRef::new("openrouter", "mini");
        let open = ModelRef::new("anthropic", "sonnet");

        assert_eq!(pick_btw_model(Some(&helper), Some(&open)), Some(helper.clone()));
        assert_eq!(pick_btw_model(Some(&helper), None), Some(helper));
        assert_eq!(pick_btw_model(None, Some(&open)), Some(open));
        assert_eq!(pick_btw_model(None, None), None);
    }

    #[test]
    fn state_handles_streaming_errors_stop_and_clipboard() {
        let mut st = BtwState::new("Quick question?", "helper/mini");
        assert_eq!(st.status, BtwStatus::Loading);
        assert!(st.clipboard_text().is_none());

        let (gen1, stopped1) = st.begin_generation();
        assert!(st.append_text(gen1, "First "));
        assert!(st.append_text(gen1, "part."));
        assert_eq!(st.status, BtwStatus::Streaming);
        assert_eq!(st.clipboard_text(), Some("First part."));

        let (gen2, _stopped2) = st.begin_generation();
        assert!(stopped1.load(Ordering::Acquire), "new generation must stop old one");
        assert!(!st.append_text(gen1, "stale"), "stale chunks must be ignored");
        assert!(st.append_text(gen2, "Fresh answer"));
        assert!(st.finish(gen2));
        assert_eq!(st.status, BtwStatus::Done);
        st.mark_copied();
        assert!(st.copied);

        assert!(st.fail(gen2, "network down"));
        assert_eq!(st.status, BtwStatus::Failed("network down".into()));
    }
}
