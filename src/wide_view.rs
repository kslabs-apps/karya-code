//! Standalone 3-column Wide Board view (`mockups/karya-projects.html`, Spec 24 §§2, 5).
//!
//! Displays `Waiting for you`, `Running`, and `Settled` (last three + put-away count). Clicking a
//! card emits [`WideBoardEvent::OpenCard`] without moving or retiring any card — intentionally no
//! drag-and-drop (Spec 24 §5).

use gpui::{
    App, Context, EventEmitter, InteractiveElement, IntoElement, ParentElement, Render, Role,
    SharedString, StatefulInteractiveElement, Styled, Window, div, px,
};

use crate::birds_view::{AreaKind, BirdState, render_bird};
use crate::theme::Colors;

/// Number of settled cards shown directly in the Settled column.
pub const VISIBLE_SETTLED_LIMIT: usize = 3;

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

    /// Blocking items always sort ahead of finished `Review` items.
    pub const fn is_blocking(self) -> bool {
        !matches!(self, WideReason::Review)
    }
}

/// One card displayed inside the wide board columns.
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
        if self.wait_minutes == 0 {
            "now".to_string()
        } else {
            format!("{} min", self.wait_minutes)
        }
    }
}

/// Orders `Waiting for you` cards per Spec 24 §2:
/// blocking reasons first (`Release`, `Permission`, `Question`), longest wait on top, then
/// `Review` items longest wait on top, tie-breaking by `id`.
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

/// Model backing [`WideBoardView`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WideBoardModel {
    pub project_name: String,
    pub goal: String,
    pub queued_count: usize,
    pub thread_count: usize,
    pub tasks: Vec<WideTaskCard>,
}

impl WideBoardModel {
    /// Sample board matching the made-up data in `mockups/karya-projects.html`.
    pub fn sample_griha_hub() -> Self {
        Self {
            project_name: "Griha Hub".to_string(),
            goal: "Griha Hub 2.0 ready to release".to_string(),
            queued_count: 2,
            thread_count: 3,
            tasks: vec![
                WideTaskCard {
                    id: 15,
                    area: AreaKind::Lead,
                    title: "Release Griha Hub 1.9.4".to_string(),
                    model: "Claude Opus".to_string(),
                    bucket: WideBucket::Waiting,
                    reason: Some(WideReason::Release),
                    wait_minutes: 26,
                    step_done: 3,
                    step_total: 3,
                    now_doing: None,
                    ask: Some("Put version 1.9.4 on the website for everyone?".to_string()),
                    summary: Some("All tests passed on the Mac, the Pixel and the TV.".to_string()),
                    elapsed: None,
                },
                WideTaskCard {
                    id: 17,
                    area: AreaKind::Words,
                    title: "Names in the Hindi menu".to_string(),
                    model: "Gemini".to_string(),
                    bucket: WideBucket::Waiting,
                    reason: Some(WideReason::Question),
                    wait_minutes: 11,
                    step_done: 1,
                    step_total: 3,
                    now_doing: None,
                    ask: Some("Which word should the menu use for \"Settings\"?".to_string()),
                    summary: None,
                    elapsed: None,
                },
                WideTaskCard {
                    id: 16,
                    area: AreaKind::Library,
                    title: "Clean up old posters".to_string(),
                    model: "DeepSeek Flash".to_string(),
                    bucket: WideBucket::Waiting,
                    reason: Some(WideReason::Permission),
                    wait_minutes: 4,
                    step_done: 1,
                    step_total: 3,
                    now_doing: None,
                    ask: Some("May I delete 312 old pictures? The films stay.".to_string()),
                    summary: None,
                    elapsed: None,
                },
                WideTaskCard {
                    id: 7,
                    area: AreaKind::Player,
                    title: "Hindi subtitles cut off at the edge".to_string(),
                    model: "DeepSeek Flash".to_string(),
                    bucket: WideBucket::Waiting,
                    reason: Some(WideReason::Review),
                    wait_minutes: 19,
                    step_done: 4,
                    step_total: 4,
                    now_doing: None,
                    ask: None,
                    summary: Some("Long Hindi lines now wrap onto a second line. Tried with three films; all tests pass.".to_string()),
                    elapsed: Some("14 min".to_string()),
                },
                WideTaskCard {
                    id: 9,
                    area: AreaKind::Library,
                    title: "Faster start with 4,000 films".to_string(),
                    model: "Claude Sonnet".to_string(),
                    bucket: WideBucket::Waiting,
                    reason: Some(WideReason::Review),
                    wait_minutes: 7,
                    step_done: 3,
                    step_total: 3,
                    now_doing: None,
                    ask: None,
                    summary: Some("The list opens in 0.8 instead of 2.9 seconds. Posters arrive while you scroll.".to_string()),
                    elapsed: Some("22 min".to_string()),
                },
                WideTaskCard {
                    id: 10,
                    area: AreaKind::Tv,
                    title: "Remote control: back button".to_string(),
                    model: "DeepSeek Flash".to_string(),
                    bucket: WideBucket::Running,
                    reason: None,
                    wait_minutes: 0,
                    step_done: 2,
                    step_total: 5,
                    now_doing: Some("Editing tv/remote.kt".to_string()),
                    ask: None,
                    summary: None,
                    elapsed: Some("6 min".to_string()),
                },
                WideTaskCard {
                    id: 11,
                    area: AreaKind::Tests,
                    title: "Test for an interrupted download".to_string(),
                    model: "DeepSeek Flash".to_string(),
                    bucket: WideBucket::Running,
                    reason: None,
                    wait_minutes: 0,
                    step_done: 3,
                    step_total: 4,
                    now_doing: Some("Running 14 tests".to_string()),
                    ask: None,
                    summary: None,
                    elapsed: Some("9 min".to_string()),
                },
                WideTaskCard {
                    id: 12,
                    area: AreaKind::Words,
                    title: "Settings in simple Hindi".to_string(),
                    model: "Gemini".to_string(),
                    bucket: WideBucket::Running,
                    reason: None,
                    wait_minutes: 0,
                    step_done: 1,
                    step_total: 3,
                    now_doing: Some("Reading lang/hi.json".to_string()),
                    ask: None,
                    summary: None,
                    elapsed: Some("2 min".to_string()),
                },
                settled_card(1, AreaKind::Player, "Skip the opening song"),
                settled_card(2, AreaKind::Library, "Poster missing for old films"),
                settled_card(3, AreaKind::Library, "Sort by date added"),
                settled_card(4, AreaKind::Player, "Pause when the phone rings"),
                settled_card(5, AreaKind::Words, "English words in Hindi menu"),
            ],
        }
    }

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
}

fn settled_card(id: u64, area: AreaKind, title: &str) -> WideTaskCard {
    WideTaskCard {
        id,
        area,
        title: title.to_string(),
        model: "DeepSeek Flash".to_string(),
        bucket: WideBucket::Settled,
        reason: None,
        wait_minutes: 0,
        step_done: 3,
        step_total: 3,
        now_doing: None,
        ask: None,
        summary: Some("Taken into the project.".to_string()),
        elapsed: Some("8 min".to_string()),
    }
}

/// Events emitted by [`WideBoardView`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WideBoardEvent {
    OpenCard(u64),
}

type OpenCallback = Box<dyn Fn(u64, &mut App)>;

/// Standalone 3-column GPUI wide board view (click to inspect; no drag-and-drop).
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

    fn render_header(&self, c: Colors) -> impl IntoElement {
        let (waiting, running, settled, queued) = self.model.counts();
        let total = self.model.total_tasks();
        let settled_bar = c.accent.opacity(0.45);
        let meter_label: SharedString = format!(
            "{waiting} waiting for you, {running} running, {settled} settled, {queued} not started"
        )
        .into();

        let mut meter = div()
            .id("wide-goal-meter")
            .role(Role::Meter)
            .aria_label(meter_label)
            .flex()
            .w_full()
            .h(px(12.0))
            .gap(px(2.0))
            .rounded_md()
            .overflow_hidden();
        for (count, color) in [
            (waiting, c.warning),
            (running, c.accent),
            (settled, settled_bar),
            (queued, c.raised),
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

        let kpi = |count: usize, label: &'static str, color| {
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .min_w(px(88.0))
                .child(
                    div()
                        .text_size(px(23.0))
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(color)
                        .child(count.to_string()),
                )
                .child(div().text_size(px(13.0)).text_color(c.subtle).child(label))
        };

        div()
            .flex()
            .items_end()
            .justify_between()
            .gap_6()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(c.text)
                            .child(format!("Goal: {}", self.model.goal)),
                    )
                    .child(div().text_size(px(13.0)).text_color(c.subtle).child(format!(
                        "{total} tasks · {queued} not started · {} threads",
                        self.model.thread_count
                    )))
                    .child(meter),
            )
            .child(
                div()
                    .flex()
                    .gap_4()
                    .child(kpi(waiting, WideBucket::Waiting.label(), c.warning))
                    .child(kpi(running, WideBucket::Running.label(), c.accent))
                    .child(kpi(settled, WideBucket::Settled.label(), c.text)),
            )
    }

    fn render_steps(&self, card_id: u64, done: usize, total: usize, c: Colors) -> impl IntoElement {
        let mut bar = div()
            .id(("wide-steps", card_id))
            .role(Role::ProgressIndicator)
            .aria_label(format!("{done} of {total} steps"))
            .flex()
            .w_full()
            .gap(px(3.0))
            .mt_1p5();
        for idx in 0..total {
            let color = if idx < done {
                c.accent
            } else if idx == done {
                c.accent.opacity(0.45)
            } else {
                c.raised
            };
            bar = bar.child(
                div()
                    .flex_1()
                    .h(px(5.0))
                    .rounded_sm()
                    .bg(color),
            );
        }
        bar
    }

    fn render_card(&self, card: &WideTaskCard, c: Colors, cx: &Context<Self>) -> impl IntoElement {
        let card_id = card.id;
        let is_waiting = card.bucket == WideBucket::Waiting;
        let is_running = card.bucket == WideBucket::Running;
        let bird_state = if is_running {
            BirdState::working(self.phase, self.reduced_motion)
        } else {
            BirdState::resting()
        };
        let wait_text = card.wait_label();
        let aria: SharedString = match (card.reason, is_running) {
            (Some(reason), _) => format!(
                "{}, {}, {}, waits {}",
                card.title,
                card.area.label(),
                reason.label(),
                wait_text
            )
            .into(),
            (None, true) => format!(
                "{}, {}, {} of {} steps",
                card.title,
                card.area.label(),
                card.step_done,
                card.step_total
            )
            .into(),
            (None, false) => format!("{}, {}, settled", card.title, card.area.label()).into(),
        };

        let mut head = div()
            .flex()
            .items_center()
            .gap_2()
            .mb_1()
            .child(render_bird(card.area, bird_state, 34.0))
            .child(
                div()
                    .text_size(px(13.0))
                    .text_color(c.subtle)
                    .child(card.area.label()),
            );

        if is_waiting && let Some(reason) = card.reason {
            let blocking = reason.is_blocking();
            let tag_bg = if blocking { c.warning } else { c.bg };
            let tag_fg = if blocking {
                if self.dark {
                    gpui::Hsla::from(gpui::rgb(0x1f1500))
                } else {
                    gpui::Hsla::from(gpui::rgb(0xffffff))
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
                            .px_1p5()
                            .py(px(1.0))
                            .rounded_sm()
                            .border_1()
                            .border_color(c.warning)
                            .bg(tag_bg)
                            .text_size(px(12.0))
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(tag_fg)
                            .child(reason.label()),
                    )
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(c.warning)
                            .child(wait_text),
                    ),
            );
        }

        let mut body = div()
            .id(("wide-card", card_id))
            .role(Role::Button)
            .aria_label(aria)
            .w_full()
            .p_3()
            .rounded_xl()
            .bg(c.bg)
            .border_1()
            .border_color(if is_waiting { c.warning } else { c.hairline })
            .cursor_pointer()
            .hover(|s| s.bg(c.raised))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.click_card(card_id, cx);
            }))
            .child(head)
            .child(
                div()
                    .text_size(px(14.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(c.text)
                    .child(card.title.clone()),
            );

        if is_running {
            if let Some(now) = &card.now_doing {
                body = body.child(
                    div()
                        .mt_0p5()
                        .text_size(px(13.0))
                        .text_color(c.subtle)
                        .child(now.clone()),
                );
            }
            if card.step_total > 0 {
                body = body.child(self.render_steps(card_id, card.step_done, card.step_total, c));
            }
        } else if is_waiting
            && let Some(line) = card.ask.as_ref().or(card.summary.as_ref())
        {
            body = body.child(
                div()
                    .mt_0p5()
                    .text_size(px(13.0))
                    .text_color(c.subtle)
                    .child(line.clone()),
            );
        }

        body
    }

    fn column_shell(
        &self,
        title: &'static str,
        count: usize,
        c: Colors,
        flex_ratio: f32,
    ) -> gpui::Div {
        div()
            .flex_grow(flex_ratio)
            .flex_basis(px(0.0))
            .min_w_0()
            .p_3()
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
                    .items_baseline()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(c.text)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(c.subtle)
                            .child(count.to_string()),
                    ),
            )
    }
}

impl Render for WideBoardView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = Colors::new(self.dark);
        let waiting = self.model.ordered_waiting();
        let running = self.model.running();
        let (settled_shown, put_away) = self.model.visible_settled();
        let settled_total = settled_shown.len() + put_away;

        let mut waiting_col = self.column_shell(WideBucket::Waiting.label(), waiting.len(), c, 1.25);
        for card in waiting {
            waiting_col = waiting_col.child(self.render_card(card, c, cx));
        }

        let mut running_col = self.column_shell(WideBucket::Running.label(), running.len(), c, 1.0);
        for card in running {
            running_col = running_col.child(self.render_card(card, c, cx));
        }
        if self.model.queued_count > 0 {
            running_col = running_col.child(
                div()
                    .text_size(px(13.0))
                    .text_color(c.subtle)
                    .pt_1()
                    .child(format!(
                        "{} more start by themselves when an agent is free.",
                        self.model.queued_count
                    )),
            );
        }

        let mut settled_col = self.column_shell(WideBucket::Settled.label(), settled_total, c, 1.0);
        for card in settled_shown {
            settled_col = settled_col.child(self.render_card(card, c, cx));
        }
        let footer_text = if put_away > 0 {
            format!("The last three. {put_away} older ones are put away.")
        } else {
            "The last three. Older ones are put away.".to_string()
        };
        settled_col = settled_col.child(
            div()
                .text_size(px(13.0))
                .text_color(c.subtle)
                .pt_1()
                .child(footer_text),
        );

        div()
            .id("wide-board-view")
            .size_full()
            .p_5()
            .bg(c.bg)
            .text_color(c.text)
            .flex()
            .flex_col()
            .gap_4()
            .child(self.render_header(c))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .gap_3()
                    .items_start()
                    .child(waiting_col)
                    .child(running_col)
                    .child(settled_col),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[test]
    fn waiting_orders_blocking_longest_first_then_review() {
        let model = WideBoardModel::sample_griha_hub();
        let ids: Vec<u64> = model.ordered_waiting().into_iter().map(|c| c.id).collect();
        // Blocking: 15 (Release, 26m), 17 (Question, 11m), 16 (Permission, 4m)
        // Review: 7 (19m), 9 (7m)
        assert_eq!(ids, vec![15, 17, 16, 7, 9]);
    }

    #[test]
    fn settled_caps_at_last_three_and_reports_put_away_count() {
        let model = WideBoardModel::sample_griha_hub();
        let (shown, put_away) = model.visible_settled();
        let shown_ids: Vec<u64> = shown.into_iter().map(|c| c.id).collect();
        assert_eq!(shown_ids, vec![5, 4, 3]);
        assert_eq!(put_away, 2);
        assert_eq!(model.counts(), (5, 3, 5, 2));
        assert_eq!(model.total_tasks(), 15);
    }

    #[gpui::test]
    fn clicking_card_emits_event_without_moving_cards(cx: &mut TestAppContext) {
        let opened = Rc::new(RefCell::new(Vec::<u64>::new()));
        let opened_cb = opened.clone();
        let model_before = WideBoardModel::sample_griha_hub();

        let (view, visual) = cx.add_window_view(move |_, _| {
            WideBoardView::new(model_before.clone(), false).on_open(move |id, _| {
                opened_cb.borrow_mut().push(id);
            })
        });
        visual.run_until_parked();

        view.update(visual, |v, cx| {
            v.click_card(15, cx);
        });
        visual.run_until_parked();

        assert_eq!(*opened.borrow(), vec![15]);
        let (last_opened, tasks_after) = view.read_with(visual, |v, _| {
            (v.last_opened, v.model.tasks.clone())
        });
        assert_eq!(last_opened, Some(15));
        assert_eq!(tasks_after, WideBoardModel::sample_griha_hub().tasks);
    }

    #[gpui::test]
    fn renders_cleanly_in_light_and_dark(cx: &mut TestAppContext) {
        let (_, visual_light) = cx.add_window_view(|_, _| {
            WideBoardView::new(WideBoardModel::sample_griha_hub(), false)
                .with_phase(0.25)
        });
        visual_light.run_until_parked();

        let (_, visual_dark) = cx.add_window_view(|_, _| {
            WideBoardView::new(WideBoardModel::sample_griha_hub(), true)
                .with_reduced_motion(true)
        });
        visual_dark.run_until_parked();
    }
}
