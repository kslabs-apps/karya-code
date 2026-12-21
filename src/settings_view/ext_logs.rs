//! The page of the log helper, which comes with the app: on or off, and uninstalling it.

use super::*;
use crate::logs::Extension;

impl Shell {
    /// Turns it on or off, uninstalls it (and forgets its logs) or installs it again.
    pub(in crate::shell) fn set_logs(&mut self, to: Extension, cx: &mut Context<Self>) {
        self.settings.logs = to;
        self.logs_page = LogsPage::default();
        if to == Extension::Removed
            && let Some(Err(e)) = self.logs().map(|g| g.forget())
        {
            self.error = Some(self.language().with("logs.broken", "reason", &e.to_string()));
        }
        self.save_settings();
        cx.notify();
    }

    pub(in crate::shell) fn logs_layout(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let state = self.settings.logs;
        let there = state != Extension::Removed;
        let name = l.t("logs.helper");
        let toggle = there.then(|| switch("logs-on", name, state == Extension::On, c).on_click(cx.listener(|this, _, _, cx| this.set_logs(if this.settings.logs == Extension::On { Extension::Off } else { Extension::On }, cx))));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_4()
            .child(page_title(Page::Logs, l, toggle))
            .child(hint(l.t("logs.about"), c))
            .child(div().flex().child(if there {
                card_button("logs-uninstall", l.t("extensions.remove"), c).on_click(cx.listener(|this, _, _, cx| this.set_logs(Extension::Removed, cx)))
            } else {
                card_button("logs-install", l.t("extensions.install"), c).on_click(cx.listener(|this, _, _, cx| this.set_logs(Extension::On, cx)))
            }))
    }
}
