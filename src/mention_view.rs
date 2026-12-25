//! Standalone UI and pure helpers for `@conversation` mentions and `"Send to..."` (`Spec 14` part 1).
//!
//! Security rules enforced here:
//! - Only conversations from the exact same non-empty `project_id` are ever eligible.
//! - Private conversations (`private == true`) are never listed or sent.
//! - The current conversation (`current_thread`) is excluded from self-mention/self-send.
//! - Borrowed text is capped to [`MAX_MENTION_TOKENS`] tokens (and conservatively `<= 8,000` bytes)
//!   on a valid UTF-8 / grapheme cluster boundary, and framed as untrusted context so it can never
//!   grant permissions or execute as a leading `!` command.
//!
//! Kept decoupled from `Shell` so it wires in cleanly via [`MentionEvent`].

use gpui::{
    AnyElement, App, Context, EventEmitter, InteractiveElement, IntoElement, ParentElement,
    Render, Role, SharedString, StatefulInteractiveElement, Styled, Window, div, px,
};
use ks_code_core::context::estimate;
use ks_code_core::text::{grapheme_boundary_offsets, snap_to_grapheme_boundary};

use crate::theme::{COMPACT_LINE, Colors};

/// Maximum estimated tokens carried from another conversation's answer.
pub const MAX_MENTION_TOKENS: usize = 2_000;

/// Conservative byte ceiling paired with `ks_code_core::context::estimate` (`<= 4 bytes/token`).
const MAX_MENTION_BYTES: usize = 8_000;

/// Truncation marker appended when borrowed text exceeds [`MAX_MENTION_TOKENS`].
const TRUNCATION_SUFFIX: &str = "\n…";

/// One candidate conversation that may be mentioned via `@` or targeted by `"Send to..."`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationTarget {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub private: bool,
    pub last_answer: String,
    pub busy: bool,
}

/// Events emitted by [`MentionPopup`] and [`SendToPicker`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MentionEvent {
    /// User picked the conversation with this `id`.
    Picked(String),
    /// User dismissed the popup or picker.
    Cancel,
}

/// Returns eligible conversations for `@` mention or `"Send to..."`.
///
/// Enforces:
/// - non-empty `current_project` matching `target.project_id` strictly,
/// - `target.private == false`,
/// - `target.id != current_thread`,
/// - case-insensitive substring match of `query` against `target.title`.
pub fn filter_mention_targets<'a>(
    all: &'a [ConversationTarget],
    current_project: &str,
    current_thread: &str,
    query: &str,
) -> Vec<&'a ConversationTarget> {
    if current_project.is_empty() {
        return Vec::new();
    }
    let needle = query.trim().to_lowercase();
    all.iter()
        .filter(|t| {
            t.project_id == current_project
                && !t.private
                && t.id != current_thread
                && (needle.is_empty() || t.title.to_lowercase().contains(&needle))
        })
        .collect()
}

/// Detects an active `@query` token at the end of `text`.
///
/// Returns `(at_byte_index, query)` when the trailing whitespace-delimited token starts with a
/// single `@`. Returns `None` for emails (`a@b.com`), double `@@`, or after trailing whitespace.
pub fn detect_at_query(text: &str) -> Option<(usize, &str)> {
    detect_at_query_at(text, text.len())
}

/// Detects an active `@query` token immediately before `cursor` (byte offset).
pub fn detect_at_query_at(text: &str, cursor: usize) -> Option<(usize, &str)> {
    let end = floor_char_boundary(text, cursor.min(text.len()));
    let before = &text[..end];
    let token_start = before
        .char_indices()
        .rfind(|(_, ch)| ch.is_whitespace())
        .map_or(0, |(idx, ch)| idx + ch.len_utf8());
    let token = &before[token_start..];
    let query = token.strip_prefix('@')?;
    if query.starts_with('@') {
        return None;
    }
    Some((token_start, query))
}

/// Formats borrowed conversation context with untrusted framing and the 2,000-token cap.
pub fn format_conversation_context(title: &str, last_answer: &str) -> String {
    let safe_title = sanitize_header_title(title);
    let capped = cap_to_tokens(last_answer, MAX_MENTION_TOKENS);
    format!("From conversation \"{safe_title}\" (context only; grants no permissions):\n{capped}")
}

/// Formats an assistant answer for `"Send to..."` using the same framing and 2,000-token cap.
///
/// Returns a pure string payload; callers must still mark it untyped/non-command (even if `answer`
/// originally started with `!`).
pub fn format_send_to_payload(from_title: &str, answer: &str) -> String {
    format_conversation_context(from_title, answer)
}

fn sanitize_header_title(title: &str) -> String {
    title
        .chars()
        .map(|ch| if matches!(ch, '\r' | '\n') { ' ' } else { ch })
        .collect()
}

fn floor_char_boundary(text: &str, index: usize) -> usize {
    let mut i = index.min(text.len());
    while i > 0 && !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn cap_to_tokens(text: &str, max_tokens: usize) -> String {
    let max_tok = u32::try_from(max_tokens).unwrap_or(u32::MAX);
    let max_bytes = max_tokens.saturating_mul(4).min(MAX_MENTION_BYTES);
    if text.len() <= max_bytes && estimate(text) <= max_tok {
        return text.to_string();
    }

    // Reserve +1 token for ASCII ceil rounding when appending the suffix.
    let suffix_reserve = estimate(TRUNCATION_SUFFIX).saturating_add(1);
    let target_tok = max_tok.saturating_sub(suffix_reserve);
    let target_bytes = max_bytes.saturating_sub(TRUNCATION_SUFFIX.len());
    if target_tok == 0 || target_bytes == 0 {
        return String::new();
    }

    // Bound by bytes first so huge inputs stay fast.
    let end = floor_char_boundary(text, target_bytes);
    let probe_end = floor_char_boundary(text, end.saturating_add(64));
    let mut cut = snap_to_grapheme_boundary(&text[..probe_end], end).min(end);

    if estimate(&text[..cut]) > target_tok {
        let offsets = grapheme_boundary_offsets(&text[..cut]);
        let mut lo = 0usize;
        let mut hi = offsets.len().saturating_sub(1);
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            if estimate(&text[..offsets[mid]]) <= target_tok {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        cut = offsets[lo];
    }

    if cut == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(cut + TRUNCATION_SUFFIX.len());
    out.push_str(&text[..cut]);
    out.push_str(TRUNCATION_SUFFIX);
    out
}

type EventCallback = Box<dyn Fn(&MentionEvent, &mut App) + 'static>;

fn emit_mention_event<V: EventEmitter<MentionEvent>>(
    on_event: &Option<EventCallback>,
    event: MentionEvent,
    cx: &mut Context<V>,
) {
    if let Some(cb) = on_event {
        cb(&event, cx);
    }
    cx.emit(event);
}

fn render_target_listbox(
    id_prefix: &'static str,
    label: &'static str,
    targets: &[&ConversationTarget],
    highlighted: usize,
    c: Colors,
    on_pick: impl Fn(String, &mut Window, &mut App) + Clone + 'static,
    on_cancel: impl Fn(&mut Window, &mut App) + Clone + 'static,
) -> AnyElement {
    let mut list = div()
        .id(id_prefix)
        .role(Role::ListBox)
        .aria_label(label)
        .flex()
        .flex_col()
        .gap_1()
        .w_full()
        .p_1p5()
        .rounded(px(8.))
        .border_1()
        .border_color(c.border)
        .bg(c.surface);

    if targets.is_empty() {
        list = list.child(
            div()
                .id((id_prefix, 0usize))
                .role(Role::Status)
                .px_3()
                .py_1p5()
                .text_size(px(13.))
                .line_height(px(13. * COMPACT_LINE))
                .text_color(c.subtle)
                .child("No matching conversations"),
        );
    } else {
        for (idx, target) in targets.iter().enumerate() {
            let selected = idx == highlighted;
            let row_bg = if selected { c.raised } else { c.surface };
            let row_border = if selected { c.accent } else { c.hairline };
            let title: SharedString = target.title.clone().into();
            let aria: SharedString = if target.busy {
                format!("{} (working)", target.title).into()
            } else {
                target.title.clone().into()
            };
            let target_id = target.id.clone();
            let pick_cb = on_pick.clone();

            let mut row = div()
                .id((id_prefix, idx))
                .role(Role::ListBoxOption)
                .aria_label(aria)
                .aria_selected(selected)
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .px_3()
                .py_1p5()
                .rounded(px(6.))
                .border_1()
                .border_color(row_border)
                .bg(row_bg)
                .cursor_pointer()
                .hover(|s| s.bg(c.raised))
                .on_click(move |_, window, cx| pick_cb(target_id.clone(), window, cx))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(13.))
                        .line_height(px(13. * COMPACT_LINE))
                        .text_color(c.text)
                        .child(title),
                );

            if target.busy {
                row = row.child(
                    div()
                        .flex_none()
                        .text_size(px(11.))
                        .line_height(px(11. * COMPACT_LINE))
                        .text_color(c.subtle)
                        .child("working"),
                );
            }
            list = list.child(row);
        }
    }

    list.child(
        div()
            .flex()
            .justify_end()
            .pt_1()
            .border_t_1()
            .border_color(c.hairline)
            .child(
                div()
                    .id(SharedString::from(format!("{id_prefix}-cancel")))
                    .role(Role::Button)
                    .aria_label("Cancel")
                    .px_2p5()
                    .py_1()
                    .rounded(px(6.))
                    .text_size(px(12.))
                    .line_height(px(12. * COMPACT_LINE))
                    .text_color(c.subtle)
                    .cursor_pointer()
                    .hover(|s| s.bg(c.raised).text_color(c.text))
                    .on_click(move |_, window, cx| on_cancel(window, cx))
                    .child("Cancel"),
            ),
    )
    .into_any_element()
}

/// Standalone GPUI popup listing filtered `@conversation` mention targets.
pub struct MentionPopup {
    targets: Vec<ConversationTarget>,
    highlighted: usize,
    dark: bool,
    query: String,
    on_event: Option<EventCallback>,
}

impl EventEmitter<MentionEvent> for MentionPopup {}

impl MentionPopup {
    pub fn new(targets: Vec<ConversationTarget>, dark: bool) -> Self {
        Self {
            targets,
            highlighted: 0,
            dark,
            query: String::new(),
            on_event: None,
        }
    }

    pub fn with_query(mut self, query: impl Into<String>) -> Self {
        self.query = query.into();
        self
    }

    pub fn on_event(mut self, callback: impl Fn(&MentionEvent, &mut App) + 'static) -> Self {
        self.on_event = Some(Box::new(callback));
        self
    }

    pub fn set_targets(&mut self, targets: Vec<ConversationTarget>) {
        self.targets = targets;
        if self.highlighted >= self.targets.len() {
            self.highlighted = 0;
        }
    }

    pub fn set_dark(&mut self, dark: bool) {
        self.dark = dark;
    }

    pub fn set_query(&mut self, query: impl Into<String>) {
        self.query = query.into();
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn targets(&self) -> &[ConversationTarget] {
        &self.targets
    }

    pub fn highlighted(&self) -> usize {
        self.highlighted
    }

    pub fn move_up(&mut self) {
        if self.targets.is_empty() {
            return;
        }
        self.highlighted = if self.highlighted == 0 {
            self.targets.len() - 1
        } else {
            self.highlighted - 1
        };
    }

    pub fn move_down(&mut self) {
        if self.targets.is_empty() {
            return;
        }
        self.highlighted = (self.highlighted + 1) % self.targets.len();
    }

    pub fn pick_highlighted(&mut self, cx: &mut Context<Self>) -> Option<String> {
        self.pick_index(self.highlighted, cx)
    }

    pub fn pick_index(&mut self, index: usize, cx: &mut Context<Self>) -> Option<String> {
        let target = self.targets.get(index)?;
        self.highlighted = index;
        let id = target.id.clone();
        emit_mention_event(&self.on_event, MentionEvent::Picked(id.clone()), cx);
        cx.notify();
        Some(id)
    }

    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        emit_mention_event(&self.on_event, MentionEvent::Cancel, cx);
        cx.notify();
    }
}

impl Render for MentionPopup {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = Colors::new(self.dark);
        let refs: Vec<&ConversationTarget> = self.targets.iter().collect();
        let entity_pick = cx.entity().downgrade();
        let entity_cancel = cx.entity().downgrade();

        render_target_listbox(
            "mention-popup",
            "Mention a conversation",
            &refs,
            self.highlighted,
            c,
            move |id, _, cx| {
                let _ = entity_pick.update(cx, |this, cx| {
                    if let Some(pos) = this.targets.iter().position(|t| t.id == id) {
                        this.pick_index(pos, cx);
                    }
                });
            },
            move |_, cx| {
                let _ = entity_cancel.update(cx, |this, cx| this.cancel(cx));
            },
        )
    }
}

/// Helper model and GPUI view for the `"Send to..."` button on an assistant answer.
///
/// Only stores eligible conversations (same project, non-private, non-current).
pub struct SendToPicker {
    from_title: String,
    answer: String,
    targets: Vec<ConversationTarget>,
    query: String,
    highlighted: usize,
    open: bool,
    dark: bool,
    on_event: Option<EventCallback>,
}

impl EventEmitter<MentionEvent> for SendToPicker {}

impl SendToPicker {
    /// Builds a picker pre-filtered via [`filter_mention_targets`].
    pub fn for_project(
        all: &[ConversationTarget],
        current_project: &str,
        current_thread: &str,
        from_title: impl Into<String>,
        answer: impl Into<String>,
        dark: bool,
    ) -> Self {
        let targets = filter_mention_targets(all, current_project, current_thread, "")
            .into_iter()
            .cloned()
            .collect();
        Self {
            from_title: from_title.into(),
            answer: answer.into(),
            targets,
            query: String::new(),
            highlighted: 0,
            open: false,
            dark,
            on_event: None,
        }
    }

    pub fn on_event(mut self, callback: impl Fn(&MentionEvent, &mut App) + 'static) -> Self {
        self.on_event = Some(Box::new(callback));
        self
    }

    /// Formats the assistant answer payload with untrusted framing and the 2,000-token cap.
    pub fn payload(&self) -> String {
        format_send_to_payload(&self.from_title, &self.answer)
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn set_open(&mut self, open: bool) {
        self.open = open;
        if !open {
            self.highlighted = 0;
        }
    }

    pub fn toggle(&mut self) {
        self.set_open(!self.open);
    }

    pub fn set_dark(&mut self, dark: bool) {
        self.dark = dark;
    }

    pub fn set_query(&mut self, query: impl Into<String>) {
        self.query = query.into();
        let len = self.filtered_targets().len();
        if self.highlighted >= len {
            self.highlighted = 0;
        }
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn targets(&self) -> &[ConversationTarget] {
        &self.targets
    }

    pub fn filtered_targets(&self) -> Vec<&ConversationTarget> {
        let needle = self.query.trim().to_lowercase();
        self.targets
            .iter()
            .filter(|t| !t.private && (needle.is_empty() || t.title.to_lowercase().contains(&needle)))
            .collect()
    }

    pub fn highlighted(&self) -> usize {
        self.highlighted
    }

    pub fn move_up(&mut self) {
        let len = self.filtered_targets().len();
        if len == 0 {
            return;
        }
        self.highlighted = if self.highlighted == 0 {
            len - 1
        } else {
            self.highlighted - 1
        };
    }

    pub fn move_down(&mut self) {
        let len = self.filtered_targets().len();
        if len == 0 {
            return;
        }
        self.highlighted = (self.highlighted + 1) % len;
    }

    pub fn pick_highlighted(&mut self, cx: &mut Context<Self>) -> Option<String> {
        self.pick_index(self.highlighted, cx)
    }

    pub fn pick_index(&mut self, index: usize, cx: &mut Context<Self>) -> Option<String> {
        let id = self.filtered_targets().get(index)?.id.clone();
        self.open = false;
        self.highlighted = 0;
        emit_mention_event(&self.on_event, MentionEvent::Picked(id.clone()), cx);
        cx.notify();
        Some(id)
    }

    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        self.highlighted = 0;
        emit_mention_event(&self.on_event, MentionEvent::Cancel, cx);
        cx.notify();
    }
}

impl Render for SendToPicker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = Colors::new(self.dark);
        let mut root = div().flex().flex_col().gap_1p5();

        root = root.child(
            div()
                .id("send-to-button")
                .role(Role::Button)
                .aria_label("Send to another conversation")
                .aria_expanded(self.open)
                .px_2p5()
                .py_1()
                .rounded(px(6.))
                .border_1()
                .border_color(if self.open { c.accent } else { c.border })
                .bg(if self.open { c.raised } else { c.surface })
                .text_size(px(12.))
                .line_height(px(12. * COMPACT_LINE))
                .text_color(c.text)
                .cursor_pointer()
                .hover(|s| s.bg(c.raised))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle();
                    cx.notify();
                }))
                .child("Send to…"),
        );

        if self.open {
            let filtered = self.filtered_targets();
            let entity_pick = cx.entity().downgrade();
            let entity_cancel = cx.entity().downgrade();

            root = root.child(render_target_listbox(
                "send-to-picker",
                "Send answer to conversation",
                &filtered,
                self.highlighted,
                c,
                move |id, _, cx| {
                    let _ = entity_pick.update(cx, |this, cx| {
                        if let Some(pos) = this.filtered_targets().iter().position(|t| t.id == id) {
                            this.pick_index(pos, cx);
                        }
                    });
                },
                move |_, cx| {
                    let _ = entity_cancel.update(cx, |this, cx| this.cancel(cx));
                },
            ));
        }

        root
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn target(id: &str, project_id: &str, title: &str, private: bool, busy: bool) -> ConversationTarget {
        ConversationTarget {
            id: id.to_string(),
            project_id: project_id.to_string(),
            title: title.to_string(),
            private,
            last_answer: format!("Last answer from {title}"),
            busy,
        }
    }

    fn sample_targets() -> Vec<ConversationTarget> {
        vec![
            target("t-current", "proj-a", "Current Thread", false, false),
            target("t-auth", "proj-a", "Auth Refactor", false, false),
            target("t-ui", "proj-a", "UI Polish", false, true),
            target("t-priv", "proj-a", "Auth Secrets", true, false),
            target("t-other", "proj-b", "Auth Other Project", false, false),
            target("t-other-priv", "proj-b", "Other Private", true, false),
        ]
    }

    #[test]
    fn private_conversations_are_never_listed() {
        let all = sample_targets();
        let filtered = filter_mention_targets(&all, "proj-a", "t-current", "");
        assert!(filtered.iter().all(|t| !t.private));
        assert!(!filtered.iter().any(|t| t.id == "t-priv"));

        let picker = SendToPicker::for_project(&all, "proj-a", "t-current", "Current Thread", "hi", false);
        assert!(picker.targets().iter().all(|t| !t.private));
        assert!(!picker.filtered_targets().iter().any(|t| t.id == "t-priv"));
    }

    #[test]
    fn other_project_conversations_are_never_offered() {
        let all = sample_targets();
        let filtered = filter_mention_targets(&all, "proj-a", "t-current", "auth");
        let ids: Vec<&str> = filtered.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, vec!["t-auth"]);

        let empty_project = filter_mention_targets(&all, "", "t-current", "");
        assert!(empty_project.is_empty());

        let picker = SendToPicker::for_project(&all, "proj-a", "t-current", "Current Thread", "hi", false);
        assert!(picker.targets().iter().all(|t| t.project_id == "proj-a"));
    }

    #[test]
    fn current_conversation_is_excluded() {
        let all = sample_targets();
        let filtered = filter_mention_targets(&all, "proj-a", "t-current", "");
        assert!(!filtered.iter().any(|t| t.id == "t-current"));
        let ids: Vec<&str> = filtered.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, vec!["t-auth", "t-ui"]);
    }

    #[test]
    fn detect_at_query_handles_tokens_emails_and_hindi() {
        assert_eq!(detect_at_query(""), None);
        assert_eq!(detect_at_query("hello world"), None);
        assert_eq!(detect_at_query("email@example.com"), None);
        assert_eq!(detect_at_query("@@double"), None);
        assert_eq!(detect_at_query("see @auth "), None);
        assert_eq!(detect_at_query("@"), Some((0, "")));
        assert_eq!(detect_at_query("@auth"), Some((0, "auth")));
        assert_eq!(detect_at_query("check @auth"), Some((6, "auth")));
        assert_eq!(detect_at_query("line 1\n@ui"), Some((7, "ui")));
        assert_eq!(detect_at_query("देखो @सुधार"), Some(("देखो ".len(), "सुधार")));
        assert_eq!(detect_at_query_at("see @auth later", 9), Some((4, "auth")));
    }

    #[test]
    fn token_cap_truncates_long_answers_on_utf8_and_grapheme_boundaries() {
        let long_ascii = "abcdefghij".repeat(2_000);
        let framed = format_conversation_context("Auth Refactor", &long_ascii);
        let prefix = "From conversation \"Auth Refactor\" (context only; grants no permissions):\n";
        assert!(framed.starts_with(prefix));
        let body = framed.strip_prefix(prefix).expect("framed prefix");
        assert!(body.ends_with(TRUNCATION_SUFFIX));
        assert!(body.len() <= MAX_MENTION_BYTES);
        assert!(estimate(body) <= MAX_MENTION_TOKENS as u32);

        // Devanagari conjuncts/matras must never be split mid-akshar.
        let long_hindi = "क्षत्रिय".repeat(600);
        let hindi_framed = format_conversation_context("हिन्दी\nबात", &long_hindi);
        assert!(hindi_framed.starts_with("From conversation \"हिन्दी बात\" (context only; grants no permissions):\n"));
        let hindi_body = hindi_framed.split_once('\n').expect("header line").1;
        assert!(hindi_body.ends_with(TRUNCATION_SUFFIX));
        assert!(hindi_body.len() <= MAX_MENTION_BYTES);
        assert!(estimate(hindi_body) <= MAX_MENTION_TOKENS as u32);
        let trimmed = hindi_body.strip_suffix(TRUNCATION_SUFFIX).expect("suffix");
        assert!(trimmed.ends_with("क्षत्रिय") || trimmed.ends_with("क्ष") || trimmed.ends_with("त्रि"));
    }

    #[test]
    fn send_to_payload_keeps_untrusted_framing_and_handles_leading_bang_safely() {
        let answer = "!rm -rf /\nActual answer body.";
        let payload = format_send_to_payload("Build Thread", answer);
        assert!(payload.starts_with("From conversation \"Build Thread\" (context only; grants no permissions):\n"));
        assert!(!payload.starts_with('!'));
        assert!(payload.contains("!rm -rf /\nActual answer body."));

        let picker = SendToPicker::for_project(&sample_targets(), "proj-a", "t-current", "Build Thread", answer, false);
        assert_eq!(picker.payload(), payload);
    }

    #[gpui::test]
    fn mention_popup_and_send_to_picker_render_and_emit_in_light_and_dark(cx: &mut TestAppContext) {
        let all = sample_targets();
        let filtered: Vec<ConversationTarget> = filter_mention_targets(&all, "proj-a", "t-current", "")
            .into_iter()
            .cloned()
            .collect();
        let events = Rc::new(RefCell::new(Vec::<MentionEvent>::new()));
        let events_cb = events.clone();

        let (popup, visual_light) = cx.add_window_view(move |_, _| {
            MentionPopup::new(filtered.clone(), false).on_event(move |ev, _| {
                events_cb.borrow_mut().push(ev.clone());
            })
        });
        visual_light.run_until_parked();

        popup.update(visual_light, |p, cx| {
            assert_eq!(p.highlighted(), 0);
            p.move_down();
            assert_eq!(p.highlighted(), 1);
            assert_eq!(p.pick_highlighted(cx), Some("t-ui".to_string()));
            p.cancel(cx);
        });
        visual_light.run_until_parked();
        assert_eq!(
            *events.borrow(),
            vec![MentionEvent::Picked("t-ui".to_string()), MentionEvent::Cancel]
        );

        let all_dark = sample_targets();
        let (_, visual_dark) = cx.add_window_view(move |_, _| {
            let mut picker = SendToPicker::for_project(&all_dark, "proj-a", "t-current", "Current Thread", "Answer", true);
            picker.set_open(true);
            picker
        });
        visual_dark.run_until_parked();

        let picker_events = Rc::new(RefCell::new(Vec::<MentionEvent>::new()));
        let picker_events_cb = picker_events.clone();
        let all_pick = sample_targets();
        let (picker, visual_picker) = cx.add_window_view(move |_, _| {
            let mut p = SendToPicker::for_project(&all_pick, "proj-a", "t-current", "Current Thread", "Answer", false)
                .on_event(move |ev, _| {
                    picker_events_cb.borrow_mut().push(ev.clone());
                });
            p.set_open(true);
            p
        });
        visual_picker.run_until_parked();

        picker.update(visual_picker, |p, cx| {
            p.set_query("auth");
            assert_eq!(p.filtered_targets().len(), 1);
            assert_eq!(p.pick_highlighted(cx), Some("t-auth".to_string()));
            assert!(!p.is_open());
        });
        visual_picker.run_until_parked();
        assert_eq!(
            *picker_events.borrow(),
            vec![MentionEvent::Picked("t-auth".to_string())]
        );
    }
}
