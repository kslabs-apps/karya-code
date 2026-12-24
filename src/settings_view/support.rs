//! Updates & Support: looking for a newer version, the local problem journal, and `"Report a problem"`.

use super::*;
use ks_code_core::journal::{self, ReportContext, ReportError, Severity};

impl Shell {
    pub(in crate::shell) fn reload_journal_cache(&mut self) {
        self.journal_loaded = true;
        let Some(data) = self.data_folder() else {
            self.saved_reports.clear();
            self.recent_journal.clear();
            return;
        };
        let now = journal::now_secs();
        self.saved_reports = journal::saved_reports_last_30_days_in(&data, &self.ledger, now);
        self.recent_journal = journal::recent_entries_in(&data, 5);
    }

    pub(in crate::shell) fn updates_and_support(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        div()
            .child(section_heading(Section::Updates, l))
            .child(self.updates_section(l, c, cx))
            .child(self.journal_section(l, c, cx))
            .child(self.problem_section(l, c, cx))
    }

    /// `"Report a problem"` (`Spec 09 §7`): opens a small inline panel with what went wrong, how bad,
    /// auto-added context (version, system, place, provider, model, last 5 journal entries), and two
    /// choices: `"Save on this computer"` (sealed with the ledger's key) or `"Send to GitHub"` (public,
    /// version and system only).
    fn problem_section(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let section = div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_6()
            .child(heading("problem-title", l.t("problem_report.title")))
            .child(div().text_size(px(13.)).text_color(c.subtle).child(text!(l.t("journal.report.about"))));
        if !self.report_open {
            return section.child(div().flex().child(button("problem-report", l.t("problem_report.title"), c).border_color(c.border).on_click(cx.listener(|this, _, _, cx| {
                this.report_open = true;
                this.report_status = None;
                this.reload_journal_cache();
                cx.notify();
            }))));
        }

        let severity_buttons = Severity::ALL.into_iter().map(|sev| {
            let chosen = self.report_severity == sev;
            let key = match sev {
                Severity::CannotWork => "journal.severity.cannot_work",
                Severity::Annoying => "journal.severity.annoying",
                Severity::Idea => "journal.severity.idea",
            };
            button(ElementId::Name(format!("report-sev-{}", sev.word()).into()), l.t(key), c)
                .border_color(if chosen { c.accent } else { c.border })
                .when(chosen, |d| d.bg(c.surface))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.report_severity = sev;
                    cx.notify();
                }))
        });

        let provider = self.settings.model.as_ref().map(|m| m.provider.as_str());
        let model = self.settings.model.as_ref().map(|m| m.model.as_str());
        let meta = format!(
            "v{} · {} · settings · {} · {}",
            crate::updates::VERSION,
            journal::system_label(),
            provider.unwrap_or("-"),
            model.unwrap_or("-")
        );
        let url = problem_url(crate::updates::VERSION);
        let save_local = primary("report-save-local", l.t("journal.report.save_local"), c).on_click(cx.listener(|this, _, _, cx| this.save_journal_note(cx)));
        let send_github = button("report-send-github", l.t("journal.report.send_github"), c).border_color(c.border).on_click(move |_, _, cx| cx.open_url(&url));

        let context_box = div()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(c.hairline)
            .text_size(px(12.))
            .text_color(c.subtle)
            .child(l.t("journal.report.context"))
            .child(text!(SharedString::from(meta)))
            .children(self.recent_journal.iter().enumerate().map(|(i, e)| div().child(text!(id = ("report-ctx", i), SharedString::from(e.summary())))));

        section.child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded_md()
                .border_1()
                .border_color(c.border)
                .child(div().text_size(px(13.)).child(l.t("journal.note.title")))
                .child(div().px_2().py_1().border_1().border_color(c.border).rounded_md().child(self.journal_note.clone()))
                .child(div().text_size(px(13.)).child(l.t("journal.severity.title")))
                .child(div().flex().flex_wrap().gap_2().children(severity_buttons))
                .child(context_box)
                .child(div().text_size(px(12.)).text_color(c.subtle).child(text!(l.t("journal.report.github_note"))))
                .when_some(self.report_status.clone(), |d, msg| d.child(div().text_size(px(13.)).text_color(c.warning).child(text!(msg))))
                .child(div().flex().flex_wrap().gap_2().child(save_local).child(send_github)),
        )
    }

    /// Local-only problem journal: on/off toggle, show folder, delete, and decrypted saved reports
    /// from the last 30 days (cached on `Shell` so drawing never hits the disk).
    fn journal_section(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let on = !self.settings.journal_off;
        let toggle = switch("journal-on", l.t("journal.toggle"), on, c).on_click(cx.listener(|this, _, _, cx| {
            this.settings.journal_off = !this.settings.journal_off;
            journal::set_enabled(!this.settings.journal_off);
            this.save_settings();
            this.reload_journal_cache();
            cx.notify();
        }));
        let show = button("journal-show", l.t("journal.show"), c).border_color(c.border).on_click(cx.listener(|this, _, _, cx| {
            if let Some(data) = this.data_folder() {
                let folder = journal::folder_of(&data);
                let _ = std::fs::create_dir_all(&folder);
                cx.reveal_path(&folder);
            }
        }));
        let delete = button("journal-delete", l.t("journal.delete"), c).border_color(c.border).on_click(cx.listener(|this, _, _, cx| {
            if let Some(data) = this.data_folder() {
                let _ = journal::delete_all_in(&data);
            }
            this.reload_journal_cache();
            cx.notify();
        }));
        let saved_list = div()
            .flex()
            .flex_col()
            .gap_1()
            .pt_2()
            .child(div().text_size(px(13.)).child(l.t("journal.saved_reports.title")))
            .when(self.saved_reports.is_empty(), |d| d.child(div().text_size(px(12.)).text_color(c.subtle).child(text!(l.t("journal.saved_reports.empty")))))
            .children(self.saved_reports.iter().rev().enumerate().map(|(i, r)| {
                let sev_label = match r.severity.as_deref().and_then(Severity::from_word) {
                    Some(Severity::CannotWork) => l.t("journal.severity.cannot_work"),
                    Some(Severity::Annoying) => l.t("journal.severity.annoying"),
                    Some(Severity::Idea) => l.t("journal.severity.idea"),
                    None => SharedString::from("-"),
                };
                let date = journal::format_date(r.time);
                let meta = format!("{date} · {sev_label} · {}", r.model.as_deref().or(r.provider.as_deref()).unwrap_or("-"));
                div()
                    .flex()
                    .flex_col()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(c.hairline)
                    .child(div().text_size(px(13.)).child(text!(id = ("saved-report-note", i), SharedString::from(r.note.clone()))))
                    .child(div().text_size(px(12.)).text_color(c.subtle).child(text!(id = ("saved-report-meta", i), SharedString::from(meta))))
            }));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_6()
            .child(heading("journal-title", l.t("journal.title")))
            .child(div().text_size(px(13.)).text_color(c.subtle).child(text!(l.t("journal.text"))))
            .child(setting_line(l.t("journal.toggle"), toggle))
            .child(div().flex().flex_wrap().gap_2().child(show).child(delete))
            .child(saved_list)
    }

    pub(in crate::shell) fn save_journal_note(&mut self, cx: &mut Context<Self>) {
        let l = self.language();
        if self.settings.journal_off {
            self.report_status = Some(l.t("journal.report.off"));
            cx.notify();
            return;
        }
        let note = self.journal_note.read(cx).text().to_owned();
        let Some(data) = self.data_folder() else { return };
        let ctx = ReportContext {
            place: "settings",
            provider: self.settings.model.as_ref().map(|m| m.provider.as_str()),
            model: self.settings.model.as_ref().map(|m| m.model.as_str()),
        };
        match journal::record_report_in(&data, &self.ledger, &note, self.report_severity, ctx, journal::now_secs()) {
            Ok(()) => {
                self.journal_note.update(cx, |f, cx| f.set("", cx));
                self.report_status = Some(l.t("journal.report.saved"));
                self.reload_journal_cache();
            }
            Err(ReportError::ContainsSecret) => self.report_status = Some(l.t("journal.report.secret")),
            Err(ReportError::Empty) => self.report_status = Some(l.t("journal.report.empty")),
            Err(ReportError::Io(_)) => self.report_status = Some(l.t("journal.report.failed")),
        }
        cx.notify();
    }
}
