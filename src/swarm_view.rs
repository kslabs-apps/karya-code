//! Agents pane (`Spec 07 §§4, 4a, 5`, `Spec 24 §§2, 3`) and `/swarm` bar (`Spec 07 §6`).
//!
//! Renders as its own [`AgentsPaneView`] entity observing `Shell` so streaming text does not
//! force-rebuild the pane faster than 4x/sec (`250ms`). Wrapped in `.cached(style)` ONLY when
//! `!window.is_a11y_active()` (Trap A/B, Spec 27 §3a) so screen readers never lose labels.

use std::cell::Cell;
use std::time::{Duration, Instant};

use gpui::WeakEntity;
use ks_code_core::attention::{Reason, Waiting};
use ks_code_core::helpers_store::{HelperRecord, HelperRecordState};
use ks_code_core::provider::plainly;
use ks_code_core::swarm::{
    AT_ONCE_CHOICES, BudgetPreset, DEFAULT_AT_ONCE, MAX_TOTAL_HELPERS, SwarmConfig,
    format_token_count, validate_swarm_start,
};

use super::*;

pub(in crate::shell) const PANE_MIN_WIDTH: f32 = 240.;
pub(in crate::shell) const PANE_MAX_WIDTH: f32 = 520.;
pub(in crate::shell) const PANE_DEFAULT_WIDTH: f32 = 340.;
pub(in crate::shell) const NARROW_VIEWPORT: f32 = 900.;
/// Maximum 4 redraws per second while the Agents pane is open.
pub(in crate::shell) const REDRAW_THROTTLE: Duration = Duration::from_millis(250);

/// Independent view for the right-hand Agents pane (`Spec 27 §1`).
pub(in crate::shell) struct AgentsPaneView {
    shell: WeakEntity<Shell>,
    pub draws: Cell<usize>,
    _observe: Subscription,
}

impl AgentsPaneView {
    pub fn new(shell: &Entity<Shell>, cx: &mut Context<Self>) -> Self {
        let weak = shell.downgrade();
        let _observe = cx.observe(shell, |_, shell, cx| {
            let should = shell.update(cx, |s, _| s.swarm_ui.should_redraw(Instant::now()));
            if should {
                cx.notify();
            }
        });
        AgentsPaneView { shell: weak, draws: Cell::new(0), _observe }
    }
}

impl Render for AgentsPaneView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.draws.set(self.draws.get().saturating_add(1));
        let viewport_w = f32::from(window.viewport_size().width);
        let Look { language: l, colors: c } = *cx.global::<Look>();
        let Some(shell) = self.shell.upgrade() else {
            return div().into_any_element();
        };
        shell.read(cx).agents_pane_content(viewport_w, l, c, &shell, cx)
    }
}

/// UI state for the right-hand Agents pane and `/swarm` configuration bar.
pub(in crate::shell) struct SwarmUi {
    pub open: bool,
    pub wide: bool,
    pub width: f32,
    pub retired_expanded: bool,
    pub settled_expanded: bool,
    pub second_look: bool,
    pub selected: Option<String>,
    pub bar_open: bool,
    pub leader: Option<ModelRef>,
    pub helper: Option<ModelRef>,
    pub at_once: usize,
    pub budget: BudgetPreset,
    pub error: Option<SharedString>,
    pub last_redraw: Option<Instant>,
}

impl Default for SwarmUi {
    fn default() -> Self {
        SwarmUi {
            open: false,
            wide: false,
            width: PANE_DEFAULT_WIDTH,
            retired_expanded: false,
            settled_expanded: false,
            second_look: true,
            selected: None,
            bar_open: false,
            leader: None,
            helper: None,
            at_once: DEFAULT_AT_ONCE,
            budget: BudgetPreset::default(),
            error: None,
            last_redraw: None,
        }
    }
}

impl SwarmUi {
    /// Returns `true` when the pane should repaint (zero work when closed; max 4x/sec when open).
    pub fn should_redraw(&mut self, now: Instant) -> bool {
        if !self.open {
            return false;
        }
        match self.last_redraw {
            Some(prev) if now.duration_since(prev) < REDRAW_THROTTLE => false,
            _ => {
                self.last_redraw = Some(now);
                true
            }
        }
    }

    pub fn is_settled_expanded(&self) -> bool {
        self.settled_expanded || self.retired_expanded
    }

    pub fn set_width(&mut self, width: f32) {
        self.width = width.clamp(PANE_MIN_WIDTH, PANE_MAX_WIDTH);
    }

    pub fn current_config(&self, fallback_model: Option<&ModelRef>) -> Option<SwarmConfig> {
        let leader = self.leader.clone().or_else(|| fallback_model.cloned())?;
        let helper = self.helper.clone().unwrap_or_else(|| leader.clone());
        Some(SwarmConfig {
            leader,
            helper_model: helper,
            at_once: self.at_once,
            max_helpers: MAX_TOTAL_HELPERS,
            budget_limit: self.budget,
        })
    }
}

pub(in crate::shell) fn format_elapsed(ms: u64) -> String {
    let secs = ms / 1_000;
    if secs < 60 {
        format!("{secs}s")
    } else {
        format!("{}m {}s", secs / 60, secs % 60)
    }
}

fn format_wait(since_ms: u64, now_ms: u64, l: Language) -> SharedString {
    let secs = now_ms.saturating_sub(since_ms) / 1_000;
    if secs < 5 {
        l.t("attention.wait.now")
    } else if secs < 60 {
        l.with("attention.wait.secs", "n", &secs.to_string())
    } else if secs < 3_600 {
        l.with("attention.wait.mins", "n", &(secs / 60).to_string())
    } else {
        let h = secs / 3_600;
        let m = (secs % 3_600) / 60;
        l.with("attention.wait.hours", "h", &h.to_string()).replace("{m}", &m.to_string()).into()
    }
}

fn reason_label(reason: Reason, l: Language) -> SharedString {
    match reason {
        Reason::Release => l.t("attention.reason.release"),
        Reason::Permission => l.t("attention.reason.permission"),
        Reason::Question => l.t("attention.reason.question"),
        Reason::Review => l.t("attention.reason.review"),
    }
}

fn helper_state_key(state: HelperState) -> &'static str {
    match state {
        HelperState::Running => "swarm.state.working",
        HelperState::Done => "swarm.state.done",
        HelperState::Waiting => "swarm.state.waiting",
        HelperState::Stopped => "swarm.state.stopped",
        HelperState::Failed => "swarm.state.failed",
        HelperState::HandedOver => "swarm.state.done",
    }
}

fn is_record_settled(r: Option<&HelperRecord>) -> bool {
    r.is_some_and(|rec| rec.review_state.as_deref() == Some("settled"))
}

fn is_record_in_review(r: Option<&HelperRecord>) -> bool {
    r.is_some_and(|rec| rec.review_state.as_deref() == Some("review") || rec.needs_review == Some(true))
}

fn now_epoch_ms() -> u64 {
    SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

fn pane_button(id: impl Into<ElementId>, label: SharedString, c: Colors) -> Stateful<Div> {
    button(id, label, c)
}

fn pane_primary(id: impl Into<ElementId>, label: SharedString, c: Colors) -> Stateful<Div> {
    primary(id, label, c)
}

fn helper_is_read_only_done(r: &HelperRecord) -> bool {
    matches!(r.state, HelperRecordState::Done | HelperRecordState::Stopped | HelperRecordState::Failed)
        && r.branch.is_none()
        && !r.may_change
        && r.needs_review != Some(true)
}

impl Shell {
    pub(in crate::shell) fn invalidate_agents_pane(&mut self) {
        self.swarm_ui.last_redraw = None;
    }

    pub(in crate::shell) fn agents_pane_width(&self, viewport_w: f32) -> f32 {
        let narrow = viewport_w < NARROW_VIEWPORT;
        if narrow {
            (viewport_w - 24.).clamp(PANE_MIN_WIDTH, 560.)
        } else if self.swarm_ui.wide {
            (viewport_w * 0.45).clamp(PANE_DEFAULT_WIDTH, 680.)
        } else {
            self.swarm_ui.width
        }
    }

    /// Compact header button showing the active/waiting agent count and opening the right-hand pane.
    pub(in crate::shell) fn agents_button(&self, l: Language, c: Colors, cx: &Context<Self>) -> Stateful<Div> {
        let waiting = self.attention.total_count();
        let count = waiting + self.current_helpers().len() + usize::from(self.open_turn().is_some());
        let label = l.with("swarm.pane.open", "count", &count.to_string());
        button("agents-toggle", label, c)
            .whitespace_nowrap()
            .text_size(px(13.))
            .border_color(if waiting > 0 { c.warning } else if self.swarm_ui.open { c.accent } else { c.border })
            .on_click(cx.listener(|this, _, _, cx| {
                this.swarm_ui.open = !this.swarm_ui.open;
                this.invalidate_agents_pane();
                cx.notify();
            }))
    }

    /// Toggle button / `/swarm` bar above the composer.
    pub(in crate::shell) fn swarm_bar(&self, l: Language, c: Colors, cx: &Context<Self>) -> Option<Stateful<Div>> {
        if !self.swarm_ui.bar_open {
            return None;
        }
        let fallback = self.model();
        let leader = self.swarm_ui.leader.clone().or_else(|| fallback.clone());
        let helper = self.swarm_ui.helper.clone().or_else(|| leader.clone());
        let leader_name = leader.as_ref().map_or_else(|| l.t("composer.choose_model"), |m| self.model_name(m));
        let helper_name = helper.as_ref().map_or_else(|| l.t("composer.choose_model"), |m| self.model_name(m));
        let reviewer_label = self
            .settings
            .peer_reviewer
            .as_ref()
            .map_or_else(|| l.t("peer_reviewer.off"), |m| self.model_name(m));
        let is_agy_leader = leader.as_ref().is_some_and(|m| m.provider == "gemini");
        let limit_label: SharedString = match self.swarm_ui.budget.symbol() {
            Some(sym) => sym.into(),
            None => l.t("swarm.budget.off"),
        };
        let validation_err = self.swarm_ui.error.clone().or_else(|| {
            let cfg = self.swarm_ui.current_config(fallback.as_ref())?;
            validate_swarm_start(&cfg, &self.providers).err().map(|err| match err {
                ks_code_core::swarm::SwarmError::LeaderCannotStartHelpers { reason, .. } => l.t(reason.key()),
                other => l.t(other.key()),
            })
        });
        let field = |label_key: &str, control: Div| {
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(div().text_size(px(12.)).text_color(c.subtle).child(l.t(label_key)))
                .child(control)
        };
        Some(
            div()
                .id("swarm-bar")
                .role(Role::Group)
                .aria_label(l.t("swarm.bar.title"))
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded(px(8.))
                .border_1()
                .border_color(c.border)
                .bg(c.surface)
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_3()
                        .child(div().font_weight(gpui::FontWeight::MEDIUM).text_size(px(13.)).child(l.t("swarm.bar.title")))
                        .child(field("swarm.bar.leader", self.drop_down(Popup::SwarmLeader, leader_name, cx)))
                        .when(!is_agy_leader, |d| {
                            d.child(field("swarm.bar.helper", self.drop_down(Popup::SwarmHelper, helper_name, cx)))
                        })
                        .when(is_agy_leader, |d| {
                            d.child(crate::peer_review_view::antigravity_own_agents_badge("swarm-antigravity-own", l, c))
                        })
                        .child(field("swarm.bar.reviewer", self.drop_down(Popup::SwarmReviewer, reviewer_label, cx)))
                        .when(!is_agy_leader, |d| {
                            d.child(field("swarm.bar.at_once", self.drop_down(Popup::SwarmAtOnce, self.swarm_ui.at_once.to_string().into(), cx)))
                        })
                        .child(field("swarm.bar.limit", self.drop_down(Popup::SwarmLimit, limit_label, cx)))
                        .child(
                            div()
                                .ml_auto()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(div().text_size(px(12.)).text_color(c.accent).child(l.t("swarm.bar.on")))
                                .child(button("swarm-bar-off", l.t("swarm.bar.off"), c).border_color(c.border).on_click(cx.listener(|this, _, _, cx| {
                                    this.swarm_ui.bar_open = false;
                                    this.swarm_ui.error = None;
                                    cx.notify();
                                }))),
                        ),
                )
                .children(validation_err.map(|msg| div().text_size(px(12.)).text_color(c.warning).child(text!(msg)))),
        )
    }

    /// Right-hand Agents pane container (`Spec 27 §1`). Returns `None` when closed (zero draw!).
    /// Wraps [`AgentsPaneView`] in `.cached(style)` ONLY when `!window.is_a11y_active()` (Trap A/B).
    pub(in crate::shell) fn agents_pane(
        &self,
        viewport_w: f32,
        c: Colors,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if !self.swarm_ui.open {
            return None;
        }
        let narrow = viewport_w < NARROW_VIEWPORT;
        let pane_w = self.agents_pane_width(viewport_w);
        let pane_el: AnyElement = if window.is_a11y_active() {
            // Trap A/B (Spec 27 §3a): render directly without `.cached()` while a screen reader is active.
            self.agents_view.clone().into_any_element()
        } else {
            let mut style = gpui::StyleRefinement::default();
            style.size.width = Some(px(pane_w).into());
            style.size.height = Some(relative(1.).into());
            style.flex_shrink = Some(0.);
            self.agents_view.clone().cached(style).into_any_element()
        };

        if narrow {
            Some(
                deferred(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right_0()
                        .h_full()
                        .shadow_lg()
                        .occlude()
                        .child(pane_el),
                )
                .with_priority(3)
                .into_any_element(),
            )
        } else {
            let resize_handle = div()
                .id("agents-resize")
                .flex_none()
                .w(px(6.))
                .h_full()
                .cursor_col_resize()
                .hover(|s| s.bg(c.accent.opacity(0.35)))
                .on_click(cx.listener(|this, _, _, cx| {
                    let next = if this.swarm_ui.width < 380. { 420. } else { PANE_DEFAULT_WIDTH };
                    this.swarm_ui.set_width(next);
                    this.invalidate_agents_pane();
                    cx.notify();
                }));
            Some(div().flex().flex_none().h_full().child(resize_handle).child(pane_el).into_any_element())
        }
    }

    /// Inner content rendered by [`AgentsPaneView`].
    pub(in crate::shell) fn agents_pane_content(
        &self,
        viewport_w: f32,
        l: Language,
        c: Colors,
        shell: &Entity<Shell>,
        _cx: &Context<AgentsPaneView>,
    ) -> AnyElement {
        let narrow = viewport_w < NARROW_VIEWPORT;
        let pane_w = self.agents_pane_width(viewport_w);
        let helpers = self.current_helpers();
        let shell_wide = shell.clone();
        let shell_board = shell.clone();
        let shell_close = shell.clone();

        let header = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(c.hairline)
            .child(div().flex_1().min_w_0().font_weight(gpui::FontWeight::MEDIUM).child(l.t("swarm.pane.title")))
            .child(pane_button("agents-wide-board", l.t("attention.wide_view"), c).text_size(px(12.)).border_color(c.border).on_click(move |_, window, cx| {
                shell_board.update(cx, |this, cx| {
                    this.toggle_wide_board(window, cx);
                });
            }))
            .when(!narrow, |d| {
                let label = l.t(if self.swarm_ui.wide { "swarm.pane.narrow" } else { "swarm.pane.wide" });
                d.child(pane_button("agents-wide", label, c).text_size(px(12.)).border_color(c.border).on_click(move |_, _, cx| {
                    shell_wide.update(cx, |this, cx| {
                        this.swarm_ui.wide = !this.swarm_ui.wide;
                        this.invalidate_agents_pane();
                        cx.notify();
                    });
                }))
            })
            .child(pane_button("agents-close", l.t("swarm.pane.close"), c).text_size(px(12.)).border_color(c.border).on_click(move |_, _, cx| {
                shell_close.update(cx, |this, cx| {
                    this.swarm_ui.open = false;
                    this.swarm_ui.selected = None;
                    this.invalidate_agents_pane();
                    cx.notify();
                });
            }));

        let body = if let Some(sel_id) = self.swarm_ui.selected.as_deref()
            && let Some(h) = helpers.iter().find(|h| h.id == sel_id)
        {
            self.agent_detail(h, l, c, shell)
        } else {
            self.three_level_buckets(&helpers, l, c, shell)
        };

        div()
            .id("agents-pane")
            .role(Role::Region)
            .aria_label(l.t("swarm.pane.title"))
            .flex()
            .flex_col()
            .w(px(pane_w))
            .h_full()
            .border_l_1()
            .border_color(c.hairline)
            .bg(c.surface)
            .child(header)
            .child(
                div()
                    .id("agents-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_3()
                    .child(body),
            )
            .into_any_element()
    }

    fn helper_record(&self, id: &str) -> Option<&HelperRecord> {
        self.thread_helper_records.iter().find(|r| r.id == id)
    }

    fn project_name(&self, project: &ProjectId) -> Option<&str> {
        self.projects.iter().find(|(p, _)| &p.id == project).map(|(p, _)| p.name.as_str())
    }

    /// 3-level layout per Spec 24 §2: Waiting for you -> Running -> Settled (collapsed).
    fn three_level_buckets(&self, helpers: &[Helper], l: Language, c: Colors, shell: &Entity<Shell>) -> Div {
        let now = now_epoch_ms();
        let waiting = self.attention.pending();
        let mut running = Vec::new();
        let mut queued = Vec::new();
        let mut settled = Vec::new();

        for h in helpers {
            let rec = self.helper_record(&h.id);
            if is_record_settled(rec) {
                settled.push(h);
            } else if h.state == HelperState::Running {
                running.push(h);
            } else if h.state == HelperState::Waiting {
                queued.push(h);
            } else if is_record_in_review(rec) {
                // Represented inside the Waiting for you section via AttentionHub.
            } else if rec.is_some_and(helper_is_read_only_done) || matches!(h.state, HelperState::Done | HelperState::Stopped | HelperState::Failed) {
                settled.push(h);
            }
        }

        let mut out = div().flex().flex_col().gap_3();

        // Level 1: Waiting for you (amber header + count).
        if !waiting.is_empty() {
            let heading = l.with("attention.waiting", "count", &waiting.len().to_string());
            out = out
                .child(bucket_heading("agents-heading-waiting", heading, c.warning))
                .children(waiting.iter().map(|w| self.waiting_card(w, now, l, c, shell)));
        }

        // Leader row (when a turn is actively running).
        if let Some(turn) = self.open_turn() {
            let toks = turn.usage().map_or_else(|| "–".into(), |u| format_token_count(u.billable_tokens()));
            let elapsed = format_elapsed(turn.started_elapsed().as_millis() as u64);
            let model_name = self.model_name(&turn.model);
            out = out.child(bucket_heading("agents-heading-leader", l.t("swarm.pane.leader"), c.subtle)).child(
                div()
                    .p_2()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(c.hairline)
                    .bg(c.raised)
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().font_weight(gpui::FontWeight::MEDIUM).text_size(px(13.)).child(model_name))
                    .child(div().text_size(px(12.)).text_color(c.subtle).child(format!("{} · {elapsed} · {toks}", l.t("swarm.state.working")))),
            );
        }

        // Level 2: Running (+ queued line when helpers are waiting to start).
        if !running.is_empty() || !queued.is_empty() {
            out = out
                .child(bucket_heading("agents-heading-running", l.with("swarm.pane.running", "count", &running.len().to_string()), c.subtle))
                .children(running.iter().copied().map(|h| self.agent_card(h, false, now, l, c, shell)));
            if !queued.is_empty() {
                let queued_line = l.with("attention.queued", "count", &queued.len().to_string());
                out = out.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_size(px(12.))
                        .text_color(c.subtle)
                        .border_t_1()
                        .border_color(c.hairline)
                        .child(queued_line),
                );
            }
        }

        // Level 3: Settled (collapsed count line -> list with Bring back).
        if !settled.is_empty() {
            let expanded = self.swarm_ui.is_settled_expanded();
            let label = if expanded {
                l.with("attention.settled.hide", "count", &settled.len().to_string())
            } else {
                l.with("attention.settled.collapsed", "count", &settled.len().to_string())
            };
            let arrow = if expanded { "▾ " } else { "▸ " };
            let shell_toggle = shell.clone();
            out = out.child(
                pane_button("agents-retired-toggle", format!("{arrow}{label}").into(), c)
                    .text_size(px(12.))
                    .text_color(c.subtle)
                    .border_color(c.hairline)
                    .on_click(move |_, _, cx| {
                        shell_toggle.update(cx, |this, cx| {
                            let next = !this.swarm_ui.is_settled_expanded();
                            this.swarm_ui.settled_expanded = next;
                            this.swarm_ui.retired_expanded = next;
                            this.invalidate_agents_pane();
                            cx.notify();
                        });
                    }),
            );
            if expanded {
                out = out.children(settled.iter().copied().map(|h| self.agent_card(h, true, now, l, c, shell)));
            }
        }

        if waiting.is_empty() && running.is_empty() && queued.is_empty() && settled.is_empty() && self.open_turn().is_none() {
            out = out.child(div().text_size(px(13.)).text_color(c.muted).child(text!(l.t("swarm.pane.empty"))));
        }
        out
    }

    fn waiting_card(&self, w: &Waiting, now_ms: u64, l: Language, c: Colors, shell: &Entity<Shell>) -> Stateful<Div> {
        let tag = reason_label(w.reason, l);
        let blocking = w.reason.is_blocking();
        let wait_str = format_wait(w.since_ms, now_ms, l);
        let sentence = plainly(&w.sentence);
        let detail = plainly(&w.detail);
        let second_look = self
            .swarm_ui
            .second_look
            .then_some(())
            .and(w.task.as_deref())
            .and_then(|tid| self.helper_record(tid))
            .and_then(|r| r.second_look.as_deref())
            .filter(|s| !s.trim().is_empty())
            .map(|note| l.with("attention.second_look", "note", &plainly(note)));
        let other_project = self
            .open
            .as_ref()
            .is_some_and(|t| t.project != w.project)
            .then(|| self.project_name(&w.project).map(str::to_owned))
            .flatten();

        let id_short: String = w.id.chars().take(12).collect();
        let wid = w.id.clone();

        let mut actions_row = div().flex().flex_wrap().gap_1();
        match w.reason {
            Reason::Release => {
                let (s1, w1) = (shell.clone(), wid.clone());
                let (s2, w2) = (shell.clone(), wid.clone());
                actions_row = actions_row
                    .child(pane_primary(ElementId::Name(format!("att-approve-{id_short}").into()), l.t("attention.action.approve"), c).text_size(px(12.)).on_click(move |_, _, cx| {
                        s1.update(cx, |this, cx| {
                            this.answer_attention(&w1, ks_code_core::attention::AnswerReply::Approve, cx);
                        });
                    }))
                    .child(pane_button(ElementId::Name(format!("att-notnow-{id_short}").into()), l.t("attention.action.not_now"), c).text_size(px(12.)).border_color(c.border).on_click(move |_, _, cx| {
                        s2.update(cx, |this, cx| {
                            this.answer_attention(&w2, ks_code_core::attention::AnswerReply::NotNow, cx);
                        });
                    }));
            }
            Reason::Permission => {
                let has_files = w.choices.iter().any(|ch| ch.id == "allow_files");
                let has_always = w.choices.iter().any(|ch| ch.id == "always_allow");
                let (s1, w1) = (shell.clone(), wid.clone());
                let (s3, w3) = (shell.clone(), wid.clone());
                actions_row = actions_row.child(
                    pane_primary(ElementId::Name(format!("att-allow-{id_short}").into()), l.t("attention.action.allow_once"), c)
                        .text_size(px(12.))
                        .on_click(move |_, _, cx| {
                            s1.update(cx, |this, cx| {
                                this.answer_attention(&w1, ks_code_core::attention::AnswerReply::AllowOnce, cx);
                            });
                        }),
                );
                if has_always {
                    let (sa, wa) = (shell.clone(), wid.clone());
                    actions_row = actions_row.child(
                        pane_button(ElementId::Name(format!("att-always-{id_short}").into()), l.t("attention.action.always_allow"), c)
                            .text_size(px(12.))
                            .border_color(c.border)
                            .on_click(move |_, _, cx| {
                                sa.update(cx, |this, cx| {
                                    this.answer_attention(&wa, ks_code_core::attention::AnswerReply::AlwaysAllowCommand, cx);
                                });
                            }),
                    );
                }
                if has_files {
                    let (s2, w2) = (shell.clone(), wid.clone());
                    actions_row = actions_row.child(
                        pane_button(ElementId::Name(format!("att-allowfiles-{id_short}").into()), l.t("attention.action.allow_files"), c)
                            .text_size(px(12.))
                            .border_color(c.border)
                            .on_click(move |_, _, cx| {
                                s2.update(cx, |this, cx| {
                                    this.answer_attention(&w2, ks_code_core::attention::AnswerReply::AllowFiles, cx);
                                });
                            }),
                    );
                }
                actions_row = actions_row.child(
                    pane_button(ElementId::Name(format!("att-deny-{id_short}").into()), l.t("attention.action.deny"), c)
                        .text_size(px(12.))
                        .border_color(c.border)
                        .on_click(move |_, _, cx| {
                            s3.update(cx, |this, cx| {
                                this.answer_attention(&w3, ks_code_core::attention::AnswerReply::Deny, cx);
                            });
                        }),
                );
            }
            Reason::Question => {
                if w.choices.is_empty() {
                    if let Some(field) = self.attention_inputs.get(&wid).cloned() {
                        let (ss, ws, f_read) = (shell.clone(), wid.clone(), field.clone());
                        actions_row = actions_row
                            .child(div().flex_1().min_w(px(120.)).child(field))
                            .child(
                                pane_primary(ElementId::Name(format!("att-send-{id_short}").into()), l.t("attention.action.send"), c)
                                    .text_size(px(12.))
                                    .on_click(move |_, _, cx| {
                                        let value = f_read.read(cx).text().trim().to_owned();
                                        if !value.is_empty() {
                                            ss.update(cx, |this, cx| {
                                                this.answer_attention(&ws, ks_code_core::attention::AnswerReply::Text(value), cx);
                                            });
                                        }
                                    }),
                            );
                    }
                } else {
                    for choice in &w.choices {
                        let (sc, wc, cid) = (shell.clone(), wid.clone(), choice.id.clone());
                        actions_row = actions_row.child(
                            pane_button(
                                ElementId::Name(format!("att-choice-{id_short}-{cid}").into()),
                                plainly(&choice.label).into(),
                                c,
                            )
                            .text_size(px(12.))
                            .border_color(c.border)
                            .on_click(move |_, _, cx| {
                                sc.update(cx, |this, cx| {
                                    this.answer_attention(&wc, ks_code_core::attention::AnswerReply::Choice(cid.clone()), cx);
                                });
                            }),
                        );
                    }
                }
            }
            Reason::Review => {
                let (s1, w1) = (shell.clone(), wid.clone());
                let (s2, w2) = (shell.clone(), wid.clone());
                actions_row = actions_row
                    .child(
                        pane_primary(ElementId::Name(format!("att-take-{id_short}").into()), l.t("attention.action.take_settle"), c)
                            .text_size(px(12.))
                            .on_click(move |_, _, cx| {
                                s1.update(cx, |this, cx| {
                                    this.answer_attention(&w1, ks_code_core::attention::AnswerReply::TakeAndSettle, cx);
                                });
                            }),
                    )
                    .child(
                        pane_button(ElementId::Name(format!("att-drop-{id_short}").into()), l.t("attention.action.settle_without"), c)
                            .text_size(px(12.))
                            .border_color(c.border)
                            .on_click(move |_, _, cx| {
                                s2.update(cx, |this, cx| {
                                    this.answer_attention(&w2, ks_code_core::attention::AnswerReply::SettleWithout, cx);
                                });
                            }),
                    );
            }
        }

        let badge = div()
            .flex_none()
            .px_1()
            .rounded(px(4.))
            .text_size(px(11.))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .border_1()
            .border_color(c.warning)
            .when(blocking, |d| d.bg(c.warning).text_color(gpui::hsla(0.11, 1., 0.06, 1.)))
            .when(!blocking, |d| d.text_color(c.warning))
            .child(tag.clone());

        let stopped_text = w.agent_stopped_waiting.then(|| l.t("attention.stopped_waiting"));
        let aria = match &stopped_text {
            Some(stopped) => format!("{tag}. {sentence}. {stopped}. {wait_str}"),
            None => format!("{tag}. {sentence}. {wait_str}"),
        };

        div()
            .id(ElementId::Name(format!("waiting-card-{id_short}").into()))
            .role(Role::Group)
            .aria_label(aria)
            .p_2()
            .rounded(px(8.))
            .border_1()
            .border_color(c.warning)
            .bg(c.warning.opacity(0.08))
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(badge)
                    .children(other_project.map(|pname| div().truncate().text_size(px(11.)).text_color(c.subtle).child(pname)))
                    .child(div().ml_auto().flex_none().text_size(px(11.)).font_weight(gpui::FontWeight::MEDIUM).text_color(c.warning).child(wait_str)),
            )
            .child(div().text_size(px(13.)).font_weight(gpui::FontWeight::MEDIUM).child(sentence))
            .when_some(stopped_text, |d, stopped| {
                d.child(
                    div()
                        .id(ElementId::Name(format!("waiting-stopped-{id_short}").into()))
                        .role(Role::Status)
                        .aria_label(stopped.clone())
                        .text_size(px(11.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(c.warning)
                        .child(stopped),
                )
            })
            .when(!detail.trim().is_empty(), |d| {
                d.child(
                    div()
                        .p_2()
                        .rounded(px(6.))
                        .bg(c.bg)
                        .font(code_font())
                        .text_size(px(12.))
                        .child(detail),
                )
            })
            .children(second_look.map(|sl| div().text_size(px(11.)).text_color(c.subtle).child(sl)))
            .child(actions_row)
    }

    fn agent_card(&self, h: &Helper, is_settled: bool, now_ms: u64, l: Language, c: Colors, shell: &Entity<Shell>) -> Stateful<Div> {
        let hid = h.id.clone();
        let hid_select = hid.clone();
        let title = plainly(&h.title);
        let state_word = l.t(helper_state_key(h.state));
        let model_name = self.model_name(&h.model);
        let elapsed = if h.started_at_ms > 0 {
            format_elapsed(h.ended_at_ms.unwrap_or(now_ms).saturating_sub(h.started_at_ms))
        } else {
            "–".into()
        };
        let toks = h.usage.map_or_else(|| "–".into(), |u| format_token_count(u.billable_tokens()));
        let action = plainly(&h.current_action);
        let steps_bar = (!h.steps.is_empty()).then(|| {
            let done = h.steps.iter().filter(|(_, d)| *d).count();
            let total = h.steps.len();
            let frac = (done as f32 / total.max(1) as f32).clamp(0., 1.);
            let label = l.t("swarm.progress.steps").replace("{done}", &done.to_string()).replace("{total}", &total.to_string());
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().w_full().h(px(4.)).rounded_full().bg(c.hairline).child(div().w(relative(frac)).h_full().rounded_full().bg(c.accent)))
                .child(div().text_size(px(11.)).text_color(c.subtle).child(label))
        });
        let stats_summary = (!h.changed_stats.is_empty()).then(|| {
            let a: usize = h.changed_stats.iter().map(|(_, a, _)| *a).sum();
            let r: usize = h.changed_stats.iter().map(|(_, _, r)| *r).sum();
            format!("{} files (+{a}/-{r})", h.changed_stats.len())
        });
        let shell_select = shell.clone();
        let mut card = div()
            .id(ElementId::Name(format!("agent-card-{}", h.id).into()))
            .role(Role::Button)
            .aria_label(format!("{title}. {state_word}"))
            .focusable()
            .tab_stop(true)
            .p_2()
            .rounded(px(8.))
            .border_1()
            .border_color(c.hairline)
            .bg(c.raised)
            .hover(|s| s.border_color(c.border))
            .focus_visible(|s| s.border_color(c.accent))
            .cursor_pointer()
            .flex()
            .flex_col()
            .gap_1()
            .on_click(move |_, _, cx| {
                shell_select.update(cx, |this, cx| {
                    this.swarm_ui.selected = Some(hid_select.clone());
                    this.invalidate_agents_pane();
                    cx.notify();
                });
            })
            .child(div().flex().items_center().justify_between().gap_2().child(div().truncate().text_size(px(13.)).font_weight(gpui::FontWeight::MEDIUM).child(format!("{} {title}", h.id))).child(div().flex_none().text_size(px(11.)).text_color(c.subtle).child(state_word)))
            .child(div().text_size(px(11.)).text_color(c.subtle).child(format!("{model_name} · {elapsed} · {toks}")))
            .when(!action.trim().is_empty(), |d| d.child(div().truncate().text_size(px(11.)).text_color(c.subtle).child(action)))
            .children(steps_bar)
            .children(stats_summary.map(|s| div().text_size(px(11.)).text_color(c.subtle).child(s)));

        if is_settled && let Some(tid) = self.open.as_ref().map(|t| t.id.clone()) {
            let shell_back = shell.clone();
            let hid_back = hid;
            card = card.child(
                div().flex().justify_end().child(
                    pane_button(
                        ElementId::Name(format!("agent-bring-back-{hid_back}").into()),
                        l.t("attention.settled.bring_back"),
                        c,
                    )
                    .text_size(px(11.))
                    .border_color(c.border)
                    .on_click(move |_, _, cx| {
                        shell_back.update(cx, |this, cx| {
                            this.bring_back_task(&tid, &hid_back, cx);
                        });
                    }),
                ),
            );
        }
        card
    }

    fn agent_detail(&self, h: &Helper, l: Language, c: Colors, shell: &Entity<Shell>) -> Div {
        let hid_stop = h.id.clone();
        let hid_tell = h.id.clone();
        let hid_restart = h.id.clone();
        let hid_diff = h.id.clone();
        let hid_back_task = h.id.clone();
        let model_restart = h.model.clone();
        let state_word = l.t(helper_state_key(h.state));
        let task = plainly(&h.task);
        let action = plainly(&h.current_action);
        let report = plainly(&h.report);
        let rec = self.helper_record(&h.id);
        let settled = is_record_settled(rec);
        let second_look = rec.and_then(|r| r.second_look.as_deref()).filter(|s| !s.trim().is_empty()).map(|s| l.with("attention.second_look", "note", &plainly(s)));

        let steps_list = (!h.steps.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .children(h.steps.iter().map(|(label, done)| {
                    let mark = if *done { "✓ " } else { "○ " };
                    div().text_size(px(12.)).text_color(if *done { c.text } else { c.subtle }).child(format!("{mark}{}", plainly(label)))
                }))
        });

        let changed_list = (!h.changed_stats.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .children(h.changed_stats.iter().map(|(path, a, r)| {
                    div().text_size(px(12.)).font(code_font()).text_color(c.subtle).child(format!("{path} (+{a} -{r})"))
                }))
        });

        let shell_stop = shell.clone();
        let shell_restart = shell.clone();
        let shell_diff = shell.clone();
        let shell_back = shell.clone();
        let shell_tell = shell.clone();
        let shell_bring = shell.clone();

        let controls = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .when(h.state == HelperState::Running, |d| {
                d.child(pane_button("agent-stop", l.t("swarm.pane.stop_one"), c).border_color(c.border).on_click(move |_, _, cx| {
                    shell_stop.update(cx, |this, cx| {
                        if let Some(turn) = this.open_turn()
                            && let Err(e) = turn.stop_helper(&hid_stop)
                        {
                            this.error = Some(e.into());
                        }
                        this.invalidate_agents_pane();
                        cx.notify();
                    });
                }))
            })
            .when(h.state != HelperState::Running, |d| {
                d.child(pane_button("agent-restart", l.t("swarm.pane.start_again"), c).border_color(c.border).on_click(move |_, window, cx| {
                    shell_restart.update(cx, |this, cx| {
                        this.request_handover(HandOverTarget::Helper(hid_restart.clone()), model_restart.clone(), window, cx);
                    });
                }))
            })
            .when(h.branch.is_some(), |d| {
                d.child(pane_button("agent-diff", l.t("swarm.pane.see_changes"), c).border_color(c.border).on_click(move |_, window, cx| {
                    shell_diff.update(cx, |this, cx| {
                        this.swarm_ui.error = None;
                        let found = this
                            .current_helpers()
                            .into_iter()
                            .find(|x| x.id == hid_diff);
                        let diff_text = if let Some(h) = found {
                            let folder = this.open.as_ref().and_then(|t| this.project_folder_of(&t.project));
                            match (folder, h.base.as_deref(), h.branch.as_deref()) {
                                (Some(f), Some(base), Some(branch)) => std::process::Command::new("git")
                                    .args(["--no-optional-locks", "diff", "--no-color", &format!("{base}..{branch}")])
                                    .current_dir(f)
                                    .output()
                                    .ok()
                                    .filter(|o| o.status.success())
                                    .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or(h.files),
                                _ => h.files,
                            }
                        } else {
                            String::new()
                        };
                        this.open_changes_view(&diff_text, crate::changes_view::CommentTarget::Helper(hid_diff.clone()), window, cx);
                        cx.notify();
                    });
                }))
            })
            .when(settled, |d| {
                let open_tid = self.open.as_ref().map(|t| t.id.clone());
                d.when_some(open_tid, |d, tid| {
                    d.child(pane_button("agent-detail-bring-back", l.t("attention.settled.bring_back"), c).border_color(c.border).on_click(move |_, _, cx| {
                        shell_bring.update(cx, |this, cx| {
                            this.bring_back_task(&tid, &hid_back_task, cx);
                            this.swarm_ui.selected = None;
                        });
                    }))
                })
            });

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(pane_button("agent-back", l.t("swarm.pane.back"), c).text_size(px(12.)).border_color(c.border).on_click(move |_, _, cx| {
                        shell_back.update(cx, |this, cx| {
                            this.swarm_ui.selected = None;
                            this.invalidate_agents_pane();
                            cx.notify();
                        });
                    }))
                    .child(div().text_size(px(12.)).text_color(c.subtle).child(state_word)),
            )
            .child(div().font_weight(gpui::FontWeight::MEDIUM).child(format!("{} {}", h.id, plainly(&h.title))))
            .child(div().text_size(px(12.)).text_color(c.subtle).child(self.model_name(&h.model)))
            .when(!task.trim().is_empty(), |d| d.child(code("agent-task", task, c)))
            .when(!action.trim().is_empty(), |d| d.child(div().text_size(px(12.)).text_color(c.subtle).child(action)))
            .children(second_look.map(|sl| div().text_size(px(12.)).text_color(c.subtle).child(sl)))
            .children(steps_list)
            .children(changed_list)
            .child(controls)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_size(px(12.)).text_color(c.subtle).child(l.t("swarm.pane.tell_placeholder")))
                    .child(self.swarm_tell.clone())
                    .child(pane_button("agent-tell-send", l.t("swarm.pane.tell_send"), c).border_color(c.border).on_click(move |_, _, cx| {
                        shell_tell.update(cx, |this, cx| {
                            let msg = this.swarm_tell.read(cx).text().to_owned();
                            if msg.trim().is_empty() {
                                return;
                            }
                            if let Some(turn) = this.open_turn_mut() {
                                match turn.redirect_helper(&hid_tell, &msg) {
                                    Ok(_) => this.swarm_tell.update(cx, |f, cx| f.set("", cx)),
                                    Err(e) => this.error = Some(e.into()),
                                }
                            }
                            this.invalidate_agents_pane();
                            cx.notify();
                        });
                    })),
            )
            .when(!report.trim().is_empty(), |d| d.child(code("agent-report", report, c)))
    }

    pub(in crate::shell) fn open_turn_mut(&mut self) -> Option<&mut Turn> {
        let tid = self.open.as_ref()?.id.as_str();
        self.running.get_mut(tid).map(|r| &mut r.turn)
    }

    pub(in crate::shell) fn swarm_popup_items(&self, popup: Popup, l: Language) -> Option<Vec<(SharedString, Option<ModelRef>, usize)>> {
        match popup {
            Popup::SwarmLeader | Popup::SwarmHelper => Some(
                self.providers
                    .models()
                    .map(|(m, about)| (about.name.clone().into(), Some(m), 0))
                    .collect(),
            ),
            Popup::SwarmReviewer => {
                let mut list = vec![(l.t("peer_reviewer.off"), None, 0)];
                list.extend(
                    self.ordered_models()
                        .into_iter()
                        .enumerate()
                        .map(|(idx, (m, about))| (about.name.clone().into(), Some(m), idx + 1)),
                );
                Some(list)
            }
            Popup::SwarmAtOnce => Some(
                AT_ONCE_CHOICES
                    .into_iter()
                    .map(|n| (n.to_string().into(), None, n))
                    .collect(),
            ),
            Popup::SwarmLimit => Some(
                BudgetPreset::ALL
                    .into_iter()
                    .enumerate()
                    .map(|(idx, p)| {
                        let label: SharedString = match p.symbol() {
                            Some(sym) => sym.into(),
                            None => l.t("swarm.budget.off"),
                        };
                        (label, None, idx)
                    })
                    .collect(),
            ),
            _ => None,
        }
    }
}

fn bucket_heading(id: &'static str, label: SharedString, color: gpui::Hsla) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Heading)
        .aria_label(label.clone())
        .text_size(px(11.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(color)
        .child(label)
}
