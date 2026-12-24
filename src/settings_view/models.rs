//! Models & Agents: the person's own models, helpers, and what every model is told about the person.

use super::*;

impl Shell {
    pub(in crate::shell) fn models_and_agents(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        div().child(section_heading(Section::Models, l)).child(self.own_section(l, c, cx)).child(self.helpers_section(l, c, cx)).children(self.profile_section(l, c))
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
}
