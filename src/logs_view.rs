//! The page of the log helper: the logs of the open thread's project, and what can be done with those shown.

use ks_code_logs::{Log, Request, Target};

use super::*;
use crate::logs::{self, Extension, Logs};

#[derive(Default)]
pub(super) struct LogsPage {
    pub shown: bool,
    /// None until the helper has answered.
    pub all: Option<Vec<Log>>,
    /// Also logs that the helper did not write.
    pub plain: bool,
    pub said: Option<SharedString>,
    /// One request at a time.
    pub work: Option<Task<()>>,
}

impl Shell {
    fn logs(&self) -> Option<Logs> {
        self.settings_path.as_deref().and_then(Path::parent).map(Logs::new)
    }

    fn logs_project(&self) -> Option<&Project> {
        let project = &self.open.as_ref()?.project;
        self.projects.iter().map(|(p, _)| p).find(|p| p.id == *project && p.folder.is_some())
    }

    /// The button for the page is only there when the page has something to work on.
    pub(super) fn logs_button(&self, l: Language, c: Colors, cx: &Context<Self>) -> Option<Stateful<Div>> {
        (self.settings.logs == Extension::On && self.logs_project().is_some()).then(|| button("logs", l.t("logs.title"), c).on_click(cx.listener(|this, _, window, cx| this.open_logs(window, cx))))
    }

    pub fn open_logs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_shown = false;
        self.popup = None;
        self.logs_page = LogsPage { shown: true, plain: self.logs_page.plain, ..Default::default() };
        self.ask_logs(Request::List, cx);
        self.focus_main(window, cx);
    }

    /// The helper has answered.
    pub fn logs_ready(&self) -> bool {
        self.logs_page.all.is_some()
    }

    /// The logs that the filter lets through: exactly those that a button acts on.
    pub(super) fn logs_shown(&self, cx: &App) -> Vec<Log> {
        let words = self.logs_filter.read(cx).text().to_owned();
        self.logs_page.all.iter().flatten().filter(|g| (g.own || self.logs_page.plain) && logs::has(g, &words)).cloned().collect()
    }

    pub(super) fn ask_logs(&mut self, request: Request, cx: &mut Context<Self>) {
        let (Some(helper), Some(folder)) = (self.logs(), self.logs_project().and_then(|p| p.folder.clone())) else { return };
        if self.logs_page.work.is_some() {
            return;
        }
        let list = matches!(request, Request::List);
        let work = cx.background_executor().spawn(async move {
            let folder = Path::new(&folder);
            let answer = helper.ask(folder, request)?;
            let all = if list { Vec::new() } else { helper.ask(folder, Request::List)?.logs };
            std::io::Result::Ok((answer, all))
        });
        self.logs_page.work = Some(cx.spawn(async move |this, cx| {
            let done = work.await;
            let _ = this.update(cx, |this, cx| {
                this.logs_page.work = None;
                let l = this.language();
                match done {
                    Ok((answer, all)) => {
                        this.logs_page.said = logs::said(l, &answer).map(Into::into);
                        this.logs_page.all = Some(if list { answer.logs } else { all });
                    }
                    Err(e) => {
                        this.logs_page.said = Some(l.with("logs.broken", "reason", &e.to_string()));
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Puts a log where the field says.
    pub(super) fn add_log(&mut self, cx: &mut Context<Self>) {
        let typed = self.logs_place.read(cx).text().to_owned();
        match logs::read_place(&typed).filter(|(_, name)| !name.is_empty()) {
            Some((at, name)) => {
                self.ask_logs(Request::Add { file: at.file, line: at.line, name: name.into() }, cx);
                self.logs_place.update(cx, |f, cx| f.set("", cx));
            }
            None => {
                self.logs_page.said = Some(self.language().t("logs.add.how"));
                cx.notify();
            }
        }
    }

    pub(super) fn logs_page(&self, l: Language, c: Colors, cx: &Context<Self>) -> Stateful<Div> {
        let shown = self.logs_shown(cx);
        let count = |off: bool| shown.iter().filter(|g| g.off == off).count();
        let (on, off) = (count(false), count(true));
        let plain = self.logs_page.plain;
        let targets = move |logs: &[Log], off: Option<bool>| -> Vec<Target> { logs.iter().filter(|g| off.is_none_or(|o| g.off == o)).map(|g| Target { file: g.file.clone(), line: g.line }).collect() };
        let act = |id: &'static str, key: &str, count: usize, make: fn(Vec<Target>, bool) -> Request, which: Option<bool>| {
            let targets = targets(&shown, which);
            button(id, l.with(key, "count", &count.to_string()), c).border_color(c.border).on_click(cx.listener(move |this, _, _, cx| this.ask_logs(make(targets.clone(), plain), cx)))
        };
        let simple = |id: &'static str, key: &str, make: fn() -> Request| button(id, l.t(key), c).border_color(c.border).on_click(cx.listener(move |this, _, _, cx| this.ask_logs(make(), cx)));
        let name = self.logs_project().map_or(String::new(), |p| p.name.clone());
        // A page of rows is enough to look at; the buttons still count and act on all that match.
        const ROWS: usize = 300;
        let rows = shown.iter().take(ROWS).enumerate().map(|(n, log)| {
            let text = SharedString::from(logs::line(log));
            div().when(log.off, |d| d.text_color(c.muted)).text_size(px(13.)).font(code_font()).truncate().child(text!(id = ("log", n), text))
        });
        let empty: Option<SharedString> = match &self.logs_page.all {
            // Without an answer there is only the reason.
            None => self.logs_page.work.is_some().then(|| l.t("logs.reading")),
            Some(_) if shown.is_empty() => Some(l.t("logs.none")),
            Some(_) if shown.len() > ROWS => Some(l.with("logs.more", "count", &(shown.len() - ROWS).to_string())),
            _ => None,
        };
        div().id("logs-page").overflow_y_scroll().flex().flex_col().size_full().items_center().p_6().child(
            div()
                .flex_none()
                .w_full()
                .max_w(px(760.))
                .flex()
                .flex_col()
                .gap_3()
                .child(heading("logs-title", l.with("logs.heading", "project", &name)))
                .child(self.logs_place.clone())
                .child(self.logs_filter.clone())
                .child(div().flex().items_center().justify_between().gap_4().child(div().flex_1().min_w_0().child(l.t("logs.plain"))).child(
                    switch("logs-plain", l.t("logs.plain"), plain, c).on_click(cx.listener(|this, _, _, cx| {
                        this.logs_page.plain ^= true;
                        cx.notify();
                    })),
                ))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .when(on > 0, |d| d.child(act("logs-comment", "logs.comment", on, |targets, plain| Request::Comment { targets, plain }, Some(false))))
                        .when(off > 0, |d| d.child(act("logs-uncomment", "logs.uncomment", off, |targets, _| Request::Uncomment { targets }, Some(true))))
                        .when(!shown.is_empty(), |d| d.child(act("logs-remove", "logs.remove", shown.len(), |targets, plain| Request::Remove { targets, plain }, None)))
                        .child(simple("logs-renumber", "logs.renumber", || Request::Renumber))
                        .child(simple("logs-undo", "logs.undo", || Request::Undo))
                        .child(button("logs-back", l.t("settings.back"), c).border_color(c.border).on_click(cx.listener(|this, _, window, cx| this.dismiss(window, cx)))),
                )
                .children(self.logs_page.said.clone().map(|said| div().id("logs-said").role(Role::Status).aria_label(said.clone()).child(text!(said))))
                .children(rows)
                .children(empty.map(|said| div().text_color(c.subtle).child(text!(said)))),
        )
    }

    /// The optional programs, and the log helper, which comes with the app.
    pub(super) fn extensions_section(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let state = self.settings.logs;
        let set = |to: fn(Extension) -> Extension| {
            cx.listener(move |this: &mut Shell, _: &gpui::ClickEvent, _, cx| {
                this.settings.logs = to(this.settings.logs);
                this.logs_page = LogsPage::default();
                if this.settings.logs == Extension::Removed
                    && let Some(Err(e)) = this.logs().map(|g| g.forget())
                {
                    this.error = Some(this.language().with("logs.broken", "reason", &e.to_string()));
                }
                this.save_settings();
                cx.notify();
            })
        };
        let there = state != Extension::Removed;
        let name = l.t("logs.helper");
        div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_6()
            .child(heading("extensions-title", l.t("extensions.title")))
            .child(div().text_size(px(13.)).text_color(c.subtle).child(text!(l.t("extensions.text"))))
            .children(self.extension_cards(l, c, cx))
            .child(div().pt_4())
            .child(
                div().flex().items_center().justify_between().gap_4().child(div().flex_1().min_w_0().child(name.clone())).when(there, |d| {
                    d.child(switch("logs-on", name, state == Extension::On, c).on_click(set(|now| if now == Extension::On { Extension::Off } else { Extension::On })))
                }),
            )
            .child(div().text_size(px(13.)).text_color(c.subtle).child(text!(l.t("logs.about"))))
            .child(div().flex().child(if there {
                button("logs-uninstall", l.t("extensions.remove"), c).border_color(c.border).on_click(set(|_| Extension::Removed))
            } else {
                button("logs-install", l.t("extensions.install"), c).border_color(c.border).on_click(set(|_| Extension::On))
            }))
    }
}
