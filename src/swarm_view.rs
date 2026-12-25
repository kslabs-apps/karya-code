//! Agents pane (`Spec 07 §§4, 4a, 5`) and `/swarm` bar (`Spec 07 §6`).
//!
//! Renders zero elements when closed, throttles redraws to 4x/sec (`250ms`) when streaming,
//! sanitizes all model text with `plainly`, keeps `Retired (N)` folded by default (remembered),
//! and never shows a guessed progress bar when a helper has not declared `set_steps`.

use std::time::{Duration, Instant};

use ks_code_core::provider::plainly;
use ks_code_core::swarm::{
    AT_ONCE_CHOICES, BudgetPreset, DEFAULT_AT_ONCE, MAX_TOTAL_HELPERS, SwarmConfig,
    format_token_count, validate_swarm_start,
};

use super::*;

pub(in crate::shell) const PANE_MIN_WIDTH: f32 = 240.;
pub(in crate::shell) const PANE_MAX_WIDTH: f32 = 520.;
pub(in crate::shell) const PANE_DEFAULT_WIDTH: f32 = 320.;
pub(in crate::shell) const NARROW_VIEWPORT: f32 = 900.;
/// Maximum 4 redraws per second while the Agents pane is open (reused by the pane's own view in Step 3).
#[allow(dead_code)]
pub(in crate::shell) const REDRAW_THROTTLE: Duration = Duration::from_millis(250);

/// UI state for the right-hand Agents pane and `/swarm` configuration bar.
pub(in crate::shell) struct SwarmUi {
    pub open: bool,
    pub wide: bool,
    pub width: f32,
    pub retired_expanded: bool,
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
    #[allow(dead_code)]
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

fn helper_bucket(h: &Helper) -> u8 {
    if h.branch.is_some() && !h.applied && matches!(h.state, HelperState::Done | HelperState::Waiting | HelperState::Stopped | HelperState::Failed) {
        0 // Needs you
    } else if matches!(h.state, HelperState::Running | HelperState::Waiting) {
        1 // Running
    } else {
        2 // Retired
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

fn now_epoch_ms() -> u64 {
    SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

impl Shell {
    /// Compact header button showing the active/known agent count and opening the right-hand pane.
    pub(in crate::shell) fn agents_button(&self, l: Language, c: Colors, cx: &Context<Self>) -> Stateful<Div> {
        let count = self.current_helpers().len() + usize::from(self.open_turn().is_some());
        let label = l.with("swarm.pane.open", "count", &count.to_string());
        button("agents-toggle", label, c)
            .whitespace_nowrap()
            .text_size(px(13.))
            .border_color(if self.swarm_ui.open { c.accent } else { c.border })
            .on_click(cx.listener(|this, _, _, cx| {
                this.swarm_ui.open = !this.swarm_ui.open;
                this.swarm_ui.last_redraw = None;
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
                        .child(field("swarm.bar.helper", self.drop_down(Popup::SwarmHelper, helper_name, cx)))
                        .child(field("swarm.bar.at_once", self.drop_down(Popup::SwarmAtOnce, self.swarm_ui.at_once.to_string().into(), cx)))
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

    /// Right-hand Agents pane (`Spec 07 §§4, 4a`). Returns `None` when closed (zero draw!).
    pub(in crate::shell) fn agents_pane(&self, viewport_w: f32, l: Language, c: Colors, cx: &Context<Self>) -> Option<AnyElement> {
        if !self.swarm_ui.open {
            return None;
        }
        let narrow = viewport_w < NARROW_VIEWPORT;
        let helpers = self.current_helpers();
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
            .when(!narrow, |d| {
                let label = l.t(if self.swarm_ui.wide { "swarm.pane.narrow" } else { "swarm.pane.wide" });
                d.child(button("agents-wide", label, c).text_size(px(12.)).border_color(c.border).on_click(cx.listener(|this, _, _, cx| {
                    this.swarm_ui.wide = !this.swarm_ui.wide;
                    cx.notify();
                })))
            })
            .child(button("agents-close", l.t("swarm.pane.close"), c).text_size(px(12.)).border_color(c.border).on_click(cx.listener(|this, _, _, cx| {
                this.swarm_ui.open = false;
                this.swarm_ui.selected = None;
                cx.notify();
            })));

        let body = if let Some(sel_id) = self.swarm_ui.selected.as_deref()
            && let Some(h) = helpers.iter().find(|h| h.id == sel_id)
        {
            self.agent_detail(h, l, c, cx)
        } else {
            self.agent_buckets(&helpers, l, c, cx)
        };

        let pane_w = if narrow {
            (viewport_w - 24.).clamp(PANE_MIN_WIDTH, 560.)
        } else if self.swarm_ui.wide {
            (viewport_w * 0.45).clamp(PANE_DEFAULT_WIDTH, 680.)
        } else {
            self.swarm_ui.width
        };

        let panel = div()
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
            );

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
                        .child(panel),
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
                    cx.notify();
                }));
            Some(div().flex().flex_none().h_full().child(resize_handle).child(panel).into_any_element())
        }
    }

    fn agent_buckets(&self, helpers: &[Helper], l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let mut needs_you = Vec::new();
        let mut running = Vec::new();
        let mut retired = Vec::new();
        for h in helpers {
            match helper_bucket(h) {
                0 => needs_you.push(h),
                1 => running.push(h),
                _ => retired.push(h),
            }
        }
        let now = now_epoch_ms();
        let mut out = div().flex().flex_col().gap_3();

        if !needs_you.is_empty() {
            out = out
                .child(bucket_heading(l.with("swarm.pane.needs_you", "count", &needs_you.len().to_string()), c.warning))
                .children(needs_you.into_iter().map(|h| self.agent_card(h, now, l, c, cx)));
        }

        // Leader row (always visible right under Needs you).
        if let Some(turn) = self.open_turn() {
            let toks = turn.usage().map_or_else(|| "–".into(), |u| format_token_count(u.billable_tokens()));
            let elapsed = format_elapsed(turn.started_elapsed().as_millis() as u64);
            let model_name = self.model_name(&turn.model);
            out = out.child(bucket_heading(l.t("swarm.pane.leader"), c.subtle)).child(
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

        if !running.is_empty() {
            out = out
                .child(bucket_heading(l.with("swarm.pane.running", "count", &running.len().to_string()), c.subtle))
                .children(running.into_iter().map(|h| self.agent_card(h, now, l, c, cx)));
        }

        if !retired.is_empty() {
            let label = l.with("swarm.pane.retired", "count", &retired.len().to_string());
            let arrow = if self.swarm_ui.retired_expanded { "▾ " } else { "▸ " };
            out = out.child(
                button("agents-retired-toggle", format!("{arrow}{label}").into(), c)
                    .text_size(px(12.))
                    .text_color(c.subtle)
                    .border_color(c.hairline)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.swarm_ui.retired_expanded = !this.swarm_ui.retired_expanded;
                        cx.notify();
                    })),
            );
            if self.swarm_ui.retired_expanded {
                out = out.children(retired.into_iter().map(|h| self.agent_card(h, now, l, c, cx)));
            }
        }

        if helpers.is_empty() && self.open_turn().is_none() {
            out = out.child(div().text_size(px(13.)).text_color(c.muted).child(text!(l.t("swarm.pane.empty"))));
        }
        out
    }

    fn agent_card(&self, h: &Helper, now_ms: u64, l: Language, c: Colors, cx: &Context<Self>) -> Stateful<Div> {
        let hid = h.id.clone();
        let title = plainly(&h.title);
        let state_word = l.t(helper_state_key(h.state));
        let model_name = self.model_name(&h.model);
        let elapsed = if h.started_at_ms > 0 {
            format_elapsed(h.ended_at_ms.unwrap_or(now_ms).saturating_sub(h.started_at_ms))
        } else {
            "–".into()
        };
        let toks = h.usage.map_or_else(|| "–".into(), |u| format_token_count(u.billable_tokens()));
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
        div()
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
            .on_click(cx.listener(move |this, _, _, cx| {
                this.swarm_ui.selected = Some(hid.clone());
                cx.notify();
            }))
            .child(div().flex().items_center().justify_between().gap_2().child(div().truncate().text_size(px(13.)).font_weight(gpui::FontWeight::MEDIUM).child(format!("{} {title}", h.id))).child(div().flex_none().text_size(px(11.)).text_color(c.subtle).child(state_word)))
            .child(div().text_size(px(11.)).text_color(c.subtle).child(format!("{model_name} · {elapsed} · {toks}")))
            .children(steps_bar)
            .children(stats_summary.map(|s| div().text_size(px(11.)).text_color(c.subtle).child(s)))
    }

    fn agent_detail(&self, h: &Helper, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let hid_stop = h.id.clone();
        let hid_tell = h.id.clone();
        let hid_restart = h.id.clone();
        let hid_diff = h.id.clone();
        let model_restart = h.model.clone();
        let state_word = l.t(helper_state_key(h.state));
        let task = plainly(&h.task);
        let action = plainly(&h.current_action);
        let report = plainly(&h.report);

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

        let controls = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .when(h.state == HelperState::Running, |d| {
                d.child(button("agent-stop", l.t("swarm.pane.stop_one"), c).border_color(c.border).on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(turn) = this.open_turn()
                        && let Err(e) = turn.stop_helper(&hid_stop)
                    {
                        this.error = Some(e.into());
                    }
                    cx.notify();
                })))
            })
            .when(h.state != HelperState::Running, |d| {
                d.child(button("agent-restart", l.t("swarm.pane.start_again"), c).border_color(c.border).on_click(cx.listener(move |this, _, window, cx| {
                    this.request_handover(HandOverTarget::Helper(hid_restart.clone()), model_restart.clone(), window, cx);
                })))
            })
            .when(h.branch.is_some(), |d| {
                d.child(button("agent-diff", l.t("swarm.pane.see_changes"), c).border_color(c.border).on_click(cx.listener(move |this, _, _, cx| {
                    this.swarm_ui.error = None;
                    if let Some(turn) = this.open_turn()
                        && let Some(found) = turn.helpers().into_iter().find(|x| x.id == hid_diff)
                    {
                        this.error = Some(found.files.clone().into());
                    }
                    cx.notify();
                })))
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
                    .child(button("agent-back", l.t("swarm.pane.back"), c).text_size(px(12.)).border_color(c.border).on_click(cx.listener(|this, _, _, cx| {
                        this.swarm_ui.selected = None;
                        cx.notify();
                    })))
                    .child(div().text_size(px(12.)).text_color(c.subtle).child(state_word)),
            )
            .child(div().font_weight(gpui::FontWeight::MEDIUM).child(format!("{} {}", h.id, plainly(&h.title))))
            .child(div().text_size(px(12.)).text_color(c.subtle).child(self.model_name(&h.model)))
            .when(!task.trim().is_empty(), |d| d.child(code("agent-task", task, c)))
            .when(!action.trim().is_empty(), |d| d.child(div().text_size(px(12.)).text_color(c.subtle).child(action)))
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
                    .child(button("agent-tell-send", l.t("swarm.pane.tell_send"), c).border_color(c.border).on_click(cx.listener(move |this, _, _, cx| {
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
                        cx.notify();
                    }))),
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

fn bucket_heading(label: SharedString, color: gpui::Hsla) -> Div {
    div().text_size(px(11.)).font_weight(gpui::FontWeight::MEDIUM).text_color(color).child(label)
}
