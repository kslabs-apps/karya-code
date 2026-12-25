//! Standalone 3-column Wide Board view (`mockups/karya-projects.html`, Spec 24 §§2, 5).
//!
//! Displays `Waiting for you`, `Running`, and `Settled` (last three + put-away count). Clicking a
//! card emits [`WideViewEvent::OpenTask`] carrying the exact `thread_id` and `helper_id` (or
//! legacy [`WideBoardEvent::OpenCard`] on [`WideBoardView`]) without moving or retiring any card —
//! intentionally no drag-and-drop (Spec 24 §5).
//!
//! Real-data invariants enforced by [`WideView`] and [`WideViewData`]:
//! - Real elapsed wait minutes (`wait_minutes: u64` / [`wait_minutes_since`]) formatted via
//!   `attention.wait.*` in EN and HI — never hardcoded `0 min`.
//! - Real `project_goal` from `ProjectContext` — never falls back to `project_name`.
//! - `area: Option<AreaKind>` — never invents `Player`/`Tests` when `None`.
//! - Explicit `project_id` / `project_name` on every row so multi-project rows are never silently
//!   mixed under one project's header.

use std::collections::BTreeSet;

use gpui::{
    App, Context, EventEmitter, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement,
    Render, Role, SharedString, StatefulInteractiveElement, Styled, Window, div, px, relative,
};

use crate::birds_view::{AreaKind, BirdState, render_bird};
use crate::shell::Look;
use crate::strings::{Language, Texts};
use crate::theme::{BODY_LINE, COMPACT_LINE, Colors};

/// Number of settled cards shown directly in the Settled column.
pub const VISIBLE_SETTLED_LIMIT: usize = 3;

/// Computes whole elapsed minutes between `created_at_ms` and `now_ms`, saturating at `0`.
pub fn wait_minutes_since(created_at_ms: i64, now_ms: i64) -> u64 {
    let elapsed_ms = now_ms.saturating_sub(created_at_ms).max(0) as u64;
    elapsed_ms / 60_000
}

/// Formats an elapsed wait duration in minutes using localized `attention.wait.*` keys.
pub fn format_wait_label(wait_minutes: u64, lang: Language) -> String {
    if wait_minutes == 0 {
        lang.t("attention.wait.now").to_string()
    } else if wait_minutes < 60 {
        lang.with("attention.wait.mins", "n", &wait_minutes.to_string())
            .to_string()
    } else {
        let h = wait_minutes / 60;
        let m = wait_minutes % 60;
        lang.text("attention.wait.hours")
            .replace("{h}", &h.to_string())
            .replace("{m}", &m.to_string())
    }
}

fn area_label(area: AreaKind, lang: Language) -> SharedString {
    lang.t(match area {
        AreaKind::Lead => "wide_view.area.lead",
        AreaKind::Player => "wide_view.area.player",
        AreaKind::Library => "wide_view.area.library",
        AreaKind::Tv => "wide_view.area.tv",
        AreaKind::Tests => "wide_view.area.tests",
        AreaKind::Words => "wide_view.area.words",
    })
}

/// The three columns of the wide view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WideBucket {
    Waiting,
    Running,
    Settled,
}

impl WideBucket {
    pub const fn label(self) -> &'static str {
        match self {
            WideBucket::Waiting => "Waiting for you",
            WideBucket::Running => "Running",
            WideBucket::Settled => "Settled",
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            WideBucket::Waiting => "wide_view.bucket.waiting",
            WideBucket::Running => "wide_view.bucket.running",
            WideBucket::Settled => "wide_view.bucket.settled",
        }
    }
}

/// Reason a task is waiting for the owner (Spec 24 §2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WideReason {
    Release,
    Permission,
    Question,
    Review,
}

impl WideReason {
    pub const fn label(self) -> &'static str {
        match self {
            WideReason::Release => "Release",
            WideReason::Permission => "Permission",
            WideReason::Question => "Question",
            WideReason::Review => "Review",
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            WideReason::Release => "attention.reason.release",
            WideReason::Permission => "attention.reason.permission",
            WideReason::Question => "attention.reason.question",
            WideReason::Review => "attention.reason.review",
        }
    }

    /// Blocking items always sort ahead of finished `Review` items.
    pub const fn is_blocking(self) -> bool {
        !matches!(self, WideReason::Review)
    }
}

/// Events emitted by [`WideView`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WideViewEvent {
    OpenTask {
        thread_id: String,
        helper_id: Option<String>,
    },
}

/// One real task/waiting row displayed inside [`WideView`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WideTaskRow {
    pub id: u64,
    pub thread_id: String,
    pub helper_id: Option<String>,
    pub project_id: String,
    pub project_name: String,
    /// `None` when the task has no known area — never invented as `Player`/`Tests`.
    pub area: Option<AreaKind>,
    pub title: String,
    pub model: String,
    pub bucket: WideBucket,
    pub reason: Option<WideReason>,
    /// Real elapsed wait duration in whole minutes (e.g. from [`wait_minutes_since`]).
    pub wait_minutes: u64,
    pub step_done: usize,
    pub step_total: usize,
    pub now_doing: Option<String>,
    pub ask: Option<String>,
    pub summary: Option<String>,
}

impl WideTaskRow {
    pub fn wait_label(&self, lang: Language) -> String {
        format_wait_label(self.wait_minutes, lang)
    }
}

/// Orders waiting rows per Spec 24 §2: blocking reasons first, longest wait on top, then
/// `Review` items longest wait on top, tie-breaking by `id`.
pub fn sort_waiting_rows(mut rows: Vec<&WideTaskRow>) -> Vec<&WideTaskRow> {
    rows.sort_by(|a, b| {
        let a_review = matches!(a.reason, Some(WideReason::Review));
        let b_review = matches!(b.reason, Some(WideReason::Review));
        a_review
            .cmp(&b_review)
            .then_with(|| b.wait_minutes.cmp(&a.wait_minutes))
            .then_with(|| a.id.cmp(&b.id))
    });
    rows
}

/// Real data backing [`WideView`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WideViewData {
    pub open_project_id: Option<String>,
    pub project_name: String,
    /// Real goal from `ProjectContext.goal`. Empty omits the goal line (never substitutes name).
    pub project_goal: String,
    pub queued_count: usize,
    pub thread_count: usize,
    /// True when the user has more than one project in the sidebar, even if 0-1 projects have active tasks.
    pub has_other_projects: bool,
    /// When `true` and `open_project_id` is `Some`, only rows belonging to that project are shown.
    /// When `false`, all rows are shown with each row's true `project_name` badge.
    pub filter_to_open_project: bool,
    pub tasks: Vec<WideTaskRow>,
}

impl WideViewData {
    pub fn has_multiple_projects(&self) -> bool {
        let ids: BTreeSet<&str> = self.tasks.iter().map(|t| t.project_id.as_str()).collect();
        ids.len() > 1
    }

    pub fn visible_tasks(&self) -> Vec<&WideTaskRow> {
        if self.filter_to_open_project
            && let Some(open_id) = &self.open_project_id
        {
            self.tasks
                .iter()
                .filter(|t| t.project_id == *open_id)
                .collect()
        } else {
            self.tasks.iter().collect()
        }
    }

    pub fn ordered_waiting(&self) -> Vec<&WideTaskRow> {
        let rows = self
            .visible_tasks()
            .into_iter()
            .filter(|t| t.bucket == WideBucket::Waiting)
            .collect();
        sort_waiting_rows(rows)
    }

    pub fn running(&self) -> Vec<&WideTaskRow> {
        self.visible_tasks()
            .into_iter()
            .filter(|t| t.bucket == WideBucket::Running)
            .collect()
    }

    /// Returns `(last_three_newest_first, put_away_count)`.
    pub fn visible_settled(&self) -> (Vec<&WideTaskRow>, usize) {
        let all: Vec<&WideTaskRow> = self
            .visible_tasks()
            .into_iter()
            .filter(|t| t.bucket == WideBucket::Settled)
            .collect();
        let total = all.len();
        let shown: Vec<&WideTaskRow> = all
            .into_iter()
            .rev()
            .take(VISIBLE_SETTLED_LIMIT)
            .collect();
        let put_away = total.saturating_sub(shown.len());
        (shown, put_away)
    }

    /// Returns `(waiting, running, settled, queued)`.
    pub fn counts(&self) -> (usize, usize, usize, usize) {
        let (mut w, mut r, mut s) = (0, 0, 0);
        for task in self.visible_tasks() {
            match task.bucket {
                WideBucket::Waiting => w += 1,
                WideBucket::Running => r += 1,
                WideBucket::Settled => s += 1,
            }
        }
        (w, r, s, self.queued_count)
    }

    pub fn total_tasks(&self) -> usize {
        self.visible_tasks().len() + self.queued_count
    }

    fn effective_goal(&self) -> Option<&str> {
        let trimmed = self.project_goal.trim();
        if trimmed.is_empty() || trimmed == self.project_name.trim() {
            None
        } else {
            Some(trimmed)
        }
    }
}

type OpenTaskCallback = Box<dyn Fn(&str, Option<&str>, &mut App)>;

/// Real-data 3-column GPUI wide board view (click to open exact task; no drag-and-drop).
pub struct WideView {
    pub data: WideViewData,
    pub dark: bool,
    pub language: Language,
    language_explicit: bool,
    pub reduced_motion: bool,
    pub phase: f32,
    pub last_opened: Option<(String, Option<String>)>,
    on_open: Option<OpenTaskCallback>,
}

impl EventEmitter<WideViewEvent> for WideView {}

impl WideView {
    pub fn new(data: WideViewData, dark: bool, language: Language) -> Self {
        Self {
            data,
            dark,
            language,
            language_explicit: true,
            reduced_motion: false,
            phase: 0.0,
            last_opened: None,
            on_open: None,
        }
    }

    pub fn with_reduced_motion(mut self, reduced_motion: bool) -> Self {
        self.reduced_motion = reduced_motion;
        self
    }

    pub fn with_phase(mut self, phase: f32) -> Self {
        self.phase = phase;
        self
    }

    pub fn on_open(
        mut self,
        callback: impl Fn(&str, Option<&str>, &mut App) + 'static,
    ) -> Self {
        self.on_open = Some(Box::new(callback));
        self
    }

    pub fn set_data(&mut self, data: WideViewData, cx: &mut Context<Self>) {
        self.data = data;
        cx.notify();
    }

    pub fn set_filter_to_open_project(&mut self, filter: bool, cx: &mut Context<Self>) {
        self.data.filter_to_open_project = filter;
        cx.notify();
    }

    pub fn click_task(
        &mut self,
        thread_id: String,
        helper_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.last_opened = Some((thread_id.clone(), helper_id.clone()));
        if let Some(cb) = &self.on_open {
            cb(&thread_id, helper_id.as_deref(), cx);
        }
        cx.emit(WideViewEvent::OpenTask {
            thread_id,
            helper_id,
        });
        cx.notify();
    }

    fn effective_language(&self, cx: &App) -> Language {
        if self.language_explicit {
            self.language
        } else {
            cx.try_global::<Look>().map_or(self.language, |look| look.language)
        }
    }
}

impl Render for WideView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let lang = self.effective_language(cx);
        let c = Colors::new(self.dark);
        let (waiting_count, running_count, settled_count, queued) = self.data.counts();
        let total = self.data.total_tasks();
        let waiting = self.data.ordered_waiting();
        let running = self.data.running();
        let (settled_shown, put_away) = self.data.visible_settled();
        let settled_total = settled_shown.len() + put_away;
        let show_project_badges = !self.data.filter_to_open_project && self.data.has_multiple_projects();

        let filter_controls = if self.data.open_project_id.is_some()
            && (self.data.has_multiple_projects() || self.data.has_other_projects)
        {
            let only_open = self.data.filter_to_open_project;
            let pill = |id: &'static str, active: bool, label: SharedString, target: bool| {
                div()
                    .id(id)
                    .role(Role::Button)
                    .aria_label(label.clone())
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .border_1()
                    .border_color(if active { c.accent } else { c.border })
                    .bg(if active {
                        c.accent.opacity(0.14)
                    } else {
                        c.surface
                    })
                    .text_size(px(12.5))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .line_height(relative(COMPACT_LINE))
                    .text_color(if active { c.accent } else { c.subtle })
                    .cursor_pointer()
                    .hover(|s| s.bg(c.raised))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_filter_to_open_project(target, cx);
                    }))
                    .child(label)
            };
            Some(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1p5()
                    .child(pill("wide-filter-open", only_open, lang.t("wide_view.filter.open"), true))
                    .child(pill("wide-filter-all", !only_open, lang.t("wide_view.filter.all"), false)),
            )
        } else {
            None
        };

        let header = render_header(
            self.data.project_name.as_str(),
            self.data.effective_goal(),
            (waiting_count, running_count, settled_count, queued),
            total,
            self.data.thread_count,
            filter_controls,
            lang,
            c,
        );

        let mut waiting_col = column_shell(lang.t(WideBucket::Waiting.label_key()), waiting.len(), c, 1.25);
        if waiting.is_empty() {
            waiting_col = waiting_col.child(
                div()
                    .py_4()
                    .text_size(px(13.0))
                    .line_height(relative(BODY_LINE))
                    .text_color(c.subtle)
                    .child(lang.t("attention.empty_waiting")),
            );
        } else {
            for row in waiting {
                let thread_id = row.thread_id.clone();
                let helper_id = row.helper_id.clone();
                let wait_text = row.wait_label(lang);
                let project_badge = show_project_badges.then_some(row.project_name.as_str());
                let card = render_task_card(
                    row.id,
                    row.area,
                    &row.title,
                    row.bucket,
                    row.reason,
                    &wait_text,
                    row.step_done,
                    row.step_total,
                    row.now_doing.as_deref(),
                    row.ask.as_deref().or(row.summary.as_deref()),
                    project_badge,
                    self.dark,
                    self.phase,
                    self.reduced_motion,
                    lang,
                    c,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.click_task(thread_id.clone(), helper_id.clone(), cx);
                }));
                waiting_col = waiting_col.child(card);
            }
        }

        let mut running_col = column_shell(lang.t(WideBucket::Running.label_key()), running.len(), c, 1.0);
        for row in running {
            let thread_id = row.thread_id.clone();
            let helper_id = row.helper_id.clone();
            let project_badge = show_project_badges.then_some(row.project_name.as_str());
            let card = render_task_card(
                row.id,
                row.area,
                &row.title,
                row.bucket,
                row.reason,
                "",
                row.step_done,
                row.step_total,
                row.now_doing.as_deref(),
                None,
                project_badge,
                self.dark,
                self.phase,
                self.reduced_motion,
                lang,
                c,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.click_task(thread_id.clone(), helper_id.clone(), cx);
            }));
            running_col = running_col.child(card);
        }
        if queued > 0 {
            running_col = running_col.child(
                div()
                    .text_size(px(13.0))
                    .line_height(relative(BODY_LINE))
                    .text_color(c.subtle)
                    .pt_1()
                    .child(lang.with("wide_view.queued_note", "count", &queued.to_string())),
            );
        }

        let mut settled_col = column_shell(lang.t(WideBucket::Settled.label_key()), settled_total, c, 1.0);
        for row in settled_shown {
            let thread_id = row.thread_id.clone();
            let helper_id = row.helper_id.clone();
            let project_badge = show_project_badges.then_some(row.project_name.as_str());
            let card = render_task_card(
                row.id,
                row.area,
                &row.title,
                row.bucket,
                row.reason,
                "",
                row.step_done,
                row.step_total,
                None,
                None,
                project_badge,
                self.dark,
                self.phase,
                self.reduced_motion,
                lang,
                c,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.click_task(thread_id.clone(), helper_id.clone(), cx);
            }));
            settled_col = settled_col.child(card);
        }
        let footer_text = if put_away > 0 {
            lang.with("wide_view.settled_footer", "count", &put_away.to_string())
        } else {
            lang.t("wide_view.settled_footer_empty")
        };
        settled_col = settled_col.child(
            div()
                .text_size(px(13.0))
                .line_height(relative(BODY_LINE))
                .text_color(c.subtle)
                .pt_1()
                .child(footer_text),
        );

        render_board_frame("wide-view", header, waiting_col, running_col, settled_col, c)
    }
}

// ---------------------------------------------------------------------------
// Legacy-compatible types kept so untouched `src/shell.rs` compiles cleanly
// while sharing the exact same localized, polished rendering helpers above.
// ---------------------------------------------------------------------------

/// One card displayed inside the legacy wide board columns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WideTaskCard {
    pub id: u64,
    pub area: AreaKind,
    pub title: String,
    pub model: String,
    pub bucket: WideBucket,
    pub reason: Option<WideReason>,
    pub wait_minutes: u32,
    pub step_done: usize,
    pub step_total: usize,
    pub now_doing: Option<String>,
    pub ask: Option<String>,
    pub summary: Option<String>,
    pub elapsed: Option<String>,
}

impl WideTaskCard {
    pub fn wait_label(&self) -> String {
        format_wait_label(u64::from(self.wait_minutes), Language::English)
    }
}

/// Orders `Waiting for you` cards per Spec 24 §2.
pub fn sort_waiting(mut cards: Vec<&WideTaskCard>) -> Vec<&WideTaskCard> {
    cards.sort_by(|a, b| {
        let a_review = matches!(a.reason, Some(WideReason::Review));
        let b_review = matches!(b.reason, Some(WideReason::Review));
        a_review
            .cmp(&b_review)
            .then_with(|| b.wait_minutes.cmp(&a.wait_minutes))
            .then_with(|| a.id.cmp(&b.id))
    });
    cards
}

/// Model backing legacy [`WideBoardView`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WideBoardModel {
    pub project_name: String,
    pub goal: String,
    pub queued_count: usize,
    pub thread_count: usize,
    pub tasks: Vec<WideTaskCard>,
}

impl WideBoardModel {
    pub fn ordered_waiting(&self) -> Vec<&WideTaskCard> {
        let items = self
            .tasks
            .iter()
            .filter(|t| t.bucket == WideBucket::Waiting)
            .collect();
        sort_waiting(items)
    }

    pub fn running(&self) -> Vec<&WideTaskCard> {
        self.tasks
            .iter()
            .filter(|t| t.bucket == WideBucket::Running)
            .collect()
    }

    pub fn all_settled(&self) -> Vec<&WideTaskCard> {
        self.tasks
            .iter()
            .filter(|t| t.bucket == WideBucket::Settled)
            .collect()
    }

    /// Returns `(last_three_newest_first, put_away_count)`.
    pub fn visible_settled(&self) -> (Vec<&WideTaskCard>, usize) {
        let all = self.all_settled();
        let total = all.len();
        let shown: Vec<&WideTaskCard> = all
            .into_iter()
            .rev()
            .take(VISIBLE_SETTLED_LIMIT)
            .collect();
        let put_away = total.saturating_sub(shown.len());
        (shown, put_away)
    }

    /// Returns `(waiting, running, settled, queued)`.
    pub fn counts(&self) -> (usize, usize, usize, usize) {
        let (mut w, mut r, mut s) = (0, 0, 0);
        for task in &self.tasks {
            match task.bucket {
                WideBucket::Waiting => w += 1,
                WideBucket::Running => r += 1,
                WideBucket::Settled => s += 1,
            }
        }
        (w, r, s, self.queued_count)
    }

    pub fn total_tasks(&self) -> usize {
        self.tasks.len() + self.queued_count
    }

    fn effective_goal(&self) -> Option<&str> {
        let trimmed = self.goal.trim();
        if trimmed.is_empty() || trimmed == self.project_name.trim() {
            None
        } else {
            Some(trimmed)
        }
    }
}

/// Events emitted by [`WideBoardView`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WideBoardEvent {
    OpenCard(u64),
}

type OpenCallback = Box<dyn Fn(u64, &mut App)>;

/// Legacy-compatible 3-column GPUI wide board view.
pub struct WideBoardView {
    pub model: WideBoardModel,
    pub dark: bool,
    pub reduced_motion: bool,
    pub phase: f32,
    pub last_opened: Option<u64>,
    on_open: Option<OpenCallback>,
}

impl EventEmitter<WideBoardEvent> for WideBoardView {}

impl WideBoardView {
    pub fn new(model: WideBoardModel, dark: bool) -> Self {
        Self {
            model,
            dark,
            reduced_motion: false,
            phase: 0.0,
            last_opened: None,
            on_open: None,
        }
    }

    pub fn with_reduced_motion(mut self, reduced_motion: bool) -> Self {
        self.reduced_motion = reduced_motion;
        self
    }

    pub fn with_phase(mut self, phase: f32) -> Self {
        self.phase = phase;
        self
    }

    pub fn on_open(mut self, callback: impl Fn(u64, &mut App) + 'static) -> Self {
        self.on_open = Some(Box::new(callback));
        self
    }

    pub fn click_card(&mut self, card_id: u64, cx: &mut Context<Self>) {
        self.last_opened = Some(card_id);
        if let Some(cb) = &self.on_open {
            cb(card_id, cx);
        }
        cx.emit(WideBoardEvent::OpenCard(card_id));
        cx.notify();
    }
}

impl Render for WideBoardView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let lang = cx
            .try_global::<Look>()
            .map_or(Language::English, |look| look.language);
        let c = Colors::new(self.dark);
        let waiting = self.model.ordered_waiting();
        let running = self.model.running();
        let (settled_shown, put_away) = self.model.visible_settled();
        let settled_total = settled_shown.len() + put_away;
        let queued = self.model.queued_count;

        let header = render_header(
            &self.model.project_name,
            self.model.effective_goal(),
            self.model.counts(),
            self.model.total_tasks(),
            self.model.thread_count,
            None,
            lang,
            c,
        );

        let mut waiting_col = column_shell(lang.t(WideBucket::Waiting.label_key()), waiting.len(), c, 1.25);
        for card in waiting {
            let card_id = card.id;
            let wait_text = format_wait_label(u64::from(card.wait_minutes), lang);
            waiting_col = waiting_col.child(
                render_task_card(
                    card_id,
                    Some(card.area),
                    &card.title,
                    card.bucket,
                    card.reason,
                    &wait_text,
                    card.step_done,
                    card.step_total,
                    card.now_doing.as_deref(),
                    card.ask.as_deref().or(card.summary.as_deref()),
                    None,
                    self.dark,
                    self.phase,
                    self.reduced_motion,
                    lang,
                    c,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.click_card(card_id, cx);
                })),
            );
        }

        let mut running_col = column_shell(lang.t(WideBucket::Running.label_key()), running.len(), c, 1.0);
        for card in running {
            let card_id = card.id;
            running_col = running_col.child(
                render_task_card(
                    card_id,
                    Some(card.area),
                    &card.title,
                    card.bucket,
                    card.reason,
                    "",
                    card.step_done,
                    card.step_total,
                    card.now_doing.as_deref(),
                    None,
                    None,
                    self.dark,
                    self.phase,
                    self.reduced_motion,
                    lang,
                    c,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.click_card(card_id, cx);
                })),
            );
        }
        if queued > 0 {
            running_col = running_col.child(
                div()
                    .text_size(px(13.0))
                    .line_height(relative(BODY_LINE))
                    .text_color(c.subtle)
                    .pt_1()
                    .child(lang.with("wide_view.queued_note", "count", &queued.to_string())),
            );
        }

        let mut settled_col = column_shell(lang.t(WideBucket::Settled.label_key()), settled_total, c, 1.0);
        for card in settled_shown {
            let card_id = card.id;
            settled_col = settled_col.child(
                render_task_card(
                    card_id,
                    Some(card.area),
                    &card.title,
                    card.bucket,
                    card.reason,
                    "",
                    card.step_done,
                    card.step_total,
                    None,
                    None,
                    None,
                    self.dark,
                    self.phase,
                    self.reduced_motion,
                    lang,
                    c,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.click_card(card_id, cx);
                })),
            );
        }
        let footer_text = if put_away > 0 {
            lang.with("wide_view.settled_footer", "count", &put_away.to_string())
        } else {
            lang.t("wide_view.settled_footer_empty")
        };
        settled_col = settled_col.child(
            div()
                .text_size(px(13.0))
                .line_height(relative(BODY_LINE))
                .text_color(c.subtle)
                .pt_1()
                .child(footer_text),
        );

        render_board_frame("wide-board-view", header, waiting_col, running_col, settled_col, c)
    }
}

// ---------------------------------------------------------------------------
// Shared polished rendering helpers (Light & Dark themes, Hindi line heights)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn render_header(
    project_name: &str,
    real_goal: Option<&str>,
    counts: (usize, usize, usize, usize),
    total: usize,
    thread_count: usize,
    filter_controls: Option<gpui::Div>,
    lang: Language,
    c: Colors,
) -> impl IntoElement {
    let (waiting, running, settled, queued) = counts;
    let settled_bar = c.accent.opacity(0.45);
    let meter_label: SharedString = lang
        .text("wide_view.meter_aria")
        .replace("{waiting}", &waiting.to_string())
        .replace("{running}", &running.to_string())
        .replace("{settled}", &settled.to_string())
        .replace("{queued}", &queued.to_string())
        .into();

    let mut meter = div()
        .id("wide-goal-meter")
        .role(Role::Meter)
        .aria_label(meter_label)
        .flex()
        .w_full()
        .h(px(10.0))
        .gap(px(2.0))
        .rounded_md()
        .bg(c.raised)
        .overflow_hidden();
    for (count, color) in [
        (waiting, c.warning),
        (running, c.accent),
        (settled, settled_bar),
        (queued, c.border),
    ] {
        if count > 0 {
            meter = meter.child(
                div()
                    .flex_grow(count as f32)
                    .flex_basis(px(0.0))
                    .h_full()
                    .bg(color),
            );
        }
    }

    let kpi = |count: usize, label: SharedString, accent: Hsla| {
        div()
            .flex()
            .flex_col()
            .gap_0p5()
            .min_w(px(96.0))
            .px_3()
            .py_2()
            .rounded_xl()
            .bg(c.surface)
            .border_1()
            .border_color(c.hairline)
            .child(
                div()
                    .text_size(px(22.0))
                    .font_weight(FontWeight::BOLD)
                    .line_height(relative(COMPACT_LINE))
                    .text_color(accent)
                    .child(count.to_string()),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .line_height(relative(COMPACT_LINE))
                    .text_color(c.subtle)
                    .child(label),
            )
    };

    let summary_text: SharedString = lang
        .text("wide_view.summary")
        .replace("{total}", &total.to_string())
        .replace("{queued}", &queued.to_string())
        .replace("{threads}", &thread_count.to_string())
        .into();

    let mut left = div()
        .flex_1()
        .min_w(px(260.0))
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .text_size(px(20.0))
                        .font_weight(FontWeight::BOLD)
                        .line_height(relative(COMPACT_LINE))
                        .text_color(c.text)
                        .child(project_name.to_string()),
                )
                .children(filter_controls),
        );

    if let Some(goal) = real_goal {
        left = left.child(
            div()
                .id("wide-project-goal")
                .text_size(px(14.0))
                .font_weight(FontWeight::MEDIUM)
                .line_height(relative(BODY_LINE))
                .text_color(c.text)
                .child(lang.with("wide_view.goal", "goal", goal)),
        );
    }

    left = left
        .child(
            div()
                .text_size(px(13.0))
                .line_height(relative(COMPACT_LINE))
                .text_color(c.subtle)
                .child(summary_text),
        )
        .child(meter);

    div()
        .flex()
        .flex_wrap()
        .items_end()
        .justify_between()
        .gap_5()
        .child(left)
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_2p5()
                .child(kpi(waiting, lang.t(WideBucket::Waiting.label_key()), c.warning))
                .child(kpi(running, lang.t(WideBucket::Running.label_key()), c.accent))
                .child(kpi(settled, lang.t(WideBucket::Settled.label_key()), c.text)),
        )
}

fn render_steps(card_id: u64, done: usize, total: usize, lang: Language, c: Colors) -> impl IntoElement {
    let aria: SharedString = lang
        .text("wide_view.steps_aria")
        .replace("{done}", &done.to_string())
        .replace("{total}", &total.to_string())
        .into();
    let mut bar = div()
        .id(("wide-steps", card_id))
        .role(Role::ProgressIndicator)
        .aria_label(aria)
        .flex()
        .w_full()
        .gap(px(3.0))
        .mt_2();
    for idx in 0..total {
        let color = if idx < done {
            c.accent
        } else if idx == done {
            c.accent.opacity(0.45)
        } else {
            c.raised
        };
        bar = bar.child(div().flex_1().h(px(5.0)).rounded_sm().bg(color));
    }
    bar
}

#[allow(clippy::too_many_arguments)]
fn render_task_card(
    card_id: u64,
    area: Option<AreaKind>,
    title: &str,
    bucket: WideBucket,
    reason: Option<WideReason>,
    wait_text: &str,
    step_done: usize,
    step_total: usize,
    now_doing: Option<&str>,
    body_line: Option<&str>,
    project_badge: Option<&str>,
    dark: bool,
    phase: f32,
    reduced_motion: bool,
    lang: Language,
    c: Colors,
) -> gpui::Stateful<gpui::Div> {
    let is_waiting = bucket == WideBucket::Waiting;
    let is_running = bucket == WideBucket::Running;
    let bird_state = if is_running {
        BirdState::working(phase, reduced_motion)
    } else {
        BirdState::resting()
    };

    let area_text = area.map(|a| area_label(a, lang));
    let aria: SharedString = match (reason, is_running, &area_text) {
        (Some(r), _, Some(a)) => format!("{title}, {a}, {}, {wait_text}", lang.t(r.label_key())).into(),
        (Some(r), _, None) => format!("{title}, {}, {wait_text}", lang.t(r.label_key())).into(),
        (None, true, Some(a)) => format!("{title}, {a}, {step_done}/{step_total}").into(),
        (None, true, None) => format!("{title}, {step_done}/{step_total}").into(),
        (None, false, Some(a)) => format!("{title}, {a}").into(),
        (None, false, None) => title.to_string().into(),
    };

    let mut head = div().flex().flex_wrap().items_center().gap_2().mb_1p5();
    if let (Some(a), Some(a_label)) = (area, area_text) {
        head = head
            .child(render_bird(a, bird_state, 30.0))
            .child(
                div()
                    .text_size(px(12.5))
                    .line_height(relative(COMPACT_LINE))
                    .text_color(c.subtle)
                    .child(a_label),
            );
    }
    if let Some(proj) = project_badge {
        head = head.child(
            div()
                .px_2()
                .py(px(1.0))
                .rounded_sm()
                .bg(c.raised)
                .border_1()
                .border_color(c.hairline)
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .line_height(relative(COMPACT_LINE))
                .text_color(c.subtle)
                .child(proj.to_string()),
        );
    }

    if is_waiting && let Some(reason) = reason {
        let blocking = reason.is_blocking();
        let tag_bg = if blocking { c.warning } else { c.bg };
        let tag_fg = if blocking {
            if dark {
                Hsla::from(gpui::rgb(0x1f1500))
            } else {
                Hsla::from(gpui::rgb(0xffffff))
            }
        } else {
            c.warning
        };
        head = head.child(
            div()
                .ml_auto()
                .flex()
                .items_center()
                .gap_1p5()
                .child(
                    div()
                        .px_2()
                        .py(px(1.0))
                        .rounded_sm()
                        .border_1()
                        .border_color(c.warning)
                        .bg(tag_bg)
                        .text_size(px(11.5))
                        .font_weight(FontWeight::BOLD)
                        .line_height(relative(COMPACT_LINE))
                        .text_color(tag_fg)
                        .child(lang.t(reason.label_key())),
                )
                .child(
                    div()
                        .id(("wide-wait", card_id))
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .line_height(relative(COMPACT_LINE))
                        .text_color(c.warning)
                        .child(wait_text.to_string()),
                ),
        );
    }

    let mut card = div()
        .id(("wide-card", card_id))
        .role(Role::Button)
        .aria_label(aria)
        .w_full()
        .p_3()
        .rounded_xl()
        .bg(c.bg)
        .border_1()
        .border_color(if is_waiting {
            c.warning.opacity(0.85)
        } else {
            c.hairline
        })
        .cursor_pointer()
        .hover(|s| s.bg(c.raised).border_color(if is_waiting { c.warning } else { c.accent }))
        .child(head)
        .child(
            div()
                .text_size(px(14.0))
                .font_weight(FontWeight::SEMIBOLD)
                .line_height(relative(BODY_LINE))
                .text_color(c.text)
                .child(title.to_string()),
        );

    if is_running {
        if let Some(now) = now_doing {
            card = card.child(
                div()
                    .mt_1()
                    .text_size(px(13.0))
                    .line_height(relative(BODY_LINE))
                    .text_color(c.subtle)
                    .child(now.to_string()),
            );
        }
        if step_total > 0 {
            card = card.child(render_steps(card_id, step_done, step_total, lang, c));
        }
    } else if is_waiting
        && let Some(line) = body_line
    {
        card = card.child(
            div()
                .mt_1()
                .text_size(px(13.0))
                .line_height(relative(BODY_LINE))
                .text_color(c.subtle)
                .child(line.to_string()),
        );
    }

    card
}

fn column_shell(title: SharedString, count: usize, c: Colors, flex_ratio: f32) -> gpui::Div {
    div()
        .flex_grow(flex_ratio)
        .flex_basis(px(260.0))
        .min_w(px(240.0))
        .p_3p5()
        .rounded_xl()
        .bg(c.surface)
        .border_1()
        .border_color(c.hairline)
        .flex()
        .flex_col()
        .gap_2p5()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .pb_1()
                .border_b_1()
                .border_color(c.hairline)
                .child(
                    div()
                        .text_size(px(14.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .line_height(relative(COMPACT_LINE))
                        .text_color(c.text)
                        .child(title),
                )
                .child(
                    div()
                        .px_2()
                        .py(px(1.0))
                        .rounded_md()
                        .bg(c.raised)
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .line_height(relative(COMPACT_LINE))
                        .text_color(c.subtle)
                        .child(count.to_string()),
                ),
        )
}

fn render_board_frame(
    id: &'static str,
    header: impl IntoElement,
    waiting_col: impl IntoElement,
    running_col: impl IntoElement,
    settled_col: impl IntoElement,
    c: Colors,
) -> impl IntoElement {
    div()
        .id(id)
        .w_full()
        .min_h_full()
        .p_6()
        .bg(c.bg)
        .text_color(c.text)
        .flex()
        .flex_col()
        .items_center()
        .child(
            div()
                .w_full()
                .max_w(px(1280.0))
                .flex()
                .flex_col()
                .gap_5()
                .child(header)
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_3p5()
                        .items_start()
                        .child(waiting_col)
                        .child(running_col)
                        .child(settled_col),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn sample_data() -> WideViewData {
        WideViewData {
            open_project_id: Some("p-griha".into()),
            project_name: "Griha Hub".into(),
            project_goal: "Ship version 2.0 with clean Hindi".into(),
            queued_count: 1,
            thread_count: 3,
            has_other_projects: false,
            filter_to_open_project: false,
            tasks: vec![
                WideTaskRow {
                    id: 1,
                    thread_id: "t-release".into(),
                    helper_id: Some("h-1".into()),
                    project_id: "p-griha".into(),
                    project_name: "Griha Hub".into(),
                    area: None,
                    title: "Release 2.0".into(),
                    model: "Lead".into(),
                    bucket: WideBucket::Waiting,
                    reason: Some(WideReason::Release),
                    wait_minutes: 17,
                    step_done: 0,
                    step_total: 0,
                    now_doing: None,
                    ask: Some("Publish now?".into()),
                    summary: None,
                },
                WideTaskRow {
                    id: 2,
                    thread_id: "t-review".into(),
                    helper_id: None,
                    project_id: "p-karya".into(),
                    project_name: "Karya Code".into(),
                    area: None,
                    title: "Review settings polish".into(),
                    model: "Helper".into(),
                    bucket: WideBucket::Waiting,
                    reason: Some(WideReason::Review),
                    wait_minutes: 65,
                    step_done: 0,
                    step_total: 0,
                    now_doing: None,
                    ask: None,
                    summary: Some("All checks pass.".into()),
                },
                WideTaskRow {
                    id: 3,
                    thread_id: "t-run".into(),
                    helper_id: Some("h-run".into()),
                    project_id: "p-griha".into(),
                    project_name: "Griha Hub".into(),
                    area: None,
                    title: "Wrap Hindi lines".into(),
                    model: "Helper".into(),
                    bucket: WideBucket::Running,
                    reason: None,
                    wait_minutes: 0,
                    step_done: 2,
                    step_total: 4,
                    now_doing: Some("Editing view".into()),
                    ask: None,
                    summary: None,
                },
            ],
        }
    }

    #[test]
    fn wait_minutes_sorting_and_project_scoping_work() {
        assert_eq!(wait_minutes_since(100_000, 100_000 + 17 * 60_000 + 5_000), 17);
        assert_eq!(wait_minutes_since(200_000, 100_000), 0);
        assert_eq!(format_wait_label(17, Language::English), "17 min");
        assert_eq!(format_wait_label(17, Language::Hindi), "17 मि");
        assert_eq!(format_wait_label(65, Language::English), "1h 5m");
        assert_eq!(format_wait_label(0, Language::English), "now");

        let mut data = sample_data();
        assert!(data.has_multiple_projects());
        assert_eq!(data.effective_goal(), Some("Ship version 2.0 with clean Hindi"));
        // Blocking (17m) sorts ahead of Review (65m).
        let ids: Vec<u64> = data.ordered_waiting().into_iter().map(|r| r.id).collect();
        assert_eq!(ids, vec![1, 2]);

        // Filtering to open project hides Karya Code rows.
        data.filter_to_open_project = true;
        let filtered_ids: Vec<u64> = data.ordered_waiting().into_iter().map(|r| r.id).collect();
        assert_eq!(filtered_ids, vec![1]);

        // Goal matching project name is treated as absent, never shown as fake goal.
        data.project_goal = data.project_name.clone();
        assert_eq!(data.effective_goal(), None);
    }

    #[gpui::test]
    fn click_emits_exact_thread_and_helper_and_renders_light_dark(cx: &mut TestAppContext) {
        let opened = Rc::new(RefCell::new(Vec::<(String, Option<String>)>::new()));
        let opened_cb = opened.clone();
        let data = sample_data();

        // Confirm none of the rows invent Player or Tests areas.
        assert!(data.tasks.iter().all(|t| t.area.is_none()));

        let (view, visual) = cx.add_window_view(move |_, _| {
            WideView::new(data.clone(), false, Language::English).on_open(move |t, h, _| {
                opened_cb
                    .borrow_mut()
                    .push((t.to_string(), h.map(str::to_string)));
            })
        });
        visual.run_until_parked();

        view.update(visual, |v, cx| {
            v.click_task("t-release".into(), Some("h-1".into()), cx);
            v.click_task("t-review".into(), None, cx);
        });
        visual.run_until_parked();

        assert_eq!(
            *opened.borrow(),
            vec![
                ("t-release".to_string(), Some("h-1".to_string())),
                ("t-review".to_string(), None),
            ]
        );

        let (_, visual_dark) = cx.add_window_view(|_, _| {
            WideView::new(sample_data(), true, Language::Hindi)
                .with_phase(0.25)
                .with_reduced_motion(true)
        });
        visual_dark.run_until_parked();
    }

    #[gpui::test]
    fn b18_filter_switch_shows_with_other_projects_and_wide_labels_differ(cx: &mut gpui::TestAppContext) {
        // B18 Fix A: Agents-pane widen label must differ from the 3-column Wide view board label.
        assert_ne!(
            Language::English.t("swarm.pane.wide"),
            Language::English.t("attention.wide_view")
        );

        // B18 Fix B: Filter pills render when `has_other_projects` is true even if only one project has tasks.
        let mut data = sample_data();
        data.tasks.retain(|t| t.project_id == "p-griha");
        assert!(!data.has_multiple_projects());
        data.has_other_projects = true;

        let (view, visual) = cx.add_window_view(move |_, _| {
            WideView::new(data.clone(), false, Language::English)
        });
        visual.run_until_parked();
        view.update(visual, |v, cx| {
            assert!(!v.data.filter_to_open_project);
            v.set_filter_to_open_project(true, cx);
            assert!(v.data.filter_to_open_project);
            v.set_filter_to_open_project(false, cx);
            assert!(!v.data.filter_to_open_project);
        });
        visual.run_until_parked();
    }
}
