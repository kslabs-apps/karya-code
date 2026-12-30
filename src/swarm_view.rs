//! Agents pane (`Spec 07 §§4, 4a, 5`, `Spec 24 §§2, 3`) and `/swarm` bar (`Spec 07 §6`).
//!
//! Renders as its own [`AgentsPaneView`] entity observing `Shell` so streaming text does not
//! force-rebuild the pane faster than 4x/sec (`250ms`). Wrapped in `.cached(style)` ONLY when
//! `!window.is_a11y_active()` (Trap A/B, Spec 27 §3a) so screen readers never lose labels.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::WeakEntity;
use ks_code_core::agent_gate::{Gate, GateCounts};
use ks_code_core::attention::{Reason, Waiting};
use ks_code_core::helpers_store::{HelperRecord, HelperRecordState};
use ks_code_core::provider::plainly;
use ks_code_core::swarm::{
    AT_ONCE_CHOICES, BudgetPreset, DEFAULT_AT_ONCE, MAX_TOTAL_HELPERS, SwarmConfig,
    format_token_count, validate_swarm_start,
};

use super::*;
use crate::wide_view::{RING_STEPS, TaskMark, render_task_mark};

/// Tick interval for the turning ring (~12 steps/s = 83 ms). Only active while a task runs.
pub(crate) const RING_FRAME: Duration = Duration::from_millis(200);
const LEADER_RING_KEY: &str = "__leader__";
/// The clocks of the lanes move on once a second, only while the pane is drawn and an agent runs.
const CLOCK_FRAME: Duration = Duration::from_secs(1);
/// A pane that was asked to draw and did not for this long is not seen.
const UNSEEN_AFTER: Duration = Duration::from_millis(2_500);

/// Formats the Agents pane heading when active or completed tasks are shown together.
pub(crate) fn running_completed_heading(running: usize, completed: usize, l: Language) -> SharedString {
    if completed > 0 {
        SharedString::from(
            l.t("swarm.pane.running_completed")
                .replace("{running}", &running.to_string())
                .replace("{completed}", &completed.to_string()),
        )
    } else {
        l.with("swarm.pane.running", "count", &running.to_string())
    }
}

/// Tiny self-contained entity that redraws only the turning ring (~12 steps/s) while visible and running.
/// Stops automatically when hidden, inactive, dropped, or when `reduced_motion` is enabled.
pub(in crate::shell) struct RunningRingView {
    step: u8,
    size_px: f32,
    dark: bool,
    reduced_motion: bool,
    active: bool,
    last_paint: Rc<Cell<Instant>>,
    tick: Option<Task<()>>,
}

impl RunningRingView {
    fn new(size_px: f32, dark: bool, reduced_motion: bool) -> Self {
        RunningRingView {
            step: 0,
            size_px,
            dark,
            reduced_motion,
            active: true,
            last_paint: Rc::new(Cell::new(Instant::now())),
            tick: None,
        }
    }

    fn sync(&mut self, size_px: f32, dark: bool, reduced_motion: bool, active: bool) {
        self.size_px = size_px;
        self.dark = dark;
        self.reduced_motion = reduced_motion;
        self.active = active;
        if !active || !TaskMark::Running.animates(reduced_motion) {
            self.step = 0;
            self.tick = None;
        }
    }

    fn ensure_timer(&mut self, cx: &mut Context<Self>) {
        if !self.active || !TaskMark::Running.animates(self.reduced_motion) || self.tick.is_some() {
            return;
        }
        let last_paint = self.last_paint.clone();
        self.tick = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(RING_FRAME).await;
                let keep_going = this.update(cx, |this, cx| {
                    if !this.active
                        || !TaskMark::Running.animates(this.reduced_motion)
                        || last_paint.get().elapsed() > Duration::from_millis(700)
                    {
                        this.tick = None;
                        return false;
                    }
                    this.step = (this.step + 1) % RING_STEPS;
                    cx.notify();
                    true
                });
                if !matches!(keep_going, Ok(true)) {
                    return;
                }
            }
        }));
    }
}

impl Render for RunningRingView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.last_paint.set(Instant::now());
        self.ensure_timer(cx);
        let c = Colors::new(self.dark);
        let step = if self.reduced_motion { 0 } else { self.step };
        render_task_mark(TaskMark::Running, self.size_px, step, self.dark, c)
    }
}

pub(in crate::shell) const PANE_MIN_WIDTH: f32 = 240.;
pub(in crate::shell) const PANE_MAX_WIDTH: f32 = 520.;
pub(in crate::shell) const PANE_DEFAULT_WIDTH: f32 = 300.;
pub(in crate::shell) const NARROW_VIEWPORT: f32 = 1050.;
/// Maximum 4 redraws per second while the Agents pane is open.
pub(in crate::shell) const REDRAW_THROTTLE: Duration = Duration::from_millis(250);

/// Independent view for the right-hand Agents pane (`Spec 27 §1`).
pub(in crate::shell) struct AgentsPaneView {
    shell: WeakEntity<Shell>,
    pub draws: Cell<usize>,
    /// Tracks whether the current user message's swarm was seen running so finished tasks stay
    /// green in place until the person sends the next message or switches threads.
    pinned_key: Option<(ThreadId, Option<Seq>)>,
    swarm_seen_active: bool,
    /// Self-contained turning ring entities keyed by helper id (and `LEADER_RING_KEY`).
    rings: HashMap<String, Entity<RunningRingView>>,
    /// The clock's tick; none while nothing runs or the pane is not seen.
    tick: Option<Task<()>>,
    drawn_at: Instant,
    _observe: Subscription,
}

impl AgentsPaneView {
    fn sync_clock(&mut self, wanted: bool, cx: &mut Context<Self>) {
        if !wanted {
            self.tick = None;
            return;
        }
        if self.tick.is_some() {
            return;
        }
        self.tick = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(CLOCK_FRAME).await;
                let goes_on = this.update(cx, |this, cx| {
                    let open = this.shell.upgrade().is_some_and(|s| s.read(cx).swarm_ui.open);
                    if !open || this.drawn_at.elapsed() > UNSEEN_AFTER {
                        this.tick = None;
                        return false;
                    }
                    cx.notify();
                    true
                });
                if !matches!(goes_on, Ok(true)) {
                    return;
                }
            }
        }));
    }

    pub fn new(shell: &Entity<Shell>, cx: &mut Context<Self>) -> Self {
        let weak = shell.downgrade();
        let _observe = cx.observe(shell, |_, shell, cx| {
            let should = shell.update(cx, |s, _| s.swarm_ui.should_redraw(Instant::now()));
            if should {
                cx.notify();
            }
        });
        AgentsPaneView {
            shell: weak,
            draws: Cell::new(0),
            pinned_key: None,
            swarm_seen_active: false,
            rings: HashMap::new(),
            tick: None,
            drawn_at: Instant::now(),
            _observe,
        }
    }

    fn sync_rings(&mut self, running_ids: &[String], dark: bool, reduced_motion: bool, cx: &mut Context<Self>) {
        self.rings.retain(|id, _| running_ids.iter().any(|r| r == id));
        for id in running_ids {
            if let Some(ring) = self.rings.get(id) {
                ring.update(cx, |r, _| r.sync(16.0, dark, reduced_motion, true));
            } else {
                let entity = cx.new(|_| RunningRingView::new(16.0, dark, reduced_motion));
                self.rings.insert(id.clone(), entity);
            }
        }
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
        let dark = c.bg == Colors::new(true).bg;
        let (pin_key, helpers_now, leader_running, reduced_motion) = {
            let s = shell.read(cx);
            let key = s.open.as_ref().map(|t| {
                let last_user = s.entries.iter().rev().find_map(|e| match &e.body {
                    Body::Message { role: Writer::User, .. } => Some(e.seq),
                    _ => None,
                });
                (t.id.clone(), last_user)
            });
            let helpers = s.current_helpers();
            let leader = s.open_turn().is_some();
            (key, helpers, leader, s.swarm_ui.reduced_motion)
        };
        if self.pinned_key != pin_key {
            self.pinned_key = pin_key;
            self.swarm_seen_active = false;
        }
        if helpers_now.iter().any(|h| matches!(h.state, HelperState::Running | HelperState::Waiting)) {
            self.swarm_seen_active = true;
        }
        let mut running_ids: Vec<String> = helpers_now
            .iter()
            .filter(|h| h.state == HelperState::Running)
            .map(|h| h.id.clone())
            .collect();
        if leader_running {
            running_ids.push(LEADER_RING_KEY.to_owned());
        }
        self.sync_rings(&running_ids, dark, reduced_motion, cx);
        self.drawn_at = Instant::now();
        let clock_runs = !running_ids.is_empty() || !shell.read(cx).running.is_empty();
        self.sync_clock(clock_runs, cx);
        let keep_finished = self.swarm_seen_active;
        shell
            .read(cx)
            .agents_pane_content(viewport_w, l, c, &shell, keep_finished, &self.rings, cx)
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
    pub reduced_motion: bool,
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
            reduced_motion: false,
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

/// What a lane's clock shows. None when it is not known since when the agent works or worked: a helper that
/// came back from the disk has no start, and one that ended without saying when has no length.
pub(in crate::shell) fn clock_ms(state: HelperState, started_at_ms: u64, ended_at_ms: Option<u64>, now_ms: u64) -> Option<u64> {
    let end = match (state, ended_at_ms) {
        (_, Some(end)) => end,
        (HelperState::Running, None) => now_ms,
        _ => return None,
    };
    (started_at_ms > 0).then(|| end.saturating_sub(started_at_ms))
}

/// `2:14`, or `1:02:05` from an hour on.
pub(in crate::shell) fn format_clock(ms: u64) -> String {
    let secs = ms / 1_000;
    let (h, m, s) = (secs / 3_600, secs % 3_600 / 60, secs % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

fn gate_key(gate: Gate) -> (&'static str, &'static str) {
    match gate {
        Gate::Waiting => ("swarm.gate.waiting", "! "),
        Gate::AutoAllowed => ("swarm.gate.auto", "✓ "),
        Gate::UserApproved => ("swarm.gate.user", "✓ "),
        Gate::Denied => ("swarm.gate.denied", "✕ "),
    }
}

fn gate_id(gate: Gate) -> &'static str {
    match gate {
        Gate::Waiting => "waiting",
        Gate::AutoAllowed => "auto",
        Gate::UserApproved => "user",
        Gate::Denied => "denied",
    }
}

fn gate_counts_list(counts: GateCounts) -> impl Iterator<Item = (Gate, usize)> {
    [
        (Gate::AutoAllowed, counts.auto_allowed),
        (Gate::UserApproved, counts.user_approved),
        (Gate::Waiting, counts.waiting),
        (Gate::Denied, counts.denied),
    ]
    .into_iter()
    .filter(|(_, n)| *n > 0)
}

/// Screen-reader label for a permission count, without raw glyphs (`✓`, `!`, `✕`).
pub(in crate::shell) fn gate_aria_text(gate: Gate, count: usize, l: Language) -> String {
    let (key, _) = gate_key(gate);
    format!("{} {count}", l.t(key))
}

/// The counts that are not nothing, each with its sign, so colour is never the only signal.
pub(in crate::shell) fn gate_parts(counts: GateCounts, l: Language) -> Vec<(Gate, String)> {
    gate_counts_list(counts)
        .map(|(gate, n)| {
            let (key, sign) = gate_key(gate);
            (gate, format!("{sign}{} {n}", l.t(key)))
        })
        .collect()
}

/// The counts that are not nothing, as spoken labels without glyphs.
pub(in crate::shell) fn gate_aria_parts(counts: GateCounts, l: Language) -> Vec<(Gate, String)> {
    gate_counts_list(counts)
        .map(|(gate, n)| (gate, gate_aria_text(gate, n, l)))
        .collect()
}

/// What a lane says besides its name, only as far as the provider and the tool gate said it.
#[derive(Default)]
struct Facts {
    tokens: Option<u64>,
    tool: Option<String>,
    context: Option<(u64, u64)>,
    gates: GateCounts,
}

impl Facts {
    /// For a screen reader.
    fn said(&self, l: Language) -> String {
        let mut out = String::new();
        if let Some(tool) = &self.tool {
            out.push_str(&format!(". {}", l.with("swarm.lane.tool", "name", tool)));
        }
        if let Some(n) = self.tokens {
            out.push_str(&format!(". {}", l.with("swarm.lane.tokens", "n", &format_token_count(n))));
        }
        if let Some((used, window)) = self.context {
            out.push_str(&format!(". {}", context_words(used, window, l)));
        }
        for (_, part) in gate_aria_parts(self.gates, l) {
            out.push_str(&format!(". {part}"));
        }
        out
    }

    fn add_to(&self, mut card: Stateful<Div>, lane_id: &str, l: Language, c: Colors) -> Stateful<Div> {
        if let Some(tool) = &self.tool {
            card = card.child(
                div().flex().child(
                    div().min_w_0().truncate().px_2().rounded_full().border_1().border_color(c.border).text_size(px(11.)).child(l.with("swarm.lane.tool", "name", tool)),
                ),
            );
        }
        if let Some((used, window)) = self.context {
            let part = (used as f32 / window.max(1) as f32).clamp(0., 1.);
            card = card
                .child(div().w_full().h(px(4.)).rounded_full().bg(c.hairline).child(div().w(relative(part)).h_full().rounded_full().bg(c.accent)))
                .child(div().text_size(px(11.)).text_color(c.subtle).child(context_words(used, window, l)));
        }
        let gates = gate_parts(self.gates, l);
        if !gates.is_empty() {
            let line = gates.into_iter().map(|(_, s)| s).collect::<Vec<_>>().join(" · ");
            let spoken = gate_aria_parts(self.gates, l).into_iter().map(|(_, s)| s).collect::<Vec<_>>().join(". ");
            card = card.child(
                div()
                    .id(ElementId::Name(format!("{lane_id}-gates").into()))
                    .role(Role::Status)
                    .aria_label(spoken)
                    .text_size(px(11.))
                    .text_color(c.subtle)
                    .child(line),
            );
        }
        card
    }
}

fn context_words(used: u64, window: u64, l: Language) -> SharedString {
    l.t("swarm.lane.context").replace("{used}", &format_token_count(used)).replace("{window}", &format_token_count(window)).into()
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
        HelperState::Done | HelperState::HandedOver => "swarm.state.completed",
        HelperState::Waiting => "swarm.state.waiting",
        HelperState::Stopped => "swarm.state.stopped",
        HelperState::Failed => "swarm.state.failed",
    }
}

/// Partitioned buckets for the Agents pane while keeping finished tasks in place during a swarm.
#[derive(Debug, Default)]
pub(crate) struct PartitionedHelpers<'a> {
    pub visible: Vec<&'a Helper>,
    pub queued_count: usize,
    pub settled: Vec<&'a Helper>,
    pub running_count: usize,
    pub completed_count: usize,
}

pub(crate) fn partition_helpers<'a>(
    helpers: &'a [Helper],
    records: &[HelperRecord],
    keep_finished: bool,
) -> PartitionedHelpers<'a> {
    let rec_of = |id: &str| records.iter().find(|r| r.id == id);
    let any_active = helpers.iter().any(|h| {
        let rec = rec_of(&h.id);
        !is_record_settled(rec) && matches!(h.state, HelperState::Running | HelperState::Waiting)
    });
    let hold_finished = keep_finished || any_active;
    let mut out = PartitionedHelpers::default();

    for h in helpers {
        let rec = rec_of(&h.id);
        let explicitly_settled = is_record_settled(rec);
        let in_review = is_record_in_review(rec);
        let completed = matches!(h.state, HelperState::Done | HelperState::HandedOver);
        let finished = completed || matches!(h.state, HelperState::Stopped | HelperState::Failed);

        if h.state == HelperState::Running && !explicitly_settled {
            out.running_count += 1;
            out.visible.push(h);
        } else if h.state == HelperState::Waiting && !explicitly_settled {
            out.queued_count += 1;
            out.visible.push(h);
        } else if hold_finished && !explicitly_settled && finished {
            if completed {
                out.completed_count += 1;
            }
            out.visible.push(h);
        } else if explicitly_settled {
            out.settled.push(h);
        } else if in_review {
            // Represented inside the Waiting for you section via AttentionHub.
        } else if rec.is_some_and(helper_is_read_only_done) || finished {
            out.settled.push(h);
        }
    }
    out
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
    /// Below `760 px` shows icon + number only so the single-row top bar never overflows.
    pub(in crate::shell) fn agents_button(&self, viewport_w: f32, l: Language, c: Colors, cx: &Context<Self>) -> Stateful<Div> {
        let waiting = self.attention.total_count();
        let count = waiting + self.current_helpers().len() + usize::from(self.open_turn().is_some());
        let label = l.with("swarm.pane.open", "count", &count.to_string());
        let compact = viewport_w < 760.;
        let active_color = if waiting > 0 { c.warning } else if self.swarm_ui.open { c.text } else { c.subtle };
        div()
            .id("agents-toggle")
            .role(Role::Button)
            .aria_label(label.clone())
            .tooltip(crate::icons::tooltip(label, c))
            .focusable()
            .tab_stop(true)
            .flex_none()
            .h(px(28.))
            .px_2()
            .rounded(px(7.))
            .border_1()
            .border_color(if waiting > 0 { c.warning } else if self.swarm_ui.open { c.border } else { c.hairline })
            .when(self.swarm_ui.open, |d| d.bg(c.raised))
            .flex()
            .items_center()
            .gap_1()
            .text_size(px(12.))
            .text_color(if waiting > 0 { c.warning } else { c.text })
            .whitespace_nowrap()
            .cursor_pointer()
            .hover(|s| s.bg(c.raised).border_color(c.border))
            .focus_visible(|s| s.border_color(c.accent).shadow(crate::icons::focus_ring(c.accent)))
            .child(crate::icons::icon(crate::icons::Icon::Agents, 15.0, active_color))
            .when(!compact, |d| d.child(l.t("swarm.pane.title")))
            .child(div().text_color(if waiting > 0 { c.warning } else { c.subtle }).child(count.to_string()))
            .on_click(cx.listener(|this, _, _, cx| {
                if this.swarm_ui.open {
                    this.swarm_ui.open = false;
                    this.invalidate_agents_pane();
                } else {
                    this.open_agents_pane(cx);
                }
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
                        .top(px(44.))
                        .bottom_0()
                        .right_0()
                        .w(px(pane_w.min(viewport_w)))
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
    #[allow(clippy::too_many_arguments)]
    pub(in crate::shell) fn agents_pane_content(
        &self,
        viewport_w: f32,
        l: Language,
        c: Colors,
        shell: &Entity<Shell>,
        keep_finished: bool,
        rings: &HashMap<String, Entity<RunningRingView>>,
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
            .h(px(44.))
            .flex()
            .items_center()
            .gap_1()
            .px_3()
            .border_b_1()
            .border_color(c.hairline)
            .child(div().flex_1().min_w_0().truncate().text_size(px(13.)).font_weight(gpui::FontWeight::SEMIBOLD).child(l.t("swarm.pane.title")))
            .child(crate::icons::icon_button("agents-wide-board", crate::icons::Icon::Board, l.t("attention.wide_view"), c).on_click(move |_, window, cx| {
                shell_board.update(cx, |this, cx| {
                    this.toggle_wide_board(window, cx);
                });
            }))
            .when(!narrow, |d| {
                let label = l.t(if self.swarm_ui.wide { "swarm.pane.narrow" } else { "swarm.pane.wide" });
                d.child(crate::icons::icon_button("agents-wide", crate::icons::Icon::Wider, label, c).on_click(move |_, _, cx| {
                    shell_wide.update(cx, |this, cx| {
                        this.swarm_ui.wide = !this.swarm_ui.wide;
                        this.invalidate_agents_pane();
                        cx.notify();
                    });
                }))
            })
            .child(crate::icons::icon_button("agents-close", crate::icons::Icon::X, l.t("swarm.pane.close"), c).on_click(move |_, _, cx| {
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
            self.agent_detail(h, l, c, shell, rings)
        } else {
            self.three_level_buckets(&helpers, l, c, shell, keep_finished, rings)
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

    fn helper_mark_element(
        &self,
        helper_id: &str,
        state: HelperState,
        c: Colors,
        rings: &HashMap<String, Entity<RunningRingView>>,
    ) -> AnyElement {
        if state == HelperState::Running
            && let Some(ring) = rings.get(helper_id)
        {
            ring.clone().into_any_element()
        } else {
            let dark = c.bg == Colors::new(true).bg;
            render_task_mark(TaskMark::from_helper_state(state), 16.0, 0, dark, c).into_any_element()
        }
    }

    /// 3-level layout per Spec 24 §2: Waiting for you -> Running (+ in-place finished) -> Settled (collapsed).
    fn three_level_buckets(
        &self,
        helpers: &[Helper],
        l: Language,
        c: Colors,
        shell: &Entity<Shell>,
        keep_finished: bool,
        rings: &HashMap<String, Entity<RunningRingView>>,
    ) -> Div {
        let now = now_epoch_ms();
        let waiting = self.attention.pending();
        let part = partition_helpers(helpers, &self.thread_helper_records, keep_finished);

        let mut out = div().flex().flex_col().gap_3();
        out = out.children(self.gate_strip(l, c));

        // Level 1: Waiting for you (amber header + count).
        if !waiting.is_empty() {
            let heading = l.with("attention.waiting", "count", &waiting.len().to_string());
            out = out
                .child(bucket_heading("agents-heading-waiting", heading, c.warning))
                .children(waiting.iter().map(|w| self.waiting_card(w, now, l, c, shell)));
        }

        // Leader row (when a turn is actively running).
        if let Some(turn) = self.open_turn() {
            let waits = turn.waits_for_person();
            let mark: AnyElement = match rings.get(LEADER_RING_KEY) {
                _ if waits => render_task_mark(TaskMark::NeedsOwner, 16.0, 0, c.bg == Colors::new(true).bg, c).into_any_element(),
                Some(ring) => ring.clone().into_any_element(),
                None => render_task_mark(TaskMark::Running, 16.0, 0, c.bg == Colors::new(true).bg, c).into_any_element(),
            };
            let facts = Facts {
                tokens: turn.tokens(),
                tool: turn.active_tool().map(plainly),
                context: turn.context_meter(),
                gates: turn.gates().counts(Some(ks_code_core::agent_gate::LEADER)),
            };
            out = out
                .child(bucket_heading("agents-heading-leader", l.t("swarm.pane.leader"), c.subtle))
                .child(self.lane("agent-lane-leader".into(), mark, self.model_name(&turn.model).to_string(), None, waits, turn.started_elapsed(), facts, l, c));
        }

        // Level 2: Running + finished tasks held in place during the swarm.
        if !part.visible.is_empty() {
            let heading = running_completed_heading(part.running_count, part.completed_count, l);
            out = out
                .child(bucket_heading("agents-heading-running", heading, c.subtle))
                .children(part.visible.iter().copied().map(|h| self.agent_card(h, false, now, l, c, shell, rings)));
            if part.queued_count > 0 {
                let queued_line = l.with("attention.queued", "count", &part.queued_count.to_string());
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
        if !part.settled.is_empty() {
            let expanded = self.swarm_ui.is_settled_expanded();
            let label = if expanded {
                l.with("attention.settled.hide", "count", &part.settled.len().to_string())
            } else {
                l.with("attention.settled.collapsed", "count", &part.settled.len().to_string())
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
                out = out.children(part.settled.iter().copied().map(|h| self.agent_card(h, true, now, l, c, shell, rings)));
            }
        }

        let others = self.other_lanes(l, c, shell);
        if !others.is_empty() {
            out = out.child(bucket_heading("agents-heading-others", l.t("swarm.lane.others"), c.subtle)).children(others);
        } else if waiting.is_empty() && part.visible.is_empty() && part.settled.is_empty() && self.open_turn().is_none() {
            out = out.child(div().text_size(px(13.)).text_color(c.muted).child(text!(l.t("swarm.pane.empty"))));
        }
        out
    }

    /// What the tool gate decided in the latest answer of the open chat.
    fn gate_strip(&self, l: Language, c: Colors) -> Option<Stateful<Div>> {
        let log = self.gate_logs.get(self.open.as_ref()?.id.as_str())?;
        let counts = log.counts(None);
        let parts = gate_parts(counts, l);
        if parts.is_empty() {
            return None;
        }
        let aria_parts = gate_aria_parts(counts, l);
        let said = aria_parts.iter().map(|(_, s)| s.as_str()).collect::<Vec<_>>().join(". ");
        let chips = parts.into_iter().zip(aria_parts).map(|((gate, text), (_, aria))| {
            let waits = gate == Gate::Waiting;
            div()
                .id(ElementId::Name(format!("agents-gate-{}", gate_id(gate)).into()))
                .role(Role::Status)
                .aria_label(aria)
                .px_2()
                .rounded_full()
                .border_1()
                .border_color(if waits { c.warning } else { c.border })
                .when(waits, |d| d.text_color(c.warning))
                .text_size(px(11.))
                .child(text)
        });
        let latest = log.latest().into_iter().take(4).enumerate().map(|(idx, row)| {
            let (key, sign) = gate_key(row.gate);
            let label = l.t(key);
            let what = plainly(row.what.lines().next().unwrap_or_default());
            div()
                .id(ElementId::Name(format!("agents-gate-row-{idx}").into()))
                .role(Role::Status)
                .aria_label(format!("{label}: {what}"))
                .truncate()
                .text_size(px(11.))
                .text_color(c.subtle)
                .child(format!("{sign}{label} · {what}"))
        });
        Some(
            div()
                .id("agents-gates")
                .role(Role::Group)
                .aria_label(format!("{}. {said}", l.t("swarm.gate.title")))
                .flex()
                .flex_col()
                .gap_1()
                .pb_2()
                .border_b_1()
                .border_color(c.hairline)
                .child(div().text_size(px(11.)).text_color(c.subtle).child(l.t("swarm.gate.title")))
                .child(div().flex().flex_wrap().gap_1().children(chips))
                .children(latest),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn lane(
        &self,
        id: SharedString,
        mark: AnyElement,
        name: String,
        under: Option<String>,
        waits: bool,
        elapsed: Duration,
        facts: Facts,
        l: Language,
        c: Colors,
    ) -> Stateful<Div> {
        let state = l.t(if waits { "swarm.lane.waiting_you" } else { "swarm.state.working" });
        let clock = format_clock(elapsed.as_millis() as u64);
        let line = match &under {
            Some(under) => format!("{under} · {state}"),
            None => state.to_string(),
        };
        let aria = format!("{name}. {line}. {clock}{}", facts.said(l));
        let lane_id = id.clone();
        let card = div()
            .id(ElementId::Name(id))
            .role(Role::Group)
            .aria_label(aria)
            .p_2()
            .rounded(px(8.))
            .border_1()
            .border_color(if waits { c.warning } else { c.hairline })
            .bg(c.raised)
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(mark)
                    .child(div().flex_1().min_w_0().truncate().font_weight(gpui::FontWeight::MEDIUM).text_size(px(13.)).child(name))
                    .child(div().flex_none().text_size(px(12.)).child(clock)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(11.))
                    .text_color(c.subtle)
                    .child(div().flex_1().min_w_0().child(line))
                    .children(facts.tokens.map(|n| div().flex_none().child(l.with("swarm.lane.tokens", "n", &format_token_count(n))))),
            );
        facts.add_to(card, lane_id.as_ref(), l, c)
    }

    /// One lane for every other chat that is being answered; a click opens it.
    fn other_lanes(&self, l: Language, c: Colors, shell: &Entity<Shell>) -> Vec<Stateful<Div>> {
        let open = self.open.as_ref().map(|t| t.id.0.as_str());
        let mut others: Vec<_> = self.running.iter().filter(|(id, _)| open != Some(id.as_str())).collect();
        others.sort_by(|a, b| a.0.cmp(b.0));
        others
            .into_iter()
            .map(|(thread, running)| {
                let turn = &running.turn;
                let waits = turn.waits_for_person();
                let title = self.ledger.thread(&ThreadId(thread.clone())).ok().flatten().map(|t| plainly(&t.title)).filter(|t| !t.is_empty());
                let title = title.unwrap_or_else(|| l.t("pill.untitled").to_string());
                let helpers = turn.helpers().iter().filter(|h| h.state == HelperState::Running).count();
                let mut under = self.model_name(&turn.model).to_string();
                if helpers > 0 {
                    under = format!("{under} · {}", l.with("swarm.lane.helpers", "n", &helpers.to_string()));
                }
                let mark_state = if waits { TaskMark::NeedsOwner } else { TaskMark::Running };
                let mark = render_task_mark(mark_state, 16.0, 0, c.bg == Colors::new(true).bg, c).into_any_element();
                let facts = Facts { tokens: turn.tokens(), tool: turn.active_tool().map(plainly), context: turn.context_meter(), gates: GateCounts::default() };
                let (shell, id) = (shell.clone(), thread.clone());
                self.lane(format!("agent-lane-chat-{thread}").into(), mark, title, Some(under), waits, turn.started_elapsed(), facts, l, c)
                    .role(Role::Button)
                    .focusable()
                    .tab_stop(true)
                    .cursor_pointer()
                    .focus_visible(|s| s.border_color(c.accent))
                    .on_click(move |_, window, cx| {
                        shell.update(cx, |this, cx| this.show(&ThreadId(id.clone()), window, cx));
                    })
            })
            .collect()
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
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(render_task_mark(TaskMark::NeedsOwner, 16.0, 0, c.bg == Colors::new(true).bg, c))
                    .child(div().flex_1().min_w_0().text_size(px(13.)).font_weight(gpui::FontWeight::MEDIUM).child(sentence)),
            )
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

    #[allow(clippy::too_many_arguments)]
    fn agent_card(
        &self,
        h: &Helper,
        is_settled: bool,
        now_ms: u64,
        l: Language,
        c: Colors,
        shell: &Entity<Shell>,
        rings: &HashMap<String, Entity<RunningRingView>>,
    ) -> Stateful<Div> {
        let hid = h.id.clone();
        let hid_select = hid.clone();
        let title = plainly(&h.title);
        let state_word = l.t(helper_state_key(h.state));
        let mark_el = self.helper_mark_element(&h.id, h.state, c, rings);
        let model_name = self.model_name(&h.model);
        let clock = clock_ms(h.state, h.started_at_ms, h.ended_at_ms, now_ms).map(format_clock);
        let facts = Facts {
            tokens: h.usage.map(|u| u.billable_tokens()),
            tool: h.tool.clone().filter(|_| h.state == HelperState::Running),
            context: h.context,
            gates: self.open.as_ref().and_then(|t| self.gate_logs.get(t.id.as_str())).map(|g| g.counts(Some(&h.id))).unwrap_or_default(),
        };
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
            .aria_label(format!("{title}. {state_word}{}{}", clock.as_ref().map(|t| format!(". {t}")).unwrap_or_default(), facts.said(l)))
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
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(mark_el)
                            .child(div().flex_1().min_w_0().truncate().text_size(px(13.)).font_weight(gpui::FontWeight::MEDIUM).child(format!("{} {title}", h.id))),
                    )
                    .children(clock.map(|t| div().flex_none().text_size(px(12.)).child(t))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(11.))
                    .text_color(c.subtle)
                    .child(div().flex_1().min_w_0().child(format!("{model_name} · {state_word}")))
                    .children(facts.tokens.map(|n| div().flex_none().child(l.with("swarm.lane.tokens", "n", &format_token_count(n))))),
            )
            // The tool has its own line; this is what a helper last wrote.
            .when(!action.trim().is_empty() && Some(&action) != facts.tool.as_ref(), |d| d.child(div().truncate().text_size(px(11.)).text_color(c.subtle).child(action)))
            .children(steps_bar)
            .children(stats_summary.map(|s| div().text_size(px(11.)).text_color(c.subtle).child(s)));
        card = facts.add_to(card, &format!("agent-card-{}", hid), l, c);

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

    fn agent_detail(
        &self,
        h: &Helper,
        l: Language,
        c: Colors,
        shell: &Entity<Shell>,
        rings: &HashMap<String, Entity<RunningRingView>>,
    ) -> Div {
        let hid_stop = h.id.clone();
        let hid_tell = h.id.clone();
        let hid_restart = h.id.clone();
        let hid_diff = h.id.clone();
        let hid_back_task = h.id.clone();
        let model_restart = h.model.clone();
        let state_word = l.t(helper_state_key(h.state));
        let mark_el = self.helper_mark_element(&h.id, h.state, c, rings);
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
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(mark_el)
                    .child(div().flex_1().min_w_0().font_weight(gpui::FontWeight::MEDIUM).child(format!("{} {}", h.id, plainly(&h.title)))),
            )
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

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_helper(id: &str, state: HelperState) -> Helper {
        Helper {
            id: id.into(),
            title: format!("Task {id}"),
            task: String::new(),
            model: ModelRef::new("claude", "sonnet"),
            state,
            reset_at: None,
            handed_over_to: None,
            branch: None,
            base: None,
            head_sha: None,
            files: String::new(),
            applied: false,
            steps: Vec::new(),
            usage: None,
            tool: None,
            context: None,
            current_action: String::new(),
            started_at_ms: 0,
            ended_at_ms: None,
            report: String::new(),
            changed_stats: Vec::new(),
            redirects: Vec::new(),
            is_swarm: true,
        }
    }

    #[test]
    fn task_mark_maps_all_states_and_respects_reduced_motion() {
        assert_eq!(TaskMark::from_helper_state(HelperState::Running), TaskMark::Running);
        assert_eq!(TaskMark::from_helper_state(HelperState::Waiting), TaskMark::Waiting);
        assert_eq!(TaskMark::from_helper_state(HelperState::Done), TaskMark::Completed);
        assert_eq!(TaskMark::from_helper_state(HelperState::HandedOver), TaskMark::Completed);
        assert_eq!(TaskMark::from_helper_state(HelperState::Failed), TaskMark::Failed);
        assert_eq!(TaskMark::from_helper_state(HelperState::Stopped), TaskMark::Stopped);

        assert_eq!(helper_state_key(HelperState::Done), "swarm.state.completed");
        assert_eq!(helper_state_key(HelperState::HandedOver), "swarm.state.completed");
        assert_eq!(Language::English.t("swarm.state.completed").as_ref(), "Completed");
        assert_eq!(Language::Hindi.t("swarm.state.completed").as_ref(), "पूरा हुआ");

        assert!(TaskMark::Running.animates(false));
        assert!(!TaskMark::Running.animates(true));
        for mark in [TaskMark::Waiting, TaskMark::Completed, TaskMark::Failed, TaskMark::Stopped, TaskMark::NeedsOwner] {
            assert!(!mark.animates(false));
            assert!(!mark.animates(true));
        }
        assert_eq!(crate::wide_view::ring_step_from_phase(0.5, true), 0);
        assert_eq!(crate::wide_view::ring_step_from_phase(f32::NAN, false), 0);
        assert_eq!(crate::wide_view::ring_step_from_phase(0.25, false), 3);
    }

    #[test]
    fn finished_tasks_stay_in_place_while_swarm_is_active_and_heading_counts_match() {
        let helpers = vec![
            sample_helper("h1", HelperState::Done),
            sample_helper("h2", HelperState::Running),
            sample_helper("h3", HelperState::Done),
            sample_helper("h4", HelperState::Running),
            sample_helper("h5", HelperState::Running),
        ];
        let part = partition_helpers(&helpers, &[], false);
        assert_eq!(part.visible.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(), vec!["h1", "h2", "h3", "h4", "h5"]);
        assert!(part.settled.is_empty());
        assert_eq!(part.running_count, 3);
        assert_eq!(part.completed_count, 2);

        let en = running_completed_heading(part.running_count, part.completed_count, Language::English);
        assert_eq!(en.as_ref(), "Running 3 · Completed 2");
        let hi = running_completed_heading(part.running_count, part.completed_count, Language::Hindi);
        assert_eq!(hi.as_ref(), "चल रहे हैं 3 · पूरे हुए 2");

        // All finished: still held in place if `keep_finished` is true (until user sends next message),
        // and folded away into `settled` once `keep_finished` is false.
        let all_done = vec![
            sample_helper("h1", HelperState::Done),
            sample_helper("h2", HelperState::Done),
            sample_helper("h3", HelperState::Done),
            sample_helper("h4", HelperState::Done),
            sample_helper("h5", HelperState::Done),
        ];
        let held = partition_helpers(&all_done, &[], true);
        assert_eq!(held.visible.len(), 5);
        assert!(held.settled.is_empty());
        assert_eq!(held.running_count, 0);
        assert_eq!(held.completed_count, 5);

        let folded = partition_helpers(&all_done, &[], false);
        assert!(folded.visible.is_empty());
        assert_eq!(folded.settled.len(), 5);
    }

    #[test]
    fn an_agent_that_ends_while_its_clock_runs_stops_at_its_end() {
        assert_eq!(clock_ms(HelperState::Running, 1_000, None, 5_000), Some(4_000));
        assert_eq!(clock_ms(HelperState::Done, 1_000, Some(6_000), 90_000), Some(5_000));
        assert_eq!(clock_ms(HelperState::Failed, 1_000, Some(6_000), 120_000), Some(5_000));
        // Nothing is made up: no end said, or no start known.
        assert_eq!(clock_ms(HelperState::Stopped, 1_000, None, 90_000), None);
        assert_eq!(clock_ms(HelperState::Running, 0, None, 90_000), None);
        assert_eq!((format_clock(4_000), format_clock(134_000), format_clock(3_725_000)), ("0:04".into(), "2:14".into(), "1:02:05".into()));
    }

    #[test]
    fn the_strip_says_only_what_happened() {
        assert!(gate_parts(GateCounts::default(), Language::English).is_empty());
        let counts = GateCounts { auto_allowed: 6, denied: 1, ..Default::default() };
        let said: Vec<String> = gate_parts(counts, Language::English).into_iter().map(|(_, s)| s).collect();
        assert_eq!(said, ["✓ auto-allowed 6", "✕ denied 1"]);
        assert_eq!(gate_parts(GateCounts { waiting: 2, ..Default::default() }, Language::Hindi)[0].1, "! आपकी प्रतीक्षा 2");
        let aria_en: Vec<String> = gate_aria_parts(GateCounts { auto_allowed: 6, user_approved: 1, waiting: 2, denied: 3 }, Language::English)
            .into_iter()
            .map(|(_, s)| s)
            .collect();
        assert_eq!(aria_en, ["auto-allowed 6", "user-approved 1", "waiting for you 2", "denied 3"]);
        for label in &aria_en {
            assert!(!label.contains(['✓', '!', '✕']), "{label}");
        }
        let aria_hi = gate_aria_parts(GateCounts { waiting: 2, denied: 1, ..Default::default() }, Language::Hindi);
        assert_eq!(aria_hi[0].1, "आपकी प्रतीक्षा 2");
        assert_eq!(aria_hi[1].1, "मना की गई 1");
        let facts = Facts { gates: GateCounts { auto_allowed: 2, waiting: 1, denied: 1, ..Default::default() }, ..Default::default() };
        let spoken = facts.said(Language::English);
        assert!(!spoken.contains(['✓', '!', '✕']), "{spoken}");
        assert!(spoken.contains("auto-allowed 2") && spoken.contains("waiting for you 1") && spoken.contains("denied 1"), "{spoken}");
    }

    #[test]
    fn running_only_heading_keeps_existing_format() {
        assert_eq!(running_completed_heading(3, 0, Language::English).as_ref(), "Running (3)");
        assert_eq!(running_completed_heading(3, 0, Language::Hindi).as_ref(), "चल रहे हैं (3)");
    }

    #[test]
    fn file_modifying_finished_helper_stays_completed_in_place_during_swarm() {
        let mut r_review = sample_helper("w1", HelperState::Done);
        r_review.branch = Some("karya/w1".into());
        let mut rec = HelperRecord {
            id: "w1".into(),
            title: "Edited file".into(),
            task: "edit".into(),
            model: ModelRef::new("fake", "wide"),
            steps: Vec::new(),
            last_report: String::new(),
            base: None,
            branch: Some("karya/w1".into()),
            head_sha: None,
            state: HelperRecordState::Done,
            may_change: true,
            applied: false,
            review_state: Some("review".into()),
            second_look: None,
            settled_at_ms: None,
            settled_took_changes: None,
            needs_review: Some(true),
            work_folder: None,
            check_folder: None,
        };
        let running = sample_helper("w2", HelperState::Running);
        let helpers = vec![r_review, running];

        // While swarm is active (`hold_finished`), the file-changing helper stays green in place!
        let part = partition_helpers(&helpers, &[rec.clone()], false);
        assert_eq!(part.running_count, 1);
        assert_eq!(part.completed_count, 1);
        assert_eq!(part.visible.len(), 2);
        assert_eq!(
            running_completed_heading(part.running_count, part.completed_count, Language::English).as_ref(),
            "Running 1 · Completed 1"
        );

        // Once explicitly settled, it moves to settled.
        rec.review_state = Some("settled".into());
        rec.needs_review = Some(false);
        let settled = partition_helpers(&helpers, &[rec], false);
        assert_eq!(settled.completed_count, 0);
        assert_eq!(settled.settled.len(), 1);
    }
}
