//! The page of the browser helper: its card, with the steps in Chrome when it is installed.

use super::*;
use crate::extensions::{Kind, Place, State};

impl Shell {
    pub(in crate::shell) fn browser_layout(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        self.program_page(Kind::Browser, l, c, cx)
    }

    /// What the person does in Chrome, once it is installed.
    pub(in crate::shell) fn browser_choices(&self, body: Div, place: &Place, state: Option<&State>, l: Language, c: Colors, _: &Context<Self>) -> Div {
        if !place.chrome.may_be_told() {
            return body; // Nothing that the person does in Chrome would help.
        }
        let small = |n: usize, said: SharedString| div().text_size(px(13.)).text_color(c.subtle).child(text!(id = ("browser-step", n), said));
        let folder = place.for_chrome();
        let path = folder.display().to_string();
        let steps = ["extensions.browser.step1", "extensions.browser.step2", "extensions.browser.step3", "extensions.browser.step4"];
        let steps = steps.into_iter().enumerate().map(|(n, key)| small(n + 1, l.t(key)));
        body.when(state.is_some_and(|s| !s.chrome), |d| d.child(small(0, l.t("extensions.browser.no_chrome")).text_color(c.warning)))
            .children(steps)
            .when(cfg!(feature = "dev") && cfg!(not(windows)), |d| d.child(small(9, l.with("extensions.browser.dev", "folder", &place.data.join("chrome-for-tests").display().to_string()))))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(card_button("browser-folder", l.t("extensions.browser.folder"), c).on_click(move |_, _, cx| cx.reveal_path(&folder)))
                    .child(card_button("browser-path", l.t("extensions.browser.path"), c).on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(path.clone())))),
            )
    }
}
