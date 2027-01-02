//! Updates & Support: looking for a newer version, the local problem journal, and `"Report a problem"`.

use super::*;
use ks_code_core::journal::{self, ReportContext, ReportError, Severity};
use ks_code_core::journal_entry;
use ks_code_core::offline_ledger::{self, NoteKind, NoteSaveError};
use std::sync::{Mutex, OnceLock};

#[derive(Default)]
struct MirrorUiState {
    folder: Option<String>,
    checking: bool,
    detected_remote: Option<String>,
    remote_missing: bool,
    status: Option<SharedString>,
}

fn mirror_ui_state() -> &'static Mutex<MirrorUiState> {
    static STATE: OnceLock<Mutex<MirrorUiState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(MirrorUiState::default()))
}

impl Shell {
    pub(in crate::shell) fn reload_journal_cache(&mut self) {
        self.journal_loaded = true;
        let Some(data) = self.data_folder() else {
            self.saved_reports.clear();
            self.recent_journal.clear();
            self.ledger_open_notes_count = 0;
            self.ledger_fault_count = 0;
            return;
        };
        let now = journal::now_secs();
        self.saved_reports = journal::saved_reports_last_30_days_in(&data, &self.ledger, now);
        self.recent_journal = journal::recent_entries_in(&data, 5);
        self.ledger_open_notes_count = offline_ledger::load_open_notes(&data).len();
        self.ledger_fault_count = offline_ledger::load_fault_journal(&data, !self.settings.offline_fault_journal_off, offline_ledger::now_secs()).entries.len();
    }

    pub(in crate::shell) fn updates_and_support(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        div()
            .child(section_heading(Section::Updates, l))
            .child(self.updates_section(l, c, cx))
            .child(self.journal_section(l, c, cx))
            .child(self.offline_fault_journal_section(l, c, cx))
            .child(self.offline_note_section(l, c, cx))
            .child(self.problem_section(l, c, cx))
    }

    /// Spec 96 toggleable 15-day offline diagnostics journal (`<app_data_dir>/ledger/fault-journal.jsonl`).
    fn offline_fault_journal_section(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let on = !self.settings.offline_fault_journal_off;
        let toggle = switch("ledger-fault-on", l.t("ledger.fault.toggle"), on, c).on_click(cx.listener(|this, _, _, cx| {
            this.settings.offline_fault_journal_off = !this.settings.offline_fault_journal_off;
            offline_ledger::set_enabled(!this.settings.offline_fault_journal_off);
            this.save_settings();
            this.reload_journal_cache();
            cx.notify();
        }));
        let show = button("ledger-fault-show", l.t("ledger.show_folder"), c).border_color(c.border).on_click(cx.listener(|this, _, _, cx| {
            if let Some(data) = this.data_folder() {
                let folder = offline_ledger::ledger_dir(&data);
                let _ = std::fs::create_dir_all(&folder);
                cx.reveal_path(&folder);
            }
        }));
        let clear = button("ledger-fault-clear", l.t("ledger.fault.clear"), c).border_color(c.border).on_click(cx.listener(|this, _, _, cx| {
            if let Some(data) = this.data_folder() {
                let _ = offline_ledger::clear_fault_journal(&data);
            }
            this.reload_journal_cache();
            cx.notify();
        }));
        let count_line = l.with("ledger.fault.count", "count", &self.ledger_fault_count.to_string());
        div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_6()
            .child(heading("ledger-fault-title", l.t("ledger.fault.title")))
            .child(div().text_size(px(13.)).text_color(c.subtle).child(text!(l.t("ledger.fault.about"))))
            .child(setting_line(l.t("ledger.fault.toggle"), toggle))
            .child(div().text_size(px(12.)).text_color(c.subtle).child(text!(count_line)))
            .child(div().flex().flex_wrap().gap_2().child(show).child(clear))
    }

    /// Spec 96 offline `"Note an issue or idea"` modal/panel (`Bug | UX Polish | Idea`),
    /// auto-tagged with `app = "karya-code"`, `version`, `platform`, and `screen_id = "settings"`.
    fn offline_note_section(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let count_line = l.with("ledger.note.open_count", "count", &self.ledger_open_notes_count.to_string());
        let section = div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_6()
            .child(heading("ledger-note-title", l.t("ledger.note.title")))
            .child(div().text_size(px(13.)).text_color(c.subtle).child(text!(l.t("ledger.note.about"))))
            .child(div().text_size(px(12.)).text_color(c.subtle).child(text!(count_line)));
        if !self.ledger_note_open {
            return section.child(div().flex().child(button("ledger-note-open", l.t("ledger.note.open"), c).border_color(c.border).on_click(cx.listener(|this, _, _, cx| {
                this.ledger_note_open = true;
                this.ledger_note_status = None;
                this.reload_journal_cache();
                cx.notify();
            }))));
        }

        let kind_buttons = offline_ledger::ALL_NOTE_KINDS.into_iter().map(|kind| {
            let chosen = self.ledger_note_kind == kind;
            let key = match kind {
                NoteKind::Bug => "ledger.kind.bug",
                NoteKind::UxPolish => "ledger.kind.ux_polish",
                NoteKind::Idea => "ledger.kind.idea",
            };
            button(ElementId::Name(format!("ledger-kind-{}", kind.as_str()).into()), l.t(key), c)
                .border_color(if chosen { c.accent } else { c.border })
                .when(chosen, |d| d.bg(c.surface))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.ledger_note_kind = kind;
                    cx.notify();
                }))
        });

        let meta = format!(
            "{} · v{} · {} · {}",
            offline_ledger::APP_ID,
            crate::updates::VERSION,
            journal::system_label(),
            offline_ledger::SCREEN_SETTINGS
        );
        let save_btn = primary("ledger-note-save", l.t("ledger.note.save"), c).on_click(cx.listener(|this, _, _, cx| this.save_offline_ledger_note(cx)));
        let close_btn = button("ledger-note-close", l.t("ledger.note.close"), c).border_color(c.border).on_click(cx.listener(|this, _, _, cx| {
            this.ledger_note_open = false;
            this.ledger_note_status = None;
            cx.notify();
        }));

        section.child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded_md()
                .border_1()
                .border_color(c.border)
                .child(div().text_size(px(13.)).child(l.t("ledger.kind.title")))
                .child(div().flex().flex_wrap().gap_2().children(kind_buttons))
                .child(div().text_size(px(13.)).child(l.t("ledger.note.label")))
                .child(div().px_2().py_1().border_1().border_color(c.border).rounded_md().child(self.ledger_note.clone()))
                .child(div().text_size(px(12.)).text_color(c.subtle).child(text!(SharedString::from(meta))))
                .when_some(self.ledger_note_status.clone(), |d, msg| d.child(div().text_size(px(13.)).text_color(c.warning).child(text!(msg))))
                .child(div().flex().flex_wrap().gap_2().child(save_btn).child(close_btn)),
        )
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
            .child(self.journal_mirror_section(l, c, cx))
            .child(saved_list)
    }

    /// Optional private repository folder mirror (`Spec 34 §8`): OFF by default, owner chooses a
    /// folder and explicitly confirms its `origin` remote before Karya pushes entries there.
    fn journal_mirror_section(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let on = self.settings.journal_mirror_enabled;
        let folder = self.settings.journal_mirror_folder.clone();
        let confirmed_remote = self.settings.journal_mirror_remote.clone();
        let pending_push = self.settings.journal_mirror_pending_push;

        let (checking, detected_remote, remote_missing, status) = {
            let st = mirror_ui_state().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if st.folder == folder {
                (st.checking, st.detected_remote.clone(), st.remote_missing, st.status.clone())
            } else {
                (false, None, false, None)
            }
        };

        let toggle = switch("journal-mirror-on", l.t("journal.mirror.toggle"), on, c).on_click(cx.listener(|this, _, _, cx| {
            this.settings.journal_mirror_enabled = !this.settings.journal_mirror_enabled;
            this.save_settings();
            cx.notify();
        }));

        let choose = button("journal-mirror-choose", l.t("journal.mirror.choose_folder"), c)
            .border_color(c.border)
            .on_click(cx.listener(|this, _, _, cx| {
                let prompt = this.language().t("journal.mirror.choose_folder");
                let answer = cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some(prompt),
                });
                cx.spawn(async move |this, cx| {
                    let Ok(Ok(Some(paths))) = answer.await else { return };
                    let Some(path) = paths.into_iter().next() else { return };
                    let path_str = path.to_string_lossy().into_owned();
                    let _ = this.update(cx, |this, cx| {
                        this.settings.journal_mirror_folder = Some(path_str.clone());
                        // Force explicit confirmation whenever the folder changes.
                        this.settings.journal_mirror_remote = None;
                        this.settings.journal_mirror_pending_push = false;
                        this.save_settings();
                        this.check_journal_mirror_remote(path_str, cx);
                        cx.notify();
                    });
                })
                .detach();
            }));

        let check_btn = folder.clone().map(|f| {
            button("journal-mirror-check", l.t("journal.mirror.check_remote"), c)
                .border_color(c.border)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.check_journal_mirror_remote(f.clone(), cx);
                }))
        });

        let needs_confirm = detected_remote
            .as_deref()
            .is_some_and(|det| confirmed_remote.as_deref() != Some(det));
        let confirm_btn = needs_confirm.then(|| {
            let det = detected_remote.clone().unwrap_or_default();
            primary("journal-mirror-confirm", l.t("journal.mirror.confirm_remote"), c).on_click(cx.listener(move |this, _, _, cx| {
                this.settings.journal_mirror_remote = Some(det.clone());
                this.save_settings();
                if let Ok(mut st) = mirror_ui_state().lock() {
                    st.status = None;
                }
                cx.notify();
            }))
        });

        let folder_line = match &folder {
            Some(path) => l.with("journal.mirror.folder", "path", path),
            None => l.t("journal.mirror.no_folder"),
        };

        div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_4()
            .border_t_1()
            .border_color(c.hairline)
            .child(div().text_size(px(14.)).child(l.t("journal.mirror.title")))
            .child(div().text_size(px(12.)).text_color(c.subtle).child(text!(l.t("journal.mirror.about"))))
            .child(setting_line(l.t("journal.mirror.toggle"), toggle))
            .child(div().text_size(px(12.)).text_color(c.subtle).child(text!(folder_line)))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(choose)
                    .when_some(check_btn, |d, b| d.child(b))
                    .when_some(confirm_btn, |d, b| d.child(b)),
            )
            .when(checking, |d| d.child(div().text_size(px(12.)).text_color(c.subtle).child(l.t("journal.mirror.checking_remote"))))
            .when_some(detected_remote, |d, url| {
                d.child(div().text_size(px(12.)).text_color(c.subtle).child(text!(l.with("journal.mirror.remote_detected", "url", &url))))
            })
            .when(remote_missing && !checking, |d| {
                d.child(div().text_size(px(12.)).text_color(c.warning).child(l.t("journal.mirror.remote_missing")))
            })
            .when_some(confirmed_remote, |d, url| {
                d.child(div().text_size(px(12.)).text_color(c.text).child(text!(l.with("journal.mirror.remote_confirmed", "url", &url))))
            })
            .when(pending_push, |d| {
                d.child(div().text_size(px(12.)).text_color(c.warning).child(l.t("journal.mirror.pending_push")))
            })
            .when_some(status, |d, msg| {
                d.child(div().text_size(px(12.)).text_color(c.warning).child(text!(msg)))
            })
    }

    fn check_journal_mirror_remote(&mut self, folder: String, cx: &mut Context<Self>) {
        {
            let mut st = mirror_ui_state().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            st.folder = Some(folder.clone());
            st.checking = true;
            st.detected_remote = None;
            st.remote_missing = false;
            st.status = None;
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            let folder_bg = folder.clone();
            let detected = cx
                .background_executor()
                .spawn(async move {
                    let path = Path::new(&folder_bg);
                    let root = journal_entry::detect_repo_root(path)?;
                    journal_entry::detect_origin_remote(&root)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let mut st = mirror_ui_state().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if st.folder.as_deref() == Some(folder.as_str()) {
                    st.checking = false;
                    match detected {
                        Ok(url) => {
                            st.detected_remote = Some(url);
                            st.remote_missing = false;
                        }
                        Err(e) => {
                            st.detected_remote = None;
                            st.remote_missing = true;
                            st.status = Some(this.language().with("journal.mirror.retry_failed", "reason", &e.to_string()));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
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

    pub(in crate::shell) fn save_offline_ledger_note(&mut self, cx: &mut Context<Self>) {
        let l = self.language();
        let text = self.ledger_note.read(cx).text().to_owned();
        let Some(data) = self.data_folder() else { return };
        match offline_ledger::save_user_note(
            &data,
            offline_ledger::now_secs(),
            self.ledger_note_kind,
            crate::updates::VERSION,
            journal::system_label(),
            offline_ledger::SCREEN_SETTINGS,
            &text,
        ) {
            Ok(_) => {
                self.ledger_note.update(cx, |f, cx| f.set("", cx));
                self.ledger_note_status = Some(l.t("ledger.note.saved"));
                self.reload_journal_cache();
            }
            Err(NoteSaveError::Empty) => self.ledger_note_status = Some(l.t("ledger.note.empty")),
            Err(NoteSaveError::ContainsSecret) => self.ledger_note_status = Some(l.t("ledger.note.secret")),
            Err(NoteSaveError::Io(_)) => self.ledger_note_status = Some(l.t("ledger.note.failed")),
        }
        cx.notify();
    }
}
