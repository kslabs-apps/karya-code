//! Read-only quick side question right-hand pane (`/btw`, `Spec 09 §5`, `Spec 38 A13`, `Spec 39`).
//!
//! Compiles a fresh read-only snapshot of the open conversation plus prior side Q&A turns without
//! mutating `entries` or writing anything to the ledger, strips all tool/folder/write
//! capabilities, and streams answers in an independent right-hand GPUI pane that works even while
//! a main turn is running.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::prelude::FluentBuilder;
use gpui::{
    AppContext, ClipboardItem, Context, ElementId, Entity, EventEmitter, FocusHandle, Focusable,
    FontWeight, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseMoveEvent,
    ParentElement, Render, Role, ScrollHandle, SharedString, StatefulInteractiveElement, Styled,
    Subscription, Window, canvas, div, px,
};
use ks_code_core::context::{self, CompileError, Request};
use ks_code_core::ledger::{Body, Entry, MessageId, ModelRef, Role as LedgerRole};
use ks_code_core::provider::{Adapter, Delta, Model, Stopper};

use crate::field::{Field, FieldEvent};
use crate::selectable_text::{
    ChatSelectionState, CopyableRow, SelectableSegment, SelectionChangeCallback,
    selection_highlight_color,
};
use crate::strings::{Language, Texts};
use crate::theme::{BODY_LINE, COMPACT_LINE, Colors};

/// Fallback system instruction used when the caller passes an empty `system_note`.
pub const DEFAULT_BTW_SYSTEM_NOTE: &str = "This is a quick read-only side question (/btw) about the conversation. You have no tools, cannot change any files, and this exchange will not be saved. Answer briefly and directly.";

/// Prefix added to the first synthetic side-question message when the conversation currently ends
/// with an unanswered user message or an in-flight tool call, so the model answers only the `/btw`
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
    build_btw_request_with_history(entries, &[], model_desc, model_ref, question, system_note, None)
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
    build_btw_request_with_history(
        entries,
        &[],
        model_desc,
        model_ref,
        question,
        system_note,
        summary,
    )
}

/// Builds a strictly read-only multi-turn [`Request`] combining the main chat's current `entries`
/// and optional compacted `summary`, all prior completed `(question, answer)` pairs in `history`,
/// and the new `question`. Never mutates `entries` or writes anything to the ledger.
pub fn build_btw_request_with_history(
    entries: &[Entry],
    history: &[(String, String)],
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
    let mut next_seq = entries.last().map_or(1, |e| e.seq.saturating_add(1));
    let mut prefixed_first = false;

    for (idx, (prev_q, prev_a)) in history.iter().enumerate() {
        let pq = prev_q.trim();
        let pa = prev_a.trim();
        if !pq.is_empty() {
            let text = if has_inflight_turn && !prefixed_first {
                prefixed_first = true;
                format!("{SIDE_QUESTION_PREFIX}\n{pq}")
            } else {
                pq.to_owned()
            };
            snapshot.push(Entry {
                seq: next_seq,
                at_ms: 0,
                inherited: false,
                body: Body::Message {
                    id: MessageId(format!("btw-history-q-{idx}")),
                    role: LedgerRole::User,
                    text,
                    model: None,
                },
            });
            next_seq = next_seq.saturating_add(1);
        }
        if !pa.is_empty() {
            snapshot.push(Entry {
                seq: next_seq,
                at_ms: 0,
                inherited: false,
                body: Body::Message {
                    id: MessageId(format!("btw-history-a-{idx}")),
                    role: LedgerRole::Assistant,
                    text: pa.to_owned(),
                    model: Some(model_ref.clone()),
                },
            });
            next_seq = next_seq.saturating_add(1);
        }
    }

    let side_text = if has_inflight_turn && !prefixed_first {
        format!("{SIDE_QUESTION_PREFIX}\n{trimmed}")
    } else {
        trimmed.to_owned()
    };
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

/// One side question/answer exchange inside [`BtwView`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BtwExchange {
    pub question: String,
    pub answer: String,
    pub error: Option<String>,
    pub done: bool,
    pub stopped: bool,
}

impl BtwExchange {
    pub fn new(question: impl Into<String>) -> Self {
        Self {
            question: question.into(),
            answer: String::new(),
            error: None,
            done: false,
            stopped: false,
        }
    }

    pub fn is_active(&self) -> bool {
        !self.done
    }

    pub fn is_completed(&self) -> bool {
        self.done && !self.stopped && self.error.is_none() && !self.answer.trim().is_empty()
    }

    pub fn clipboard_text(&self) -> Option<&str> {
        (!self.answer.is_empty()).then_some(self.answer.as_str())
    }
}

/// Events emitted by `/btw` views so `Shell` can route follow-ups or unmount the pane cleanly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BtwEvent {
    /// User submitted a follow-up side question in the pane's own composer.
    Ask(String),
    /// User closed the right-hand side pane (`X` button or `Escape`).
    Close,
    /// Legacy event emitted by [`BtwModalView`].
    Closed,
}

/// Shared button style helper for `/btw` header, copy, send, and stop buttons.
fn btw_button(
    id: impl Into<ElementId>,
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
        .id(id.into())
        .role(Role::Button)
        .aria_label(label.clone())
        .px_2()
        .py_1()
        .rounded(px(6.))
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_size(px(12.))
        .line_height(px(12. * COMPACT_LINE))
        .text_color(fg)
        .cursor_pointer()
        .child(label)
}

/// Multi-turn, read-only right-hand side pane for `/btw` (`Spec 39`).
///
/// Holds its own exchanges, composer [`Field`], scroll handle, text selection state, and stream
/// stopper. Never mutates `Shell.entries`, `Shell.running`, or the ledger.
pub struct BtwView {
    exchanges: Vec<BtwExchange>,
    model_name: String,
    composer: Entity<Field>,
    _composer_sub: Subscription,
    scroll_handle: ScrollHandle,
    chat_focus: FocusHandle,
    pane_focus: FocusHandle,
    chat_selection: Rc<RefCell<ChatSelectionState>>,
    copied_index: Option<usize>,
    stopper: Option<Stopper>,
    stopped: Arc<AtomicBool>,
    generation: u64,
    language: Language,
    colors: Colors,
}

impl BtwView {
    /// Creates an empty right-hand `/btw` side pane (used for bare `/btw` or before streaming).
    pub fn new_pane(
        model_name: impl Into<String>,
        dark: bool,
        lang: Language,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let composer = cx.new(|cx| {
            let mut field = Field::new("btw-composer", 5, cx);
            field.set_words(lang.t("btw.question_label"), lang.t("btw.placeholder"), cx);
            field
        });
        let sub = cx.subscribe(&composer, |this, field, event: &FieldEvent, cx| match event {
            FieldEvent::Submit => {
                let text = field.read(cx).text().trim().to_owned();
                if !text.is_empty() && !this.is_running() {
                    field.update(cx, |f, cx| f.set("", cx));
                    cx.emit(BtwEvent::Ask(text));
                }
            }
            FieldEvent::Cancel => {
                this.close(cx);
            }
            _ => {}
        });
        let composer_focus = composer.read(cx).focus_handle(cx);
        window.focus(&composer_focus, cx);

        Self {
            exchanges: Vec::new(),
            model_name: model_name.into(),
            composer,
            _composer_sub: sub,
            scroll_handle: ScrollHandle::new(),
            chat_focus: cx.focus_handle(),
            pane_focus: cx.focus_handle(),
            chat_selection: Rc::new(RefCell::new(ChatSelectionState::new())),
            copied_index: None,
            stopper: None,
            stopped: Arc::new(AtomicBool::new(false)),
            generation: 0,
            language: lang,
            colors: Colors::new(dark),
        }
    }

    pub fn exchanges(&self) -> &[BtwExchange] {
        &self.exchanges
    }

    pub fn is_running(&self) -> bool {
        self.exchanges.last().is_some_and(BtwExchange::is_active)
    }

    pub fn model_name(&self) -> &str {
        &self.model_name
    }

    pub fn set_model_name(&mut self, model_name: impl Into<String>, cx: &mut Context<Self>) {
        self.model_name = model_name.into();
        cx.notify();
    }

    /// Returns all completed `(question, answer)` pairs so `Shell` can pass them into follow-up
    /// `/btw` requests via [`build_btw_request_with_history`].
    pub fn completed_history(&self) -> Vec<(String, String)> {
        self.exchanges
            .iter()
            .filter(|ex| ex.is_completed())
            .map(|ex| (ex.question.clone(), ex.answer.clone()))
            .collect()
    }

    pub fn focus_composer(&self, window: &mut Window, cx: &mut Context<Self>) {
        let fh = self.composer.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
    }

    /// Records a failed side exchange immediately (e.g. when no model is available or compilation
    /// fails) without starting a provider call.
    pub fn set_error_on_new(
        &mut self,
        question: impl Into<String>,
        error: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        self.stop_stream_internal();
        let mut ex = BtwExchange::new(question);
        ex.error = Some(error.into());
        ex.done = true;
        self.exchanges.push(ex);
        self.scroll_handle.scroll_to_bottom();
        cx.notify();
    }

    /// Appends a new side exchange and streams `request` through `adapter` on a background
    /// executor. Any non-text tool deltas emitted by a provider are ignored.
    pub fn start_question(
        &mut self,
        question: impl Into<String>,
        mut request: Request,
        adapter: Arc<dyn Adapter>,
        cx: &mut Context<Self>,
    ) {
        // Re-assert zero side effects immediately before dispatch.
        request.folder = None;
        request.may_change = false;
        request.connectors = false;
        request.tools = Vec::new();
        request.write_policy = None;

        self.stop_stream_internal();
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let stopped = Arc::new(AtomicBool::new(false));
        self.stopped = Arc::clone(&stopped);
        self.copied_index = None;

        let ex_index = self.exchanges.len();
        self.exchanges.push(BtwExchange::new(question));
        self.scroll_handle.scroll_to_bottom();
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
                        if this.generation == generation
                            && !stopped.load(Ordering::Acquire)
                            && let Some(ex) = this.exchanges.get_mut(ex_index)
                        {
                            this.stopper = None;
                            ex.error = Some(err.detail);
                            ex.done = true;
                            cx.notify();
                        }
                    });
                    return;
                }
            };

            let stopper = answer.stopper();
            let keep_going = this.update(cx, |this, _| {
                if this.generation != generation || stopped.load(Ordering::Acquire) {
                    return false;
                }
                this.stopper = stopper;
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
                            if this.generation == generation
                                && !stopped.load(Ordering::Acquire)
                                && let Some(ex) = this.exchanges.get_mut(ex_index)
                            {
                                if !chunk.is_empty() {
                                    ex.answer.push_str(&chunk);
                                    this.scroll_handle.scroll_to_bottom();
                                    cx.notify();
                                }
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
                        // Read-only side pane: ignore any unexpected tool deltas.
                    }
                    Ok(None) => {
                        let _ = this.update(cx, |this, cx| {
                            if this.generation == generation
                                && !stopped.load(Ordering::Acquire)
                                && let Some(ex) = this.exchanges.get_mut(ex_index)
                            {
                                this.stopper = None;
                                ex.done = true;
                                cx.notify();
                            }
                        });
                        return;
                    }
                    Err(err) => {
                        let _ = this.update(cx, |this, cx| {
                            if this.generation == generation
                                && !stopped.load(Ordering::Acquire)
                                && let Some(ex) = this.exchanges.get_mut(ex_index)
                            {
                                this.stopper = None;
                                ex.error = Some(err.detail);
                                ex.done = true;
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

    /// Stops ONLY the active `/btw` stream without affecting the main conversation turn.
    pub fn stop_stream(&mut self, cx: &mut Context<Self>) {
        if self.stop_stream_internal() {
            cx.notify();
        }
    }

    fn stop_stream_internal(&mut self) -> bool {
        self.stopped.store(true, Ordering::Release);
        let had_stopper = self.stopper.take().is_some();
        let mut changed = had_stopper;
        if let Some(last) = self.exchanges.last_mut()
            && !last.done
        {
            last.stopped = true;
            last.done = true;
            changed = true;
        }
        changed
    }

    /// Stops any running `/btw` stream and emits [`BtwEvent::Close`].
    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.stop_stream_internal();
        cx.emit(BtwEvent::Close);
        cx.notify();
    }

    fn submit_from_button(&mut self, cx: &mut Context<Self>) {
        if self.is_running() {
            return;
        }
        let text = self.composer.read(cx).text().trim().to_owned();
        if !text.is_empty() {
            self.composer.update(cx, |f, cx| f.set("", cx));
            cx.emit(BtwEvent::Ask(text));
        }
    }

    fn copy_exchange(&mut self, idx: usize, cx: &mut Context<Self>) {
        if let Some(text) = self.exchanges.get(idx).and_then(BtwExchange::clipboard_text) {
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
            self.copied_index = Some(idx);
            cx.notify();
        }
    }

    pub fn copyable_rows(&self) -> Vec<CopyableRow> {
        let mut rows = Vec::with_capacity(self.exchanges.len() * 2);
        for (idx, ex) in self.exchanges.iter().enumerate() {
            rows.push(CopyableRow::new(idx * 2, ex.question.clone(), !ex.question.is_empty()));
            let body = if !ex.answer.is_empty() {
                ex.answer.clone()
            } else {
                ex.error.clone().unwrap_or_default()
            };
            rows.push(CopyableRow::new(idx * 2 + 1, body.clone(), !body.is_empty()));
        }
        rows
    }

    fn current_look(&self, cx: &Context<Self>) -> (Language, Colors) {
        cx.try_global::<crate::shell::Look>()
            .map(|look| (look.language, look.colors))
            .unwrap_or((self.language, self.colors))
    }
}

impl Drop for BtwView {
    fn drop(&mut self) {
        self.stop_stream_internal();
    }
}

impl EventEmitter<BtwEvent> for BtwView {}

impl Focusable for BtwView {
    fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        self.composer.read(cx).focus_handle(cx)
    }
}

impl Render for BtwView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (l, c) = self.current_look(cx);
        let title = l.t("btw.title");
        let note = l.t("btw.note");
        let running = self.is_running();
        let hl = selection_highlight_color(c);

        // Keep composer placeholder synced if language changed while open.
        let expected_placeholder = l.t("btw.placeholder");
        if self.language != l {
            self.language = l;
            self.colors = c;
            self.composer.update(cx, |f, cx| {
                f.set_words(l.t("btw.question_label"), expected_placeholder, cx);
            });
        }

        let model_pill = (!self.model_name.is_empty()).then(|| {
            let text = l.with("btw.model_label", "model", &self.model_name);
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

        let shell_entity = cx.entity().downgrade();
        let on_sel_change: SelectionChangeCallback = Rc::new(move |_window, cx| {
            let _ = shell_entity.update(cx, |_, cx| cx.notify());
        });

        let mut list = div()
            .id("btw-exchanges")
            .key_context("Chat")
            .track_focus(&self.chat_focus)
            .role(Role::List)
            .aria_label(title.clone())
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll_handle)
            .px_3()
            .py_3()
            .flex()
            .flex_col()
            .gap_3()
            .on_action(cx.listener(|this, _: &crate::shell::CopyChatSelection, _, cx| {
                let copied = this
                    .chat_selection
                    .borrow()
                    .copy_selection(&this.copyable_rows());
                if let Some(txt) = copied {
                    cx.write_to_clipboard(ClipboardItem::new_string(txt));
                }
            }))
            .on_action(cx.listener(|this, _: &crate::shell::SelectAllChat, _, cx| {
                let rows = this.copyable_rows();
                this.chat_selection.borrow_mut().select_all_visible(&rows);
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.chat_focus, cx);
                    if this.chat_selection.borrow_mut().clear() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                let changed = this
                    .chat_selection
                    .borrow_mut()
                    .hit_test_and_update_drag(ev.position);
                if changed {
                    let delta = this
                        .chat_selection
                        .borrow()
                        .viewport_auto_scroll_delta(ev.position.y);
                    if delta != 0.0 {
                        let mut offset = this.scroll_handle.offset();
                        offset.y -= px(delta);
                        this.scroll_handle.set_offset(offset);
                    }
                    cx.notify();
                }
            }));

        let sel_for_bounds = Rc::clone(&self.chat_selection);
        list = list.child(
            canvas(
                move |bounds, _, _| {
                    sel_for_bounds.borrow_mut().set_viewport_bounds(bounds);
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        );

        if self.exchanges.is_empty() {
            list = list.child(
                div()
                    .id("btw-empty-hint")
                    .text_size(px(13.))
                    .line_height(px(13. * BODY_LINE))
                    .text_color(c.subtle)
                    .child(l.t("btw.empty_hint")),
            );
        } else {
            for (idx, ex) in self.exchanges.iter().enumerate() {
                let q_row = idx * 2;
                let a_row = idx * 2 + 1;
                let q_seg = SelectableSegment::new(
                    ("btw-q", idx),
                    q_row,
                    0,
                    SharedString::from(ex.question.clone()),
                    hl,
                    Rc::clone(&self.chat_selection),
                )
                .with_full_row_text(ex.question.clone())
                .on_selection_change(Rc::clone(&on_sel_change));

                let can_copy = ex.clipboard_text().is_some();
                let copy_label = if self.copied_index == Some(idx) {
                    l.t("btw.copied")
                } else {
                    l.t("btw.copy")
                };

                let mut answer_box = div().flex().flex_col().gap_1().w_full();
                if !ex.answer.is_empty() {
                    let a_seg = SelectableSegment::new(
                        ("btw-a", idx),
                        a_row,
                        0,
                        SharedString::from(ex.answer.clone()),
                        hl,
                        Rc::clone(&self.chat_selection),
                    )
                    .with_full_row_text(ex.answer.clone())
                    .on_selection_change(Rc::clone(&on_sel_change));
                    answer_box = answer_box.child(
                        div()
                            .text_size(px(13.))
                            .line_height(px(13. * BODY_LINE))
                            .text_color(c.text)
                            .child(a_seg),
                    );
                }
                if ex.is_active() {
                    answer_box = answer_box.child(
                        div()
                            .id(("btw-thinking", idx))
                            .role(Role::Status)
                            .text_size(px(12.))
                            .line_height(px(12. * COMPACT_LINE))
                            .text_color(c.subtle)
                            .child(l.t("btw.thinking")),
                    );
                } else if let Some(reason) = &ex.error {
                    let msg = l.with("btw.error.failed", "reason", reason);
                    answer_box = answer_box.child(
                        div()
                            .id(("btw-error", idx))
                            .role(Role::Alert)
                            .aria_label(msg.clone())
                            .text_size(px(13.))
                            .line_height(px(13. * BODY_LINE))
                            .text_color(c.warning)
                            .child(msg),
                    );
                } else if ex.stopped {
                    answer_box = answer_box.child(
                        div()
                            .id(("btw-stopped", idx))
                            .text_size(px(12.))
                            .line_height(px(12. * COMPACT_LINE))
                            .text_color(c.subtle)
                            .child(l.t("btw.stopped")),
                    );
                }

                let card = div()
                    .id(("btw-exchange", idx))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .w_full()
                    .child(
                        div()
                            .p_2()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(c.hairline)
                            .bg(c.raised)
                            .text_size(px(13.))
                            .line_height(px(13. * BODY_LINE))
                            .text_color(c.text)
                            .child(q_seg),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .pl_1()
                            .child(answer_box)
                            .when(can_copy, |box_el| {
                                box_el.child(
                                    div().flex().justify_end().pt_1().child(
                                        btw_button(("btw-copy", idx), copy_label, false, c)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.copy_exchange(idx, cx);
                                            })),
                                    ),
                                )
                            }),
                    );
                list = list.child(card);
            }
        }

        div()
            .id("btw-pane")
            .track_focus(&self.pane_focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.close(cx);
                    cx.stop_propagation();
                }
            }))
            .flex()
            .flex_col()
            .h_full()
            .w_full()
            .min_w_0()
            .border_l_1()
            .border_color(c.hairline)
            .bg(c.surface)
            // Header
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap_2()
                    .px_3()
                    .py_3()
                    .border_b_1()
                    .border_color(c.hairline)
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
                                            .text_size(px(14.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .line_height(px(14. * COMPACT_LINE))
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
                        btw_button("btw-close-top", "×".into(), false, c)
                            .aria_label(l.t("btw.close"))
                            .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                    ),
            )
            // Scrollable exchanges
            .child(list)
            // Composer footer
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .border_t_1()
                    .border_color(c.hairline)
                    .bg(c.bg)
                    .child(self.composer.clone())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .line_height(px(11. * COMPACT_LINE))
                                    .text_color(c.subtle)
                                    .child(l.t("btw.hint.esc")),
                            )
                            .child(if running {
                                btw_button("btw-stop", l.t("btw.stop"), false, c)
                                    .on_click(cx.listener(|this, _, _, cx| this.stop_stream(cx)))
                            } else {
                                btw_button("btw-send", l.t("btw.send"), true, c).on_click(
                                    cx.listener(|this, _, _, cx| this.submit_from_button(cx)),
                                )
                            }),
                    ),
            )
    }
}

/// Lifecycle state of a legacy single-shot `/btw` modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BtwStatus {
    Loading,
    Streaming,
    Done,
    Failed(String),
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

    pub fn finish(&mut self, generation: u64) -> bool {
        if generation != self.generation || self.stopped.load(Ordering::Acquire) {
            return false;
        }
        self.stopper = None;
        self.status = BtwStatus::Done;
        true
    }

    pub fn fail(&mut self, generation: u64, detail: impl Into<String>) -> bool {
        if generation != self.generation {
            return false;
        }
        self.stopper = None;
        self.status = BtwStatus::Failed(detail.into());
        true
    }

    pub fn stop_in_flight(&mut self) {
        self.stopped.store(true, Ordering::Release);
        drop(self.stopper.take());
    }

    pub fn is_active(&self) -> bool {
        matches!(self.status, BtwStatus::Loading | BtwStatus::Streaming)
    }

    pub fn clipboard_text(&self) -> Option<&str> {
        (!self.answer.is_empty()).then_some(self.answer.as_str())
    }

    pub fn mark_copied(&mut self) {
        if !self.answer.is_empty() {
            self.copied = true;
        }
    }
}

/// Legacy single-shot modal entity kept temporarily so `src/shell.rs` compiles until `Shell`
/// switches over to [`BtwView`].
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

    pub fn set_failed(&mut self, detail: impl Into<String>, cx: &mut Context<Self>) {
        self.state.stop_in_flight();
        self.state.status = BtwStatus::Failed(detail.into());
        cx.notify();
    }

    pub fn start_stream(
        &mut self,
        adapter: Arc<dyn Adapter>,
        mut request: Request,
        cx: &mut Context<Self>,
    ) {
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
                    Ok(Some(_)) => {}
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
        let msg = match &self.state.status {
            BtwStatus::Loading => l.t("btw.thinking"),
            BtwStatus::Streaming | BtwStatus::Done => SharedString::from(self.state.answer.clone()),
            BtwStatus::Failed(reason) => l.with("btw.error.failed", "reason", reason),
        };
        div()
            .id("btw-modal-legacy")
            .role(Role::Dialog)
            .track_focus(&self.focus_handle)
            .p_4()
            .rounded(px(10.))
            .border_1()
            .border_color(c.border)
            .bg(c.surface)
            .child(msg)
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
    fn build_btw_request_with_history_preserves_live_snapshot_and_side_turns() {
        let entries = vec![
            user_entry(1, "Live main question"),
            assistant_entry(2, "Live main answer after step 1"),
        ];
        let original = entries.clone();
        let history = vec![
            ("Side Q1".to_owned(), "Side A1".to_owned()),
            ("Side Q2".to_owned(), "Side A2".to_owned()),
        ];
        let target = ModelRef::new("main", "big");
        let req = build_btw_request_with_history(
            &entries,
            &history,
            &test_model_desc(true),
            &target,
            "Side Q3 follow-up",
            "Read-only system note",
            Some("Earlier compact summary"),
        )
        .expect("multi-turn btw request should compile");

        assert_eq!(entries, original, "entries must never be mutated");
        assert!(req.tools.is_empty());
        assert!(!req.may_change);
        assert!(req.folder.is_none());
        assert!(!req.connectors);
        assert!(req.write_policy.is_none());

        let text = message_text(&req);
        let i_sum = text.find("Earlier compact summary").expect("summary missing");
        let i_main = text.find("Live main answer after step 1").expect("live main missing");
        let i_q1 = text.find("Side Q1").expect("side q1 missing");
        let i_a1 = text.find("Side A1").expect("side a1 missing");
        let i_q2 = text.find("Side Q2").expect("side q2 missing");
        let i_a2 = text.find("Side A2").expect("side a2 missing");
        let i_q3 = text.find("Side Q3 follow-up").expect("side q3 missing");
        assert!(i_sum < i_main && i_main < i_q1 && i_q1 < i_a1 && i_a1 < i_q2 && i_q2 < i_a2 && i_a2 < i_q3);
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
        let req = build_btw_request_with_history(
            &entries,
            &[("First side Q".into(), "First side A".into())],
            &test_model_desc(true),
            &target,
            "Second side Q",
            "Custom read-only note",
            None,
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
        assert_eq!(text.matches(SIDE_QUESTION_PREFIX).count(), 1);
        assert!(text.contains("First side Q"));
        assert!(text.contains("Second side Q"));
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
    fn exchange_completion_and_legacy_state_behave_cleanly() {
        let mut ex = BtwExchange::new("Q?");
        assert!(ex.is_active());
        assert!(!ex.is_completed());
        ex.answer.push_str("Answer!");
        ex.done = true;
        assert!(ex.is_completed());
        assert_eq!(ex.clipboard_text(), Some("Answer!"));

        let mut stopped = BtwExchange::new("Q2?");
        stopped.answer.push_str("partial");
        stopped.stopped = true;
        stopped.done = true;
        assert!(!stopped.is_completed());

        let mut st = BtwState::new("Quick question?", "helper/mini");
        let (gen1, stopped1) = st.begin_generation();
        assert!(st.append_text(gen1, "First "));
        let (gen2, _stopped2) = st.begin_generation();
        assert!(stopped1.load(Ordering::Acquire));
        assert!(!st.append_text(gen1, "stale"));
        assert!(st.append_text(gen2, "Fresh answer"));
        assert!(st.finish(gen2));
        assert_eq!(st.status, BtwStatus::Done);
    }
}
