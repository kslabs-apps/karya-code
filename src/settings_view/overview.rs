//! Extensions: a small card for each in a grid, with Install or Uninstall, its switch and Configure. Configure opens
//! the page of that one, which has its own file here. Every extension is free.

use super::*;
use crate::extensions::{Kind, State};
use crate::logs::Extension;
use crate::shell::extensions_view::{InstallAction, extension_name, installable_items, render_skill_shield_badge, SkillShieldBadge};

/// The width of a card; two stand side by side in the section, one in a narrow window.
const CARD_WIDTH: f32 = 250.;

impl Shell {
    pub(in crate::shell) fn extensions_overview(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let pending = installable_items(self.extensions.states.as_deref(), self.updating.updater.version);
        let show_install_all = !pending.is_empty() && self.extensions.doing.is_none() && self.extensions.batch.is_none() && self.extensions.batch_picker.is_none();
        let header = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_3()
            .child(section_heading(Section::Extensions, l))
            .when(show_install_all, |d| {
                d.child(card_button("install-all", l.t("extensions.install_all"), c).on_click(cx.listener(|this, _, _, cx| this.open_install_all_picker(cx))))
            });
        let progress_bar = self.install_all_progress_bar(l, c, cx);
        let picker = self.install_all_picker(l, c, cx);
        let cards = Page::ALL.into_iter().filter(|page| page.kind().is_none_or(|kind| self.has_card(kind))).map(|page| self.overview_card(page, l, c, cx));
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(header)
            .child(hint(l.t(self.extensions_text()), c))
            .children(progress_bar)
            .children(picker)
            .child(div().id("extensions-grid").role(Role::List).aria_label(l.t("settings.section.extensions")).flex().flex_wrap().gap_3().children(cards))
            .child(self.skill_shield_section(l, c))
    }

    fn skill_shield_section(&self, l: Language, c: Colors) -> Stateful<Div> {
        let mut body = div()
            .id("skill-shield-section")
            .flex()
            .flex_col()
            .gap_2()
            .pt_4()
            .border_t_1()
            .border_color(c.hairline)
            .child(heading("skill-shield-title", l.t("skill_shield.title")))
            .child(hint(l.t("skill_shield.about"), c));

        if self.extensions.skill_shields.is_empty() {
            body = body.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(render_skill_shield_badge(
                        &SkillShieldBadge::Verified { file_count: 0 },
                        "skill-shield-empty-badge",
                        l,
                        c,
                    ))
                    .child(div().text_size(px(12.5)).line_height(relative(COMPACT_LINE)).text_color(c.subtle).child(l.t("skill_shield.empty"))),
            );
        } else {
            for (idx, (name, badge)) in self.extensions.skill_shields.iter().enumerate() {
                body = body.child(
                    div()
                        .id(ElementId::Name(format!("skill-shield-row-{idx}").into()))
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .px_2p5()
                        .py_1p5()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(c.hairline)
                        .bg(c.surface)
                        .child(div().flex_1().min_w_0().truncate().text_size(px(13.)).line_height(relative(COMPACT_LINE)).text_color(c.text).child(SharedString::from(name.clone())))
                        .child(render_skill_shield_badge(badge, ElementId::Name(format!("skill-shield-badge-{idx}").into()), l, c)),
                );
            }
        }
        body
    }

    fn install_all_progress_bar(&self, l: Language, c: Colors, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let batch = self.extensions.batch.as_ref()?;
        let item = batch.current_item()?;
        let name = extension_name(item.kind, l);
        let percent = self.extensions.progress.percent();
        let line = if self.extensions.doing.is_some_and(|(_, d)| d == Doing::Fetching) {
            l.t("extensions.install_all.progress")
                .replace("{current}", &batch.step_number().to_string())
                .replace("{total}", &batch.total().to_string())
                .replace("{name}", &name)
                .replace("{percent}", &percent.to_string())
        } else {
            l.t("extensions.install_all.progress_short")
                .replace("{current}", &batch.step_number().to_string())
                .replace("{total}", &batch.total().to_string())
                .replace("{name}", &name)
        };
        Some(
            div()
                .id("install-all-progress")
                .role(Role::Status)
                .aria_label(line.clone())
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_3()
                .p_3()
                .rounded(px(8.))
                .border_1()
                .border_color(c.border)
                .bg(c.surface)
                .child(div().flex_1().min_w_0().child(text!(id = "install-all-progress-text", line)))
                .child(card_button("install-all-stop", l.t("extensions.stop"), c).on_click(cx.listener(|this, _, _, cx| this.stop_install_all(cx)))),
        )
    }

    fn install_all_picker(&self, l: Language, c: Colors, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let items = self.extensions.batch_picker.as_ref()?;
        let selected_count = items.iter().filter(|i| i.selected).count();
        let rows = items.iter().map(|item| {
            let kind = item.kind;
            let word = kind.word();
            let name = extension_name(kind, l);
            let size_key = if kind == Kind::Voice { "extensions.install_all.voice_size" } else { "extensions.install_all.size" };
            let size_text = l.with(size_key, "size", &item.size_mb.to_string());
            let label = if item.action == InstallAction::Update {
                SharedString::from(format!("{name} ({}) — {size_text}", l.t("extensions.update")))
            } else {
                SharedString::from(format!("{name} — {size_text}"))
            };
            row(ElementId::Name(format!("install-all-item-{word}").into()), label, false, c)
                .role(Role::CheckBox)
                .aria_toggled(gpui::Toggled::from(item.selected))
                .flex()
                .items_center()
                .gap_2()
                .child(div().flex_none().w(px(16.)).child(if item.selected { "\u{2713}" } else { "\u{25A1}" }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(name)
                        .when(item.action == InstallAction::Update, |d| d.child(div().text_size(px(12.)).text_color(c.subtle).child(l.t("extensions.update")))),
                )
                .child(div().flex_none().text_size(px(13.)).text_color(c.subtle).whitespace_nowrap().child(size_text))
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_install_all_item(kind, cx)))
                .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, _, cx| {
                    if event.keystroke.key == "space" && !event.keystroke.modifiers.modified() {
                        this.toggle_install_all_item(kind, cx);
                        cx.stop_propagation();
                    }
                }))
        });
        let confirm = if selected_count > 0 {
            primary("install-all-confirm", l.with("extensions.install_all.confirm", "count", &selected_count.to_string()), c)
                .whitespace_nowrap()
                .on_click(cx.listener(|this, _, _, cx| this.start_install_all(cx)))
        } else {
            card_button("install-all-confirm", l.t("extensions.install_all.confirm_none"), c).text_color(c.subtle)
        };
        let cancel = card_button("install-all-cancel", l.t("extensions.install_all.cancel"), c).on_click(cx.listener(|this, _, _, cx| this.cancel_install_all_picker(cx)));
        Some(
            div()
                .id("install-all-picker")
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded(px(8.))
                .border_1()
                .border_color(c.border)
                .bg(c.surface)
                .child(heading("install-all-title", l.t("extensions.install_all.title")))
                .child(hint(l.t("extensions.install_all.about"), c))
                .child(div().flex().flex_col().gap_1().children(rows))
                .child(div().flex().flex_wrap().items_center().gap_2().pt_1().child(confirm).child(cancel)),
        )
    }

    /// Its name, what it is doing or whether it is on, and its buttons.
    fn overview_card(&self, page: Page, l: Language, c: Colors, cx: &Context<Self>) -> Stateful<Div> {
        let word = page.word();
        let id = |what: &str| ElementId::Name(format!("overview-{word}-{what}").into());
        let name = page_name(page, l);
        let act = |what: &str, key: &str| card_button(id(what), l.t(key), c).aria_label(SharedString::from(format!("{}: {name}", l.t(key))));
        let free = self.extensions.doing.is_none() && self.extensions.batch.is_none();
        let in_batch = self.extensions.batch.is_some();
        let (status, on, buttons) = match page.kind() {
            Some(kind) => {
                let state = self.extension(kind);
                let there = state.is_some_and(|s| s.version.is_some());
                let left = state.is_some_and(|s| s.left);
                let trouble = state.is_some_and(|s| s.trouble.is_some());
                let on = match kind {
                    Kind::Voice => self.settings.voice.is_on(),
                    Kind::Connected => self.settings.connected.on,
                    Kind::CodeSweep => self.settings.codesweep.on,
                    _ => state.is_some_and(State::is_on),
                };
                let doing = (!in_batch).then(|| self.extensions.doing.filter(|(k, _)| *k == kind).map(|(_, d)| d)).flatten();
                let said = self.extension_said(kind);
                let status = said.or_else(|| doing.map(|d| if d == Doing::Fetching { l.with("extensions.fetching", "percent", &self.extensions.progress.percent().to_string()) } else { l.t("extensions.moment") })).or_else(|| {
                    state.map(|_| {
                        l.t(match () {
                            _ if trouble => "settings.extensions.trouble",
                            _ if there && on => "settings.extensions.on",
                            _ if there => "settings.extensions.off",
                            _ if left => "settings.extensions.left",
                            _ => "settings.extensions.not_installed",
                        })
                    })
                });
                let buttons = div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .when(free && state.is_some() && !there && kind.is_offered(), |d| d.child(act("install", "extensions.install").on_click(cx.listener(move |this, _, _, cx| this.install_extension(kind, cx)))))
                    .when(free && (there || left), |d| d.child(act("uninstall", "extensions.remove").on_click(cx.listener(move |this, _, _, cx| this.uninstall_extension(kind, cx)))));
                (status, (there && !trouble).then_some((on, free)), buttons)
            }
            // The log helper comes with the app.
            None => {
                let state = self.settings.logs;
                let there = state != Extension::Removed;
                let status = l.t(match state {
                    Extension::On => "settings.extensions.on",
                    Extension::Off => "settings.extensions.off",
                    Extension::Removed => "settings.extensions.not_installed",
                });
                let buttons = div().flex().flex_wrap().items_center().gap_2().child(if there {
                    act("uninstall", "extensions.remove").on_click(cx.listener(|this, _, _, cx| this.set_logs(Extension::Removed, cx)))
                } else {
                    act("install", "extensions.install").on_click(cx.listener(|this, _, _, cx| this.set_logs(Extension::On, cx)))
                });
                (Some(status), there.then_some((state == Extension::On, true)), buttons)
            }
        };
        let toggle = on.map(|(on, may)| {
            switch_for(page, l.with("extensions.use", "name", &name), on, c).when(may, |d| {
                d.on_click(cx.listener(move |this, _, _, cx| match page.kind() {
                    Some(kind) => this.switch_extension(kind, cx),
                    None => this.set_logs(if this.settings.logs == Extension::On { Extension::Off } else { Extension::On }, cx),
                }))
            })
        });
        let configure = card_button(id("configure"), l.t("settings.extensions.configure"), c)
            .aria_label(l.with("settings.extensions.configure_of", "name", &name))
            .on_click(cx.listener(move |this, _, _, cx| this.open_extension_page(Some(page), cx)));
        div()
            .id(id("card"))
            .role(Role::ListItem)
            .aria_label(name.clone())
            .w(px(CARD_WIDTH))
            .max_w_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(8.))
            .border_1()
            .border_color(c.border)
            .bg(c.surface)
            .child(div().flex().items_center().justify_between().gap_2().child(div().flex_1().min_w_0().child(text!(id = id("name"), name.clone()))).children(toggle))
            .children(status.map(|said| div().id(id("status")).role(Role::Status).aria_label(said.clone()).text_size(px(13.)).text_color(c.subtle).child(text!(id = id("status-text"), said))))
            .child(buttons.child(configure))
    }

    /// The page of one extension, under a way back to all of them.
    pub(in crate::shell) fn extension_layout(&self, page: Page, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let back = card_button("extensions-overview", l.t("settings.extensions.all"), c).on_click(cx.listener(|this, _, _, cx| this.open_extension_page(None, cx)));
        let body = match page {
            Page::Logs => self.logs_layout(l, c, cx),
            Page::Dictation => self.dictation_layout(l, c, cx),
            Page::Browser => self.browser_layout(l, c, cx),
            Page::Computer => self.computer_layout(l, c, cx),
            Page::Connected => self.connected_layout(l, c, cx),
            Page::CodeSweep => self.codesweep_layout(l, c, cx),
        };
        div().flex().flex_col().gap_2().child(div().flex().child(back)).child(body)
    }

    /// The card of an optional program, as it was before, on its page.
    pub(in crate::shell) fn program_page(&self, kind: Kind, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        match self.place() {
            Some(place) => self.extension_card(kind, &place, l, c, cx),
            None => div(),
        }
    }
}

/// What a person calls it.
pub(in crate::shell) fn page_name(page: Page, l: Language) -> SharedString {
    l.t(match page {
        Page::Logs => "logs.helper",
        Page::Dictation => "extensions.voice",
        Page::Browser => "extensions.browser",
        Page::Computer => "extensions.computer",
        Page::Connected => "settings.extensions.connected",
        Page::CodeSweep => "extensions.codesweep",
    })
}

/// The heading of an extension's page, with its switch when it has one.
pub(in crate::shell) fn page_title(page: Page, l: Language, control: Option<Stateful<Div>>) -> Div {
    let name = page_name(page, l);
    div().flex().items_center().justify_between().gap_4().child(heading(page_heading(page), name).flex_1().min_w_0()).children(control)
}

fn page_heading(page: Page) -> &'static str {
    match page {
        Page::Logs => "logs-page-title",
        Page::Dictation => "voice-page-title",
        Page::Browser => "browser-page-title",
        Page::Computer => "computer-page-title",
        Page::Connected => "connected-page-title",
        Page::CodeSweep => "codesweep-page-title",
    }
}

fn switch_for(page: Page, label: SharedString, on: bool, c: Colors) -> Stateful<Div> {
    let id = match page {
        Page::Logs => "overview-logs-on",
        Page::Dictation => "overview-voice-on",
        Page::Browser => "overview-browser-on",
        Page::Computer => "overview-computer-on",
        Page::Connected => "overview-connected-on",
        Page::CodeSweep => "overview-codesweep-on",
    };
    switch(id, label, on, c)
}
