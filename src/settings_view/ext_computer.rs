//! The page of the computer helper: its card, with the apps that a model may see and the system's permission.

use super::*;
use crate::extensions::{self, ACTIONS, Kind, State};

impl Shell {
    pub(in crate::shell) fn computer_layout(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        self.program_page(Kind::Computer, l, c, cx)
    }

    /// The apps that a model may see, whether it may act in them, and where the system's permission is.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::shell) fn computer_choices(&self, body: Div, state: &State, on: bool, free: bool, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let Some(server) = &state.server else { return body };
        let small = |id: &'static str, said: SharedString| div().text_size(px(13.)).text_color(c.subtle).child(text!(id = id, said));
        let change = free && !on;
        let apps = extensions::granted(&server.args);
        let none = apps.is_empty();
        let lines = apps.into_iter().enumerate().map(|(n, app)| {
            let (whole, app) = (app.to_owned(), extensions::app_id(app));
            div().flex().items_center().justify_between().gap_4().child(div().flex_1().min_w_0().child(text!(id = ("computer-app-name", n), app_name(app))).child(div().text_size(px(13.)).text_color(c.subtle).child(text!(id = ("computer-app", n), SharedString::from(app.to_owned()))))).when(change, |d| {
                d.child(card_button(("computer-remove", n), l.t("extensions.computer.remove"), c).aria_label(l.with("extensions.computer.remove_app", "app", app)).on_click(cx.listener(move |this, _, _, cx| this.take_app_off(whole.clone(), cx))))
            })
        });
        let may = server.args.iter().any(|a| a == ACTIONS);
        let actions = switch("computer-actions", l.t("extensions.computer.actions"), may, c).when(change, |d| d.on_click(cx.listener(move |this, _, _, cx| this.choose_for_computer(move |args| extensions::with_actions(args, !may), cx))));
        body.child(small("computer-warning", l.t("extensions.computer.warning")))
            .when(none, |d| d.child(small("computer-none", l.t("extensions.computer.none"))))
            .children(lines)
            .child(div().flex().items_center().justify_between().gap_4().child(div().flex_1().min_w_0().child(l.t("extensions.computer.actions"))).child(actions))
            .when(on, |d| d.child(small("computer-first-off", l.t("extensions.computer.first_off"))))
            .when(change, |d| d.child(div().flex().child(card_button("computer-choose", l.t("extensions.computer.choose"), c).on_click(cx.listener(|this, _, _, cx| this.pick_app(cx))))))
            .when(cfg!(target_os = "macos"), |d| {
                let app = Kind::Computer.bundle().unwrap_or_default();
                d.child(small("computer-mac", l.with("extensions.computer.mac", "app", app))).child(small("computer-bypass", l.with("extensions.computer.bypass", "app", app))).child(
                    div().flex().flex_wrap().items_center().gap_2().when(free, |d| d.child(card_button("computer-check", l.t("extensions.computer.check"), c).on_click(cx.listener(|this, _, _, cx| this.check_permission(cx))))).child(card_button("computer-settings", l.t("extensions.computer.settings"), c).on_click(|_, _, cx| cx.open_url("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"))),
                )
            })
    }
}
