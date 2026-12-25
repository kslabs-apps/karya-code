//! Settings in two panes (`specs/settings.md`): a rail of sections on the left, or a strip above in a narrow window,
//! and the one section that is chosen. Only that section is drawn, and nothing of it is made before Settings open.
//! Each section has its file here, and each page of an extension too, so that what an extension adds stays in its own.

use super::*;
use super::extensions_view::{Doing, app_name};
use overview::page_title;

mod connectors;
mod ext_browser;
mod ext_computer;
mod ext_connected;
mod ext_dictation;
mod ext_logs;
mod ext_codesweep;
mod general;
mod models;
pub mod nav;
mod overview;
mod project;
mod support;

pub use nav::{Page, Section};

impl Shell {
    /// The section that is shown now.
    pub(in crate::shell) fn settings_section(&self) -> Section {
        nav::active(self.settings_at, self.open.is_some())
    }

    /// The page of an extension that is shown now, or None for the overview.
    pub(in crate::shell) fn extension_page(&self) -> Option<Page> {
        nav::page(self.settings_section(), self.extension_at)
    }

    /// Opens Settings at a section, and in Extensions at the page of one.
    pub fn show_settings_at(&mut self, section: Section, page: Option<Page>, window: &mut Window, cx: &mut Context<Self>) {
        self.show_settings(&ShowSettings, window, cx);
        self.settings_at = section;
        self.extension_at = page;
        if section == Section::Updates && !self.journal_loaded {
            self.reload_journal_cache();
        }
        cx.notify();
    }

    pub(in crate::shell) fn choose_section(&mut self, section: Section, cx: &mut Context<Self>) {
        self.settings_at = section;
        self.extension_at = None;
        self.popup = None;
        if section == Section::Updates && !self.journal_loaded {
            self.reload_journal_cache();
        }
        cx.notify();
    }

    /// Configure, or back to the overview with None.
    pub(in crate::shell) fn open_extension_page(&mut self, page: Option<Page>, cx: &mut Context<Self>) {
        self.extension_at = page;
        self.popup = None;
        cx.notify();
    }

    pub(in crate::shell) fn settings_page(&self, narrow: bool, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let shown = self.settings_section();
        let body = match shown {
            Section::General => self.general_section(l, c, cx),
            Section::Models => self.models_and_agents(l, c, cx),
            Section::Connectors => self.connectors_and_servers(l, c, cx),
            Section::Project => self.project_section(l, c, cx),
            Section::Extensions => match self.extension_page() {
                None => self.extensions_overview(l, c, cx),
                Some(page) => self.extension_layout(page, l, c, cx),
            },
            Section::Updates => self.updates_and_support(l, c, cx),
        };
        let content = div()
            .id("settings-page")
            .role(Role::TabPanel)
            .aria_label(l.t(shown.key()))
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .items_center()
            .p_6()
            .debug_selector(|| "settings-page".into())
            .child(div().flex_none().w_full().max_w(px(560.)).child(body));
        let nav = self.settings_nav(shown, narrow, l, c, cx);
        if narrow { div().flex().flex_col().size_full().child(nav).child(content) } else { div().flex().size_full().child(nav).child(content) }
    }

    /// The sections, as a rail beside the section or, in a narrow window, as a strip above it.
    fn settings_nav(&self, shown: Section, narrow: bool, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let tabs = div().id("settings-nav").role(Role::TabList).aria_label(l.t("settings.nav")).flex().gap_1();
        let tabs = if narrow { tabs.flex_wrap() } else { tabs.flex_col() }.children(tabs_of(self, shown, narrow, l, c, cx));
        let back = button("back", l.t("settings.back"), c).border_color(c.border).on_click(cx.listener(|this, _, window, cx| this.dismiss(window, cx)));
        let title = heading("settings-title", l.t("settings.title"));
        let around = div().debug_selector(|| "settings-nav".into());
        if narrow {
            around
                .flex_none()
                .flex()
                .flex_col()
                .gap_2()
                .px_4()
                .py_3()
                .border_b_1()
                .border_color(c.hairline)
                .child(div().flex().items_center().justify_between().gap_4().child(title).child(back))
                .child(tabs)
        } else {
            around
                .flex_none()
                .w(px(nav::RAIL_WIDTH))
                .h_full()
                .flex()
                .flex_col()
                .gap_3()
                .p_4()
                .border_r_1()
                .border_color(c.hairline)
                .child(title)
                .child(div().id("settings-rail").flex_1().min_h_0().overflow_y_scroll().child(tabs))
                .child(div().flex().child(back))
        }
    }
}

/// One tab for each section in the rail. Only the one that is shown has the colour of the text.
fn tabs_of(shell: &Shell, shown: Section, narrow: bool, l: Language, c: Colors, cx: &Context<Shell>) -> Vec<Stateful<Div>> {
    nav::sections(shell.open.is_some())
        .into_iter()
        .map(|section| {
            let chosen = section == shown;
            row(ElementId::Name(format!("section-{}", section.word()).into()), l.t(section.key()), chosen, c)
                .role(Role::Tab)
                .text_color(if chosen { c.text } else { c.subtle })
                .when(narrow, |d| d.flex_none().whitespace_nowrap())
                .child(l.t(section.key()))
                .on_click(cx.listener(move |this, _, _, cx| this.choose_section(section, cx)))
        })
        .collect()
}

/// A line with a name on the left and its control on the right.
pub(in crate::shell) fn setting_line(label: SharedString, control: impl IntoElement) -> Div {
    div().flex().items_center().justify_between().gap_4().child(div().flex_1().min_w_0().child(label)).child(control)
}

/// The heading of the section that is shown.
pub(in crate::shell) fn section_heading(section: Section, l: Language) -> Stateful<Div> {
    heading("section-title", l.t(section.key())).text_size(px(22.)).pb_2()
}

/// Small text under a control.
pub(in crate::shell) fn hint(said: SharedString, c: Colors) -> Div {
    div().text_size(px(13.)).text_color(c.subtle).child(text!(said))
}
