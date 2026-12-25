//! Standalone side-by-side conversation view (`Spec 29 §3`).
//!
//! Renders a second conversation in its own GPUI view with its own composer, message list,
//! model picker, trust/Bypass controls, and approval questions. Every action emits a
//! [`BesideEvent`] carrying strictly this pane's `thread_id`, so `Shell` never doubles
//! `self.open` and Enter, Stop, Allow, and Bypass always act only on their own side.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{
    AnyElement, App, AppContext, ClipboardItem, Context, CursorStyle, ElementId, Entity,
    EventEmitter, FocusHandle, Focusable, FontWeight, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Render, Role, ScrollHandle, SharedString, StatefulInteractiveElement, Styled,
    Subscription, Window, div, px, relative,
};
use ks_code_core::ledger::ThreadId;
use serde::{Deserialize, Serialize};

use crate::field::{Field, FieldEvent};
use crate::strings::{Language, Texts};
use crate::theme::{BODY_LINE, COMPACT_LINE, Colors, code_font};

/// Below this window width (in logical points) only one pane is shown with a switch bar.
pub const NARROW_BREAKPOINT_PX: f32 = 1000.0;
/// Minimum allowed primary-pane width fraction when dragging the divider.
pub const MIN_DIVIDER_RATIO: f32 = 0.25;
/// Maximum allowed primary-pane width fraction when dragging the divider.
pub const MAX_DIVIDER_RATIO: f32 = 0.75;
/// Default split fraction (50 / 50).
pub const DEFAULT_DIVIDER_RATIO: f32 = 0.5;
/// Interactive hit width of the vertical splitter between the two panes.
pub const DIVIDER_WIDTH_PX: f32 = 8.0;

fn bi(lang: Language, en: &'static str, hi: &'static str) -> &'static str {
    match lang {
        Language::English => en,
        Language::Hindi => hi,
    }
}

/// Which side is currently displayed when the window is narrower than [`NARROW_BREAKPOINT_PX`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ActivePane {
    #[default]
    Primary,
    Beside,
}

/// Sizing and switch state for a two-pane side-by-side conversation layout.
#[derive(Debug, Clone, PartialEq)]
pub struct SideBySideLayout {
    pub divider_ratio: f32,
    pub active_pane: ActivePane,
    dragging_divider: bool,
}

impl Default for SideBySideLayout {
    fn default() -> Self {
        Self::new()
    }
}

impl SideBySideLayout {
    pub fn new() -> Self {
        Self {
            divider_ratio: DEFAULT_DIVIDER_RATIO,
            active_pane: ActivePane::Primary,
            dragging_divider: false,
        }
    }

    /// Returns `true` when the window is too narrow for two simultaneous panes (`< 1000px`).
    pub fn is_narrow(width_px: f32) -> bool {
        width_px < NARROW_BREAKPOINT_PX
    }

    /// Clamps a ratio to `0.25..=0.75`, falling back to `0.5` for non-finite values.
    pub fn clamp_ratio(ratio: f32) -> f32 {
        if !ratio.is_finite() {
            DEFAULT_DIVIDER_RATIO
        } else {
            ratio.clamp(MIN_DIVIDER_RATIO, MAX_DIVIDER_RATIO)
        }
    }

    /// Sets the divider ratio, clamped to `0.25..=0.75`, and returns the resulting ratio.
    pub fn set_divider_ratio(&mut self, ratio: f32) -> f32 {
        self.divider_ratio = Self::clamp_ratio(ratio);
        self.divider_ratio
    }

    /// Adjusts the divider ratio by a horizontal pixel delta relative to `total_width_px`.
    pub fn apply_drag_delta(&mut self, delta_px: f32, total_width_px: f32) -> f32 {
        if total_width_px.is_finite() && total_width_px > 0.0 && delta_px.is_finite() {
            self.set_divider_ratio(self.divider_ratio + delta_px / total_width_px)
        } else {
            self.divider_ratio
        }
    }

    /// Computes `(primary_width_px, beside_width_px)` for the given available width.
    pub fn pane_widths(&self, total_width_px: f32) -> (f32, f32) {
        let total = if total_width_px.is_finite() { total_width_px.max(0.0) } else { 0.0 };
        if Self::is_narrow(total) {
            return match self.active_pane {
                ActivePane::Primary => (total, 0.0),
                ActivePane::Beside => (0.0, total),
            };
        }
        let usable = (total - DIVIDER_WIDTH_PX).max(0.0);
        let ratio = Self::clamp_ratio(self.divider_ratio);
        let primary = usable * ratio;
        (primary, (usable - primary).max(0.0))
    }

    pub fn select_pane(&mut self, pane: ActivePane) {
        self.active_pane = pane;
    }

    pub fn begin_drag(&mut self) {
        self.dragging_divider = true;
    }

    pub fn end_drag(&mut self) {
        self.dragging_divider = false;
    }

    pub fn is_dragging(&self) -> bool {
        self.dragging_divider
    }

    /// Renders the single-pane switch bar shown when window width is below `1000px`.
    pub fn render_narrow_switch<F>(
        &self,
        primary_title: impl Into<SharedString>,
        beside_title: impl Into<SharedString>,
        colors: Colors,
        lang: Language,
        on_select: F,
    ) -> impl IntoElement
    where
        F: Fn(ActivePane, &mut Window, &mut App) + Clone + 'static,
    {
        let primary_title = primary_title.into();
        let beside_title = beside_title.into();
        let primary_active = self.active_pane == ActivePane::Primary;
        let beside_active = self.active_pane == ActivePane::Beside;

        let make_tab = |id: &'static str,
                        pane: ActivePane,
                        badge: &'static str,
                        title: SharedString,
                        active: bool,
                        cb: F| {
            let (bg, border, fg) = if active {
                (colors.accent, colors.accent, colors.on_accent)
            } else {
                (colors.raised, colors.border, colors.text)
            };
            div()
                .id(id)
                .role(Role::Tab)
                .aria_label(SharedString::from(format!("{badge}: {title}")))
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .justify_center()
                .gap_2()
                .px_3()
                .py_1p5()
                .rounded(px(8.))
                .border_1()
                .border_color(border)
                .bg(bg)
                .text_color(fg)
                .text_size(px(12.5))
                .line_height(px(12.5 * COMPACT_LINE))
                .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                .cursor_pointer()
                .hover(move |s| if active { s } else { s.bg(colors.surface) })
                .on_click(move |_, window, cx| cb(pane, window, cx))
                .child(div().flex_none().child(badge))
                .child(div().truncate().min_w_0().child(title))
        };

        div()
            .id("beside-narrow-switch")
            .role(Role::TabList)
            .aria_label(bi(lang, "Switch conversation pane", "बातचीत पैनल बदलें"))
            .w_full()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1p5()
            .bg(colors.surface)
            .border_b_1()
            .border_color(colors.hairline)
            .child(make_tab(
                "beside-switch-primary",
                ActivePane::Primary,
                bi(lang, "Primary", "मुख्य"),
                primary_title,
                primary_active,
                on_select.clone(),
            ))
            .child(make_tab(
                "beside-switch-beside",
                ActivePane::Beside,
                bi(lang, "Beside", "बगल में"),
                beside_title,
                beside_active,
                on_select,
            ))
    }

    /// Renders the movable vertical divider between the primary and beside panes.
    ///
    /// Clicking nudges or callers can pair [`Self::begin_drag`] / [`Self::apply_drag_delta`]
    /// with window-level pointer move events for smooth continuous resizing.
    pub fn render_divider<FStart, FReset>(
        &self,
        colors: Colors,
        lang: Language,
        on_drag_start: FStart,
        on_reset: FReset,
    ) -> impl IntoElement
    where
        FStart: Fn(&mut Window, &mut App) + 'static,
        FReset: Fn(&mut Window, &mut App) + 'static,
    {
        let active = self.dragging_divider;
        let line_color = if active { colors.accent } else { colors.hairline };
        let grip_color = if active { colors.accent } else { colors.border };

        div()
            .id("beside-split-divider")
            .role(Role::Group)
            .aria_label(bi(lang, "Resize side-by-side panes", "बगल-बगल के पैनल का आकार बदलें"))
            .w(px(DIVIDER_WIDTH_PX))
            .h_full()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .bg(colors.bg)
            .cursor(CursorStyle::ResizeLeftRight)
            .hover(move |s| s.bg(colors.accent.opacity(0.10)))
            .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                if event.click_count >= 2 {
                    on_reset(window, cx);
                } else {
                    on_drag_start(window, cx);
                }
            })
            .child(div().w(px(1.)).h_full().bg(line_color))
            .child(
                div()
                    .absolute()
                    .w(px(4.))
                    .h(px(36.))
                    .rounded(px(2.))
                    .bg(grip_color),
            )
    }
}

/// Trust level shown in the side-by-side pane's own selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum BesideTrust {
    #[default]
    Ask,
    Files,
    Bypass,
}

impl BesideTrust {
    pub const ALL: [BesideTrust; 3] = [BesideTrust::Ask, BesideTrust::Files, BesideTrust::Bypass];

    pub fn is_bypass(self) -> bool {
        matches!(self, BesideTrust::Bypass)
    }

    pub fn label(self, lang: Language) -> SharedString {
        match self {
            BesideTrust::Ask => lang.t("trust.ask"),
            BesideTrust::Files => lang.t("trust.files"),
            BesideTrust::Bypass => lang.t("trust.all"),
        }
    }

    pub fn short_label(self, lang: Language) -> &'static str {
        match self {
            BesideTrust::Ask => bi(lang, "Ask", "पूछें"),
            BesideTrust::Files => bi(lang, "Files", "फ़ाइलें"),
            BesideTrust::Bypass => bi(lang, "Bypass", "बायपास"),
        }
    }
}

/// Message author role inside [`BesideView`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BesideRole {
    User,
    Assistant,
    System,
}

/// One message rendered inside [`BesideView`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BesideMessage {
    pub role: BesideRole,
    pub text: String,
    pub model_badge: Option<String>,
}

/// One button choice inside a [`BesideQuestion`], keeping both its protocol `id` and display `label`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BesideChoice {
    pub id: String,
    pub label: String,
}

/// One pending permission/decision question scoped strictly to this pane's conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BesideQuestion {
    pub id: String,
    pub ask_id: Option<String>,
    pub sentence: String,
    pub detail: String,
    pub choices: Vec<BesideChoice>,
    /// True only for free-form `Reason::Question` rows with choices that do not carry their own deny action.
    pub show_extra_deny: bool,
}

/// Events emitted by [`BesideView`]. Every variant carries only this pane's `thread_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BesideEvent {
    Focus(ThreadId),
    Send {
        thread_id: ThreadId,
        text: String,
    },
    Stop(ThreadId),
    Answer {
        thread_id: ThreadId,
        question_id: String,
        ask_id: Option<String>,
        allow: bool,
        choice_id: Option<String>,
        choice: Option<String>,
    },
    SetModel {
        thread_id: ThreadId,
        model_id: String,
    },
    SetTrust {
        thread_id: ThreadId,
        trust: BesideTrust,
    },
    Close(ThreadId),
}

/// Standalone GPUI view for a second conversation shown beside the primary one (`Spec 29 §3`).
///
/// Owns its own message list, composer [`Field`], model picker, trust/Bypass state, and pending
/// questions, and communicates outward exclusively via [`BesideEvent`] keyed by `thread_id`.
pub struct BesideView {
    pub thread_id: ThreadId,
    pub title: String,
    pub messages: Vec<BesideMessage>,
    pub composer: Entity<Field>,
    pub model_id: Option<String>,
    pub model_label: String,
    pub available_models: Vec<(String, String)>,
    pub trust: BesideTrust,
    pub running: bool,
    pub questions: Vec<BesideQuestion>,
    pub focused_side: bool,
    pub dark: bool,
    pub language: Language,
    redraw_count: Cell<usize>,
    model_menu_open: bool,
    trust_menu_open: bool,
    previous_non_bypass_trust: BesideTrust,
    scroll_handle: ScrollHandle,
    chat_focus: FocusHandle,
    chat_selection: Rc<RefCell<crate::selectable_text::ChatSelectionState>>,
    chat_drag_y: Option<gpui::Pixels>,
    chat_scroll_timer_active: bool,
    _composer_sub: Subscription,
}

impl EventEmitter<BesideEvent> for BesideView {}

impl BesideView {
    pub fn new(
        thread_id: ThreadId,
        title: impl Into<String>,
        dark: bool,
        language: Language,
        cx: &mut Context<Self>,
    ) -> Self {
        let composer = cx.new(|cx| {
            let mut field = Field::new("beside-composer", 6, cx);
            field.set_words(language.t("composer.label"), language.t("composer.placeholder"), cx);
            field
        });
        let sub = cx.subscribe(&composer, |this, field, event: &FieldEvent, cx| match event {
            FieldEvent::Submit => {
                this.submit_composer(cx);
            }
            FieldEvent::Changed => {
                let _ = field.update(cx, |f, cx| f.clear_suggestion(cx));
            }
            FieldEvent::AltSubmit | FieldEvent::Cancel | FieldEvent::SuggestionAccepted | FieldEvent::Up | FieldEvent::Down | FieldEvent::ImagePasted => {}
        });
        Self {
            thread_id,
            title: title.into(),
            messages: Vec::new(),
            composer,
            model_id: None,
            model_label: String::new(),
            available_models: Vec::new(),
            trust: BesideTrust::Ask,
            running: false,
            questions: Vec::new(),
            focused_side: false,
            dark,
            language,
            redraw_count: Cell::new(0),
            model_menu_open: false,
            trust_menu_open: false,
            previous_non_bypass_trust: BesideTrust::Ask,
            scroll_handle: ScrollHandle::new(),
            chat_focus: cx.focus_handle(),
            chat_selection: Rc::new(RefCell::new(crate::selectable_text::ChatSelectionState::new())),
            chat_drag_y: None,
            chat_scroll_timer_active: false,
            _composer_sub: sub,
        }
    }

    /// Number of times [`Render::render`] has executed (for Spec 29 §3 counted-drawings check).
    pub fn redraw_count(&self) -> usize {
        self.redraw_count.get()
    }

    /// Resets the redraw counter to `0`.
    pub fn reset_redraw_count(&self) {
        self.redraw_count.set(0);
    }

    pub fn set_title(&mut self, title: impl Into<String>, cx: &mut Context<Self>) {
        let next = title.into();
        if self.title != next {
            self.title = next;
            cx.notify();
        }
    }

    pub fn set_theme(&mut self, dark: bool, language: Language, cx: &mut Context<Self>) {
        let lang_changed = self.language != language;
        let changed = self.dark != dark || lang_changed;
        self.dark = dark;
        self.language = language;
        if lang_changed {
            self.composer.update(cx, |f, cx| {
                f.set_words(language.t("composer.label"), language.t("composer.placeholder"), cx);
            });
        }
        if changed {
            cx.notify();
        }
    }

    pub fn set_messages(&mut self, messages: Vec<BesideMessage>, cx: &mut Context<Self>) {
        self.messages = messages;
        self.scroll_handle.scroll_to_bottom();
        cx.notify();
    }

    /// Appends one streamed text chunk to the current assistant message with at most one redraw.
    pub fn append_text_chunk(
        &mut self,
        chunk: &str,
        model_badge: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if chunk.is_empty() {
            return;
        }
        match self.messages.last_mut() {
            Some(last) if last.role == BesideRole::Assistant => {
                last.text.push_str(chunk);
                if last.model_badge.is_none() && model_badge.is_some() {
                    last.model_badge = model_badge;
                }
            }
            _ => {
                self.messages.push(BesideMessage {
                    role: BesideRole::Assistant,
                    text: chunk.to_owned(),
                    model_badge,
                });
            }
        }
        self.scroll_handle.scroll_to_bottom();
        cx.notify();
    }

    pub fn set_models(
        &mut self,
        available_models: Vec<(String, String)>,
        current_id: Option<String>,
        current_label: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        self.available_models = available_models;
        self.model_id = current_id;
        self.model_label = current_label.into();
        cx.notify();
    }

    pub fn set_running(&mut self, running: bool, cx: &mut Context<Self>) {
        if self.running != running {
            self.running = running;
            cx.notify();
        }
    }

    pub fn set_questions(&mut self, questions: Vec<BesideQuestion>, cx: &mut Context<Self>) {
        self.questions = questions;
        cx.notify();
    }

    /// Marks this pane active and notifies the host with `BesideEvent::Focus`.
    pub fn focus_side(&mut self, cx: &mut Context<Self>) {
        let was_focused = self.focused_side;
        self.focused_side = true;
        cx.emit(BesideEvent::Focus(self.thread_id.clone()));
        if !was_focused {
            cx.notify();
        }
    }

    /// Updates the visual active-side ring without emitting an event back to the host.
    pub fn set_focused_side(&mut self, focused: bool, cx: &mut Context<Self>) {
        if self.focused_side != focused {
            self.focused_side = focused;
            cx.notify();
        }
    }

    /// Submits the composer text strictly for this pane's `thread_id`.
    pub fn thread_id(&self) -> &ThreadId {
        &self.thread_id
    }

    pub fn composer_is_empty(&self, cx: &App) -> bool {
        self.composer.read(cx).text().is_empty()
    }

    pub fn composer_is_focused(&self, window: &Window, cx: &App) -> bool {
        self.composer.focus_handle(cx).is_focused(window)
    }

    pub fn set_suggestion(
        &mut self,
        text: Option<SharedString>,
        pill: SharedString,
        a11y: SharedString,
        cx: &mut Context<Self>,
    ) {
        self.composer.update(cx, |f, cx| f.set_suggestion(text, pill, a11y, cx));
    }

    pub fn clear_suggestion(&mut self, cx: &mut Context<Self>) -> bool {
        self.composer.update(cx, |f, cx| f.clear_suggestion(cx))
    }

    pub fn accept_suggestion(&mut self, cx: &mut Context<Self>) -> bool {
        self.composer.update(cx, |f, cx| f.accept_suggestion(cx))
    }
    pub fn submit_composer(&mut self, cx: &mut Context<Self>) -> bool {
        let text = self.composer.read(cx).text().trim().to_owned();
        if text.is_empty() {
            return false;
        }
        self.composer.update(cx, |f, cx| f.set("", cx));
        self.model_menu_open = false;
        self.trust_menu_open = false;
        cx.emit(BesideEvent::Send {
            thread_id: self.thread_id.clone(),
            text,
        });
        cx.notify();
        true
    }

    /// Requests stopping the running answer strictly for this pane's `thread_id`.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        cx.emit(BesideEvent::Stop(self.thread_id.clone()));
        cx.notify();
    }

    /// Answers a pending question strictly for this pane's `thread_id`.
    pub fn answer_question(
        &mut self,
        question_id: &str,
        allow: bool,
        choice_id: Option<String>,
        choice: Option<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(pos) = self.questions.iter().position(|q| q.id == question_id) else {
            return false;
        };
        let question = self.questions.remove(pos);
        cx.emit(BesideEvent::Answer {
            thread_id: self.thread_id.clone(),
            question_id: question.id,
            ask_id: question.ask_id,
            allow,
            choice_id,
            choice,
        });
        cx.notify();
        true
    }

    /// Selects a model strictly for this pane's `thread_id`.
    pub fn select_model(&mut self, model_id: String, cx: &mut Context<Self>) {
        if let Some((_, label)) = self.available_models.iter().find(|(id, _)| id == &model_id) {
            self.model_label = label.clone();
        }
        self.model_id = Some(model_id.clone());
        self.model_menu_open = false;
        cx.emit(BesideEvent::SetModel {
            thread_id: self.thread_id.clone(),
            model_id,
        });
        cx.notify();
    }

    /// Changes the permission mode strictly for this pane's `thread_id`.
    pub fn set_trust(&mut self, trust: BesideTrust, cx: &mut Context<Self>) {
        if trust != BesideTrust::Bypass {
            self.previous_non_bypass_trust = trust;
        }
        self.trust = trust;
        self.trust_menu_open = false;
        cx.emit(BesideEvent::SetTrust {
            thread_id: self.thread_id.clone(),
            trust,
        });
        cx.notify();
    }

    /// Updates the displayed trust level from the host without emitting `BesideEvent::SetTrust`.
    pub fn sync_trust(&mut self, trust: BesideTrust, cx: &mut Context<Self>) {
        if trust != BesideTrust::Bypass {
            self.previous_non_bypass_trust = trust;
        }
        if self.trust != trust {
            self.trust = trust;
            self.trust_menu_open = false;
            cx.notify();
        }
    }

    /// Toggles Bypass on or off strictly for this pane's `thread_id`, restoring the previous
    /// non-Bypass trust setting when turned off.
    pub fn toggle_bypass(&mut self, cx: &mut Context<Self>) {
        let next = if self.trust == BesideTrust::Bypass {
            self.previous_non_bypass_trust
        } else {
            BesideTrust::Bypass
        };
        self.set_trust(next, cx);
    }

    /// Emits `BesideEvent::Close` for this pane's `thread_id`.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        cx.emit(BesideEvent::Close(self.thread_id.clone()));
    }

    fn render_header(&self, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let lang = self.language;
        let is_bypass = self.trust.is_bypass();
        let header_bg = if self.focused_side {
            c.accent.opacity(if self.dark { 0.13 } else { 0.08 })
        } else {
            c.surface
        };
        let active_dot_color = if self.focused_side { c.accent } else { c.border };
        let display_title = if self.title.trim().is_empty() {
            lang.t("thread.untitled")
        } else {
            SharedString::from(self.title.clone())
        };
        let bypass_bg = c.warning.opacity(if self.dark { 0.20 } else { 0.13 });
        let close_label = lang.t("files.close");

        div()
            .id("beside-header")
            .w_full()
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_3()
            .py_2()
            .bg(header_bg)
            .border_b_1()
            .border_color(if self.focused_side { c.accent.opacity(0.45) } else { c.hairline })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("beside-focus-dot")
                            .role(Role::Status)
                            .aria_label(if self.focused_side {
                                bi(lang, "Active conversation", "सक्रिय बातचीत")
                            } else {
                                bi(lang, "Inactive conversation", "निष्क्रिय बातचीत")
                            })
                            .size(px(8.))
                            .rounded(px(4.))
                            .flex_none()
                            .bg(active_dot_color),
                    )
                    .child(
                        div()
                            .flex_none()
                            .px_1p5()
                            .py_0p5()
                            .rounded(px(5.))
                            .bg(if self.focused_side {
                                c.accent.opacity(if self.dark { 0.22 } else { 0.14 })
                            } else {
                                c.raised
                            })
                            .text_size(px(11.))
                            .line_height(px(11. * COMPACT_LINE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if self.focused_side { c.accent } else { c.subtle })
                            .child(bi(lang, "Beside", "बगल में")),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.5))
                            .line_height(px(13.5 * COMPACT_LINE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text)
                            .child(display_title),
                    )
                    .children(self.running.then(|| {
                        div()
                            .flex_none()
                            .px_1p5()
                            .py_0p5()
                            .rounded(px(5.))
                            .bg(c.accent.opacity(0.14))
                            .text_size(px(11.))
                            .line_height(px(11. * COMPACT_LINE))
                            .text_color(c.accent)
                            .child(bi(lang, "Working", "काम जारी"))
                    })),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .children(is_bypass.then(|| {
                        div()
                            .id("beside-header-bypass-pill")
                            .role(Role::Status)
                            .aria_label(lang.t("trust.all"))
                            .px_2()
                            .py_0p5()
                            .rounded(px(999.))
                            .border_1()
                            .border_color(c.warning.opacity(0.75))
                            .bg(bypass_bg)
                            .text_size(px(11.))
                            .line_height(px(11. * COMPACT_LINE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.warning)
                            .child(bi(lang, "Bypass ON", "बायपास चालू"))
                    }))
                    .child(
                        div()
                            .id("beside-close-btn")
                            .role(Role::Button)
                            .aria_label(close_label.clone())
                            .px_2()
                            .py_0p5()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(c.hairline)
                            .bg(c.surface)
                            .text_size(px(12.))
                            .line_height(px(12. * COMPACT_LINE))
                            .text_color(c.subtle)
                            .cursor_pointer()
                            .hover(move |s| s.bg(c.raised).text_color(c.text).border_color(c.border))
                            .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
                            .child("×"),
                    ),
            )
            .into_any_element()
    }

    fn copyable_rows(&self) -> Vec<crate::selectable_text::CopyableRow> {
        self.messages
            .iter()
            .enumerate()
            .map(|(idx, m)| {
                let visible = !matches!(m.role, BesideRole::System) && !m.text.is_empty();
                crate::selectable_text::CopyableRow::new(idx, m.text.clone(), visible)
            })
            .collect()
    }

    fn selection_change_cb(&self, cx: &Context<Self>) -> crate::selectable_text::SelectionChangeCallback {
        let weak = cx.entity().downgrade();
        Rc::new(move |window: &mut Window, app: &mut App| {
            let _ = weak.update(app, |this, cx| {
                if !this.chat_focus.is_focused(window) {
                    window.focus(&this.chat_focus, cx);
                }
                cx.notify();
            });
        })
    }

    fn render_messages(&self, c: Colors, cx: &Context<Self>) -> AnyElement {
        let lang = self.language;
        let highlight = crate::selectable_text::selection_highlight_color(c);
        let on_sel_change = self.selection_change_cb(cx);
        let ctx_menu = self.chat_selection.borrow().context_menu().map(|(pos, row_idx)| {
            let has_sel = self.chat_selection.borrow().has_selection();
            let weak_sel = cx.entity().downgrade();
            let weak_whole = cx.entity().downgrade();
            crate::selectable_text::selection_context_menu(
                pos,
                has_sel,
                lang.t("copy.selection"),
                lang.t("copy.whole_message"),
                c,
                move |_, app| {
                    let _ = weak_sel.update(app, |this, cx| {
                        let copied = this.chat_selection.borrow().copy_selection(&this.copyable_rows());
                        if let Some(txt) = copied {
                            cx.write_to_clipboard(ClipboardItem::new_string(txt));
                        }
                        this.chat_selection.borrow_mut().close_context_menu();
                        cx.notify();
                    });
                },
                move |_, app| {
                    let _ = weak_whole.update(app, |this, cx| {
                        if let Some(r) = this.copyable_rows().into_iter().find(|r| r.row == row_idx && !r.text.is_empty()) {
                            cx.write_to_clipboard(ClipboardItem::new_string(r.text));
                        }
                        this.chat_selection.borrow_mut().close_context_menu();
                        cx.notify();
                    });
                },
            )
        });
        let mut list = div()
            .id("beside-messages")
            .key_context("Chat")
            .track_focus(&self.chat_focus)
            .role(Role::List)
            .aria_label(lang.t("thread.conversation"))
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
                let copied = this.chat_selection.borrow().copy_selection(&this.copyable_rows());
                if let Some(txt) = copied {
                    cx.write_to_clipboard(ClipboardItem::new_string(txt));
                }
            }))
            .on_action(cx.listener(|this, _: &crate::shell::SelectAllChat, _, cx| {
                let rows = this.copyable_rows();
                this.chat_selection.borrow_mut().select_all_visible(&rows);
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| {
                window.focus(&this.chat_focus, cx);
                if this.chat_selection.borrow_mut().clear() {
                    cx.notify();
                }
            }));
        let sel_for_bounds = Rc::clone(&self.chat_selection);
        let bounds_probe = gpui::canvas(
            move |bounds, _, _| {
                sel_for_bounds.borrow_mut().set_viewport_bounds(bounds);
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();
        list = list.child(bounds_probe);

        if self.messages.is_empty() && !self.running {
            list = list.child(
                div()
                    .w_full()
                    .py_8()
                    .px_4()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(c.hairline)
                    .bg(c.surface)
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(13.5))
                            .line_height(relative(BODY_LINE))
                            .text_color(c.muted)
                            .child(lang.t("thread.empty")),
                    ),
            );
            return list.into_any_element();
        }

        for (idx, msg) in self.messages.iter().enumerate() {
            let item = match msg.role {
                BesideRole::User => div()
                    .id(SharedString::from(format!("beside-msg-{idx}")))
                    .w_full()
                    .flex()
                    .justify_end()
                    .child(
                        div()
                            .max_w(relative(0.86))
                            .px_3()
                            .py_2()
                            .rounded(px(10.))
                            .border_1()
                            .border_color(c.border)
                            .bg(c.raised)
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .line_height(px(11. * COMPACT_LINE))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.subtle)
                                    .child(lang.t("message.you")),
                            )
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .line_height(relative(BODY_LINE))
                                    .text_color(c.text)
                                    .child(
                                        crate::selectable_text::SelectableSegment::new(
                                            ElementId::Name(format!("beside-msg-text-{idx}").into()),
                                            idx,
                                            0,
                                            msg.text.clone(),
                                            highlight,
                                            Rc::clone(&self.chat_selection),
                                        )
                                        .on_selection_change(on_sel_change.clone()),
                                    ),
                            ),
                    ),
                BesideRole::Assistant => div()
                    .id(SharedString::from(format!("beside-msg-{idx}")))
                    .w_full()
                    .px_3()
                    .py_2p5()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(c.hairline)
                    .bg(c.surface)
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .children(msg.model_badge.as_ref().map(|badge| {
                        div()
                            .flex()
                            .items_center()
                            .child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(px(4.))
                                    .bg(c.raised)
                                    .text_size(px(10.5))
                                    .line_height(px(10.5 * COMPACT_LINE))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(c.subtle)
                                    .child(badge.clone()),
                            )
                    }))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .line_height(relative(BODY_LINE))
                            .text_color(c.text)
                            .child(
                                crate::selectable_text::SelectableSegment::new(
                                    ElementId::Name(format!("beside-msg-text-{idx}").into()),
                                    idx,
                                    0,
                                    msg.text.clone(),
                                    highlight,
                                    Rc::clone(&self.chat_selection),
                                )
                                .on_selection_change(on_sel_change.clone()),
                            ),
                    ),
                BesideRole::System => div()
                    .id(SharedString::from(format!("beside-msg-{idx}")))
                    .w_full()
                    .px_3()
                    .py_1p5()
                    .border_l_2()
                    .border_color(c.border)
                    .text_size(px(12.))
                    .line_height(relative(BODY_LINE))
                    .text_color(c.muted)
                    .child(msg.text.clone()),
            };
            list = list.child(item);
        }

        if self.running {
            list = list.child(
                div()
                    .id("beside-running-status")
                    .role(Role::Status)
                    .px_3()
                    .py_1p5()
                    .text_size(px(12.5))
                    .line_height(px(12.5 * COMPACT_LINE))
                    .text_color(c.accent)
                    .child(lang.t("turn.waiting")),
            );
        }

        list.children(ctx_menu).into_any_element()
    }

    fn render_questions(&self, c: Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.questions.is_empty() {
            return None;
        }
        let lang = self.language;
        let mut stack = div()
            .id("beside-questions")
            .w_full()
            .flex_none()
            .px_3()
            .pb_2()
            .flex()
            .flex_col()
            .gap_2();

        for q in &self.questions {
            let qid_allow = q.id.clone();
            let qid_deny = q.id.clone();
            let allow_label = lang.t("rules.consent.allow");
            let deny_label = lang.t("attention.action.deny");

            let mut card = div()
                .id(SharedString::from(format!("beside-question-{}", q.id)))
                .role(Role::Region)
                .aria_label(q.sentence.clone())
                .w_full()
                .p_3()
                .rounded(px(10.))
                .border_1()
                .border_color(c.warning.opacity(0.65))
                .bg(c.surface)
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_size(px(11.))
                        .line_height(px(11. * COMPACT_LINE))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.warning)
                        .child(lang.t("turn.asks")),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .line_height(relative(BODY_LINE))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c.text)
                        .child(q.sentence.clone()),
                );

            if !q.detail.trim().is_empty() {
                card = card.child(
                    div()
                        .w_full()
                        .px_2p5()
                        .py_1p5()
                        .rounded(px(6.))
                        .bg(c.bg)
                        .border_1()
                        .border_color(c.hairline)
                        .font(code_font())
                        .text_size(px(12.))
                        .line_height(relative(COMPACT_LINE))
                        .text_color(c.text)
                        .child(q.detail.clone()),
                );
            }

            let mut actions = div().flex().flex_wrap().items_center().gap_2();
            if q.choices.is_empty() {
                actions = actions
                    .child(
                        div()
                            .id(SharedString::from(format!("beside-allow-{}", q.id)))
                            .role(Role::Button)
                            .aria_label(allow_label.clone())
                            .px_3()
                            .py_1()
                            .rounded(px(7.))
                            .bg(c.accent)
                            .text_size(px(12.5))
                            .line_height(px(12.5 * COMPACT_LINE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.on_accent)
                            .cursor_pointer()
                            .hover(move |s| s.opacity(0.92))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.focus_side(cx);
                                this.answer_question(&qid_allow, true, None, None, cx);
                            }))
                            .child(allow_label),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("beside-deny-{}", q.id)))
                            .role(Role::Button)
                            .aria_label(deny_label.clone())
                            .px_3()
                            .py_1()
                            .rounded(px(7.))
                            .border_1()
                            .border_color(c.border)
                            .bg(c.raised)
                            .text_size(px(12.5))
                            .line_height(px(12.5 * COMPACT_LINE))
                            .text_color(c.text)
                            .cursor_pointer()
                            .hover(move |s| s.bg(c.bg))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.focus_side(cx);
                                this.answer_question(&qid_deny, false, None, None, cx);
                            }))
                            .child(deny_label),
                    );
            } else {
                for (c_idx, choice) in q.choices.iter().enumerate() {
                    let qid_choice = q.id.clone();
                    let choice_id_val = choice.id.clone();
                    let choice_label_val = choice.label.clone();
                    let is_primary = c_idx == 0;
                    actions = actions.child(
                        div()
                            .id(SharedString::from(format!("beside-choice-{}-{c_idx}", q.id)))
                            .role(Role::Button)
                            .aria_label(choice.label.clone())
                            .px_3()
                            .py_1()
                            .rounded(px(7.))
                            .border_1()
                            .border_color(if is_primary { c.accent } else { c.border })
                            .bg(if is_primary { c.accent } else { c.raised })
                            .text_size(px(12.5))
                            .line_height(px(12.5 * COMPACT_LINE))
                            .font_weight(if is_primary {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if is_primary { c.on_accent } else { c.text })
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.focus_side(cx);
                                this.answer_question(
                                    &qid_choice,
                                    true,
                                    Some(choice_id_val.clone()),
                                    Some(choice_label_val.clone()),
                                    cx,
                                );
                            }))
                            .child(choice.label.clone()),
                    );
                }
                if q.show_extra_deny {
                    actions = actions.child(
                        div()
                            .id(SharedString::from(format!("beside-deny-{}", q.id)))
                            .role(Role::Button)
                            .aria_label(deny_label.clone())
                            .px_3()
                            .py_1()
                            .rounded(px(7.))
                            .border_1()
                            .border_color(c.border)
                            .bg(c.surface)
                            .text_size(px(12.5))
                            .line_height(px(12.5 * COMPACT_LINE))
                            .text_color(c.subtle)
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.focus_side(cx);
                                this.answer_question(&qid_deny, false, None, None, cx);
                            }))
                            .child(deny_label),
                    );
                }
            }

            stack = stack.child(card.child(actions));
        }

        Some(stack.into_any_element())
    }

    fn render_model_menu(&self, c: Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.model_menu_open || self.available_models.is_empty() {
            return None;
        }
        let mut menu = div()
            .id("beside-model-menu")
            .role(Role::List)
            .w_full()
            .mb_2()
            .p_1()
            .rounded(px(8.))
            .border_1()
            .border_color(c.border)
            .bg(c.bg)
            .flex()
            .flex_col()
            .gap_0p5();
        for (idx, (id, label)) in self.available_models.iter().enumerate() {
            let selected = self.model_id.as_deref() == Some(id.as_str());
            let model_id = id.clone();
            menu = menu.child(
                div()
                    .id(SharedString::from(format!("beside-model-opt-{idx}")))
                    .role(Role::Button)
                    .aria_label(label.clone())
                    .w_full()
                    .px_2p5()
                    .py_1p5()
                    .rounded(px(6.))
                    .bg(if selected {
                        c.accent.opacity(if self.dark { 0.22 } else { 0.14 })
                    } else {
                        c.bg
                    })
                    .text_size(px(12.5))
                    .line_height(px(12.5 * COMPACT_LINE))
                    .font_weight(if selected { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                    .text_color(if selected { c.accent } else { c.text })
                    .cursor_pointer()
                    .hover(move |s| s.bg(c.raised))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_model(model_id.clone(), cx);
                    }))
                    .child(label.clone()),
            );
        }
        Some(menu.into_any_element())
    }

    fn render_trust_menu(&self, c: Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.trust_menu_open {
            return None;
        }
        let lang = self.language;
        let mut menu = div()
            .id("beside-trust-menu")
            .role(Role::List)
            .w_full()
            .mb_2()
            .p_1()
            .rounded(px(8.))
            .border_1()
            .border_color(c.border)
            .bg(c.bg)
            .flex()
            .flex_col()
            .gap_0p5();
        for (idx, trust) in BesideTrust::ALL.into_iter().enumerate() {
            let selected = self.trust == trust;
            let text_color = if trust.is_bypass() {
                c.warning
            } else if selected {
                c.accent
            } else {
                c.text
            };
            let bg = if selected {
                if trust.is_bypass() {
                    c.warning.opacity(if self.dark { 0.20 } else { 0.12 })
                } else {
                    c.accent.opacity(if self.dark { 0.22 } else { 0.14 })
                }
            } else {
                c.bg
            };
            menu = menu.child(
                div()
                    .id(SharedString::from(format!("beside-trust-opt-{idx}")))
                    .role(Role::Button)
                    .aria_label(trust.label(lang))
                    .w_full()
                    .px_2p5()
                    .py_1p5()
                    .rounded(px(6.))
                    .bg(bg)
                    .text_size(px(12.5))
                    .line_height(px(12.5 * COMPACT_LINE))
                    .font_weight(if selected { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                    .text_color(text_color)
                    .cursor_pointer()
                    .hover(move |s| s.bg(c.raised))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_trust(trust, cx);
                    }))
                    .child(trust.label(lang)),
            );
        }
        Some(menu.into_any_element())
    }

    fn render_composer(&self, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let lang = self.language;
        let model_display = if self.model_label.is_empty() {
            lang.t("composer.model")
        } else {
            SharedString::from(self.model_label.clone())
        };
        let bypass_on = self.trust.is_bypass();
        let bypass_bg = if bypass_on {
            c.warning.opacity(if self.dark { 0.22 } else { 0.14 })
        } else {
            c.raised
        };
        let bypass_border = if bypass_on { c.warning.opacity(0.8) } else { c.border };
        let bypass_fg = if bypass_on { c.warning } else { c.subtle };

        let send_label = lang.t("composer.send");
        let stop_label = lang.t("composer.stop");

        div()
            .id("beside-composer-area")
            .w_full()
            .flex_none()
            .px_3()
            .pt_2()
            .pb_2p5()
            .bg(c.surface)
            .border_t_1()
            .border_color(c.hairline)
            .flex()
            .flex_col()
            .children(self.render_model_menu(c, cx))
            .children(self.render_trust_menu(c, cx))
            .child(div().w_full().child(self.composer.clone()))
            .child(
                div()
                    .w_full()
                    .mt_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_1p5()
                            .child(
                                div()
                                    .id("beside-model-btn")
                                    .role(Role::Button)
                                    .aria_label(lang.t("composer.model"))
                                    .px_2()
                                    .py_1()
                                    .rounded(px(6.))
                                    .border_1()
                                    .border_color(if self.model_menu_open { c.accent } else { c.border })
                                    .bg(c.raised)
                                    .text_size(px(12.))
                                    .line_height(px(12. * COMPACT_LINE))
                                    .text_color(c.text)
                                    .cursor_pointer()
                                    .hover(move |s| s.border_color(c.accent))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.focus_side(cx);
                                        this.model_menu_open = !this.model_menu_open;
                                        this.trust_menu_open = false;
                                        cx.notify();
                                    }))
                                    .child(model_display),
                            )
                            .child(
                                div()
                                    .id("beside-trust-btn")
                                    .role(Role::Button)
                                    .aria_label(lang.t("composer.trust"))
                                    .px_2()
                                    .py_1()
                                    .rounded(px(6.))
                                    .border_1()
                                    .border_color(if self.trust_menu_open { c.accent } else { c.border })
                                    .bg(c.raised)
                                    .text_size(px(12.))
                                    .line_height(px(12. * COMPACT_LINE))
                                    .text_color(c.text)
                                    .cursor_pointer()
                                    .hover(move |s| s.border_color(c.accent))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.focus_side(cx);
                                        this.trust_menu_open = !this.trust_menu_open;
                                        this.model_menu_open = false;
                                        cx.notify();
                                    }))
                                    .child(self.trust.short_label(lang)),
                            )
                            .child(
                                div()
                                    .id("beside-bypass-toggle")
                                    .role(Role::Button)
                                    .aria_label(lang.t("trust.all"))
                                    .px_2()
                                    .py_1()
                                    .rounded(px(999.))
                                    .border_1()
                                    .border_color(bypass_border)
                                    .bg(bypass_bg)
                                    .text_size(px(11.5))
                                    .line_height(px(11.5 * COMPACT_LINE))
                                    .font_weight(if bypass_on {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(bypass_fg)
                                    .cursor_pointer()
                                    .hover(move |s| s.border_color(c.warning))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.focus_side(cx);
                                        this.toggle_bypass(cx);
                                    }))
                                    .child(if bypass_on {
                                        bi(lang, "Bypass: On", "बायपास: चालू")
                                    } else {
                                        bi(lang, "Bypass", "बायपास")
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .children(self.running.then(|| {
                                div()
                                    .id("beside-stop-btn")
                                    .role(Role::Button)
                                    .aria_label(stop_label.clone())
                                    .px_3()
                                    .py_1()
                                    .rounded(px(7.))
                                    .border_1()
                                    .border_color(c.warning.opacity(0.75))
                                    .bg(c.warning.opacity(if self.dark { 0.20 } else { 0.12 }))
                                    .text_size(px(12.5))
                                    .line_height(px(12.5 * COMPACT_LINE))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.warning)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.focus_side(cx);
                                        this.stop(cx);
                                    }))
                                    .child(stop_label)
                            }))
                            .child(
                                div()
                                    .id("beside-send-btn")
                                    .role(Role::Button)
                                    .aria_label(send_label.clone())
                                    .px_3()
                                    .py_1()
                                    .rounded(px(7.))
                                    .bg(c.accent)
                                    .text_size(px(12.5))
                                    .line_height(px(12.5 * COMPACT_LINE))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.on_accent)
                                    .cursor_pointer()
                                    .hover(move |s| s.opacity(0.92))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.focus_side(cx);
                                        this.submit_composer(cx);
                                    }))
                                    .child(send_label),
                            ),
                    ),
            )
            .child(
                div()
                    .mt_1()
                    .text_size(px(11.))
                    .line_height(px(11. * COMPACT_LINE))
                    .text_color(c.muted)
                    .child(lang.t("composer.hint")),
            )
            .into_any_element()
    }
}

impl Render for BesideView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.redraw_count.set(self.redraw_count.get().saturating_add(1));
        self.chat_selection.borrow_mut().begin_frame();
        let c = Colors::new(self.dark);
        let border_color = if self.focused_side { c.accent } else { c.hairline };

        div()
            .id("beside-view")
            .role(Role::Region)
            .aria_label(SharedString::from(format!(
                "{}: {}",
                bi(self.language, "Beside", "बगल में"),
                self.title
            )))
            .size_full()
            .min_w_0()
            .flex()
            .flex_col()
            .bg(c.bg)
            .text_color(c.text)
            .border_2()
            .border_color(border_color)
            .rounded(px(10.))
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                this.focus_side(cx);
            }))
            .on_mouse_move(cx.listener(|this, ev: &gpui::MouseMoveEvent, _, cx| {
                let (dragging, changed, delta) = {
                    let mut st = this.chat_selection.borrow_mut();
                    if !st.is_dragging() {
                        (false, false, 0.0)
                    } else {
                        let ch = st.hit_test_and_update_drag(ev.position);
                        let d = st.viewport_auto_scroll_delta(ev.position.y);
                        (true, ch, d)
                    }
                };
                if dragging {
                    this.chat_drag_y = Some(ev.position.y);
                    if delta != 0.0 {
                        let cur = this.scroll_handle.offset();
                        this.scroll_handle.set_offset(gpui::point(cur.x, cur.y - px(delta)));
                        if !this.chat_scroll_timer_active {
                            this.chat_scroll_timer_active = true;
                            cx.spawn(async move |this, cx| {
                                loop {
                                    cx.background_executor().timer(std::time::Duration::from_millis(30)).await;
                                    let keep = this.update(cx, |this, cx| {
                                        let Some(y) = this.chat_drag_y else {
                                            this.chat_scroll_timer_active = false;
                                            return false;
                                        };
                                        let (still, d) = {
                                            let st = this.chat_selection.borrow();
                                            (st.is_dragging(), st.viewport_auto_scroll_delta(y))
                                        };
                                        if !still || d == 0.0 {
                                            this.chat_scroll_timer_active = false;
                                            return false;
                                        }
                                        let cur = this.scroll_handle.offset();
                                        this.scroll_handle.set_offset(gpui::point(cur.x, cur.y - px(d)));
                                        cx.notify();
                                        true
                                    });
                                    if !matches!(keep, Ok(true)) {
                                        break;
                                    }
                                }
                            })
                            .detach();
                        }
                    }
                    if changed || delta != 0.0 {
                        cx.notify();
                    }
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| {
                this.chat_drag_y = None;
                this.chat_scroll_timer_active = false;
                if this.chat_selection.borrow_mut().end_drag() {
                    cx.notify();
                }
            }))
            .child(self.render_header(c, cx))
            .child(self.render_messages(c, cx))
            .children(self.render_questions(c, cx))
            .child(self.render_composer(c, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::Look;
    use gpui::TestAppContext;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[gpui::test]
    fn beside_enter_stop_allow_bypass_act_only_on_own_side(cx: &mut TestAppContext) {
        cx.update(|cx| cx.set_global(Look::new(Language::English, false)));
        let primary_id = ThreadId("thread-primary".into());
        let beside_id = ThreadId("thread-beside".into());
        let events: Rc<RefCell<Vec<BesideEvent>>> = Rc::new(RefCell::new(Vec::new()));

        let (view, cx) = cx.add_window_view(|_, cx| {
            let mut v = BesideView::new(beside_id.clone(), "Second chat", false, Language::English, cx);
            v.set_questions(
                vec![BesideQuestion {
                    id: "q-1".into(),
                    ask_id: Some("ask-42".into()),
                    sentence: "Allow running tests?".into(),
                    detail: "cargo test".into(),
                    choices: vec![],
                    show_extra_deny: false,
                }],
                cx,
            );
            v.set_running(true, cx);
            v
        });
        let captured = events.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &BesideEvent, _| {
                captured.borrow_mut().push(event.clone());
            })
        });
        cx.run_until_parked();

        // 1. Enter / Send acts ONLY on beside_id.
        view.update(cx, |v, cx| {
            v.composer.update(cx, |f, cx| f.set("Run check", cx));
            v.composer.update(cx, |_, cx| cx.emit(FieldEvent::Submit));
        });
        cx.run_until_parked();
        assert!(
            events.borrow().iter().any(|e| matches!(
                e,
                BesideEvent::Send { thread_id, text } if *thread_id == beside_id && text == "Run check"
            )),
            "expected Send strictly for beside_id, got {:?}",
            events.borrow()
        );

        // 2. Stop acts ONLY on beside_id.
        view.update(cx, |v, cx| v.stop(cx));
        cx.run_until_parked();
        assert!(
            events.borrow().iter().any(|e| matches!(
                e,
                BesideEvent::Stop(thread_id) if *thread_id == beside_id
            )),
            "expected Stop strictly for beside_id, got {:?}",
            events.borrow()
        );

        // 3. Allow acts ONLY on beside_id.
        view.update(cx, |v, cx| {
            assert!(v.answer_question("q-1", true, None, None, cx));
        });
        cx.run_until_parked();
        assert!(
            events.borrow().iter().any(|e| matches!(
                e,
                BesideEvent::Answer { thread_id, question_id, ask_id, allow: true, choice_id: None, choice: None }
                    if *thread_id == beside_id && question_id == "q-1" && ask_id.as_deref() == Some("ask-42")
            )),
            "expected Allow Answer strictly for beside_id, got {:?}",
            events.borrow()
        );

        // 4. Bypass toggle acts ONLY on beside_id and restores previous trust when toggled off.
        view.update(cx, |v, cx| {
            v.toggle_bypass(cx);
            assert_eq!(v.trust, BesideTrust::Bypass);
            v.toggle_bypass(cx);
            assert_eq!(v.trust, BesideTrust::Ask);
        });
        cx.run_until_parked();
        assert!(
            events.borrow().iter().any(|e| matches!(
                e,
                BesideEvent::SetTrust { thread_id, trust: BesideTrust::Bypass } if *thread_id == beside_id
            )),
            "expected Bypass SetTrust strictly for beside_id, got {:?}",
            events.borrow()
        );

        // Verify NO event ever referenced the primary thread.
        for event in events.borrow().iter() {
            let tid = match event {
                BesideEvent::Focus(t)
                | BesideEvent::Send { thread_id: t, .. }
                | BesideEvent::Stop(t)
                | BesideEvent::Answer { thread_id: t, .. }
                | BesideEvent::SetModel { thread_id: t, .. }
                | BesideEvent::SetTrust { thread_id: t, .. }
                | BesideEvent::Close(t) => t,
            };
            assert_eq!(tid, &beside_id);
            assert_ne!(tid, &primary_id);
        }
    }

    #[test]
    fn beside_narrow_switch_and_divider_clamping() {
        let mut layout = SideBySideLayout::new();
        assert_eq!(layout.divider_ratio, 0.5);
        assert_eq!(layout.active_pane, ActivePane::Primary);

        // Breakpoint check (< 1000px is narrow single-pane mode).
        assert!(SideBySideLayout::is_narrow(999.9));
        assert!(!SideBySideLayout::is_narrow(1000.0));
        assert!(!SideBySideLayout::is_narrow(1280.0));

        // Narrow mode shows only the active pane.
        assert_eq!(layout.pane_widths(900.0), (900.0, 0.0));
        layout.select_pane(ActivePane::Beside);
        assert_eq!(layout.pane_widths(900.0), (0.0, 900.0));

        // Clamping strictly within 0.25..=0.75.
        assert_eq!(layout.set_divider_ratio(0.05), 0.25);
        assert_eq!(layout.set_divider_ratio(0.95), 0.75);
        assert_eq!(layout.set_divider_ratio(f32::NAN), 0.5);

        // Drag delta moves ratio and clamps.
        assert_eq!(layout.apply_drag_delta(200.0, 1000.0), 0.7);
        assert_eq!(layout.apply_drag_delta(500.0, 1000.0), 0.75);
        assert_eq!(layout.apply_drag_delta(-900.0, 1000.0), 0.25);

        let (p, b) = layout.pane_widths(1008.0);
        assert!((p - 250.0).abs() < 0.01);
        assert!((b - 750.0).abs() < 0.01);
    }

    #[gpui::test]
    fn beside_text_chunk_counts_at_most_one_extra_redraw(cx: &mut TestAppContext) {
        cx.update(|cx| cx.set_global(Look::new(Language::English, false)));
        let (view, cx) = cx.add_window_view(|_, cx| {
            BesideView::new(ThreadId("t-redraw".into()), "Stream test", false, Language::English, cx)
        });
        cx.run_until_parked();

        let chunks = ["Hello", " world", "!", " More text", " arriving"];
        for chunk in chunks {
            let before = view.read_with(cx, |v, _| v.redraw_count());
            view.update(cx, |v, cx| v.append_text_chunk(chunk, Some("Claude".into()), cx));
            cx.run_until_parked();
            let after = view.read_with(cx, |v, _| v.redraw_count());
            assert!(
                after - before <= 1,
                "chunk {chunk:?} triggered {} redraws (before={before}, after={after})",
                after - before
            );
        }

        // Empty chunk triggers zero extra redraws.
        let before = view.read_with(cx, |v, _| v.redraw_count());
        view.update(cx, |v, cx| v.append_text_chunk("", None, cx));
        cx.run_until_parked();
        let after = view.read_with(cx, |v, _| v.redraw_count());
        assert_eq!(after - before, 0);

        let full = view.read_with(cx, |v, _| v.messages[0].text.clone());
        assert_eq!(full, "Hello world! More text arriving");
    }

    #[gpui::test]
    fn beside_renders_light_and_dark(cx: &mut TestAppContext) {
        for dark in [false, true] {
            cx.update(|cx| cx.set_global(Look::new(Language::English, dark)));
            let (_, visual) = cx.add_window_view(|_, cx| {
                let mut v = BesideView::new(
                    ThreadId(if dark { "t-dark".into() } else { "t-light".into() }),
                    "Design review",
                    dark,
                    if dark { Language::Hindi } else { Language::English },
                    cx,
                );
                v.set_models(
                    vec![
                        ("claude:sonnet".into(), "Claude Sonnet".into()),
                        ("gemini:flash".into(), "Gemini Flash".into()),
                    ],
                    Some("claude:sonnet".into()),
                    "Claude Sonnet",
                    cx,
                );
                v.set_trust(BesideTrust::Bypass, cx);
                v.set_focused_side(dark, cx);
                v.set_messages(
                    vec![
                        BesideMessage {
                            role: BesideRole::User,
                            text: "Check Hindi spacing please.".into(),
                            model_badge: None,
                        },
                        BesideMessage {
                            role: BesideRole::Assistant,
                            text: "हिन्दी और English दोनों साफ़ दिखते हैं।".into(),
                            model_badge: Some("Claude Sonnet".into()),
                        },
                    ],
                    cx,
                );
                v.set_questions(
                    vec![BesideQuestion {
                        id: "q-render".into(),
                        ask_id: None,
                        sentence: "Apply layout fix?".into(),
                        detail: "src/beside_view.rs".into(),
                        choices: vec![],
                        show_extra_deny: false,
                    }],
                    cx,
                );
                v
            });
            visual.run_until_parked();
        }
    }
}
