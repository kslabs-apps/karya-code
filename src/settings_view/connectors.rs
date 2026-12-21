//! Connectors & Servers: what each provider's own program may use, and the servers for every model.

use super::*;

impl Shell {
    pub(in crate::shell) fn connectors_and_servers(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        div().child(section_heading(Section::Connectors, l)).child(self.connectors_section(l, c, cx)).children(self.servers_section(l, c, cx))
    }

    /// For each provider of this build whether the person's own servers and connectors may be used.
    fn connectors_section(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let line = |provider: &'static str| {
            let label = l.t(&format!("connectors.{provider}"));
            let change = switch(provider, label.clone(), self.settings.connectors.of(provider), c).on_click(cx.listener(move |this, _, _, cx| {
                this.settings.connectors.switch(provider);
                this.save_settings();
                cx.notify();
            }));
            setting_line(label, change)
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(heading("connectors-title", l.t("connectors.title")))
            .child(div().text_size(px(13.)).text_color(c.subtle).child(text!(l.t("connectors.text"))))
            .children(Connectors::PROVIDERS.into_iter().filter(|p| self.providers.has(p)).map(line))
    }
}
