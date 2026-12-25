//! Standalone "Tasks in order" view (`Spec 29 §2`).
//!
//! Renders an ordered [`TaskChain`] in both Light and Dark themes using [`crate::theme::Colors`]
//! and real [`Field`] inputs. Keeps `shell.rs` untouched until wiring time, communicating via
//! [`ChainViewEvent`].
//!
//! Suggested `lang/{en,hi}.json` keys for `shell.rs` wiring:
//! - `chain.title` — "Tasks in order" / "क्रम में कार्य"
//! - `chain.start` — "Start" / "शुरू करें"
//! - `chain.go_on` — "Go on" / "आगे बढ़ें"
//! - `chain.stop` — "Stop" / "रोकें"
//! - `chain.close` — "Close" / "बंद करें"
//! - `chain.open_review` — "Open Review" / "समीक्षा खोलें"
//! - `chain.check_command` — "Check command for this list" / "इस सूची का जाँच आदेश"
//! - `chain.go_on_without_check` — "Go on without a check" / "जाँच के बिना आगे बढ़ें"
//! - `chain.add_task` — "Add task" / "कार्य जोड़ें"
//! - `chain.state.idle`, `chain.state.running`, `chain.state.paused`,
//!   `chain.state.review_ready`, `chain.state.done`
//! - `chain.pause.open_question`, `chain.pause.model_limit`, `chain.pause.stopped`,
//!   `chain.pause.restarted`, `chain.pause.check_failed`, `chain.pause.no_check`

use gpui::{
    AppContext, Context, Div, Entity, EventEmitter, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Render, Role, SharedString, Stateful, StatefulInteractiveElement, Styled,
    Subscription, Window, div, px,
};
use ks_code_core::chain::{ChainState, ChainStep, ChainStepState, PauseReason, TaskChain};
use ks_code_core::ledger::ModelRef;

use crate::field::{Field, FieldEvent};
use crate::strings::Language;
use crate::theme::{BODY_LINE, COMPACT_LINE, Colors};

fn tr(lang: Language, en: &'static str, hi: &'static str) -> SharedString {
    match lang {
        Language::Hindi => SharedString::new_static(hi),
        Language::English => SharedString::new_static(en),
    }
}

fn chain_state_label(lang: Language, state: &ChainState) -> SharedString {
    match state {
        ChainState::Idle => tr(lang, "Idle", "तैयार"),
        ChainState::Running => tr(lang, "Running", "चल रहा है"),
        ChainState::Paused(_) => tr(lang, "Paused", "रुका हुआ"),
        ChainState::ReviewReady => tr(lang, "Ready for review", "समीक्षा के लिए तैयार"),
        ChainState::Done => tr(lang, "Done", "पूरा हुआ"),
    }
}

fn step_state_label(lang: Language, state: ChainStepState) -> SharedString {
    match state {
        ChainStepState::Pending => tr(lang, "Pending", "बाक़ी"),
        ChainStepState::Running => tr(lang, "Running", "चल रहा है"),
        ChainStepState::Checking => tr(lang, "Checking", "जाँच हो रही है"),
        ChainStepState::Done => tr(lang, "Done", "पूरा"),
        ChainStepState::Failed => tr(lang, "Failed", "विफल"),
        ChainStepState::Paused => tr(lang, "Paused", "रुका"),
    }
}

fn pause_reason_text(lang: Language, reason: &PauseReason) -> SharedString {
    match reason {
        PauseReason::OpenQuestion => tr(
            lang,
            "Paused: the agent has an open question. Answer it, then press Go on.",
            "रुका हुआ: एजेंट का एक खुला सवाल है। उसका जवाब देकर आगे बढ़ें।",
        ),
        PauseReason::ModelLimit => tr(
            lang,
            "Paused: the model hit its limit. Wait or switch models, then press Go on.",
            "रुका हुआ: मॉडल की सीमा पूरी हुई। प्रतीक्षा करें या मॉडल बदलें, फिर आगे बढ़ें।",
        ),
        PauseReason::Stopped => tr(
            lang,
            "Paused: stopped by you. Press Go on when ready.",
            "रुका हुआ: आपके द्वारा रोका गया। तैयार होने पर आगे बढ़ें।",
        ),
        PauseReason::Restarted => tr(
            lang,
            "Paused after restart. Press Go on to continue.",
            "दोबारा खुलने के बाद रुका हुआ। जारी रखने के लिए आगे बढ़ें।",
        ),
        PauseReason::NoCheckPause => tr(
            lang,
            "Paused for a quick look (no check command set). Press Go on to start the next task.",
            "एक नज़र के लिए रुका (कोई जाँच आदेश नहीं)। अगला कार्य शुरू करने के लिए आगे बढ़ें।",
        ),
        PauseReason::CheckFailed(detail) => {
            let prefix = match lang {
                Language::Hindi => "जाँच फिर विफल रही (एक दोबारा कोशिश के बाद): ",
                Language::English => "Check failed after retrying once: ",
            };
            let trimmed = detail.trim();
            if trimmed.is_empty() {
                SharedString::from(prefix.trim_end_matches(": ").to_owned())
            } else {
                SharedString::from(format!("{prefix}{trimmed}"))
            }
        }
    }
}

/// Events emitted by [`ChainView`] for `Shell` to persist or execute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChainViewEvent {
    Start(String),
    GoOn(String),
    Stop(String),
    OpenReview(String),
    Save(TaskChain),
    Close,
}

/// Standalone GPUI view for editing, ordering, starting, and tracking a [`TaskChain`].
pub struct ChainView {
    chain: TaskChain,
    models: Vec<(String, String)>,
    selected_model: usize,
    dark: bool,
    language: Language,
    check_cmd_field: Entity<Field>,
    new_step_text_field: Entity<Field>,
    new_step_check_field: Entity<Field>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ChainViewEvent> for ChainView {}

impl ChainView {
    pub fn new(
        chain: TaskChain,
        models: Vec<(String, String)>,
        language: Language,
        dark: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial_check = chain.check_command.clone().unwrap_or_default();
        let check_cmd_field = cx.new(|cx| {
            let mut field = Field::new("chain-check-cmd", 1, cx);
            field.set(&initial_check, cx);
            field.set_words(
                tr(language, "Check command for this list", "इस सूची का जाँच आदेश"),
                tr(language, "e.g. npm test or cargo test", "जैसे npm test या cargo test"),
                cx,
            );
            field
        });
        let new_step_text_field = cx.new(|cx| {
            let mut field = Field::new("chain-new-step-text", 3, cx);
            field.set_words(
                tr(language, "New task", "नया कार्य"),
                tr(language, "Describe the next task in order…", "क्रम में अगला कार्य लिखें…"),
                cx,
            );
            field
        });
        let new_step_check_field = cx.new(|cx| {
            let mut field = Field::new("chain-new-step-check", 1, cx);
            field.set_words(
                tr(language, "Optional check command for this task", "इस कार्य का वैकल्पिक जाँच आदेश"),
                tr(language, "Optional check override (e.g. cargo test -p core)", "वैकल्पिक जाँच आदेश"),
                cx,
            );
            field
        });

        let sub_check = cx.subscribe(&check_cmd_field, |this, field, event: &FieldEvent, cx| {
            if matches!(event, FieldEvent::Changed | FieldEvent::Submit) {
                let raw = field.read(cx).text().trim().to_owned();
                let next = if raw.is_empty() { None } else { Some(raw) };
                if this.chain.check_command != next {
                    this.chain.check_command = next;
                    cx.emit(ChainViewEvent::Save(this.chain.clone()));
                    cx.notify();
                }
            }
        });
        let sub_text = cx.subscribe(&new_step_text_field, |this, _, event: &FieldEvent, cx| {
            if matches!(event, FieldEvent::Submit) {
                this.add_step_from_fields(cx);
            }
        });
        let sub_step_check = cx.subscribe(&new_step_check_field, |this, _, event: &FieldEvent, cx| {
            if matches!(event, FieldEvent::Submit) {
                this.add_step_from_fields(cx);
            }
        });

        Self {
            chain,
            models,
            selected_model: 0,
            dark,
            language,
            check_cmd_field,
            new_step_text_field,
            new_step_check_field,
            _subscriptions: vec![sub_check, sub_text, sub_step_check],
        }
    }

    pub fn chain(&self) -> &TaskChain {
        &self.chain
    }

    pub fn set_chain(&mut self, chain: TaskChain, cx: &mut Context<Self>) {
        let check = chain.check_command.clone().unwrap_or_default();
        self.chain = chain;
        self.check_cmd_field.update(cx, |f, cx| f.set(&check, cx));
        cx.notify();
    }

    pub fn set_dark(&mut self, dark: bool, cx: &mut Context<Self>) {
        self.dark = dark;
        cx.notify();
    }

    pub fn set_language(&mut self, language: Language, cx: &mut Context<Self>) {
        self.language = language;
        self.check_cmd_field.update(cx, |f, cx| {
            f.set_words(
                tr(language, "Check command for this list", "इस सूची का जाँच आदेश"),
                tr(language, "e.g. npm test or cargo test", "जैसे npm test या cargo test"),
                cx,
            );
        });
        self.new_step_text_field.update(cx, |f, cx| {
            f.set_words(
                tr(language, "New task", "नया कार्य"),
                tr(language, "Describe the next task in order…", "क्रम में अगला कार्य लिखें…"),
                cx,
            );
        });
        self.new_step_check_field.update(cx, |f, cx| {
            f.set_words(
                tr(language, "Optional check command for this task", "इस कार्य का वैकल्पिक जाँच आदेश"),
                tr(language, "Optional check override (e.g. cargo test -p core)", "वैकल्पिक जाँच आदेश"),
                cx,
            );
        });
        cx.notify();
    }

    pub fn set_models(&mut self, models: Vec<(String, String)>, cx: &mut Context<Self>) {
        self.models = models;
        if self.selected_model >= self.models.len() {
            self.selected_model = 0;
        }
        cx.notify();
    }

    fn current_model(&self) -> ModelRef {
        if let Some((id, label)) = self.models.get(self.selected_model) {
            if let Some(parsed) = crate::project_form_view::parse_model_ref_id(id) {
                parsed
            } else {
                ModelRef::new(id, label)
            }
        } else {
            ModelRef::new("default", "default")
        }
    }

    fn model_label(&self, model: &ModelRef) -> SharedString {
        let id = crate::project_form_view::model_ref_id(model);
        if let Some((_, label)) = self.models.iter().find(|(mid, _)| mid == &id) {
            return SharedString::from(label.clone());
        }
        // Backward compatibility for steps saved before model_ref_id parsing was fixed.
        if let Some(parsed) = crate::project_form_view::parse_model_ref_id(&model.provider) {
            let pid = crate::project_form_view::model_ref_id(&parsed);
            if let Some((_, label)) = self.models.iter().find(|(mid, _)| mid == &pid) {
                return SharedString::from(label.clone());
            }
        }
        SharedString::from(model.model.clone())
    }

    fn next_step_id(&self) -> String {
        let mut n = self.chain.steps.len() + 1;
        while self.chain.steps.iter().any(|s| s.id == format!("step-{n}")) {
            n += 1;
        }
        format!("step-{n}")
    }

    pub fn add_step_from_fields(&mut self, cx: &mut Context<Self>) {
        let text = self.new_step_text_field.read(cx).text().trim().to_owned();
        if text.is_empty() {
            return;
        }
        let check_raw = self.new_step_check_field.read(cx).text().trim().to_owned();
        let check_command = if check_raw.is_empty() {
            None
        } else {
            Some(check_raw)
        };
        let step = ChainStep {
            id: self.next_step_id(),
            text,
            model: self.current_model(),
            check_command,
            state: ChainStepState::Pending,
            helper_id: None,
            branch: None,
            head_sha: None,
            retried_check: false,
            last_error: None,
        };
        self.chain.steps.push(step);
        self.new_step_text_field.update(cx, |f, cx| f.set("", cx));
        self.new_step_check_field.update(cx, |f, cx| f.set("", cx));
        cx.emit(ChainViewEvent::Save(self.chain.clone()));
        cx.notify();
    }

    fn move_step(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if from >= self.chain.steps.len() || to >= self.chain.steps.len() || from == to {
            return;
        }
        let item = self.chain.steps.remove(from);
        self.chain.steps.insert(to, item);
        self.chain.active_index = self.chain.active_index.map(|idx| {
            if idx == from {
                to
            } else if from < idx && idx <= to {
                idx - 1
            } else if to <= idx && idx < from {
                idx + 1
            } else {
                idx
            }
        });
        cx.emit(ChainViewEvent::Save(self.chain.clone()));
        cx.notify();
    }

    fn remove_step(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.chain.steps.len() {
            return;
        }
        self.chain.steps.remove(index);
        self.chain.active_index = match self.chain.active_index {
            Some(_) if self.chain.steps.is_empty() => None,
            Some(idx) if index < idx => Some(idx - 1),
            Some(idx) if idx >= self.chain.steps.len() => Some(self.chain.steps.len() - 1),
            other => other,
        };
        cx.emit(ChainViewEvent::Save(self.chain.clone()));
        cx.notify();
    }

    fn toggle_go_on_without_check(&mut self, cx: &mut Context<Self>) {
        self.chain.go_on_without_check = !self.chain.go_on_without_check;
        cx.emit(ChainViewEvent::Save(self.chain.clone()));
        cx.notify();
    }

    fn render_header(&self, c: Colors, cx: &Context<Self>) -> impl IntoElement {
        let lang = self.language;
        let state_badge = chain_state_label(lang, &self.chain.state);
        let (badge_bg, badge_fg, badge_border) = match &self.chain.state {
            ChainState::Running => (c.accent, c.on_accent, c.accent),
            ChainState::Paused(_) => (c.raised, c.warning, c.warning),
            ChainState::ReviewReady => (c.accent, c.on_accent, c.accent),
            ChainState::Idle | ChainState::Done => (c.raised, c.subtle, c.border),
        };
        let can_start = matches!(self.chain.state, ChainState::Idle) && !self.chain.steps.is_empty();
        let can_go_on = matches!(self.chain.state, ChainState::Paused(_));
        let can_stop = matches!(self.chain.state, ChainState::Running);
        let chain_id = self.chain.id.clone();

        let mut actions = div().flex().items_center().gap_2();
        if can_start {
            let id = chain_id.clone();
            actions = actions.child(
                button_primary("chain-start-btn", tr(lang, "Start", "शुरू करें"), c).on_click(
                    cx.listener(move |_, _, _, cx| {
                        cx.emit(ChainViewEvent::Start(id.clone()));
                    }),
                ),
            );
        }
        if can_go_on {
            let id = chain_id.clone();
            actions = actions.child(
                button_primary("chain-go-on-btn", tr(lang, "Go on", "आगे बढ़ें"), c).on_click(
                    cx.listener(move |_, _, _, cx| {
                        cx.emit(ChainViewEvent::GoOn(id.clone()));
                    }),
                ),
            );
        }
        if can_stop {
            let id = chain_id.clone();
            actions = actions.child(
                button_secondary("chain-stop-btn", tr(lang, "Stop", "रोकें"), c).on_click(
                    cx.listener(move |_, _, _, cx| {
                        cx.emit(ChainViewEvent::Stop(id.clone()));
                    }),
                ),
            );
        }
        actions = actions.child(
            button_secondary("chain-close-btn", tr(lang, "Close", "बंद करें"), c).on_click(
                cx.listener(|_, _, _, cx| {
                    cx.emit(ChainViewEvent::Close);
                }),
            ),
        );

        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_3()
            .pb_3()
            .border_b_1()
            .border_color(c.hairline)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(20.0))
                            .line_height(px(20.0 * COMPACT_LINE))
                            .font_weight(FontWeight::BOLD)
                            .text_color(c.text)
                            .child(SharedString::from(self.chain.title.clone())),
                    )
                    .child(
                        div()
                            .id("chain-state-badge")
                            .role(Role::Status)
                            .px_2p5()
                            .py_1()
                            .rounded_md()
                            .border_1()
                            .border_color(badge_border)
                            .bg(badge_bg)
                            .text_size(px(12.0))
                            .line_height(px(12.0 * COMPACT_LINE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(badge_fg)
                            .child(state_badge),
                    ),
            )
            .child(actions)
    }

    fn render_status_banner(&self, c: Colors, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let lang = self.language;
        match &self.chain.state {
            ChainState::ReviewReady => {
                let id = self.chain.id.clone();
                let summary = self.chain.review_summary.clone().unwrap_or_default();
                let note = tr(
                    lang,
                    "All tasks finished. Nothing was applied automatically — review every change together in one Review row.",
                    "सभी कार्य पूरे हुए। कुछ भी अपने आप लागू नहीं हुआ — सभी बदलाव एक ही समीक्षा पंक्ति में देखें।",
                );
                let mut banner = div()
                    .id("chain-review-banner")
                    .role(Role::Status)
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .p_3()
                    .rounded_xl()
                    .border_1()
                    .border_color(c.accent)
                    .bg(c.surface)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .line_height(px(14.0 * COMPACT_LINE))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.accent)
                                    .child(tr(lang, "Ready for review", "समीक्षा के लिए तैयार")),
                            )
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .line_height(px(13.0 * BODY_LINE))
                                    .text_color(c.text)
                                    .child(note),
                            ),
                    )
                    .child(
                        button_primary(
                            "chain-open-review-btn",
                            tr(lang, "Open Review", "समीक्षा खोलें"),
                            c,
                        )
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(ChainViewEvent::OpenReview(id.clone()));
                        })),
                    );
                if !summary.is_empty() {
                    banner = banner.child(
                        div()
                            .w_full()
                            .pt_2()
                            .border_t_1()
                            .border_color(c.hairline)
                            .text_size(px(12.0))
                            .line_height(px(12.0 * BODY_LINE))
                            .text_color(c.subtle)
                            .child(SharedString::from(summary)),
                    );
                }
                Some(banner)
            }
            ChainState::Paused(reason) => {
                let id = self.chain.id.clone();
                let msg = pause_reason_text(lang, reason);
                Some(
                    div()
                        .id("chain-pause-banner")
                        .role(Role::Status)
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .p_3()
                        .rounded_xl()
                        .border_1()
                        .border_color(c.warning)
                        .bg(c.surface)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(13.0))
                                .line_height(px(13.0 * BODY_LINE))
                                .text_color(c.text)
                                .child(msg),
                        )
                        .child(
                            button_primary(
                                "chain-banner-go-on-btn",
                                tr(lang, "Go on", "आगे बढ़ें"),
                                c,
                            )
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(ChainViewEvent::GoOn(id.clone()));
                            })),
                        ),
                )
            }
            _ => None,
        }
    }

    fn render_settings(&self, c: Colors, cx: &Context<Self>) -> impl IntoElement {
        let lang = self.language;
        let toggle_on = self.chain.go_on_without_check;
        let toggle_text = tr(
            lang,
            "Go on without a check",
            "जाँच के बिना आगे बढ़ें",
        );
        div()
            .p_3()
            .rounded_xl()
            .border_1()
            .border_color(c.hairline)
            .bg(c.surface)
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .flex_1()
                    .min_w(px(220.0))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(12.0))
                            .line_height(px(12.0 * COMPACT_LINE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.subtle)
                            .child(tr(
                                lang,
                                "Check command for this list",
                                "इस सूची का जाँच आदेश",
                            )),
                    )
                    .child(
                        div()
                            .px_2p5()
                            .py_1p5()
                            .rounded_lg()
                            .border_1()
                            .border_color(c.border)
                            .bg(c.bg)
                            .text_color(c.text)
                            .child(self.check_cmd_field.clone()),
                    ),
            )
            .child(
                div()
                    .id("chain-go-on-without-check")
                    .role(Role::Switch)
                    .aria_label(toggle_text.clone())
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded_lg()
                    .border_1()
                    .border_color(if toggle_on { c.accent } else { c.border })
                    .bg(if toggle_on { c.raised } else { c.bg })
                    .text_size(px(13.0))
                    .line_height(px(13.0 * COMPACT_LINE))
                    .text_color(if toggle_on { c.accent } else { c.text })
                    .cursor_pointer()
                    .hover(|s| s.bg(c.raised))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_go_on_without_check(cx);
                    }))
                    .child(
                        div()
                            .w(px(14.0))
                            .h(px(14.0))
                            .rounded_sm()
                            .border_1()
                            .border_color(if toggle_on { c.accent } else { c.border })
                            .bg(if toggle_on { c.accent } else { c.surface }),
                    )
                    .child(toggle_text),
            )
    }

    fn render_steps(&self, c: Colors, cx: &Context<Self>) -> impl IntoElement {
        let lang = self.language;
        if self.chain.steps.is_empty() {
            return div()
                .id("chain-empty-state")
                .p_6()
                .rounded_xl()
                .border_1()
                .border_color(c.hairline)
                .bg(c.surface)
                .text_size(px(14.0))
                .line_height(px(14.0 * BODY_LINE))
                .text_color(c.subtle)
                .child(tr(
                    lang,
                    "No tasks yet. Add your first task below — each runs in its own copy, starting from the one before.",
                    "अभी कोई कार्य नहीं है। नीचे पहला कार्य जोड़ें — हर कार्य अपनी अलग कॉपी में चलता है।",
                ));
        }

        let len = self.chain.steps.len();
        let mut list = div().id("chain-steps-list").flex().flex_col().gap_2p5();
        for (idx, step) in self.chain.steps.iter().enumerate() {
            let is_active = self.chain.active_index == Some(idx);
            let card_border = match step.state {
                ChainStepState::Running | ChainStepState::Checking => c.accent,
                ChainStepState::Failed | ChainStepState::Paused if is_active => c.warning,
                _ => c.hairline,
            };
            let (pill_bg, pill_fg, pill_border) = match step.state {
                ChainStepState::Done => (c.raised, c.accent, c.accent),
                ChainStepState::Running | ChainStepState::Checking => (c.accent, c.on_accent, c.accent),
                ChainStepState::Failed | ChainStepState::Paused => (c.raised, c.warning, c.warning),
                ChainStepState::Pending => (c.raised, c.subtle, c.border),
            };
            let model_label = self.model_label(&step.model);
            let step_num = format!("{}", idx + 1);
            let step_check = step.check_command.clone();
            let note_text = step.last_error.clone().or_else(|| {
                step.retried_check.then(|| {
                    tr(
                        lang,
                        "Retried once after a failed check.",
                        "विफल जाँच के बाद एक बार दोबारा कोशिश की गई।",
                    )
                    .to_string()
                })
            });

            let mut controls = div().flex().items_center().gap_1();
            if idx > 0 {
                controls = controls.child(
                    small_icon_btn(
                        ("chain-step-up", idx),
                        SharedString::new_static("↑"),
                        tr(lang, "Move up", "ऊपर ले जाएँ"),
                        c,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.move_step(idx, idx - 1, cx);
                    })),
                );
            }
            if idx + 1 < len {
                controls = controls.child(
                    small_icon_btn(
                        ("chain-step-down", idx),
                        SharedString::new_static("↓"),
                        tr(lang, "Move down", "नीचे ले जाएँ"),
                        c,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.move_step(idx, idx + 1, cx);
                    })),
                );
            }
            controls = controls.child(
                small_icon_btn(
                    ("chain-step-remove", idx),
                    tr(lang, "Remove", "हटाएँ"),
                    tr(lang, "Remove task", "कार्य हटाएँ"),
                    c,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.remove_step(idx, cx);
                })),
            );

            let mut meta = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .px_2()
                        .py_0p5()
                        .rounded_md()
                        .border_1()
                        .border_color(c.border)
                        .bg(c.bg)
                        .text_size(px(12.0))
                        .line_height(px(12.0 * COMPACT_LINE))
                        .text_color(c.subtle)
                        .child(model_label),
                );
            if let Some(cmd) = step_check {
                meta = meta.child(
                    div()
                        .px_2()
                        .py_0p5()
                        .rounded_md()
                        .border_1()
                        .border_color(c.hairline)
                        .bg(c.bg)
                        .text_size(px(12.0))
                        .line_height(px(12.0 * COMPACT_LINE))
                        .text_color(c.subtle)
                        .child(SharedString::from(format!("✓ {cmd}"))),
                );
            }
            if let Some(branch) = &step.branch {
                meta = meta.child(
                    div()
                        .text_size(px(12.0))
                        .line_height(px(12.0 * COMPACT_LINE))
                        .text_color(c.muted)
                        .child(SharedString::from(branch.clone())),
                );
            }

            let mut card = div()
                .id(("chain-step-card", idx))
                .p_3()
                .rounded_xl()
                .border_1()
                .border_color(card_border)
                .bg(c.surface)
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_start()
                        .justify_between()
                        .gap_3()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_start()
                                .gap_3()
                                .child(
                                    div()
                                        .w(px(26.0))
                                        .h(px(26.0))
                                        .flex_none()
                                        .rounded_full()
                                        .border_1()
                                        .border_color(card_border)
                                        .bg(c.bg)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(c.text)
                                        .child(SharedString::from(step_num)),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap_1p5()
                                        .child(
                                            div()
                                                .flex()
                                                .flex_wrap()
                                                .items_center()
                                                .gap_2()
                                                .child(
                                                    div()
                                                        .px_2()
                                                        .py_0p5()
                                                        .rounded_md()
                                                        .border_1()
                                                        .border_color(pill_border)
                                                        .bg(pill_bg)
                                                        .text_size(px(11.0))
                                                        .line_height(px(11.0 * COMPACT_LINE))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(pill_fg)
                                                        .child(step_state_label(lang, step.state)),
                                                )
                                                .child(meta),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(14.0))
                                                .line_height(px(14.0 * BODY_LINE))
                                                .text_color(c.text)
                                                .child(SharedString::from(step.text.clone())),
                                        ),
                                ),
                        )
                        .child(controls),
                );

            if let Some(note) = note_text {
                card = card.child(
                    div()
                        .p_2()
                        .rounded_lg()
                        .border_1()
                        .border_color(c.warning)
                        .bg(c.bg)
                        .text_size(px(12.0))
                        .line_height(px(12.0 * BODY_LINE))
                        .text_color(c.warning)
                        .child(SharedString::from(note)),
                );
            }
            list = list.child(card);
        }
        list
    }

    fn render_add_task(&self, c: Colors, cx: &Context<Self>) -> impl IntoElement {
        let lang = self.language;
        let mut model_row = div().flex().flex_wrap().items_center().gap_1p5();
        if self.models.is_empty() {
            model_row = model_row.child(
                div()
                    .text_size(px(12.0))
                    .line_height(px(12.0 * COMPACT_LINE))
                    .text_color(c.subtle)
                    .child(tr(lang, "Default model", "डिफ़ॉल्ट मॉडल")),
            );
        } else {
            for (idx, (_id, display_name)) in self.models.iter().enumerate() {
                let active = idx == self.selected_model;
                let label = SharedString::from(display_name.clone());
                model_row = model_row.child(
                    div()
                        .id(("chain-model-pick", idx))
                        .role(Role::Button)
                        .aria_label(label.clone())
                        .px_2p5()
                        .py_1()
                        .rounded_md()
                        .border_1()
                        .border_color(if active { c.accent } else { c.border })
                        .bg(if active { c.accent } else { c.bg })
                        .text_size(px(12.0))
                        .line_height(px(12.0 * COMPACT_LINE))
                        .font_weight(if active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if active { c.on_accent } else { c.text })
                        .cursor_pointer()
                        .hover(|s| {
                            if active {
                                s
                            } else {
                                s.bg(c.raised)
                            }
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.selected_model = idx;
                            cx.notify();
                        }))
                        .child(label),
                );
            }
        }

        div()
            .p_3()
            .rounded_xl()
            .border_1()
            .border_color(c.border)
            .bg(c.surface)
            .flex()
            .flex_col()
            .gap_2p5()
            .child(
                div()
                    .text_size(px(13.0))
                    .line_height(px(13.0 * COMPACT_LINE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c.text)
                    .child(tr(lang, "Add task", "कार्य जोड़ें")),
            )
            .child(
                div()
                    .px_2p5()
                    .py_2()
                    .rounded_lg()
                    .border_1()
                    .border_color(c.border)
                    .bg(c.bg)
                    .text_color(c.text)
                    .child(self.new_step_text_field.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(200.0))
                            .px_2p5()
                            .py_1p5()
                            .rounded_lg()
                            .border_1()
                            .border_color(c.hairline)
                            .bg(c.bg)
                            .text_color(c.text)
                            .child(self.new_step_check_field.clone()),
                    )
                    .child(
                        button_primary(
                            "chain-add-step-btn",
                            tr(lang, "Add task", "कार्य जोड़ें"),
                            c,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.add_step_from_fields(cx);
                        })),
                    ),
            )
            .child(model_row)
    }
}

fn button_primary(
    id: &'static str,
    label: SharedString,
    c: Colors,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .px_3p5()
        .py_1p5()
        .rounded_lg()
        .border_1()
        .border_color(c.accent)
        .bg(c.accent)
        .text_size(px(13.0))
        .line_height(px(13.0 * COMPACT_LINE))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(c.on_accent)
        .cursor_pointer()
        .child(label)
}

fn button_secondary(
    id: &'static str,
    label: SharedString,
    c: Colors,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .px_3()
        .py_1p5()
        .rounded_lg()
        .border_1()
        .border_color(c.border)
        .bg(c.surface)
        .text_size(px(13.0))
        .line_height(px(13.0 * COMPACT_LINE))
        .text_color(c.text)
        .cursor_pointer()
        .hover(|s| s.bg(c.raised))
        .child(label)
}

fn small_icon_btn(
    id: (&'static str, usize),
    label: SharedString,
    aria: SharedString,
    c: Colors,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(aria)
        .px_2()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(c.hairline)
        .bg(c.bg)
        .text_size(px(12.0))
        .line_height(px(12.0 * COMPACT_LINE))
        .text_color(c.subtle)
        .cursor_pointer()
        .hover(|s| s.bg(c.raised).text_color(c.text))
        .child(label)
}

impl Render for ChainView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = Colors::new(self.dark);
        div()
            .id("chain-view")
            .size_full()
            .overflow_y_scroll()
            .p_5()
            .bg(c.bg)
            .text_color(c.text)
            .flex()
            .flex_col()
            .gap_4()
            .child(self.render_header(c, cx))
            .children(self.render_status_banner(c, cx))
            .child(self.render_settings(c, cx))
            .child(self.render_steps(c, cx))
            .child(self.render_add_task(c, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::Look;
    use gpui::TestAppContext;
    use ks_code_core::chain::{ChainStore, PauseReason, StepCopyPlan, StepFinishedAction};
    use ks_code_core::ledger::{Key, Ledger, ProjectId};

    #[gpui::test]
    fn chain_pauses_on_restart_and_without_check_and_renders_light_dark(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join(format!(
            "ks-code-chain-view-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let key = Key::generate().unwrap();
        let ledger = Ledger::open(&dir, &key).unwrap();
        let project = ProjectId("proj-ui".into());
        let model = ModelRef::new("claude", "sonnet");

        // Running chain persists; reopen marks it Paused(Restarted).
        let mut store = ChainStore::open(
            dir.clone(),
            project.as_str().into(),
            ledger.chain_seal(project.as_str()),
        );
        let c = store.create_chain(project, "UI Release Chain", None).unwrap();
        store.add_step(&c.id, "Build core state", model.clone(), None).unwrap();
        store.add_step(&c.id, "Polish UI card", model, None).unwrap();
        store.start_chain(&c.id).unwrap();

        let mut reopened = ChainStore::open(
            dir.clone(),
            "proj-ui".into(),
            ledger.chain_seal("proj-ui"),
        );
        assert_eq!(
            reopened.chain(&c.id).unwrap().state,
            ChainState::Paused(PauseReason::Restarted)
        );
        reopened.start_chain(&c.id).unwrap();
        // B30: open question still pauses; no check command advances automatically.
        assert_eq!(
            reopened
                .on_step_finished(&c.id, None, Some("karya/ui-1".into()), None, true)
                .unwrap(),
            StepFinishedAction::Paused(PauseReason::OpenQuestion)
        );
        match reopened.go_on(&c.id).unwrap() {
            StepFinishedAction::StartNext(plan) => {
                assert_eq!(plan.step_index, 0);
            }
            other => panic!("expected StartNext resume of step 0, got {other:?}"),
        }
        match reopened
            .on_step_finished(&c.id, None, Some("karya/ui-1".into()), None, false)
            .unwrap()
        {
            StepFinishedAction::StartNext(plan) => {
                assert_eq!(plan.step_index, 1);
                assert_eq!(plan.copy, StepCopyPlan::FromBranch("karya/ui-1".into()));
            }
            other => panic!("expected automatic StartNext, got {other:?}"),
        }
        assert!(matches!(
            reopened
                .on_step_finished(&c.id, None, Some("karya/ui-2".into()), None, false)
                .unwrap(),
            StepFinishedAction::ReviewReady { .. }
        ));
        let chain_snapshot = reopened.chain(&c.id).unwrap().clone();
        let models = vec![
            ("claude::sonnet".to_string(), "Claude Sonnet".to_string()),
            ("deepseek::flash".to_string(), "DeepSeek Flash".to_string()),
        ];

        // Render cleanly in Light and Dark themes.
        cx.update(|cx| {
            crate::field::bind_keys(cx);
            cx.set_global(Look::new(Language::English, false));
        });
        let chain_light = chain_snapshot.clone();
        let models_light = models.clone();
        let (view_light, visual_light) = cx.add_window_view(move |_, cx| {
            ChainView::new(chain_light, models_light, Language::English, false, cx)
        });
        visual_light.run_until_parked();
        view_light.update(visual_light, |v, _| {
            assert_eq!(v.current_model(), ModelRef::new("claude", "sonnet"));
            assert_eq!(v.model_label(&ModelRef::new("claude", "sonnet")), "Claude Sonnet");
            assert_eq!(v.model_label(&ModelRef::new("claude::sonnet", "Claude Sonnet")), "Claude Sonnet");
            assert_eq!(v.model_label(&ModelRef::new("deepseek", "flash")), "DeepSeek Flash");
        });

        cx.update(|cx| {
            cx.set_global(Look::new(Language::Hindi, true));
        });
        let (_, visual_dark) = cx.add_window_view(move |_, cx| {
            ChainView::new(chain_snapshot, models, Language::Hindi, true, cx)
        });
        visual_dark.run_until_parked();

        let _ = std::fs::remove_dir_all(&dir);
    }
}
