//! Models & Agents: the person's own models, helpers, and what every model is told about the person.

use super::*;

impl Shell {
    pub(in crate::shell) fn models_and_agents(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        div()
            .child(section_heading(Section::Models, l))
            .child(self.own_section(l, c, cx))
            .child(self.aux_model_section(l, c, cx))
            .child(self.fallback_section(l, c, cx))
            .child(self.helpers_section(l, c, cx))
            .child(self.peer_reviewer_section(l, c, cx))
            .children(self.profile_section(l, c))
    }

    /// Auxiliary Fast Model slot (fast cloud or local Ollama) and per-session spend cap (`Spec 84`).
    fn aux_model_section(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let aux_label: SharedString = match &self.settings.aux_fast_model {
            None => l.t("aux.model.none"),
            Some(target) => {
                let name = self.model_name(target);
                let kind = if self.settings.is_paid_api(target) {
                    l.t("aux.model.cloud")
                } else {
                    l.t("aux.model.local")
                };
                format!("{name} · {kind}").into()
            }
        };
        let cap_label: SharedString = match self.settings.session_spend_cap_cents {
            None => l.t("aux.cap.off"),
            Some(cents) => crate::settings::format_spend_cap_usd(cents).into(),
        };
        let aux_dropdown = self.drop_down(Popup::AuxFastModel, aux_label, cx);
        let cap_dropdown = self.drop_down(Popup::SessionSpendCap, cap_label, cx);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_6()
            .child(heading("aux-model-title", l.t("aux.title")))
            .child(div().text_size(px(13.)).line_height(relative(COMPACT_LINE)).text_color(c.subtle).child(text!(l.t("aux.about"))))
            .child(setting_line(l.t("aux.model.label"), aux_dropdown))
            .child(setting_line(l.t("aux.cap.label"), cap_dropdown))
    }

    /// Opt-in ordered fallback list (off by default). Paid-by-use API models require a token limit.
    fn fallback_section(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let mut rows: Vec<AnyElement> = Vec::new();
        let len = self.settings.fallback.len();
        if len == 0 {
            rows.push(div().text_size(px(13.)).text_color(c.subtle).child(text!(l.t("fallback.empty"))).into_any_element());
        }
        for (i, entry) in self.settings.fallback.iter().enumerate() {
            let name = self.model_name(&entry.model);
            let paid = self.settings.is_paid_api(&entry.model);
            let limit_text = entry.token_limit.map(|n| l.with("fallback.token_limit_value", "limit", &n.to_string()));
            let row = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .rounded(px(6.))
                .border_1()
                .border_color(c.hairline)
                .child(div().flex_none().text_color(c.subtle).child(format!("{}.", i + 1)))
                .child(div().flex_1().min_w_0().truncate().child(text!(name)))
                .when(paid, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .px_2()
                            .py_0p5()
                            .rounded(px(4.))
                            .border_1()
                            .border_color(c.warning)
                            .text_size(px(12.))
                            .text_color(c.warning)
                            .child(l.t("fallback.paid")),
                    )
                })
                .children(limit_text.map(|t| div().flex_none().text_size(px(12.)).text_color(c.subtle).child(text!(t))))
                .when(i > 0, |d| {
                    d.child(button(("fallback-up", i), l.t("fallback.up"), c).border_color(c.border).on_click(cx.listener(move |this, _, _, cx| this.move_fallback(i, -1, cx))))
                })
                .when(i + 1 < len, |d| {
                    d.child(button(("fallback-down", i), l.t("fallback.down"), c).border_color(c.border).on_click(cx.listener(move |this, _, _, cx| this.move_fallback(i, 1, cx))))
                })
                .child(button(("fallback-remove", i), l.t("fallback.remove"), c).border_color(c.border).on_click(cx.listener(move |this, _, _, cx| this.remove_fallback(i, cx))));
            rows.push(row.into_any_element());
        }
        let add = self.drop_down(Popup::FallbackModel, l.t("fallback.add"), cx);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_6()
            .child(heading("fallback-title", l.t("fallback.title")))
            .child(div().text_size(px(13.)).text_color(c.subtle).child(text!(l.t("fallback.about"))))
            .children(rows)
            .child(div().flex().flex_wrap().items_center().gap_2().pt_1().child(div().w(px(240.)).child(self.fallback_token_field.clone())).child(add))
            .children(self.fallback_error.clone().map(|err| div().text_size(px(13.)).text_color(c.warning).child(text!(err))))
    }

    /// Whether a model may give tasks to others, and when the person is asked.
    fn helpers_section(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let (on, ask) = (!self.settings.no_helpers, !self.settings.helpers_unasked);
        let most = self.drop_down(Popup::Helpers, self.settings.at_once().to_string().into(), cx);
        let helper_model_label: SharedString = match &self.settings.helper_model {
            None => l.t("helpers.model.default"),
            Some(target) => self
                .providers
                .models()
                .find(|(m, _)| m == target)
                .map(|(_, d)| SharedString::from(d.name.clone()))
                .unwrap_or_else(|| format!("{}/{}", target.provider, target.model).into()),
        };
        let helper_model = self.drop_down(Popup::HelperModel, helper_model_label, cx);
        let first = switch("helpers-on", l.t("helpers.on"), on, c).on_click(cx.listener(|this, _, _, cx| {
            this.settings.no_helpers ^= true;
            this.save_settings();
            cx.notify();
        }));
        let second = switch("helpers-ask", l.t("helpers.ask"), ask, c).on_click(cx.listener(|this, _, _, cx| {
            this.settings.helpers_unasked ^= true;
            this.save_settings();
            cx.notify();
        }));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_6()
            .child(heading("helpers-title", l.t("helpers.title")))
            .child(setting_line(l.t("helpers.on"), first))
            .child(div().text_size(px(13.)).text_color(c.subtle).child(text!(l.t("helpers.text"))))
            .when(on, |d| d.child(setting_line(l.t("helpers.most"), most)).child(setting_line(l.t("helpers.model"), helper_model)).child(setting_line(l.t("helpers.ask"), second)))
    }

    /// Optional fixed model for peer review (off by default; Spec 40 §1).
    fn peer_reviewer_section(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let current = self.settings.peer_reviewer.as_ref();
        let available = self.ordered_models();
        let off_chosen = current.is_none();
        let off_btn = button("peer-reviewer-off", l.t("peer_reviewer.off"), c)
            .border_color(if off_chosen { c.accent } else { c.border })
            .when(off_chosen, |d| d.bg(c.surface))
            .aria_selected(off_chosen)
            .on_click(cx.listener(|this, _, _, cx| {
                this.set_peer_reviewer(None);
                this.save_settings();
                cx.notify();
            }));
        let mut current_missing: Option<String> = None;
        if let Some(target) = current
            && !available.iter().any(|(m, _)| m == target)
        {
            current_missing = Some(format!("{}/{}", target.provider, target.model));
        }
        let model_buttons = available.into_iter().enumerate().map(|(i, (model, desc))| {
            let chosen = current == Some(&model);
            button(("peer-reviewer-model", i), SharedString::from(desc.name.clone()), c)
                .border_color(if chosen { c.accent } else { c.border })
                .when(chosen, |d| d.bg(c.surface))
                .aria_selected(chosen)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_peer_reviewer(Some(model.clone()));
                    this.save_settings();
                    cx.notify();
                }))
        });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_6()
            .child(heading("peer-reviewer-title", l.t("swarm.bar.reviewer")))
            .child(div().text_size(px(13.)).text_color(c.subtle).child(text!(l.t("peer_reviewer.about"))))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(off_btn)
                    .children(model_buttons)
                    .children(current_missing.map(|id| {
                        button("peer-reviewer-missing", l.with("peer_reviewer.current_missing", "model", &id), c)
                            .border_color(c.warning)
                            .bg(c.surface)
                            .aria_selected(true)
                    })),
            )
    }
}
