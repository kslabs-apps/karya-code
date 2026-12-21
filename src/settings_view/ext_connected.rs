//! The page of Connected Computers. It is not in this version: the page says so, and a later one fills it here.

use super::*;

impl Shell {
    pub(in crate::shell) fn connected_layout(&self, l: Language, c: Colors, _: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_4()
            .child(page_title(Page::Connected, l, None))
            .child(hint(l.t("settings.extensions.connected.about"), c))
            .child(div().id("connected-later").role(Role::Status).aria_label(l.t("settings.extensions.connected.later")).child(text!(id = "connected-later-text", l.t("settings.extensions.connected.later"))))
    }
}
