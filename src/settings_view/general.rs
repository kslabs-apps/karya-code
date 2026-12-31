//! General: language, theme, and the command for the terminal.

use super::*;

impl Shell {
    pub(in crate::shell) fn general_section(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let setting = |name: &str, control: Div| {
            div().flex().items_center().justify_between().gap_4().py_2().border_b_1().border_color(c.hairline).child(div().child(l.t(name))).child(control)
        };
        let language = self.drop_down(Popup::Language, l.t(&format!("settings.language.{}", self.settings.language.word())), cx);
        let theme = self.drop_down(Popup::Theme, theme_name(l, self.settings.theme), cx);
        let notice_status = if !self.settings.notices_off {
            crate::notice::mac_status_lang_key().map(|key| {
                let is_denied = key == "notice.status.denied";
                div()
                    .id("notice-permission-status")
                    .min_w_0()
                    .text_size(px(12.))
                    .text_color(if is_denied { c.warning } else { c.muted })
                    .child(text!(l.t(key)))
            })
        } else {
            None
        };
        let notices = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .py_2()
            .border_b_1()
            .border_color(c.hairline)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(div().min_w_0().child(l.t("notice.title")))
                    .child(div().min_w_0().text_size(px(12.)).text_color(c.subtle).child(text!(l.t("notice.text"))))
                    .children(notice_status),
            )
            .child(
                switch("notices", l.t("notice.toggle"), !self.settings.notices_off, c)
                    .flex_shrink_0()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.settings.notices_off = !this.settings.notices_off;
                        if !this.settings.notices_off {
                            crate::notice::request_permission_if_needed();
                        }
                        this.save_settings();
                        cx.notify();
                    })),
            );
        let live_pill = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .py_2()
            .border_b_1()
            .border_color(c.hairline)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(div().min_w_0().child(l.t("pill.setting.title")))
                    .child(div().min_w_0().text_size(px(12.)).text_color(c.subtle).child(text!(l.t("pill.setting.text")))),
            )
            .child(
                switch("live-pill", l.t("pill.setting.title"), !self.settings.live_pill_off, c)
                    .flex_shrink_0()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.settings.live_pill_off = !this.settings.live_pill_off;
                        this.save_settings();
                        this.sync_pill();
                        cx.notify();
                    })),
            );
        let wait_sound = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .py_2()
            .border_b_1()
            .border_color(c.hairline)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(div().min_w_0().child(l.t("wait_sound.title")))
                    .child(div().min_w_0().text_size(px(12.)).text_color(c.subtle).child(text!(l.t("wait_sound.text")))),
            )
            .child(
                switch("wait-sound", l.t("wait_sound.toggle"), self.settings.wait_sound_on, c)
                    .flex_shrink_0()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.settings.wait_sound_on = !this.settings.wait_sound_on;
                        this.save_settings();
                        cx.notify();
                    })),
            );
        let suggest = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .py_2()
            .border_b_1()
            .border_color(c.hairline)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(div().min_w_0().child(l.t("suggest.title")))
                    .child(div().min_w_0().text_size(px(12.)).text_color(c.subtle).child(text!(l.t("suggest.text")))),
            )
            .child(
                switch("suggest-next-message", l.t("suggest.toggle"), self.settings.suggest_next_message, c)
                    .flex_shrink_0()
                    .on_click(cx.listener(|this, _, _, cx| {
                        let on = !this.settings.suggest_next_message;
                        this.set_suggest_next_message(on, cx);
                    })),
            );
        div()
            .child(section_heading(Section::General, l))
            .child(setting("settings.language", language))
            .child(setting("settings.theme", theme))
            .child(notices)
            .child(live_pill)
            .child(wait_sound)
            .child(suggest)
            .child(self.command_section(l, c, cx))
            .child(self.agni_forge_section(l, c, cx))
    }

    /// Optional Agni Forge terminal install button (`Spec 30 §6`).
    fn agni_forge_section(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let installed = crate::agni_popup_view::is_agni_forge_installed();
        let status = self.agni_install_status.clone();
        let part = div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_6()
            .child(heading("agni-settings-title", l.t("agni.settings.title")))
            .child(div().text_size(px(13.)).text_color(c.subtle).child(text!(l.t("agni.settings.about"))));
        if installed {
            part.child(div().text_size(px(13.)).text_color(c.subtle).child(l.t("agni.settings.installed")))
        } else {
            part.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        button("agni-settings-install", l.t("agni.settings.install"), c)
                            .border_color(c.accent)
                            .on_click(cx.listener(|this, _, _, cx| this.start_agni_install(cx))),
                    ),
            )
            .when_some(status, |d, msg| {
                d.child(div().text_size(px(13.)).text_color(c.subtle).child(text!(msg)))
            })
        }
    }

    /// How to have the command in a terminal.
    fn command_section(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let part = div().flex().flex_col().gap_2().pt_6().child(heading("command-title", l.t("command.title")));
        let note = |text: SharedString| div().text_size(px(13.)).text_color(c.subtle).child(text!(text));
        match handoff::setup_line() {
            // The installer put it on the PATH.
            _ if cfg!(windows) => part.child(note(l.with("command.windows", "command", handoff::COMMAND))),
            Ok(line) => {
                let status = self.cli_install_status.clone();
                part
                    .child(note(l.with("command.macos", "command", handoff::COMMAND)))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                button("command-install", l.t("command.install"), c)
                                    .border_color(c.accent)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.cli_install_status = Some(match handoff::install_mac_cli() {
                                            Ok(_) => this.language().t("command.installed"),
                                            Err(e) => this.language().with("command.install_failed", "reason", &e.to_string()),
                                        });
                                        cx.notify();
                                    })),
                            )
                            .child(button("command-copy", l.t("command.copy"), c).border_color(c.border).on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(line.clone())))),
                    )
                    .when_some(status, |d, msg| d.child(note(msg)))
                    .when(!ks_code_core::door::dir_in_path(&std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/bin"), std::env::var_os("PATH").as_deref()), |d| {
                        d.child(note(l.t("command.path_warning")))
                    })
            }
            Err(_) => part,
        }
    }
}
