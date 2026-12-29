//! The right-hand Files & Changes pane and the middle file/diff viewer (`Page 41`, `Spec 42`).
//! Nothing is read before the person opens it, always away from the window's thread, and nothing
//! watches the disk or runs a timer while closed.

use std::collections::{BTreeMap, BTreeSet};

use ks_code_core::files::{self, ChangeKind, ChangedFile, GitState, Level, PAGE_BYTES};

use super::*;

/// A longer line is cut: it is no text to read, and slow to draw.
const LONGEST_LINE: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum FilesTab {
    #[default]
    Changed,
    All,
}

#[derive(Default)]
pub(super) struct Files {
    pub shown: bool,
    /// Active tab in the right-hand pane (`Changed` first when Git reports changes).
    pub tab: FilesTab,
    /// True once the person explicitly picked a tab for the current project.
    tab_chosen: bool,
    /// Whose files these are.
    project: Option<(ProjectId, PathBuf)>,
    /// The folders that are open, as paths in the project.
    pub open: BTreeSet<String>,
    /// What was read of each, or why it could not be.
    pub levels: HashMap<String, Result<Level, SharedString>>,
    /// None until git has answered; then none inside it when the project is in no repository.
    pub git: Option<Option<GitState>>,
    /// Detailed changed/staged/new/deleted/renamed files from `git_changed_files`.
    pub changed: Option<Vec<ChangedFile>>,
    /// Answers of an earlier project or refresh come too late.
    round: usize,
    pub preview: Option<Shown>,
}

/// The file or diff open in the middle of the window.
pub(super) struct Shown {
    path: String,
    /// Whether this file has uncommitted changes (shows the `Changes | File` switch).
    is_changed: bool,
    /// True when showing the file's diff (`ChangesView`), false when showing the whole file.
    showing_changes: bool,
    /// Scoped `ChangesView` for this single file (with line comments).
    diff_view: Option<Entity<crate::changes_view::ChangesView>>,
    /// None while the first page is read.
    pub lines: Option<Result<Vec<SharedString>, SharedString>>,
    /// Next byte offset to read from disk (`Page 41` fault 4), or `None` at EOF.
    next_offset: Option<u64>,
    total_bytes: u64,
    loading_more: bool,
    list: ListState,
}

impl Shell {
    /// The open thread's project, when it is a folder.
    pub(super) fn files_project(&self) -> Option<(ProjectId, PathBuf)> {
        let project = &self.open.as_ref()?.project;
        self.projects
            .iter()
            .map(|(p, _)| p)
            .find(|p| p.id == *project)
            .and_then(|p| Some((p.id.clone(), p.folder.as_ref()?.into())))
    }

    pub(super) fn files_shown(&self) -> bool {
        self.files.shown && self.files_project().is_some()
    }

    /// Shows or hides the right-hand Files pane, closing Agents and `/btw` (one pane at a time).
    pub(super) fn show_files(&mut self, shown: bool, cx: &mut Context<Self>) {
        let next = shown && self.files_project().is_some();
        self.files.shown = next;
        if next {
            // One right-hand pane at a time (`Page 41` §1).
            self.swarm_ui.open = false;
            self.invalidate_agents_pane();
            self.close_btw_for_other_pane();
            self.refresh_files(cx);
        }
        if self.settings.files_pane_open != next && self.files_project().is_some() {
            self.settings.files_pane_open = next;
            self.save_settings();
        }
        cx.notify();
    }

    /// Restores the remembered Files pane preference when opening a folder project (if no other pane is open).
    pub(super) fn sync_files_pane_pref(&mut self, cx: &mut Context<Self>) {
        if self.settings.files_pane_open
            && self.files_project().is_some()
            && !self.swarm_ui.open
            && self.btw_view.is_none()
        {
            if !self.files.shown {
                self.files.shown = true;
                self.refresh_files(cx);
            }
        } else if self.files_project().is_none() {
            self.files.shown = false;
        }
    }

    pub(super) fn toggle_files(&mut self, _: &ToggleFiles, _: &mut Window, cx: &mut Context<Self>) {
        self.show_files(!self.files_shown(), cx);
    }

    /// Opens the right-hand Files pane with this file and every folder on the way to it.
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
        files.git.is_some()
            && files.changed.is_some()
            && files.levels.contains_key("")
            && files.open.iter().all(|f| files.levels.contains_key(f))
            && files.preview.as_ref().is_none_or(|p| p.lines.is_some())
    }

    /// Reads again what is shown. Until the answers come, what was there stays.
    pub(super) fn refresh_files(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.files_project().filter(|_| self.files.shown) else { return };
        if self.files.project.as_ref() != Some(&project) {
            self.files = Files {
                shown: true,
                round: self.files.round,
                project: Some(project.clone()),
                ..Default::default()
            };
        }
        self.files.round += 1;
        let folder = project.1;
        let asked_state = folder.clone();
        let asked_changed = folder.clone();
        self.read_files(
            cx,
            move || (files::git_state(&asked_state), files::git_changed_files(&asked_changed)),
            |files, (git, changed)| {
                let has_git = git.is_some();
                let list = changed.unwrap_or_default();
                let has_changes = !list.is_empty();
                files.git = Some(git);
                files.changed = Some(list);
                if !has_git {
                    files.tab = FilesTab::All;
                } else if !files.tab_chosen {
                    files.tab = if has_changes { FilesTab::Changed } else { FilesTab::All };
                }
                if let Some(shown) = files.preview.as_mut()
                    && files.changed.as_ref().is_some_and(|cl| cl.iter().any(|cf| cf.path == shown.path))
                {
                    shown.is_changed = true;
                }
            },
        );
        for within in std::iter::once(String::new()).chain(self.files.open.clone()) {
            self.read_level(&folder, within, cx);
        }
        if let Some(path) = self.files.preview.as_ref().map(|p| p.path.clone()) {
            self.read_preview_first(&folder, path, cx);
        }
        cx.notify();
    }

    /// `read` runs in the background, and `keep` gets its answer unless something newer was asked.
    fn read_files<T: Send + 'static>(
        &self,
        cx: &mut Context<Self>,
        read: impl FnOnce() -> T + Send + 'static,
        keep: impl FnOnce(&mut Files, T) + 'static,
    ) {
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

    fn is_path_changed(&self, path: &str) -> bool {
        self.files
            .changed
            .as_ref()
            .is_some_and(|list| list.iter().any(|c| c.path == path))
    }

    pub(super) fn open_preview(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some((_, folder)) = self.files.project.clone() else { return };
        let is_changed = self.is_path_changed(path);
        self.files.preview = Some(Shown {
            path: path.to_owned(),
            is_changed,
            showing_changes: is_changed,
            diff_view: None,
            lines: None,
            next_offset: None,
            total_bytes: 0,
            loading_more: false,
            list: ListState::new(0, ListAlignment::Top, px(600.)),
        });
        self.settings_shown = false;
        self.logs_page.shown = false;
        self.changes_view = None;
        self.read_preview_first(&folder, path.to_owned(), cx);
        if is_changed {
            self.load_file_diff(&folder, path.to_owned(), cx);
        }
        cx.notify();
    }

    fn load_file_diff(&self, folder: &Path, path: String, cx: &mut Context<Self>) {
        // Attach the interactive `ChangesView` entity in Shell context once the background diff completes.
        let round = self.files.round;
        let folder_bg = folder.to_owned();
        let path_bg = path.clone();
        let work = cx.background_executor().spawn(async move {
            files::git_project_diff(&folder_bg, Some(&path_bg))
        });
        cx.spawn(async move |this, cx| {
            let diff = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.files.round != round {
                    return;
                }
                let root = this.files.project.as_ref().map(|(_, p)| p.clone());
                let dark = cx.global::<Look>().colors.bg == Colors::new(true).bg;
                let view = cx.new(|cx| {
                    crate::changes_view::ChangesView::from_diff(
                        &diff,
                        crate::changes_view::CommentTarget::Conversation,
                        dark,
                        cx,
                    )
                    .with_project_root(root)
                });
                let sub = cx.subscribe(&view, |this, _, event: &crate::changes_view::ChangesViewEvent, cx| {
                    let crate::changes_view::ChangesViewEvent::SendComments { target, message, .. } = event;
                    match target {
                        crate::changes_view::CommentTarget::Helper(helper_id) => {
                            if let Some(tid) = this.open.as_ref().map(|t| t.id.clone())
                                && let Some(running) = this.running.get_mut(tid.as_str())
                            {
                                let _ = running.turn.redirect_helper(helper_id, message);
                            }
                        }
                        crate::changes_view::CommentTarget::Conversation => {
                            this.composer.update(cx, |f, cx| {
                                f.set("", cx);
                                f.insert_untyped(message, cx);
                            });
                        }
                    }
                    this.files.preview = None;
                    cx.notify();
                });
                this._subscriptions.push(sub);
                if let Some(shown) = this.files.preview.as_mut().filter(|p| p.path == path) {
                    shown.diff_view = Some(view);
                    shown.is_changed = true;
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn read_preview_first(&self, folder: &Path, path: String, cx: &mut Context<Self>) {
        let (folder, asked, l) = (folder.to_owned(), path.clone(), self.language());
        let read = move || match files::preview_page(&folder, &asked, 0, PAGE_BYTES) {
            Ok(page) if page.is_binary => (Err(l.t("files.binary")), None, page.total_bytes),
            Ok(page) => {
                let lines = page.text.lines().map(|line| SharedString::from(shown_line(line))).collect::<Vec<_>>();
                (Ok(lines), page.next_offset, page.total_bytes)
            }
            Err(e) => (Err(l.with("files.unreadable", "reason", &e.to_string())), None, 0),
        };
        self.read_files(cx, read, move |files, (lines, next_offset, total_bytes)| {
            let Some(shown) = files.preview.as_mut().filter(|p| p.path == path) else { return };
            let footer = usize::from(next_offset.is_some());
            if shown.lines.as_ref() != Some(&lines) {
                shown.list.reset(lines.as_ref().map_or(0, Vec::len) + footer);
            }
            shown.lines = Some(lines);
            shown.next_offset = next_offset;
            shown.total_bytes = total_bytes;
            shown.loading_more = false;
        });
    }

    /// Loads the next 256 KB page of the open preview file off the window thread (`Page 41` fault 4).
    pub(super) fn load_more_preview(&mut self, cx: &mut Context<Self>) {
        let Some((_, folder)) = self.files.project.clone() else { return };
        let Some(shown) = self.files.preview.as_mut() else { return };
        let (Some(offset), false) = (shown.next_offset, shown.loading_more) else { return };
        shown.loading_more = true;
        let path = shown.path.clone();
        let read = move || files::preview_page(&folder, &path, offset, PAGE_BYTES).ok();
        let path_keep = self.files.preview.as_ref().map(|p| p.path.clone()).unwrap_or_default();
        self.read_files(cx, read, move |files, page_opt| {
            let Some(shown) = files.preview.as_mut().filter(|p| p.path == path_keep) else { return };
            shown.loading_more = false;
            let Some(page) = page_opt else { return };
            if let Some(Ok(existing)) = &mut shown.lines {
                let extra: Vec<SharedString> = page
                    .text
                    .lines()
                    .map(|line| SharedString::from(shown_line(line)))
                    .collect();
                existing.extend(extra);
                shown.next_offset = page.next_offset;
                shown.total_bytes = page.total_bytes;
                let total = existing.len() + usize::from(shown.next_offset.is_some());
                shown.list.splice(0..0, 0);
                shown.list.reset(total);
            }
        });
        cx.notify();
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

    /// Top-bar Files pane toggle button showing `"{branch} · {count} changed"` when closed (`Page 41` §9).
    pub(super) fn files_toggle_button(
        &self,
        viewport_w: f32,
        l: Language,
        c: Colors,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        self.files_project()?;
        let open = self.files_shown();
        let compact = viewport_w < 760.;
        let (summary, count) = match &self.files.git {
            Some(Some(git)) if git.changed > 0 => (
                l.with("files.changed", "branch", &git.branch)
                    .replace("{count}", &git.changed.to_string())
                    .into(),
                Some(git.changed),
            ),
            Some(Some(git)) => (l.with("files.clean", "branch", &git.branch), Some(0)),
            _ => (l.t("sidebar.files"), None),
        };
        let label = if open { l.t("sidebar.files") } else { summary.clone() };
        Some(
            div()
                .id("files-toggle")
                .role(Role::Button)
                .aria_label(label.clone())
                .aria_selected(open)
                .tooltip(crate::icons::tooltip(label, c))
                .focusable()
                .tab_stop(true)
                .flex_none()
                .h(px(28.))
                .px_2()
                .rounded(px(7.))
                .border_1()
                .border_color(if open { c.border } else { c.hairline })
                .when(open, |d| d.bg(c.raised))
                .flex()
                .items_center()
                .gap_1()
                .text_size(px(12.))
                .text_color(if open { c.text } else { c.subtle })
                .whitespace_nowrap()
                .cursor_pointer()
                .hover(|s| s.bg(c.raised).border_color(c.border).text_color(c.text))
                .focus_visible(|s| s.border_color(c.accent).shadow(crate::icons::focus_ring(c.accent)))
                .child(crate::icons::icon(crate::icons::Icon::Diff, 15.0, if open { c.text } else { c.subtle }))
                .when(!compact, |d| d.child(summary))
                .when(compact, |d| {
                    d.children(count.filter(|&n| n > 0).map(|n| div().text_color(c.warning).child(n.to_string())))
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.show_files(!this.files_shown(), cx);
                })),
        )
    }

    /// Right-hand Files & Changes pane (`Page 41` §1–10). Positioned beside the chat from `1050 px`,
    /// or overlaid below the `44 px` top bar on narrower windows — never lying over the top bar.
    pub(super) fn files_pane(
        &self,
        viewport_w: f32,
        l: Language,
        c: Colors,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if !self.files_shown() {
            return None;
        }
        let narrow = viewport_w < swarm_view::NARROW_VIEWPORT;
        let pane_w = 300.0_f32.min(viewport_w);
        let branch_label = match &self.files.git {
            Some(Some(git)) => SharedString::from(git.branch.clone()),
            Some(None) => l.t("files.no_git"),
            None => l.t("sidebar.files"),
        };
        let has_git = matches!(&self.files.git, Some(Some(_)));
        let changed_count = self.files.changed.as_ref().map_or(0, Vec::len);
        let active_tab = if has_git { self.files.tab } else { FilesTab::All };

        let tab_btn = |id: &'static str, label: SharedString, tab: FilesTab| {
            let on = active_tab == tab;
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label.clone())
                .aria_selected(on)
                .focusable()
                .tab_stop(true)
                .px_2p5()
                .py_1()
                .rounded(px(6.))
                .border_1()
                .border_color(gpui::transparent_black())
                .when(on, |d| d.bg(c.raised).text_color(c.text))
                .when(!on, |d| d.text_color(c.subtle))
                .text_size(px(12.))
                .cursor_pointer()
                .hover(|s| s.bg(c.hairline).text_color(c.text))
                .focus_visible(|s| s.border_color(c.accent).shadow(crate::icons::focus_ring(c.accent)))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.files.tab = tab;
                    this.files.tab_chosen = true;
                    cx.notify();
                }))
        };

        let mut rows: Vec<AnyElement> = Vec::new();
        if active_tab == FilesTab::Changed {
            self.changed_tree_rows(l, c, cx, &mut rows);
        } else {
            self.level_rows("", 0, l, c, cx, &mut rows);
        }

        let panel = div()
            .id("files-pane")
            .role(Role::Region)
            .aria_label(l.t("sidebar.files"))
            .flex()
            .flex_col()
            .flex_none()
            .w(px(pane_w))
            .h_full()
            .border_l_1()
            .border_color(c.hairline)
            .bg(c.surface)
            .child(
                div()
                    .flex_none()
                    .h(px(44.))
                    .px_3()
                    .border_b_1()
                    .border_color(c.hairline)
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .id("git-state")
                            .role(Role::Status)
                            .aria_label(branch_label.clone())
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(branch_label),
                    )
                    .child(
                        crate::icons::icon_button("refresh-files", crate::icons::Icon::Refresh, l.t("files.refresh"), c)
                            .on_click(cx.listener(|this, _, _, cx| this.refresh_files(cx))),
                    )
                    .child(
                        crate::icons::icon_button("files-close", crate::icons::Icon::X, l.t("files.close"), c)
                            .on_click(cx.listener(|this, _, _, cx| this.show_files(false, cx))),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .px_3()
                    .pt_2()
                    .pb_1()
                    .flex()
                    .items_center()
                    .gap_1()
                    .when(has_git, |d| {
                        d.child(tab_btn(
                            "files-tab-changed",
                            l.with("files.tab.changed", "count", &changed_count.to_string()),
                            FilesTab::Changed,
                        ))
                    })
                    .child(tab_btn("files-tab-all", l.t("files.tab.all"), FilesTab::All)),
            )
            .child(
                div()
                    .id("files-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_2()
                    .pb_2()
                    .children(rows),
            );

        if narrow {
            Some(
                deferred(
                    div()
                        .absolute()
                        .top(px(44.))
                        .bottom_0()
                        .right_0()
                        .w(px(pane_w))
                        .shadow_lg()
                        .occlude()
                        .child(panel),
                )
                .with_priority(3)
                .into_any_element(),
            )
        } else {
            Some(panel.into_any_element())
        }
    }

    fn changed_tree_rows(&self, l: Language, c: Colors, cx: &Context<Self>, rows: &mut Vec<AnyElement>) {
        let Some(changed) = &self.files.changed else {
            rows.push(
                div()
                    .px_2()
                    .py_2()
                    .text_size(px(12.5))
                    .text_color(c.muted)
                    .child(text!(id = "files-changed-loading", l.t("files.reading")))
                    .into_any_element(),
            );
            return;
        };
        if changed.is_empty() {
            rows.push(
                div()
                    .px_2()
                    .py_2()
                    .text_size(px(12.5))
                    .text_color(c.muted)
                    .child(text!(id = "files-no-changes", l.t("files.no_changes")))
                    .into_any_element(),
            );
            return;
        }
        // Group changed files by folder path, collapsing single-folder chains cleanly.
        let mut by_dir: BTreeMap<String, Vec<&ChangedFile>> = BTreeMap::new();
        for f in changed {
            let dir = match f.path.rsplit_once('/') {
                Some((d, _)) => d.to_owned(),
                None => String::new(),
            };
            by_dir.entry(dir).or_default().push(f);
        }
        for (dir, files_in_dir) in by_dir {
            let deep = if dir.is_empty() {
                0
            } else {
                rows.push(
                    div()
                        .h(px(26.))
                        .px_2()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .text_size(px(12.))
                        .text_color(c.subtle)
                        .child(crate::icons::icon(crate::icons::Icon::ChevD, 12.0, c.subtle))
                        .child(crate::icons::icon(crate::icons::Icon::Folder, 14.0, c.subtle))
                        .child(div().flex_1().min_w_0().truncate().child(dir.clone()))
                        .into_any_element(),
                );
                1
            };
            let indent = px(8. + 14. * deep as f32);
            for cf in files_in_dir {
                let file_name = cf.path.rsplit_once('/').map_or(cf.path.as_str(), |(_, n)| n);
                let chosen = self.files.preview.as_ref().is_some_and(|p| p.path == cf.path);
                let kind_color = match cf.kind {
                    ChangeKind::Added => c.added,
                    ChangeKind::Modified => c.warning,
                    ChangeKind::Deleted => c.removed,
                    ChangeKind::Renamed => c.accent,
                };
                let asked = cf.path.clone();
                let aria = SharedString::from(format!(
                    "{} {} +{} -{}",
                    cf.path,
                    cf.kind.letter(),
                    cf.added,
                    cf.removed
                ));
                rows.push(
                    row(
                        ElementId::Name(format!("cfile-{}", cf.path).into()),
                        aria,
                        chosen,
                        c,
                    )
                    .h(px(28.))
                    .pl(indent)
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(crate::icons::icon(crate::icons::Icon::File, 14.0, c.subtle))
                    .child(div().flex_1().min_w_0().truncate().text_size(px(12.5)).child(file_name.to_owned()))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(kind_color)
                            .child(cf.kind.letter()),
                    )
                    .when(cf.added > 0, |d| {
                        d.child(div().flex_none().text_size(px(11.)).text_color(c.added).child(format!("+{}", cf.added)))
                    })
                    .when(cf.removed > 0, |d| {
                        d.child(div().flex_none().text_size(px(11.)).text_color(c.removed).child(format!("\u{2212}{}", cf.removed)))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.open_preview(&asked, cx)))
                    .into_any_element(),
                );
            }
        }
    }

    fn folder_has_changes(&self, folder_path: &str) -> bool {
        let prefix = format!("{folder_path}/");
        self.files
            .changed
            .as_ref()
            .is_some_and(|list| list.iter().any(|c| c.path.starts_with(&prefix)))
    }

    fn level_rows(&self, within: &str, deep: usize, l: Language, c: Colors, cx: &Context<Self>, rows: &mut Vec<AnyElement>) {
        // Deeper ones stand no further in: the names need the room.
        let indent = px(8. + 12. * deep.min(8) as f32);
        let mut say = |said: SharedString| {
            let id = ElementId::Name(format!("files-said-{within}").into());
            rows.push(
                div()
                    .pl(indent)
                    .pr_2()
                    .text_size(px(12.5))
                    .text_color(c.muted)
                    .child(text!(id = id, said))
                    .into_any_element(),
            );
        };
        let level = match self.files.levels.get(within) {
            None => return say(l.t("files.reading")),
            Some(Err(reason)) => return say(l.with("files.unreadable", "reason", reason)),
            Some(Ok(level)) if level.items.is_empty() => return say(l.t("files.empty")),
            Some(Ok(level)) => level,
        };
        for item in &level.items {
            let path = if within.is_empty() {
                item.name.clone()
            } else {
                format!("{within}/{}", item.name)
            };
            let (open, name) = (self.files.open.contains(&path), SharedString::from(item.name.clone()));
            let chosen = self.files.preview.as_ref().is_some_and(|p| p.path == path);
            let icon_kind = if !item.folder {
                crate::icons::Icon::File
            } else if open {
                crate::icons::Icon::ChevD
            } else {
                crate::icons::Icon::ChevR
            };
            let changed_dot = item.folder && !open && self.folder_has_changes(&path);
            let (folder, asked) = (item.folder, path.clone());
            rows.push(
                row(ElementId::Name(format!("file-{path}").into()), name.clone(), chosen, c)
                    .when(folder, |d| d.aria_expanded(open))
                    .h(px(28.))
                    .pl(indent)
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(crate::icons::icon(icon_kind, 13.0, c.subtle))
                    .child(div().flex_1().min_w_0().truncate().text_size(px(12.5)).child(name))
                    .when(changed_dot, |d| {
                        d.child(div().flex_none().size(px(6.)).rounded_full().bg(c.warning))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if folder {
                            this.turn_folder(&asked, cx);
                        } else {
                            this.open_preview(&asked, cx);
                        }
                    }))
                    .into_any_element(),
            );
            if open {
                self.level_rows(&path, deep + 1, l, c, cx, rows);
            }
        }
        if level.more > 0 {
            let said = l.with("files.more", "count", &level.more.to_string());
            rows.push(
                div()
                    .pl(indent)
                    .text_size(px(12.))
                    .text_color(c.muted)
                    .child(text!(id = ElementId::Name(format!("files-more-{within}").into()), said))
                    .into_any_element(),
            );
        }
    }

    /// The file or diff in place of the conversation; the composer stays below it.
    pub(super) fn preview_page(&self, shown: &Shown, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let path = SharedString::from(shown.path.clone());
        let mode_btn = |id: &'static str, key: &str, want_changes: bool| {
            let on = shown.showing_changes == want_changes;
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(l.t(key))
                .aria_selected(on)
                .focusable()
                .tab_stop(true)
                .px_2()
                .py_0p5()
                .rounded(px(5.))
                .when(on, |d| d.bg(c.raised).text_color(c.text))
                .when(!on, |d| d.text_color(c.subtle))
                .text_size(px(12.))
                .cursor_pointer()
                .hover(|s| s.bg(c.hairline))
                .child(l.t(key))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(p) = this.files.preview.as_mut() {
                        p.showing_changes = want_changes;
                        cx.notify();
                    }
                }))
        };
        let header = div()
            .flex_none()
            .h(px(44.))
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .border_b_1()
            .border_color(c.hairline)
            .child(
                div()
                    .id("close-preview")
                    .role(Role::Button)
                    .aria_label(l.t("files.chat_back"))
                    .focusable()
                    .tab_stop(true)
                    .flex_none()
                    .px_2()
                    .py_1()
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_size(px(12.5))
                    .text_color(c.subtle)
                    .cursor_pointer()
                    .hover(|s| s.bg(c.hairline).text_color(c.text))
                    .child(crate::icons::icon(crate::icons::Icon::Back, 14.0, c.subtle))
                    .child(l.t("files.chat_back"))
                    .on_click(cx.listener(|this, _, window, cx| this.close_preview(window, cx))),
            )
            .child(
                div()
                    .id("preview-title")
                    .role(Role::Heading)
                    .aria_label(path.clone())
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font(code_font())
                    .text_size(px(13.))
                    .child(path),
            )
            .when(shown.is_changed, |d| {
                d.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_0p5()
                        .p_0p5()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(c.hairline)
                        .child(mode_btn("preview-mode-changes", "files.view.changes", true))
                        .child(mode_btn("preview-mode-file", "files.view.file", false)),
                )
            })
            .when(!shown.showing_changes && self.codesweep_ready(), |d| {
                let target_path = shown.path.clone();
                d.child(
                    button("format-whole-file", l.t("files.format_whole"), c)
                        .whitespace_nowrap()
                        .text_size(px(12.))
                        .border_color(c.border)
                        .on_click(cx.listener(move |this, _, _, cx| this.format_whole_preview_file(&target_path, cx))),
                )
            })
            .child(
                crate::icons::icon_button("add-path", crate::icons::Icon::At, l.t("files.add_path"), c)
                    .on_click(cx.listener(|this, _, window, cx| this.add_path(window, cx))),
            );
        let middle = div()
            .id("preview")
            .role(Role::Document)
            .aria_label(l.t("files.preview"))
            .flex_1()
            .min_h_0();
        let said = |said: SharedString| {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .text_color(c.subtle)
                .child(text!(said))
        };
        let middle = if shown.showing_changes {
            match &shown.diff_view {
                Some(view) => middle.child(view.clone()),
                None => middle.child(said(l.t("files.reading"))),
            }
        } else {
            match &shown.lines {
                None => middle.child(said(l.t("files.reading"))),
                Some(Err(why)) => middle.child(said(why.clone())),
                Some(Ok(lines)) if lines.is_empty() => middle.child(said(l.t("files.nothing"))),
                Some(Ok(_)) => middle.child(
                    list(
                        shown.list.clone(),
                        cx.processor(|this, n: usize, _, cx| this.preview_line(n, cx)),
                    )
                    .size_full(),
                ),
            }
        };
        div().flex().flex_col().size_full().child(header).child(middle)
    }

    fn preview_line(&self, n: usize, cx: &Context<Self>) -> AnyElement {
        let Look { language: l, colors: c } = *cx.global::<Look>();
        let Some(Shown {
            lines: Some(Ok(lines)),
            next_offset,
            total_bytes,
            loading_more,
            ..
        }) = &self.files.preview
        else {
            return div().into_any_element();
        };
        let line = div().px_4().text_size(px(13.)).when(n == 0, |d| d.pt_2());
        match lines.get(n) {
            // An empty line is as high as the others.
            Some(shown) if shown.is_empty() => line.font(code_font()).child("\u{A0}").into_any_element(),
            Some(shown) => line.font(code_font()).child(text!(id = ("line", n), shown.clone())).into_any_element(),
            None => {
                let more_label = if *loading_more {
                    l.t("files.loading_more")
                } else {
                    let loaded = next_offset.unwrap_or(0);
                    SharedString::from(format!(
                        "{} ({:.0}%)",
                        l.t("files.load_more"),
                        if *total_bytes > 0 {
                            (loaded as f64 / *total_bytes as f64 * 100.0).min(99.0)
                        } else {
                            0.0
                        }
                    ))
                };
                line.py_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        button("preview-load-more", more_label, c)
                            .border_color(c.border)
                            .text_size(px(12.))
                            .on_click(cx.listener(|this, _, _, cx| this.load_more_preview(cx))),
                    )
                    .into_any_element()
            }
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
