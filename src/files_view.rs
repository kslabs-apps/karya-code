//! The Files view of the sidebar, and the preview of one file in place of the conversation (`specs/files.md`).
//! Nothing is read before the person opens it, always away from the window's thread, and nothing watches the disk.

use std::collections::BTreeSet;

use ks_code_core::files::{self, GitState, Level, Preview};

use super::*;

/// A longer line is cut: it is no text to read, and slow to draw.
const LONGEST_LINE: usize = 2000;

#[derive(Default)]
pub(super) struct Files {
    pub shown: bool,
    /// Whose files these are.
    project: Option<(ProjectId, PathBuf)>,
    /// The folders that are open, as paths in the project.
    pub open: BTreeSet<String>,
    /// What was read of each, or why it could not be.
    pub levels: HashMap<String, Result<Level, SharedString>>,
    /// None until git has answered; then none inside it when the project is in no repository.
    pub git: Option<Option<GitState>>,
    /// Answers of an earlier project come too late.
    round: usize,
    pub preview: Option<Shown>,
}

/// The file in the preview.
pub(super) struct Shown {
    path: String,
    /// None while it is read.
    pub lines: Option<Result<Vec<SharedString>, SharedString>>,
    cut: bool,
    list: ListState,
}

impl Shell {
    /// The open thread's project, when it is a folder.
    fn files_project(&self) -> Option<(ProjectId, PathBuf)> {
        let project = &self.open.as_ref()?.project;
        self.projects.iter().map(|(p, _)| p).find(|p| p.id == *project).and_then(|p| Some((p.id.clone(), p.folder.as_ref()?.into())))
    }

    pub(super) fn files_shown(&self) -> bool {
        self.files.shown && self.hits.is_none() && self.files_project().is_some()
    }

    pub(super) fn show_files(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.files.shown = shown && self.files_project().is_some();
        if self.files.shown {
            self.search.update(cx, |f, cx| f.set("", cx));
            self.hits = None;
            self.refresh_files(cx);
        }
        cx.notify();
    }

    pub(super) fn toggle_files(&mut self, _: &ToggleFiles, _: &mut Window, cx: &mut Context<Self>) {
        self.show_files(!self.files_shown(), cx);
    }

    /// Opens the view with this file, and every folder on the way to it.
    pub fn look_at_file(&mut self, path: &str, cx: &mut Context<Self>) {
        self.show_files(true, cx);
        for (at, _) in path.match_indices('/') {
            if !self.files.open.contains(&path[..at]) {
                self.turn_folder(&path[..at], cx);
            }
        }
        self.open_preview(path, cx);
    }

    /// Everything that is shown has been read.
    pub fn files_ready(&self) -> bool {
        let files = &self.files;
        files.git.is_some() && files.levels.contains_key("") && files.open.iter().all(|f| files.levels.contains_key(f)) && files.preview.as_ref().is_none_or(|p| p.lines.is_some())
    }

    /// Reads again what is shown. Until the answers come, what was there stays.
    pub(super) fn refresh_files(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.files_project().filter(|_| self.files.shown) else { return };
        if self.files.project.as_ref() != Some(&project) {
            self.files = Files { shown: true, round: self.files.round, project: Some(project.clone()), ..Default::default() };
        }
        self.files.round += 1;
        let folder = project.1;
        let asked = folder.clone();
        self.read_files(cx, move || files::git_state(&asked), |files, git| files.git = Some(git));
        for within in std::iter::once(String::new()).chain(self.files.open.clone()) {
            self.read_level(&folder, within, cx);
        }
        if let Some(path) = self.files.preview.as_ref().map(|p| p.path.clone()) {
            self.read_preview(&folder, path, cx);
        }
        cx.notify();
    }

    /// `read` runs in the background, and `keep` gets its answer unless something newer was asked.
    fn read_files<T: Send + 'static>(&self, cx: &mut Context<Self>, read: impl FnOnce() -> T + Send + 'static, keep: impl FnOnce(&mut Files, T) + 'static) {
        let (round, work) = (self.files.round, cx.background_executor().spawn(async move { read() }));
        cx.spawn(async move |this, cx| {
            let answer = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.files.round == round {
                    keep(&mut this.files, answer);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn read_level(&self, folder: &Path, within: String, cx: &mut Context<Self>) {
        let (folder, asked) = (folder.to_owned(), within.clone());
        let read = move || files::level(&folder, &asked).map_err(|e| SharedString::from(e.to_string()));
        self.read_files(cx, read, move |files, level| {
            files.levels.insert(within, level);
        });
    }

    pub(super) fn turn_folder(&mut self, path: &str, cx: &mut Context<Self>) {
        if !self.files.open.remove(path)
            && let Some((_, folder)) = self.files.project.clone()
        {
            self.files.open.insert(path.to_owned());
            self.read_level(&folder, path.to_owned(), cx);
        }
        cx.notify();
    }

    pub(super) fn open_preview(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some((_, folder)) = self.files.project.clone() else { return };
        self.files.preview = Some(Shown { path: path.to_owned(), lines: None, cut: false, list: ListState::new(0, ListAlignment::Top, px(600.)) });
        self.settings_shown = false;
        self.logs_page.shown = false;
        self.read_preview(&folder, path.to_owned(), cx);
        cx.notify();
    }

    fn read_preview(&self, folder: &Path, path: String, cx: &mut Context<Self>) {
        let (folder, asked, l) = (folder.to_owned(), path.clone(), self.language());
        let read = move || match files::preview(&folder, &asked) {
            Ok(Preview::Text { text, cut }) => (Ok(text.lines().map(|line| SharedString::from(shown_line(line))).collect::<Vec<_>>()), cut),
            Ok(Preview::Binary) => (Err(l.t("files.binary")), false),
            Err(e) => (Err(l.with("files.unreadable", "reason", &e.to_string())), false),
        };
        self.read_files(cx, read, move |files, (lines, cut)| {
            let Some(shown) = files.preview.as_mut().filter(|p| p.path == path) else { return };
            // The same text stays where it was scrolled to.
            if shown.lines.as_ref() != Some(&lines) {
                shown.list.reset(lines.as_ref().map_or(0, Vec::len) + usize::from(cut));
            }
            (shown.lines, shown.cut) = (Some(lines), cut);
        });
    }

    pub(super) fn close_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.files.preview = None;
        self.focus_main(window, cx);
        cx.notify();
    }

    /// Writes the file's path where the cursor is in the question.
    pub(super) fn add_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.files.preview.as_ref().map(|p| p.path.clone()) else { return };
        let path = if path.contains(char::is_whitespace) { format!("`{path}`") } else { path };
        self.composer.update(cx, |f, cx| {
            let (text, at) = (f.text(), f.edit().selection());
            let before = if text[..at.start].ends_with(|c: char| !c.is_whitespace()) { " " } else { "" };
            let after = if text[at.end..].starts_with(char::is_whitespace) { "" } else { " " };
            f.insert(&format!("{before}{path}{after}"), window, cx);
        });
        self.focus_main(window, cx);
    }

    /// "Chats" and "Files" above the list. There are no files without a folder.
    pub(super) fn files_switch(&self, l: Language, c: Colors, cx: &Context<Self>) -> Option<Div> {
        self.files_project()?;
        let shown = self.files_shown();
        let side = |id: &'static str, key: &str, files: bool| {
            button(id, l.t(key), c)
                .aria_selected(files == shown)
                .flex_1()
                .min_w_0()
                .text_center()
                .map(|d| if files == shown { d.bg(c.raised) } else { d.text_color(c.subtle) })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.search.update(cx, |f, cx| f.set("", cx));
                    this.hits = None;
                    this.show_files(files, cx);
                }))
        };
        Some(div().flex().gap_1().px_2().pb_2().child(side("show-chats", "sidebar.chats", false)).child(side("show-files", "sidebar.files", true)))
    }

    pub(super) fn files_rows(&self, l: Language, c: Colors, cx: &Context<Self>) -> Vec<AnyElement> {
        let state: Option<SharedString> = match &self.files.git {
            Some(Some(git)) if git.changed == 0 => Some(l.with("files.clean", "branch", &git.branch)),
            Some(Some(git)) => Some(l.with("files.changed", "branch", &git.branch).replace("{count}", &git.changed.to_string()).into()),
            Some(None) => Some(l.t("files.no_git")),
            None => None,
        };
        let top = div()
            .flex()
            .items_center()
            .gap_1()
            .pl_2()
            .pb_1()
            .child(div().flex_1().min_w_0().text_size(px(13.)).text_color(c.subtle).children(state.map(|s| div().id("git-state").role(Role::Status).aria_label(s.clone()).truncate().child(s))))
            .child(crate::icons::icon_button("refresh-files", crate::icons::Icon::Refresh, l.t("files.refresh"), c).on_click(cx.listener(|this, _, _, cx| this.refresh_files(cx))));
        let mut rows = vec![top.into_any_element()];
        self.level_rows("", 0, l, c, cx, &mut rows);
        rows
    }

    fn level_rows(&self, within: &str, deep: usize, l: Language, c: Colors, cx: &Context<Self>, rows: &mut Vec<AnyElement>) {
        // Deeper ones stand no further in: the names need the room.
        let indent = px(8. + 12. * deep.min(8) as f32);
        let mut say = |said: SharedString| {
            let id = ElementId::Name(format!("files-said-{within}").into());
            rows.push(div().pl(indent).pr_2().text_size(px(13.)).text_color(c.muted).child(text!(id = id, said)).into_any_element());
        };
        let level = match self.files.levels.get(within) {
            None => return say(l.t("files.reading")),
            Some(Err(reason)) => return say(l.with("files.unreadable", "reason", reason)),
            Some(Ok(level)) if level.items.is_empty() => return say(l.t("files.empty")),
            Some(Ok(level)) => level,
        };
        for item in &level.items {
            let path = if within.is_empty() { item.name.clone() } else { format!("{within}/{}", item.name) };
            let (open, name) = (self.files.open.contains(&path), SharedString::from(item.name.clone()));
            let chosen = self.files.preview.as_ref().is_some_and(|p| p.path == path);
            let icon_kind = if !item.folder {
                crate::icons::Icon::File
            } else if open {
                crate::icons::Icon::ChevD
            } else {
                crate::icons::Icon::ChevR
            };
            let (folder, asked) = (item.folder, path.clone());
            rows.push(
                row(ElementId::Name(format!("file-{path}").into()), name.clone(), chosen, c)
                    .when(folder, |d| d.aria_expanded(open))
                    .pl(indent)
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(crate::icons::icon(icon_kind, 14.0, c.subtle))
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .on_click(cx.listener(move |this, _, _, cx| if folder { this.turn_folder(&asked, cx) } else { this.open_preview(&asked, cx) }))
                    .into_any_element(),
            );
            if open {
                self.level_rows(&path, deep + 1, l, c, cx, rows);
            }
        }
        if level.more > 0 {
            let said = l.with("files.more", "count", &level.more.to_string());
            rows.push(div().pl(indent).text_size(px(13.)).text_color(c.muted).child(text!(id = ElementId::Name(format!("files-more-{within}").into()), said)).into_any_element());
        }
    }

    /// The file in place of the conversation; the composer stays below it.
    pub(super) fn preview_page(&self, shown: &Shown, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let path = SharedString::from(shown.path.clone());
        let header = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(c.hairline)
            .child(div().id("preview-title").role(Role::Heading).aria_label(path.clone()).flex_1().min_w_0().truncate().text_size(px(14.)).child(path))
            .when(self.codesweep_ready(), |d| {
                let target_path = shown.path.clone();
                d.child(
                    button("format-whole-file", l.t("files.format_whole"), c)
                        .whitespace_nowrap()
                        .text_size(px(13.))
                        .border_color(c.border)
                        .on_click(cx.listener(move |this, _, _, cx| this.format_whole_preview_file(&target_path, cx))),
                )
            })
            .child(button("add-path", l.t("files.add_path"), c).whitespace_nowrap().text_size(px(13.)).border_color(c.border).on_click(cx.listener(|this, _, window, cx| this.add_path(window, cx))))
            .child(button("close-preview", l.t("files.close"), c).whitespace_nowrap().text_size(px(13.)).border_color(c.border).on_click(cx.listener(|this, _, window, cx| this.close_preview(window, cx))))
            .child(self.settings_button(l, c, cx));
        let middle = div().id("preview").role(Role::Document).aria_label(l.t("files.preview")).flex_1().min_h_0();
        let said = |said: SharedString| div().size_full().flex().items_center().justify_center().p_4().text_color(c.subtle).child(text!(said));
        let middle = match &shown.lines {
            None => middle.child(said(l.t("files.reading"))),
            Some(Err(why)) => middle.child(said(why.clone())),
            Some(Ok(lines)) if lines.is_empty() => middle.child(said(l.t("files.nothing"))),
            Some(Ok(_)) => middle.child(list(shown.list.clone(), cx.processor(|this, n: usize, _, cx| this.preview_line(n, cx))).size_full()),
        };
        div().flex().flex_col().size_full().child(header).child(middle)
    }

    fn preview_line(&self, n: usize, cx: &Context<Self>) -> AnyElement {
        let Look { language: l, colors: c } = *cx.global::<Look>();
        let Some(Shown { lines: Some(Ok(lines)), .. }) = &self.files.preview else { return div().into_any_element() };
        let line = div().px_4().text_size(px(13.)).when(n == 0, |d| d.pt_2());
        match lines.get(n) {
            // An empty line is as high as the others.
            Some(shown) if shown.is_empty() => line.font(code_font()).child("\u{A0}").into_any_element(),
            Some(shown) => line.font(code_font()).child(text!(id = ("line", n), shown.clone())).into_any_element(),
            None => line.py_2().text_color(c.subtle).child(text!(id = "preview-cut", l.t("files.cut"))).into_any_element(),
        }
    }
}

/// A line as it is drawn: without tabs, which have no width of their own, and not endless.
fn shown_line(line: &str) -> String {
    let end = line.floor_char_boundary(LONGEST_LINE);
    let mut shown = line[..end].replace('\t', "    ");
    if end < line.len() {
        shown.push('\u{2026}');
    }
    shown
}
