//! Headless state and GPUI views for `/` slash autocomplete, `/clear` & `/compact` dividers,
//! the summary Show/Edit modal, and the context breakdown pill & panel (`Spec 09 §7a`).
//!
//! Kept decoupled from `Shell` so it wires in cleanly via [`CompactViewAction`]. All user-visible
//! strings come from `lang/{en,hi}.json`.

use gpui::{
    AnyElement, App, Div, Hsla, InteractiveElement, IntoElement, ParentElement, Role,
    SharedString, StatefulInteractiveElement, Styled, Window, div, px, relative,
};
use ks_code_core::compact::{CompactRecord, CompactThreshold};
use ks_code_core::context_view::ContextView;
use ks_code_core::ledger::Seq;
use ks_code_core::slash::{
    self, CommandKind, CommandStatus, MenuItem, SlashCommand, SlashError,
};

use crate::strings::{Language, Texts};
use crate::theme::{COMPACT_LINE, Colors};

/// Actions emitted by `compact_view` for `Shell` to execute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompactViewAction {
    /// User picked a `/` command from the autocomplete popup.
    SelectSlash(CommandKind),
    /// User pressed Enter on a recognized `/` command.
    RunSlash(SlashCommand),
    /// User clicked Undo on a `/clear` `"New start"` divider.
    UndoClear,
    /// User toggled `"Show earlier messages"` / `"Hide earlier messages"` on a `/clear` divider.
    ToggleEarlierCleared,
    /// User clicked Undo on a `/compact` summary divider.
    UndoCompact,
    /// User clicked Show on a `/compact` summary divider.
    OpenSummaryModal,
    /// User closed the summary Show/Edit modal without saving.
    CloseSummaryModal,
    /// User saved edited summary text from the modal.
    SaveEditedSummary(String),
    /// User toggled the context pill beside the message box.
    ToggleContextPanel,
    /// User closed the context breakdown panel.
    CloseContextPanel,
    /// User changed the `"Compact at"` threshold.
    SetCompactThreshold(CompactThreshold),
    /// User clicked `"Compact now"` inside the context panel.
    CompactNow,
}

/// Accessible bar tone paired with a text label key so color is never the sole indicator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarTone {
    Calm,
    Warm,
    High,
}

impl BarTone {
    pub fn label_key(self) -> &'static str {
        match self {
            BarTone::Calm => "compact.view.level.calm",
            BarTone::Warm => "compact.view.level.warm",
            BarTone::High => "compact.view.level.high",
        }
    }
}

/// Ordered `"Compact at"` choices shown in the context panel.
pub const THRESHOLD_CHOICES: &[CompactThreshold] = &[
    CompactThreshold::Auto80,
    CompactThreshold::At50k,
    CompactThreshold::At100k,
    CompactThreshold::At200k,
    CompactThreshold::Never,
];

/// Classifies context usage percentage into an accessible tone + color.
pub fn bar_tone(percent: f32, colors: Colors) -> (BarTone, Hsla) {
    if percent > 80.0 {
        (BarTone::High, colors.warning)
    } else if percent >= 60.0 {
        (BarTone::Warm, colors.warning)
    } else {
        (BarTone::Calm, colors.accent)
    }
}

/// Formats token counts compactly (`999`, `77K`, `128K`, `1.2M`).
pub fn format_compact_tokens(tokens: u32) -> String {
    if tokens >= 1_000_000 {
        let tenths = (u64::from(tokens) + 50_000) / 100_000;
        let whole = tenths / 10;
        let frac = tenths % 10;
        if frac == 0 {
            format!("{whole}M")
        } else {
            format!("{whole}.{frac}M")
        }
    } else if tokens >= 1_000 {
        let rounded_k = (u64::from(tokens) + 500) / 1_000;
        format!("{rounded_k}K")
    } else {
        tokens.to_string()
    }
}

/// Formats the rounded percentage shown in the pill beside the message box (`"32 %"`).
pub fn format_pill_percent(percent: f32) -> String {
    let pct = if percent.is_finite() && percent > 0.0 {
        percent.round() as u32
    } else {
        0
    };
    pct.to_string()
}

/// State of the `/` command autocomplete popup shown above the message box.
#[derive(Debug, Clone, Default)]
pub struct SlashPopupState {
    pub open: bool,
    pub items: Vec<&'static MenuItem>,
    pub selected: usize,
}

impl SlashPopupState {
    /// Updates popup visibility and filtered items from the current composer text.
    ///
    /// File paths (`/Users/...`), comments (`//...`), and normal prose always close the popup.
    pub fn update_from_input(&mut self, composer_text: &str) {
        let matches = slash::autocomplete(composer_text);
        if matches.is_empty() {
            self.dismiss();
            return;
        }
        self.open = true;
        self.items = matches;
        if self.selected >= self.items.len() {
            self.selected = 0;
        }
    }

    pub fn move_up(&mut self) {
        if !self.open || self.items.is_empty() {
            return;
        }
        self.selected = if self.selected == 0 {
            self.items.len() - 1
        } else {
            self.selected - 1
        };
    }

    pub fn move_down(&mut self) {
        if !self.open || self.items.is_empty() {
            return;
        }
        self.selected = (self.selected + 1) % self.items.len();
    }

    pub fn dismiss(&mut self) {
        self.open = false;
        self.items.clear();
        self.selected = 0;
    }

    /// Accepts the currently highlighted command when it is available (skips planned slots).
    pub fn accept_selected(&mut self) -> Option<CompactViewAction> {
        if !self.open {
            return None;
        }
        let item = *self.items.get(self.selected)?;
        if item.status != CommandStatus::Available {
            return None;
        }
        self.dismiss();
        Some(CompactViewAction::SelectSlash(item.kind))
    }

    /// Parses composer text on Enter; returns `None` for paths (`/Users/...`), comments, and prose.
    pub fn parse_on_enter(composer_text: &str) -> Option<Result<CompactViewAction, SlashError>> {
        slash::parse(composer_text).map(|res| res.map(CompactViewAction::RunSlash))
    }
}

/// Dividing line rendered in the transcript for a `/clear` or `/compact` cutoff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DividerState {
    /// T3 Code-style `/clear` (`"New start"` line with timestamp, Show/Hide earlier, and Undo).
    Clear {
        up_to_seq: Seq,
        cleared_at_secs: Option<u64>,
        show_earlier: bool,
        is_latest: bool,
    },
    /// `/compact` summary line (`"Summed up to here · X to Y tokens · Show · Undo"`).
    Compact {
        up_to_seq: Seq,
        original_tokens: u32,
        summary_tokens: u32,
        summary: String,
    },
}

impl DividerState {
    /// Derives the visible divider state from a persisted [`CompactRecord`].
    ///
    /// Uses the explicit `is_clear` flag so an undone first compact (empty summary, `is_clear == false`)
    /// hides the divider instead of masquerading as `/clear`.
    pub fn from_record(record: &CompactRecord) -> Option<Self> {
        if record.is_clear() {
            Some(DividerState::Clear {
                up_to_seq: record.up_to_seq,
                cleared_at_secs: record.cleared_at_secs,
                show_earlier: false,
                is_latest: true,
            })
        } else if record.up_to_seq == 0 && record.summary.is_empty() {
            None
        } else {
            Some(DividerState::Compact {
                up_to_seq: record.up_to_seq,
                original_tokens: record.original_tokens,
                summary_tokens: record.summary_tokens,
                summary: record.summary.clone(),
            })
        }
    }

    pub fn clear_with(
        up_to_seq: Seq,
        cleared_at_secs: Option<u64>,
        show_earlier: bool,
        is_latest: bool,
    ) -> Self {
        DividerState::Clear {
            up_to_seq,
            cleared_at_secs,
            show_earlier,
            is_latest,
        }
    }
}

#[cfg(any(unix, test))]
fn parse_hhmm_offset(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.len() != 5 {
        return None;
    }
    let sign = match s.as_bytes()[0] {
        b'+' => 1i64,
        b'-' => -1i64,
        _ => return None,
    };
    let hours: i64 = s[1..3].parse().ok()?;
    let mins: i64 = s[3..5].parse().ok()?;
    if hours > 23 || mins > 59 {
        return None;
    }
    Some(sign * (hours * 3600 + mins * 60))
}

fn local_utc_offset_secs() -> i64 {
    static OFFSET: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    *OFFSET.get_or_init(|| {
        #[cfg(unix)]
        {
            std::process::Command::new("date")
                .arg("+%z")
                .output()
                .ok()
                .filter(|o| o.status.success())
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .and_then(|s| parse_hhmm_offset(&s))
                .unwrap_or(0)
        }
        #[cfg(windows)]
        {
            let mut cmd = std::process::Command::new(crate::notice::windows_powershell_path());
            cmd.args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                "[int][TimeZoneInfo]::Local.GetUtcOffset((Get-Date)).TotalSeconds",
            ]);
            std::os::windows::process::CommandExt::creation_flags(&mut cmd, crate::notice::CREATE_NO_WINDOW);
            cmd.output()
                .ok()
                .filter(|o| o.status.success())
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .and_then(|s| s.trim().parse::<i64>().ok())
                .unwrap_or(0)
        }
        #[cfg(not(any(unix, windows)))]
        {
            0
        }
    })
}

/// Formats a unix timestamp as local `HH:MM` beside `"New start"` (without `"UTC"`).
pub fn format_cleared_time(cleared_at_secs: u64) -> String {
    format_cleared_time_with_offset(cleared_at_secs, local_utc_offset_secs())
}

fn format_cleared_time_with_offset(cleared_at_secs: u64, offset_secs: i64) -> String {
    let adjusted = (cleared_at_secs as i128 + offset_secs as i128).max(0) as u64;
    let (_, _, _, hour, minute, _) = ks_code_core::journal_entry::utc_parts(adjusted);
    format!("{hour:02}:{minute:02}")
}

/// State of the Show/Edit modal opened from a `/compact` divider.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SummaryModalState {
    pub open: bool,
    pub editing: bool,
    pub draft: String,
}

impl SummaryModalState {
    pub fn open_with(&mut self, summary: &str) {
        self.open = true;
        self.editing = false;
        self.draft = summary.to_owned();
    }

    pub fn start_editing(&mut self) {
        if self.open {
            self.editing = true;
        }
    }

    pub fn set_draft(&mut self, text: String) {
        self.draft = text;
    }

    pub fn save(&mut self) -> Option<CompactViewAction> {
        if !self.open {
            return None;
        }
        let text = self.draft.trim().to_owned();
        if text.is_empty() {
            return None;
        }
        self.close();
        Some(CompactViewAction::SaveEditedSummary(text))
    }

    pub fn close(&mut self) {
        self.open = false;
        self.editing = false;
        self.draft.clear();
    }
}

/// Combined UI state owned by `Shell` for slash popup, summary modal, and context panel.
#[derive(Debug, Clone, Default)]
pub struct CompactViewState {
    pub slash_popup: SlashPopupState,
    pub context_open: bool,
    pub summary_modal: SummaryModalState,
}

impl CompactViewState {
    pub fn toggle_context_panel(&mut self) {
        self.context_open = !self.context_open;
        if self.context_open {
            self.slash_popup.dismiss();
        }
    }

    /// Closes the topmost open overlay on Escape. Returns `true` if Escape was consumed.
    pub fn handle_escape(&mut self) -> bool {
        if self.summary_modal.open {
            self.summary_modal.close();
            return true;
        }
        if self.slash_popup.open {
            self.slash_popup.dismiss();
            return true;
        }
        if self.context_open {
            self.context_open = false;
            return true;
        }
        false
    }
}

fn fill_two(lang: Language, key: &str, a: (&str, &str), b: (&str, &str)) -> SharedString {
    lang.text(key)
        .replace(&format!("{{{}}}", a.0), a.1)
        .replace(&format!("{{{}}}", b.0), b.1)
        .into()
}

/// Formats the localized `/compact` divider summary text.
pub fn divider_summary_text(
    lang: Language,
    original_tokens: u32,
    summary_tokens: u32,
) -> SharedString {
    fill_two(
        lang,
        "compact.divider.summary",
        ("from", &format_compact_tokens(original_tokens)),
        ("to", &format_compact_tokens(summary_tokens)),
    )
}

/// Formats the localized usage line (`"77K / 128K"` or `"about 77K / 128K"`).
pub fn context_usage_text(lang: Language, view: &ContextView) -> SharedString {
    let key = if view.is_estimate {
        "compact.view.usage_about"
    } else {
        "compact.view.usage"
    };
    fill_two(
        lang,
        key,
        ("used", &format_compact_tokens(view.used)),
        ("limit", &format_compact_tokens(view.limit)),
    )
}

fn chip_button(
    id: impl Into<SharedString>,
    label: SharedString,
    selected: bool,
    c: Colors,
) -> gpui::Stateful<Div> {
    let (bg, fg, border) = if selected {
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

/// Renders the `/` command autocomplete popup above the message box.
pub fn render_slash_popup<F>(
    state: &SlashPopupState,
    c: Colors,
    lang: Language,
    on_action: F,
) -> Option<AnyElement>
where
    F: Fn(CompactViewAction, &mut Window, &mut App) + Clone + 'static,
{
    if !state.open || state.items.is_empty() {
        return None;
    }
    let mut list = div()
        .id("slash-autocomplete-popup")
        .role(Role::List)
        .flex()
        .flex_col()
        .w_full()
        .p_1()
        .rounded(px(8.))
        .border_1()
        .border_color(c.border)
        .bg(c.surface);

    for (idx, item) in state.items.iter().enumerate() {
        let active = idx == state.selected;
        let available = item.status == CommandStatus::Available;
        let cmd_text = match item.hint_key {
            Some(hint) => format!("/{} {}", item.name, lang.text(hint)),
            None => format!("/{}", item.name),
        };
        let desc = lang.t(item.description_key);
        let row_bg = if active { c.raised } else { c.surface };
        let fg = if available { c.text } else { c.subtle };
        let mut row = div()
            .id(SharedString::from(format!("slash-item-{}", item.name)))
            .role(Role::Button)
            .aria_label(SharedString::from(cmd_text.clone()))
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .px_3()
            .py_1()
            .rounded(px(6.))
            .bg(row_bg)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(13.))
                            .line_height(px(13. * COMPACT_LINE))
                            .text_color(fg)
                            .child(cmd_text),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(12. * COMPACT_LINE))
                            .text_color(c.subtle)
                            .child(desc),
                    ),
            );
        if !available {
            row = row.child(
                div()
                    .text_size(px(11.))
                    .line_height(px(11. * COMPACT_LINE))
                    .text_color(c.subtle)
                    .child(lang.t("compact.view.planned")),
            );
        } else {
            let kind = item.kind;
            let cb = on_action.clone();
            row = row
                .cursor_pointer()
                .on_click(move |_, window, cx| cb(CompactViewAction::SelectSlash(kind), window, cx));
        }
        list = list.child(row);
    }
    Some(list.into_any_element())
}

/// Renders the `/clear` `"New start"` divider or `/compact` summary divider with Show/Undo actions.
pub fn render_divider<F>(
    divider: &DividerState,
    c: Colors,
    lang: Language,
    on_action: F,
) -> AnyElement
where
    F: Fn(CompactViewAction, &mut Window, &mut App) + Clone + 'static,
{
    let line = || div().flex_1().h(px(1.)).bg(c.hairline);
    let strong_line = || div().flex_1().h(px(2.)).bg(c.accent);
    let mut row = div()
        .id(match divider {
            DividerState::Clear { up_to_seq, is_latest: false, .. } => {
                SharedString::from(format!("compact-clear-old-{up_to_seq}"))
            }
            _ => SharedString::from("compact-divider"),
        })
        .role(Role::Status)
        .flex()
        .items_center()
        .gap_3()
        .w_full()
        .py_2();

    match divider {
        DividerState::Clear {
            cleared_at_secs,
            show_earlier,
            is_latest,
            ..
        } => {
            let toggle_cb = on_action.clone();
            let undo_cb = on_action;
            row = row
                .child(strong_line())
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(gpui::FontWeight::BOLD)
                        .line_height(px(12. * COMPACT_LINE))
                        .text_color(c.accent)
                        .child(lang.t("compact.divider.new_start")),
                );
            if let Some(ts) = cleared_at_secs {
                row = row.child(
                    div()
                        .text_size(px(11.))
                        .line_height(px(11. * COMPACT_LINE))
                        .text_color(c.subtle)
                        .child(format_cleared_time(*ts)),
                );
            }
            if *is_latest {
                let toggle_key = if *show_earlier {
                    "compact.divider.hide_earlier"
                } else {
                    "compact.divider.show_earlier"
                };
                row = row
                    .child(
                        chip_button("compact-clear-toggle-earlier", lang.t(toggle_key), false, c)
                            .on_click(move |_, window, cx| {
                                toggle_cb(CompactViewAction::ToggleEarlierCleared, window, cx)
                            }),
                    )
                    .child(
                        chip_button("compact-clear-undo", lang.t("compact.divider.undo"), false, c)
                            .on_click(move |_, window, cx| {
                                undo_cb(CompactViewAction::UndoClear, window, cx)
                            }),
                    );
            }
            return row.child(strong_line()).into_any_element();
        }
        DividerState::Compact {
            original_tokens,
            summary_tokens,
            ..
        } => {
            let show_cb = on_action.clone();
            let undo_cb = on_action;
            row = row
                .child(line())
                .child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(12. * COMPACT_LINE))
                        .text_color(c.subtle)
                        .child(divider_summary_text(lang, *original_tokens, *summary_tokens)),
                )
                .child(
                    chip_button("compact-summary-show", lang.t("compact.divider.show"), false, c)
                        .on_click(move |_, window, cx| {
                            show_cb(CompactViewAction::OpenSummaryModal, window, cx)
                        }),
                )
                .child(
                    chip_button("compact-summary-undo", lang.t("compact.divider.undo"), false, c)
                        .on_click(move |_, window, cx| {
                            undo_cb(CompactViewAction::UndoCompact, window, cx)
                        }),
                );
        }
    }

    row.child(line()).into_any_element()
}

/// Renders the Show/Edit modal for viewing or refining a thread's summary.
pub fn render_summary_modal<F>(
    modal: &SummaryModalState,
    c: Colors,
    lang: Language,
    on_action: F,
) -> Option<AnyElement>
where
    F: Fn(CompactViewAction, &mut Window, &mut App) + Clone + 'static,
{
    if !modal.open {
        return None;
    }
    let save_cb = on_action.clone();
    let close_cb = on_action;
    let draft = modal.draft.clone();
    let body = div()
        .id("compact-summary-modal")
        .role(Role::Dialog)
        .flex()
        .flex_col()
        .gap_3()
        .p_4()
        .w(px(520.))
        .rounded(px(10.))
        .border_1()
        .border_color(c.border)
        .bg(c.surface)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(14.))
                        .line_height(px(14. * COMPACT_LINE))
                        .text_color(c.text)
                        .child(lang.t("compact.modal.title")),
                )
                .child(
                    chip_button("compact-modal-close", lang.t("compact.modal.close"), false, c)
                        .on_click(move |_, window, cx| {
                            close_cb(CompactViewAction::CloseSummaryModal, window, cx)
                        }),
                ),
        )
        .child(
            div()
                .id("compact-modal-text")
                .max_h(px(320.))
                .overflow_y_scroll()
                .p_3()
                .rounded(px(6.))
                .border_1()
                .border_color(c.hairline)
                .bg(c.bg)
                .text_size(px(13.))
                .line_height(px(13. * COMPACT_LINE))
                .text_color(c.text)
                .child(SharedString::from(draft.clone())),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_end()
                .gap_2()
                .when(modal.editing, |el| {
                    let text_to_save = draft.clone();
                    el.child(
                        chip_button("compact-modal-save", lang.t("compact.modal.save"), true, c)
                            .on_click(move |_, window, cx| {
                                save_cb(
                                    CompactViewAction::SaveEditedSummary(text_to_save.clone()),
                                    window,
                                    cx,
                                )
                            }),
                    )
                }),
        );
    Some(body.into_any_element())
}

/// Renders the 16 px circular context usage ring (`Spec 42` message box).
/// Exact percentage is shown in the tooltip and click opens the breakdown panel; amber from 80% up.
pub fn render_context_pill<F>(
    view: &ContextView,
    open: bool,
    c: Colors,
    lang: Language,
    on_action: F,
) -> AnyElement
where
    F: Fn(CompactViewAction, &mut Window, &mut App) + Clone + 'static,
{
    let pct = format_pill_percent(view.percent);
    let label = lang.with("compact.view.pill", "percent", &pct);
    let frac = (view.percent / 100.0).clamp(0.02, 1.0);
    let ring_color = if view.percent >= 80.0 { c.warning } else { c.accent };
    let track_color = c.text.opacity(0.16);
    let ring_canvas = gpui::canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let side = bounds.size.width.as_f32().min(bounds.size.height.as_f32()).max(12.0);
            let cx_f = bounds.origin.x.as_f32() + side * 0.5;
            let cy_f = bounds.origin.y.as_f32() + side * 0.5;
            let r = side * 0.35;
            let draw_arc = |start: f32, sweep: f32, color: Hsla, window: &mut Window| {
                let segs = 28usize;
                let mut pb = gpui::PathBuilder::stroke(px(2.0));
                for i in 0..=segs {
                    let a = start + sweep * (i as f32 / segs as f32);
                    let pt = gpui::point(px(cx_f + r * a.cos()), px(cy_f + r * a.sin()));
                    if i == 0 {
                        pb.move_to(pt);
                    } else {
                        pb.line_to(pt);
                    }
                }
                if let Ok(path) = pb.build() {
                    window.paint_path(path, color);
                }
            };
            draw_arc(0.0, std::f32::consts::TAU, track_color, window);
            draw_arc(-std::f32::consts::FRAC_PI_2, std::f32::consts::TAU * frac, ring_color, window);
        },
    )
    .size(px(16.));
    div()
        .id("context-usage-pill")
        .role(Role::Button)
        .aria_label(label.clone())
        .aria_expanded(open)
        .tooltip(crate::icons::tooltip(label, c))
        .focusable()
        .tab_stop(true)
        .flex_none()
        .size(px(24.))
        .rounded_full()
        .border_1()
        .border_color(if open { c.border } else { gpui::transparent_black() })
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|s| s.bg(c.hairline))
        .focus_visible(|s| s.border_color(c.accent).shadow(crate::icons::focus_ring(c.accent)))
        .child(ring_canvas)
        .on_click(move |_, window, cx| on_action(CompactViewAction::ToggleContextPanel, window, cx))
        .into_any_element()
}

/// Renders the scrollable context breakdown panel (usage bar, largest-first rows,
/// `"Compact at"` choices, **Compact now**, top 5 largest files/tools, last-question tokens).
pub fn render_context_panel<F>(
    view: &ContextView,
    c: Colors,
    lang: Language,
    on_action: F,
) -> AnyElement
where
    F: Fn(CompactViewAction, &mut Window, &mut App) + Clone + 'static,
{
    let (tone, bar_color) = bar_tone(view.percent, c);
    let frac = (view.percent / 100.0).clamp(0.0, 1.0);
    let close_cb = on_action.clone();
    let compact_now_cb = on_action.clone();

    let mut panel = div()
        .id("context-breakdown-panel")
        .role(Role::Dialog)
        .flex()
        .flex_col()
        .gap_3()
        .p_3()
        .w(px(340.))
        .max_h(px(420.))
        .overflow_y_scroll()
        .rounded(px(10.))
        .border_1()
        .border_color(c.border)
        .bg(c.surface)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(14.))
                        .line_height(px(14. * COMPACT_LINE))
                        .text_color(c.text)
                        .child(lang.t("compact.view.title")),
                )
                .child(
                    chip_button("context-panel-close", lang.t("compact.modal.close"), false, c)
                        .on_click(move |_, window, cx| {
                            close_cb(CompactViewAction::CloseContextPanel, window, cx)
                        }),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(13.))
                        .line_height(px(13. * COMPACT_LINE))
                        .text_color(c.text)
                        .child(context_usage_text(lang, view)),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(12. * COMPACT_LINE))
                        .text_color(c.subtle)
                        .child(lang.t(tone.label_key())),
                ),
        )
        .child(
            div()
                .w_full()
                .h(px(6.))
                .rounded(px(3.))
                .bg(c.raised)
                .child(div().h_full().w(relative(frac)).rounded(px(3.)).bg(bar_color)),
        );

    // Breakdown rows (already sorted largest first, zero-token rows omitted).
    let mut rows = div().flex().flex_col().gap_1();
    for part in &view.parts {
        rows = rows.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .text_size(px(12.))
                .line_height(px(12. * COMPACT_LINE))
                .child(div().text_color(c.text).child(lang.t(part.kind.label_key())))
                .child(
                    div()
                        .text_color(c.subtle)
                        .child(format_compact_tokens(part.tokens)),
                ),
        );
    }
    panel = panel.child(rows);

    // "Compact at" threshold selector + Compact now.
    let mut choices = div().flex().flex_wrap().gap_1();
    for &choice in THRESHOLD_CHOICES {
        let cb = on_action.clone();
        let selected = view.threshold == choice;
        choices = choices.child(
            chip_button(
                SharedString::from(format!("compact-at-{}", choice.label_key())),
                lang.t(choice.label_key()),
                selected,
                c,
            )
            .on_click(move |_, window, cx| {
                cb(CompactViewAction::SetCompactThreshold(choice), window, cx)
            }),
        );
    }
    panel = panel
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .pt_1()
                .border_t_1()
                .border_color(c.hairline)
                .child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(12. * COMPACT_LINE))
                        .text_color(c.subtle)
                        .child(lang.t("compact.view.compact_at")),
                )
                .child(choices),
        )
        .child(
            chip_button("compact-now-btn", lang.t("compact.view.compact_now"), false, c).on_click(
                move |_, window, cx| compact_now_cb(CompactViewAction::CompactNow, window, cx),
            ),
        );

    // Top 5 largest files and tools.
    if !view.top_files_and_tools.is_empty() {
        let mut top = div()
            .flex()
            .flex_col()
            .gap_1()
            .pt_1()
            .border_t_1()
            .border_color(c.hairline)
            .child(
                div()
                    .text_size(px(12.))
                    .line_height(px(12. * COMPACT_LINE))
                    .text_color(c.subtle)
                    .child(lang.t("compact.view.largest_items")),
            );
        for item in &view.top_files_and_tools {
            top = top.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .text_size(px(12.))
                    .line_height(px(12. * COMPACT_LINE))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(c.text)
                            .child(SharedString::from(item.name.clone())),
                    )
                    .child(
                        div()
                            .text_color(c.subtle)
                            .child(format_compact_tokens(item.tokens)),
                    ),
            );
        }
        panel = panel.child(top);
    }

    // Last question usage (numbers only, zero money).
    if let Some(usage) = view.last_question {
        panel = panel.child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .pt_1()
                .border_t_1()
                .border_color(c.hairline)
                .child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(12. * COMPACT_LINE))
                        .text_color(c.subtle)
                        .child(lang.t("compact.view.last_question")),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .text_size(px(12.))
                        .line_height(px(12. * COMPACT_LINE))
                        .text_color(c.text)
                        .child(lang.with(
                            "compact.view.tokens_new",
                            "count",
                            &format_compact_tokens(usage.input_tokens),
                        ))
                        .child(lang.with(
                            "compact.view.tokens_cache",
                            "count",
                            &format_compact_tokens(usage.cache_read_tokens),
                        ))
                        .child(lang.with(
                            "compact.view.tokens_output",
                            "count",
                            &format_compact_tokens(usage.output_tokens),
                        )),
                ),
        );
    }

    panel.into_any_element()
}

trait FluentWhen: Sized {
    fn when(self, condition: bool, f: impl FnOnce(Self) -> Self) -> Self {
        if condition { f(self) } else { self }
    }
}

impl FluentWhen for Div {}

#[cfg(test)]
mod tests {
    use super::*;
    use ks_code_core::context_view::{self, ContextInput, FileOrToolItem, LastQuestionUsage};

    #[test]
    fn slash_popup_handles_navigation_selection_and_ignores_file_paths() {
        let mut popup = SlashPopupState::default();

        // Paths, comments, and prose stay plain text and never open the popup.
        for plain in ["/Users/foo/bar", "/etc/hosts", "//comment", "hello"] {
            popup.update_from_input(plain);
            assert!(!popup.open, "popup must stay closed for {plain:?}");
            assert_eq!(SlashPopupState::parse_on_enter(plain), None);
        }
        // Bare "/" opens autocomplete while Enter still treats it as plain text.
        assert_eq!(SlashPopupState::parse_on_enter("/"), None);

        // "/" opens full list with wrap-around navigation.
        popup.update_from_input("/");
        assert!(popup.open);
        assert_eq!(popup.selected, 0);
        popup.move_up();
        assert_eq!(popup.selected, popup.items.len() - 1);
        // Every item in the menu is available (no planned slots left).
        assert_eq!(
            popup.accept_selected(),
            Some(CompactViewAction::SelectSlash(CommandKind::Btw))
        );
        popup.update_from_input("/");
        assert!(popup.open);
        assert_eq!(popup.selected, 0);
        assert_eq!(
            popup.accept_selected(),
            Some(CompactViewAction::SelectSlash(CommandKind::Clear))
        );
        assert!(!popup.open);

        // Filtered "/com" selects /compact.
        popup.update_from_input("/com");
        assert!(popup.open);
        assert_eq!(popup.items.len(), 1);
        assert_eq!(
            popup.accept_selected(),
            Some(CompactViewAction::SelectSlash(CommandKind::Compact))
        );

        // Enter parses recognized command into CompactViewAction::RunSlash.
        assert_eq!(
            SlashPopupState::parse_on_enter("/compact keep spec"),
            Some(Ok(CompactViewAction::RunSlash(SlashCommand::Compact {
                focus: Some("keep spec".into())
            })))
        );
    }

    #[test]
    fn divider_distinguishes_clear_compact_and_undone_first_compact() {
        let clear = CompactRecord::new_clear_at(12, None, None);
        assert_eq!(
            DividerState::from_record(&clear),
            Some(DividerState::Clear {
                up_to_seq: 12,
                cleared_at_secs: None,
                show_earlier: false,
                is_latest: true,
            })
        );

        let compact = CompactRecord {
            up_to_seq: 20,
            summary: "Decisions kept.".into(),
            is_clear: false,
            original_tokens: 90_000,
            summary_tokens: 2_000,
            focus_note: None,
            cleared_at_secs: None,
            threshold_override: None,
            suppressed_after_undo: false,
            retried_too_long: false,
            previous: None,
        };
        assert_eq!(
            DividerState::from_record(&compact),
            Some(DividerState::Compact {
                up_to_seq: 20,
                original_tokens: 90_000,
                summary_tokens: 2_000,
                summary: "Decisions kept.".into(),
            })
        );

        // Undoing the very first compact produces up_to_seq=0, summary="", is_clear=false -> no divider.
        let undone_first = compact.undo();
        assert_eq!(DividerState::from_record(&undone_first), None);

        // Localized summary text formats both EN and HI cleanly.
        let en = divider_summary_text(Language::English, 90_000, 2_000);
        let hi = divider_summary_text(Language::Hindi, 90_000, 2_000);
        assert!(en.contains("90K") && en.contains("2K"), "{en}");
        assert!(hi.contains("90K") && hi.contains("2K"), "{hi}");
        assert_eq!(parse_hhmm_offset("+0530"), Some(19_800));
        assert_eq!(parse_hhmm_offset("-0400"), Some(-14_400));
        assert_eq!(format_cleared_time_with_offset(0, 19_800), "05:30");
        assert!(!format_cleared_time(0).contains("UTC"));
    }

    #[test]
    fn summary_modal_and_escape_priority() {
        let mut state = CompactViewState::default();
        state.slash_popup.update_from_input("/");
        state.toggle_context_panel();
        assert!(state.context_open && !state.slash_popup.open);

        state.summary_modal.open_with("Initial summary");
        state.summary_modal.start_editing();
        state.summary_modal.set_draft("  Edited summary  ".into());

        // Escape closes summary modal first, leaving context panel open.
        assert!(state.handle_escape());
        assert!(!state.summary_modal.open);
        assert!(state.context_open);
        assert!(state.handle_escape());
        assert!(!state.context_open);
        assert!(!state.handle_escape());

        // Saving returns trimmed text and closes modal.
        state.summary_modal.open_with("Old");
        state.summary_modal.start_editing();
        state.summary_modal.set_draft("  New summary  ".into());
        assert_eq!(
            state.summary_modal.save(),
            Some(CompactViewAction::SaveEditedSummary("New summary".into()))
        );
        assert!(!state.summary_modal.open);
    }

    #[test]
    fn context_view_formatting_tones_and_en_hi_keys() {
        assert_eq!(format_compact_tokens(0), "0");
        assert_eq!(format_compact_tokens(999), "999");
        assert_eq!(format_compact_tokens(77_400), "77K");
        assert_eq!(format_compact_tokens(128_000), "128K");
        assert_eq!(format_compact_tokens(1_240_000), "1.2M");
        assert_eq!(format_pill_percent(32.4), "32");

        let light = Colors::new(false);
        assert_eq!(bar_tone(32.0, light).0, BarTone::Calm);
        assert_eq!(bar_tone(70.0, light).0, BarTone::Warm);
        assert_eq!(bar_tone(92.0, light).0, BarTone::High);

        let view = context_view::compute(&ContextInput {
            model_window: 128_000,
            max_output: 8_000,
            messages: 20_000,
            files_and_tools: vec![FileOrToolItem { name: "src/shell.rs".into(), tokens: 15_000 }],
            summary: 4_000,
            helper_reports: 0,
            locked_spec: 2_000,
            project_rules: 0,
            memory: 0,
            karya_instructions_and_tools: 0,
            provider_reported_total: None,
            last_question: Some(LastQuestionUsage {
                input_tokens: 10_000,
                cache_read_tokens: 5_000,
                output_tokens: 400,
            }),
            global_threshold: CompactThreshold::Auto80,
            thread_threshold_override: None,
        });
        assert!(view.is_estimate);
        let en = context_usage_text(Language::English, &view);
        let hi = context_usage_text(Language::Hindi, &view);
        assert!(en.contains("about") && en.contains("41K") && en.contains("128K"), "{en}");
        assert!(hi.contains("लगभग") && hi.contains("41K") && hi.contains("128K"), "{hi}");
        assert_eq!(THRESHOLD_CHOICES.len(), 5);
    }
}
