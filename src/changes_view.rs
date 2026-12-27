//! Standalone diff viewer with inline line comments and stale-file checks.
//!
//! Pure diff parsing (`parse_unified_diff`) and message formatting (`format_comments_message`)
//! stay free of window state so they can be tested and reused directly. [`ChangesView`] is a
//! standalone GPUI view that emits [`ChangesViewEvent::SendComments`] and can be wired into
//! `Shell` without coupling to it here.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, AppContext, Context, Entity, EventEmitter, Focusable, InteractiveElement,
    IntoElement, ListAlignment, ListState, ParentElement, Render, Role, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, div, list, px, relative,
};

use crate::field::{Field, FieldEvent};
use crate::theme::{BODY_LINE, COMPACT_LINE, Colors, code_font};

/// Kind of line inside a unified diff hunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLineKind {
    Context,
    Add,
    Del,
}

/// One line inside a [`DiffFile`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub old_line: Option<usize>,
    pub new_line: Option<usize>,
    /// Line text with no leading `+`, `-`, or space prefix.
    pub text: String,
}

impl DiffLine {
    /// The 1-indexed line number to attach a comment to: the new line for added/context lines,
    /// or the old line for deleted lines.
    pub fn comment_line(&self) -> usize {
        match self.kind {
            DiffLineKind::Del => self.old_line.unwrap_or(0),
            DiffLineKind::Add | DiffLineKind::Context => self.new_line.or(self.old_line).unwrap_or(0),
        }
    }
}

/// All parsed hunk lines for one file in a unified diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffFile {
    pub path: String,
    pub lines: Vec<DiffLine>,
}

/// Where collected line comments should be sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommentTarget {
    Helper(String),
    Conversation,
}

/// One comment attached to a specific line from a diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineComment {
    pub file: String,
    pub line: usize,
    pub line_text: String,
    pub comment: String,
}

/// Events emitted by [`ChangesView`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangesViewEvent {
    SendComments {
        target: CommentTarget,
        message: String,
        count: usize,
    },
}

struct HunkCursor {
    old_line: usize,
    old_rem: usize,
    new_line: usize,
    new_rem: usize,
}

fn strip_diff_path(raw: &str, prefix: &str) -> Option<String> {
    let before_tab = raw.split('\t').next().unwrap_or(raw).trim();
    if before_tab.is_empty() || before_tab == "/dev/null" {
        return None;
    }
    let cleaned = before_tab.strip_prefix(prefix).unwrap_or(before_tab);
    (!cleaned.is_empty()).then(|| cleaned.to_owned())
}

fn parse_git_diff_header(line: &str) -> Option<String> {
    let rest = line.strip_prefix("diff --git ")?;
    if let Some((_, right)) = rest.rsplit_once(" b/")
        && !right.trim().is_empty()
    {
        return Some(right.trim().to_owned());
    }
    rest.split_whitespace()
        .nth(1)
        .map(|p| p.strip_prefix("b/").unwrap_or(p).to_owned())
}

fn parse_hunk_range(token: &str, prefix: char) -> Option<(usize, usize)> {
    let body = token.strip_prefix(prefix)?;
    if let Some((start, count)) = body.split_once(',') {
        Some((start.parse().ok()?, count.parse().ok()?))
    } else {
        Some((body.parse().ok()?, 1))
    }
}

fn parse_hunk_header(line: &str) -> Option<HunkCursor> {
    let rest = line.strip_prefix("@@ ")?;
    let (ranges, _) = rest.split_once(" @@")?;
    let mut parts = ranges.split_whitespace();
    let (old_line, old_rem) = parse_hunk_range(parts.next()?, '-')?;
    let (new_line, new_rem) = parse_hunk_range(parts.next()?, '+')?;
    Some(HunkCursor {
        old_line,
        old_rem,
        new_line,
        new_rem,
    })
}

fn flush_file(files: &mut Vec<DiffFile>, current: &mut Option<DiffFile>) {
    if let Some(file) = current.take()
        && !file.path.is_empty()
        && !file.lines.is_empty()
    {
        files.push(file);
    }
}

/// Parses a unified diff (multi-file `diff --git` or standalone `---`/`+++` hunks) into
/// [`DiffFile`] entries with exact old/new line numbers and exact line text (without the
/// leading `+`, `-`, or space marker).
pub fn parse_unified_diff(diff: &str) -> Vec<DiffFile> {
    let mut files: Vec<DiffFile> = Vec::new();
    let mut current: Option<DiffFile> = None;
    let mut hunk: Option<HunkCursor> = None;

    for raw_line in diff.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);

        if let Some(cursor) = hunk.as_mut()
            && (cursor.old_rem > 0 || cursor.new_rem > 0)
        {
            if line.starts_with('\\') {
                continue;
            }
            let diff_line = if let Some(text) = line.strip_prefix('+') {
                if cursor.new_rem > 0 {
                    let n = cursor.new_line;
                    cursor.new_line += 1;
                    cursor.new_rem -= 1;
                    Some(DiffLine {
                        kind: DiffLineKind::Add,
                        old_line: None,
                        new_line: Some(n),
                        text: text.to_owned(),
                    })
                } else {
                    None
                }
            } else if let Some(text) = line.strip_prefix('-') {
                if cursor.old_rem > 0 {
                    let o = cursor.old_line;
                    cursor.old_line += 1;
                    cursor.old_rem -= 1;
                    Some(DiffLine {
                        kind: DiffLineKind::Del,
                        old_line: Some(o),
                        new_line: None,
                        text: text.to_owned(),
                    })
                } else {
                    None
                }
            } else if let Some(text) = line.strip_prefix(' ') {
                if cursor.old_rem > 0 && cursor.new_rem > 0 {
                    let (o, n) = (cursor.old_line, cursor.new_line);
                    cursor.old_line += 1;
                    cursor.new_line += 1;
                    cursor.old_rem -= 1;
                    cursor.new_rem -= 1;
                    Some(DiffLine {
                        kind: DiffLineKind::Context,
                        old_line: Some(o),
                        new_line: Some(n),
                        text: text.to_owned(),
                    })
                } else {
                    None
                }
            } else if line.is_empty() && cursor.old_rem > 0 && cursor.new_rem > 0 {
                let (o, n) = (cursor.old_line, cursor.new_line);
                cursor.old_line += 1;
                cursor.new_line += 1;
                cursor.old_rem -= 1;
                cursor.new_rem -= 1;
                Some(DiffLine {
                    kind: DiffLineKind::Context,
                    old_line: Some(o),
                    new_line: Some(n),
                    text: String::new(),
                })
            } else {
                None
            };

            if let Some(parsed) = diff_line {
                let file = current.get_or_insert_with(|| DiffFile {
                    path: String::new(),
                    lines: Vec::new(),
                });
                file.lines.push(parsed);
                if cursor.old_rem == 0 && cursor.new_rem == 0 {
                    hunk = None;
                }
                continue;
            }
            hunk = None;
        }

        if let Some(path) = parse_git_diff_header(line) {
            flush_file(&mut files, &mut current);
            current = Some(DiffFile {
                path,
                lines: Vec::new(),
            });
            hunk = None;
            continue;
        }

        if let Some(rest) = line.strip_prefix("--- ") {
            if let Some(existing) = current.as_ref()
                && !existing.lines.is_empty()
            {
                flush_file(&mut files, &mut current);
            }
            if let Some(path) = strip_diff_path(rest, "a/") {
                let file = current.get_or_insert_with(|| DiffFile {
                    path: String::new(),
                    lines: Vec::new(),
                });
                if file.path.is_empty() {
                    file.path = path;
                }
            }
            continue;
        }

        if let Some(rest) = line.strip_prefix("+++ ") {
            if let Some(path) = strip_diff_path(rest, "b/") {
                let file = current.get_or_insert_with(|| DiffFile {
                    path: String::new(),
                    lines: Vec::new(),
                });
                file.path = path;
            }
            continue;
        }

        if let Some(cursor) = parse_hunk_header(line) {
            hunk = Some(cursor);
        }
    }

    flush_file(&mut files, &mut current);
    files
}

fn is_safe_relative_path(path: &str) -> bool {
    let p = Path::new(path);
    !path.is_empty()
        && p.components().all(|c| {
            !matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
}

fn is_line_stale(
    comment: &LineComment,
    root: &Path,
    cache: &mut HashMap<String, Option<Vec<String>>>,
) -> bool {
    if comment.line == 0 || !is_safe_relative_path(&comment.file) {
        return true;
    }
    let lines = cache.entry(comment.file.clone()).or_insert_with(|| {
        let full = root.join(&comment.file);
        std::fs::read_to_string(full)
            .ok()
            .map(|text| text.lines().map(str::to_owned).collect())
    });
    match lines {
        Some(file_lines) => file_lines
            .get(comment.line - 1)
            .is_none_or(|actual| actual != &comment.line_text),
        None => true,
    }
}

/// Builds one combined message containing every comment's file path, line number, line text,
/// and comment. When `project_root` is `Some(root)`, each comment is checked against line `c.line`
/// (1-indexed) of `root.join(&c.file)`; if the file is missing or that line's text differs, the
/// note `(file changed since; original line <N> was: <old_text>)` is included without shifting
/// line numbers.
pub fn format_comments_message(comments: &[LineComment], project_root: Option<&Path>) -> String {
    if comments.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    if comments.len() == 1 {
        let _ = writeln!(out, "Comment on changed line:");
    } else {
        let _ = writeln!(out, "Comments on changed lines ({}):", comments.len());
    }
    let mut cache: HashMap<String, Option<Vec<String>>> = HashMap::new();
    for c in comments {
        let stale = project_root.is_some_and(|root| is_line_stale(c, root, &mut cache));
        if stale {
            let _ = writeln!(
                out,
                "- {}:{} (file changed since; original line {} was: {})",
                c.file, c.line, c.line, c.line_text
            );
        } else {
            let _ = writeln!(out, "- {}:{}", c.file, c.line);
        }
        let _ = writeln!(out, "  Line: {}", c.line_text);
        let _ = writeln!(out, "  Comment: {}", c.comment);
    }
    out.trim_end().to_owned()
}

/// Human-readable count text for collected comments.
pub fn comments_count_label(count: usize) -> String {
    if count == 1 {
        "1 comment".to_owned()
    } else {
        format!("{count} comments")
    }
}

/// Human-readable label for the Send button.
pub fn send_comments_label(count: usize) -> String {
    if count == 1 {
        "Send 1 comment".to_owned()
    } else {
        format!("Send {count} comments")
    }
}

/// Human-readable description of a [`CommentTarget`].
pub fn target_label(target: &CommentTarget) -> String {
    match target {
        CommentTarget::Helper(id) => format!("Helper {id}"),
        CommentTarget::Conversation => "Conversation".to_owned(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct EditingLine {
    file_idx: usize,
    line_idx: usize,
    file: String,
    line: usize,
    line_text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiffRow {
    FileHeader(usize),
    Line { file_idx: usize, line_idx: usize },
    Editor,
}

fn build_diff_rows(files: &[DiffFile], editing: Option<&EditingLine>) -> Vec<DiffRow> {
    let mut rows = Vec::new();
    for (file_idx, file) in files.iter().enumerate() {
        rows.push(DiffRow::FileHeader(file_idx));
        for line_idx in 0..file.lines.len() {
            rows.push(DiffRow::Line { file_idx, line_idx });
            if editing.is_some_and(|e| e.file_idx == file_idx && e.line_idx == line_idx) {
                rows.push(DiffRow::Editor);
            }
        }
    }
    rows
}

/// Standalone GPUI view showing parsed diff files and lines with inline commenting.
/// Uses a virtualized `ListState` so 500 changed files / 50,000 changed lines stay smooth (`Page 41` fault 3).
pub struct ChangesView {
    files: Vec<DiffFile>,
    rows: Vec<DiffRow>,
    list: ListState,
    comments: Vec<LineComment>,
    target: CommentTarget,
    project_root: Option<PathBuf>,
    dark: bool,
    editing: Option<EditingLine>,
    editor: Entity<Field>,
    _editor_sub: Subscription,
}

impl EventEmitter<ChangesViewEvent> for ChangesView {}

impl ChangesView {
    pub fn new(
        files: Vec<DiffFile>,
        target: CommentTarget,
        dark: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor = cx.new(|cx| {
            let mut field = Field::new("changes-comment-editor", 3, cx);
            field.set_words(
                "Comment on line".into(),
                "Write a comment on this line...".into(),
                cx,
            );
            field
        });
        let _editor_sub = cx.subscribe(&editor, |this, _, event: &FieldEvent, cx| match event {
            FieldEvent::Submit => {
                this.add_pending_comment(cx);
            }
            FieldEvent::Cancel | FieldEvent::AltSubmit => {
                this.cancel_comment_editor(cx);
            }
            FieldEvent::Changed => {
                cx.notify();
            }
            FieldEvent::SuggestionAccepted | FieldEvent::Up | FieldEvent::Down | FieldEvent::ImagePasted => {}
        });
        let rows = build_diff_rows(&files, None);
        let list = ListState::new(rows.len(), ListAlignment::Top, px(600.));
        Self {
            files,
            rows,
            list,
            comments: Vec::new(),
            target,
            project_root: None,
            dark,
            editing: None,
            editor,
            _editor_sub,
        }
    }

    fn rebuild_rows(&mut self) {
        self.rows = build_diff_rows(&self.files, self.editing.as_ref());
        self.list.reset(self.rows.len());
    }

    pub fn from_diff(
        diff: &str,
        target: CommentTarget,
        dark: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new(parse_unified_diff(diff), target, dark, cx)
    }

    pub fn with_project_root(mut self, root: Option<PathBuf>) -> Self {
        self.project_root = root;
        self
    }

    pub fn set_project_root(&mut self, root: Option<PathBuf>, cx: &mut Context<Self>) {
        self.project_root = root;
        cx.notify();
    }

    pub fn set_files(&mut self, files: Vec<DiffFile>, cx: &mut Context<Self>) {
        self.files = files;
        self.editing = None;
        self.rebuild_rows();
        self.editor.update(cx, |f, cx| f.set("", cx));
        cx.notify();
    }

    pub fn set_diff(&mut self, diff: &str, cx: &mut Context<Self>) {
        self.set_files(parse_unified_diff(diff), cx);
    }

    pub fn set_target(&mut self, target: CommentTarget, cx: &mut Context<Self>) {
        self.target = target;
        cx.notify();
    }

    pub fn set_dark(&mut self, dark: bool, cx: &mut Context<Self>) {
        self.dark = dark;
        cx.notify();
    }

    pub fn files(&self) -> &[DiffFile] {
        &self.files
    }

    pub fn comments(&self) -> &[LineComment] {
        &self.comments
    }

    pub fn target(&self) -> &CommentTarget {
        &self.target
    }

    pub fn editor(&self) -> &Entity<Field> {
        &self.editor
    }

    /// Opens the inline comment editor anchored beneath the given file/line index.
    pub fn open_comment_editor(
        &mut self,
        file_idx: usize,
        line_idx: usize,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(file) = self.files.get(file_idx) else {
            return;
        };
        let Some(line) = file.lines.get(line_idx) else {
            return;
        };
        self.editing = Some(EditingLine {
            file_idx,
            line_idx,
            file: file.path.clone(),
            line: line.comment_line(),
            line_text: line.text.clone(),
        });
        self.rebuild_rows();
        self.editor.update(cx, |f, cx| f.set("", cx));
        if let Some(win) = window {
            let focus = self.editor.read(cx).focus_handle(cx);
            win.focus(&focus, cx);
        }
        cx.notify();
    }

    /// Adds the text currently in the inline editor to the collected comments list.
    /// Returns `false` if no line is open or the text is blank.
    pub fn add_pending_comment(&mut self, cx: &mut Context<Self>) -> bool {
        let text = self.editor.read(cx).text().trim().to_owned();
        if text.is_empty() {
            return false;
        }
        let Some(editing) = self.editing.take() else {
            return false;
        };
        self.rebuild_rows();
        self.comments.push(LineComment {
            file: editing.file,
            line: editing.line,
            line_text: editing.line_text,
            comment: text,
        });
        self.editor.update(cx, |f, cx| f.set("", cx));
        cx.notify();
        true
    }

    pub fn cancel_comment_editor(&mut self, cx: &mut Context<Self>) {
        self.editing = None;
        self.rebuild_rows();
        self.editor.update(cx, |f, cx| f.set("", cx));
        cx.notify();
    }

    pub fn remove_comment(&mut self, index: usize, cx: &mut Context<Self>) -> Option<LineComment> {
        if index < self.comments.len() {
            let removed = self.comments.remove(index);
            cx.notify();
            Some(removed)
        } else {
            None
        }
    }

    /// Formats all collected comments into one message and emits
    /// [`ChangesViewEvent::SendComments`], then clears the pending comments.
    pub fn send_comments(&mut self, cx: &mut Context<Self>) -> bool {
        if self.comments.is_empty() {
            return false;
        }
        let count = self.comments.len();
        let message = format_comments_message(&self.comments, self.project_root.as_deref());
        let target = self.target.clone();
        self.comments.clear();
        self.editing = None;
        self.rebuild_rows();
        self.editor.update(cx, |f, cx| f.set("", cx));
        cx.emit(ChangesViewEvent::SendComments {
            target,
            message,
            count,
        });
        cx.notify();
        true
    }

    fn render_inline_editor(&self, editing: &EditingLine, c: Colors, cx: &Context<Self>) -> impl IntoElement {
        let heading: SharedString = format!("Comment on {}:{}", editing.file, editing.line).into();
        div()
            .id("changes-inline-editor")
            .role(Role::Group)
            .aria_label(heading.clone())
            .px_3()
            .py_2p5()
            .bg(c.raised)
            .border_t_1()
            .border_b_1()
            .border_color(c.border)
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_size(px(12.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(c.subtle)
                    .child(heading),
            )
            .child(self.editor.clone())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("changes-add-comment")
                            .role(Role::Button)
                            .aria_label("Add comment")
                            .px_3()
                            .py_1p5()
                            .rounded_md()
                            .bg(c.accent)
                            .text_color(c.on_accent)
                            .text_size(px(13.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.add_pending_comment(cx);
                            }))
                            .child("Add comment"),
                    )
                    .child(
                        div()
                            .id("changes-cancel-comment")
                            .role(Role::Button)
                            .aria_label("Cancel")
                            .px_3()
                            .py_1p5()
                            .rounded_md()
                            .border_1()
                            .border_color(c.border)
                            .bg(c.surface)
                            .text_color(c.text)
                            .text_size(px(13.0))
                            .cursor_pointer()
                            .hover(|s| s.bg(c.bg))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.cancel_comment_editor(cx);
                            }))
                            .child("Cancel"),
                    ),
            )
    }

    fn render_virtual_row(&self, idx: usize, c: Colors, cx: &Context<Self>) -> AnyElement {
        let Some(&row) = self.rows.get(idx) else {
            return div().into_any_element();
        };
        match row {
            DiffRow::FileHeader(file_idx) => {
                let Some(file) = self.files.get(file_idx) else {
                    return div().into_any_element();
                };
                let added = file.lines.iter().filter(|l| l.kind == DiffLineKind::Add).count();
                let removed = file.lines.iter().filter(|l| l.kind == DiffLineKind::Del).count();
                let path_label: SharedString = file.path.clone().into();
                div()
                    .id(("diff-file-heading", file_idx))
                    .role(Role::Heading)
                    .aria_label(path_label.clone())
                    .w_full()
                    .when(file_idx > 0, |d| d.mt_3())
                    .px_3()
                    .py_2()
                    .bg(c.raised)
                    .border_t_1()
                    .border_b_1()
                    .border_color(c.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font(code_font())
                            .text_size(px(13.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(c.text)
                            .child(path_label),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_size(px(11.5))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .when(added > 0, |d| d.child(div().text_color(c.added).child(format!("+{added}"))))
                            .when(removed > 0, |d| d.child(div().text_color(c.removed).child(format!("\u{2212}{removed}")))),
                    )
                    .into_any_element()
            }
            DiffRow::Line { file_idx, line_idx } => {
                let Some(file) = self.files.get(file_idx) else {
                    return div().into_any_element();
                };
                let Some(line) = file.lines.get(line_idx) else {
                    return div().into_any_element();
                };
                let (marker, row_bg, marker_color, gutter_color, kind_word) = match line.kind {
                    DiffLineKind::Add => ("+", c.added_bg, c.added, c.added, "Added"),
                    DiffLineKind::Del => ("\u{2212}", c.removed_bg, c.removed, c.removed, "Removed"),
                    DiffLineKind::Context => (" ", c.surface, c.muted, gpui::transparent_black(), "Context"),
                };
                let old_text: SharedString = line
                    .old_line
                    .map_or_else(|| " ".to_owned(), |n| n.to_string())
                    .into();
                let new_text: SharedString = line
                    .new_line
                    .map_or_else(|| " ".to_owned(), |n| n.to_string())
                    .into();
                let code_text: SharedString = line.text.clone().into();
                let line_no = line.comment_line();
                let line_aria: SharedString = format!(
                    "{kind_word} line {line_no} in {}: {}. Click to comment",
                    file.path, line.text
                )
                .into();
                let is_editing = self
                    .editing
                    .as_ref()
                    .is_some_and(|e| e.file_idx == file_idx && e.line_idx == line_idx);

                div()
                    .id(SharedString::from(format!("diff-line-{file_idx}-{line_idx}")))
                    .role(Role::Button)
                    .aria_label(line_aria)
                    .w_full()
                    .px_2()
                    .py_0p5()
                    .border_l_2()
                    .border_color(gutter_color)
                    .flex()
                    .items_start()
                    .gap_2()
                    .bg(if is_editing { c.raised } else { row_bg })
                    .hover(|s| s.bg(c.raised))
                    .cursor_pointer()
                    .font(code_font())
                    .text_size(px(12.5))
                    .line_height(relative(COMPACT_LINE))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_comment_editor(file_idx, line_idx, Some(window), cx);
                    }))
                    .child(
                        div()
                            .w(px(36.0))
                            .flex_none()
                            .text_color(c.muted)
                            .flex()
                            .justify_end()
                            .child(old_text),
                    )
                    .child(
                        div()
                            .w(px(36.0))
                            .flex_none()
                            .text_color(c.muted)
                            .flex()
                            .justify_end()
                            .child(new_text),
                    )
                    .child(
                        div()
                            .w(px(12.0))
                            .flex_none()
                            .text_color(marker_color)
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(marker),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(c.text)
                            .child(code_text),
                    )
                    .into_any_element()
            }
            DiffRow::Editor => match &self.editing {
                Some(editing) => self.render_inline_editor(editing, c, cx).into_any_element(),
                None => div().into_any_element(),
            },
        }
    }

    #[allow(dead_code)]
    fn render_file(
        &self,
        file_idx: usize,
        file: &DiffFile,
        c: Colors,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let path_label: SharedString = file.path.clone().into();
        let mut body = div()
            .id(("diff-lines", file_idx))
            .role(Role::List)
            .aria_label(format!("Lines in {}", file.path))
            .flex()
            .flex_col();

        for (line_idx, line) in file.lines.iter().enumerate() {
            let (marker, row_bg, marker_color, gutter_color, kind_word) = match line.kind {
                DiffLineKind::Add => ("+", c.added_bg, c.added, c.added, "Added"),
                DiffLineKind::Del => ("\u{2212}", c.removed_bg, c.removed, c.removed, "Removed"),
                DiffLineKind::Context => (" ", c.surface, c.muted, gpui::transparent_black(), "Context"),
            };
            let old_text: SharedString = line
                .old_line
                .map_or_else(|| " ".to_owned(), |n| n.to_string())
                .into();
            let new_text: SharedString = line
                .new_line
                .map_or_else(|| " ".to_owned(), |n| n.to_string())
                .into();
            let code_text: SharedString = line.text.clone().into();
            let line_no = line.comment_line();
            let line_aria: SharedString = format!(
                "{kind_word} line {line_no} in {}: {}. Click to comment",
                file.path, line.text
            )
            .into();
            let is_editing = self
                .editing
                .as_ref()
                .is_some_and(|e| e.file_idx == file_idx && e.line_idx == line_idx);

            let line_el = div()
                .id(SharedString::from(format!("diff-line-{file_idx}-{line_idx}")))
                .role(Role::Button)
                .aria_label(line_aria)
                .w_full()
                .px_2()
                .py_0p5()
                .border_l_2()
                .border_color(gutter_color)
                .flex()
                .items_start()
                .gap_2()
                .bg(if is_editing { c.raised } else { row_bg })
                .hover(|s| s.bg(c.raised))
                .cursor_pointer()
                .font(code_font())
                .text_size(px(12.5))
                .line_height(relative(COMPACT_LINE))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_comment_editor(file_idx, line_idx, Some(window), cx);
                }))
                .child(
                    div()
                        .w(px(36.0))
                        .flex_none()
                        .text_color(c.muted)
                        .flex()
                        .justify_end()
                        .child(old_text),
                )
                .child(
                    div()
                        .w(px(36.0))
                        .flex_none()
                        .text_color(c.muted)
                        .flex()
                        .justify_end()
                        .child(new_text),
                )
                .child(
                    div()
                        .w(px(12.0))
                        .flex_none()
                        .text_color(marker_color)
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(marker),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(c.text)
                        .child(code_text),
                );

            body = body.child(line_el);
            if is_editing && let Some(editing) = &self.editing {
                body = body.child(self.render_inline_editor(editing, c, cx));
            }
        }

        div()
            .id(("diff-file", file_idx))
            .rounded_lg()
            .border_1()
            .border_color(c.border)
            .bg(c.surface)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(
                div()
                    .id(("diff-file-heading", file_idx))
                    .role(Role::Heading)
                    .aria_label(path_label.clone())
                    .px_3()
                    .py_2()
                    .bg(c.raised)
                    .border_b_1()
                    .border_color(c.hairline)
                    .font(code_font())
                    .text_size(px(13.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(c.text)
                    .child(path_label),
            )
            .child(body)
    }

    fn render_comments_panel(&self, c: Colors, cx: &Context<Self>) -> impl IntoElement {
        let count = self.comments.len();
        let count_text: SharedString = comments_count_label(count).into();
        let send_text: SharedString = send_comments_label(count).into();
        let target_text: SharedString = format!("To: {}", target_label(&self.target)).into();

        let mut panel = div()
            .id("changes-comments-panel")
            .rounded_lg()
            .border_1()
            .border_color(c.border)
            .bg(c.surface)
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .id("changes-comments-count")
                                    .role(Role::Status)
                                    .aria_label(count_text.clone())
                                    .text_size(px(13.5))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(c.text)
                                    .child(count_text),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(c.subtle)
                                    .child(target_text),
                            ),
                    )
                    .child(
                        div()
                            .id("changes-send-comments")
                            .role(Role::Button)
                            .aria_label(send_text.clone())
                            .px_3()
                            .py_1p5()
                            .rounded_md()
                            .bg(c.accent)
                            .text_color(c.on_accent)
                            .text_size(px(13.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.send_comments(cx);
                            }))
                            .child(send_text),
                    ),
            );

        let mut list = div()
            .id("changes-comments-list")
            .role(Role::List)
            .aria_label("Collected comments")
            .flex()
            .flex_col()
            .gap_1p5();
        for (idx, item) in self.comments.iter().enumerate() {
            let loc: SharedString = format!("{}:{}", item.file, item.line).into();
            let snippet: SharedString = item.line_text.clone().into();
            let comment_text: SharedString = item.comment.clone().into();
            let rm_aria: SharedString =
                format!("Remove comment on {}:{}", item.file, item.line).into();
            list = list.child(
                div()
                    .id(("comment-item", idx))
                    .role(Role::ListItem)
                    .pt_2()
                    .border_t_1()
                    .border_color(c.hairline)
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .font(code_font())
                                    .text_size(px(12.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(c.accent)
                                    .child(loc),
                            )
                            .child(
                                div()
                                    .font(code_font())
                                    .text_size(px(12.0))
                                    .text_color(c.subtle)
                                    .child(snippet),
                            )
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .line_height(relative(BODY_LINE))
                                    .text_color(c.text)
                                    .child(comment_text),
                            ),
                    )
                    .child(
                        div()
                            .id(("comment-remove", idx))
                            .role(Role::Button)
                            .aria_label(rm_aria)
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .border_1()
                            .border_color(c.border)
                            .bg(c.bg)
                            .text_size(px(12.5))
                            .text_color(c.subtle)
                            .cursor_pointer()
                            .hover(|s| s.bg(c.raised).text_color(c.text))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.remove_comment(idx, cx);
                            }))
                            .child("Remove"),
                    ),
            );
        }
        panel = panel.child(list);
        panel
    }
}

impl Render for ChangesView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = Colors::new(self.dark);
        let mut content = div()
            .id("changes-view")
            .role(Role::Region)
            .aria_label("Changes")
            .size_full()
            .p_4()
            .bg(c.bg)
            .text_color(c.text)
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .id("changes-heading")
                            .role(Role::Heading)
                            .aria_label("Changes")
                            .text_size(px(18.0))
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(c.text)
                            .child("Changes"),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(c.subtle)
                            .child(SharedString::from(format!(
                                "To: {}",
                                target_label(&self.target)
                            ))),
                    ),
            );

        if !self.comments.is_empty() {
            content = content.child(self.render_comments_panel(c, cx));
        }

        if self.files.is_empty() {
            content = content.child(
                div()
                    .id("changes-empty")
                    .role(Role::Status)
                    .aria_label("No changes to show.")
                    .p_4()
                    .rounded_lg()
                    .bg(c.surface)
                    .border_1()
                    .border_color(c.hairline)
                    .text_size(px(13.5))
                    .text_color(c.subtle)
                    .child("No changes to show."),
            );
        } else {
            content = content.child(
                div()
                    .id("changes-list-wrap")
                    .flex_1()
                    .min_h_0()
                    .rounded_lg()
                    .border_1()
                    .border_color(c.border)
                    .bg(c.surface)
                    .overflow_hidden()
                    .child(
                        list(
                            self.list.clone(),
                            cx.processor(move |this, idx: usize, _, cx| {
                                this.render_virtual_row(idx, c, cx)
                            }),
                        )
                        .size_full(),
                    ),
            );
        }

        content
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::Look;
    use crate::strings::Language;
    use gpui::TestAppContext;
    use std::cell::RefCell;
    use std::rc::Rc;

    const MULTI_FILE_DIFF: &str = "\
diff --git a/src/alpha.rs b/src/alpha.rs
index 1111111..2222222 100644
--- a/src/alpha.rs
+++ b/src/alpha.rs
@@ -1,3 +1,4 @@ fn alpha() {
 let a = 1;
-let b = 2;
+let b = 20;
+let c = 30;
 let d = 4;
diff --git a/src/beta.rs b/src/beta.rs
index 3333333..4444444 100644
--- a/src/beta.rs
+++ b/src/beta.rs
@@ -10,2 +10,2 @@
 pub fn greet() {
-    println!(\"hi\");
+    println!(\"hello\");
";

    #[test]
    fn parse_unified_diff_tracks_multi_file_kinds_and_line_numbers() {
        let files = parse_unified_diff(MULTI_FILE_DIFF);
        assert_eq!(files.len(), 2);

        assert_eq!(files[0].path, "src/alpha.rs");
        assert_eq!(
            files[0].lines,
            vec![
                DiffLine {
                    kind: DiffLineKind::Context,
                    old_line: Some(1),
                    new_line: Some(1),
                    text: "let a = 1;".to_owned(),
                },
                DiffLine {
                    kind: DiffLineKind::Del,
                    old_line: Some(2),
                    new_line: None,
                    text: "let b = 2;".to_owned(),
                },
                DiffLine {
                    kind: DiffLineKind::Add,
                    old_line: None,
                    new_line: Some(2),
                    text: "let b = 20;".to_owned(),
                },
                DiffLine {
                    kind: DiffLineKind::Add,
                    old_line: None,
                    new_line: Some(3),
                    text: "let c = 30;".to_owned(),
                },
                DiffLine {
                    kind: DiffLineKind::Context,
                    old_line: Some(3),
                    new_line: Some(4),
                    text: "let d = 4;".to_owned(),
                },
            ]
        );

        assert_eq!(files[1].path, "src/beta.rs");
        assert_eq!(
            files[1].lines,
            vec![
                DiffLine {
                    kind: DiffLineKind::Context,
                    old_line: Some(10),
                    new_line: Some(10),
                    text: "pub fn greet() {".to_owned(),
                },
                DiffLine {
                    kind: DiffLineKind::Del,
                    old_line: Some(11),
                    new_line: None,
                    text: "    println!(\"hi\");".to_owned(),
                },
                DiffLine {
                    kind: DiffLineKind::Add,
                    old_line: None,
                    new_line: Some(11),
                    text: "    println!(\"hello\");".to_owned(),
                },
            ]
        );
    }

    #[test]
    fn parse_unified_diff_handles_new_file_and_single_line_hunks() {
        let diff = "\
diff --git a/notes.txt b/notes.txt
new file mode 100644
--- /dev/null
+++ b/notes.txt
@@ -0,0 +1 @@
+first line
\\ No newline at end of file
";
        let files = parse_unified_diff(diff);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "notes.txt");
        assert_eq!(
            files[0].lines,
            vec![DiffLine {
                kind: DiffLineKind::Add,
                old_line: None,
                new_line: Some(1),
                text: "first line".to_owned(),
            }]
        );
    }

    #[test]
    fn format_comments_combines_multiple_comments_into_one_message() {
        let comments = vec![
            LineComment {
                file: "src/alpha.rs".to_owned(),
                line: 2,
                line_text: "let b = 20;".to_owned(),
                comment: "Should this be a constant?".to_owned(),
            },
            LineComment {
                file: "src/beta.rs".to_owned(),
                line: 11,
                line_text: "    println!(\"hello\");".to_owned(),
                comment: "Use the localised greeting.".to_owned(),
            },
        ];

        let msg = format_comments_message(&comments, None);
        assert!(msg.contains("Comments on changed lines (2):"), "{msg}");
        assert!(msg.contains("src/alpha.rs:2"), "{msg}");
        assert!(msg.contains("let b = 20;"), "{msg}");
        assert!(msg.contains("Should this be a constant?"), "{msg}");
        assert!(msg.contains("src/beta.rs:11"), "{msg}");
        assert!(msg.contains("    println!(\"hello\");"), "{msg}");
        assert!(msg.contains("Use the localised greeting."), "{msg}");
        assert!(!msg.contains("file changed since"), "{msg}");
    }

    #[test]
    fn format_comments_reports_stale_file_without_shifting_line_numbers() {
        let dir = std::env::temp_dir().join(format!(
            "ks-code-changes-stale-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let file = dir.join("src/alpha.rs");

        // Fresh file matches line 2 exactly.
        std::fs::write(&file, "let a = 1;\nlet b = 20;\nlet c = 30;\n").unwrap();
        let comments = vec![LineComment {
            file: "src/alpha.rs".to_owned(),
            line: 2,
            line_text: "let b = 20;".to_owned(),
            comment: "Double check this value.".to_owned(),
        }];
        let fresh = format_comments_message(&comments, Some(&dir));
        assert!(!fresh.contains("file changed since"), "{fresh}");

        // Modify the file by inserting a line above: line 2 is now different, while line 3 holds
        // the old text. The formatter must report staleness and keep line 2 (never shift to 3).
        std::fs::write(&file, "// inserted\nlet a = 1;\nlet b = 20;\nlet c = 30;\n").unwrap();
        let stale = format_comments_message(&comments, Some(&dir));
        assert!(
            stale.contains("(file changed since; original line 2 was: let b = 20;)"),
            "{stale}"
        );
        assert!(stale.contains("src/alpha.rs:2"), "{stale}");
        assert!(!stale.contains("src/alpha.rs:3"), "{stale}");

        // Missing file also reports staleness.
        std::fs::remove_file(&file).unwrap();
        let missing = format_comments_message(&comments, Some(&dir));
        assert!(
            missing.contains("(file changed since; original line 2 was: let b = 20;)"),
            "{missing}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn two_comments_emit_one_message_routed_to_helper_or_conversation(cx: &mut TestAppContext) {
        for target in [
            CommentTarget::Helper("w2".to_owned()),
            CommentTarget::Conversation,
        ] {
            cx.update(|cx| {
                cx.set_global(Look::new(Language::English, false));
            });
            let emitted: Rc<RefCell<Vec<ChangesViewEvent>>> = Rc::default();
            let emitted_clone = emitted.clone();
            let target_expected = target.clone();
            let (view, visual) = cx.add_window_view(|_, cx| {
                ChangesView::from_diff(MULTI_FILE_DIFF, target.clone(), false, cx)
            });
            let _sub = visual.update(|_, cx| {
                cx.subscribe(&view, move |_, event: &ChangesViewEvent, _| {
                    emitted_clone.borrow_mut().push(event.clone());
                })
            });

            view.update(visual, |v, cx| {
                // First comment on src/alpha.rs line 2 ("let b = 20;")
                v.open_comment_editor(0, 2, None, cx);
                v.editor.update(cx, |f, cx| f.set("Rename b for clarity.", cx));
                assert!(v.add_pending_comment(cx));

                // Second comment on src/beta.rs line 11 ("    println!(\"hello\");")
                v.open_comment_editor(1, 2, None, cx);
                v.editor.update(cx, |f, cx| f.set("Return string instead.", cx));
                assert!(v.add_pending_comment(cx));

                assert_eq!(v.comments().len(), 2);
                assert!(v.send_comments(cx));
                assert!(v.comments().is_empty());
            });
            visual.run_until_parked();

            let events = emitted.borrow();
            assert_eq!(events.len(), 1);
            match &events[0] {
                ChangesViewEvent::SendComments {
                    target: got_target,
                    message,
                    count,
                } => {
                    assert_eq!(got_target, &target_expected);
                    assert_eq!(*count, 2);
                    assert!(message.contains("src/alpha.rs:2"), "{message}");
                    assert!(message.contains("let b = 20;"), "{message}");
                    assert!(message.contains("Rename b for clarity."), "{message}");
                    assert!(message.contains("src/beta.rs:11"), "{message}");
                    assert!(message.contains("    println!(\"hello\");"), "{message}");
                    assert!(message.contains("Return string instead."), "{message}");
                }
            }
        }
    }

    #[gpui::test]
    fn renders_cleanly_in_light_and_dark_themes(cx: &mut TestAppContext) {
        for dark in [false, true] {
            cx.update(|cx| {
                cx.set_global(Look::new(Language::English, dark));
            });
            let (view, visual) = cx.add_window_view(|_, cx| {
                ChangesView::from_diff(MULTI_FILE_DIFF, CommentTarget::Conversation, dark, cx)
            });
            visual.run_until_parked();

            // Open inline editor and add a comment, then re-render both states.
            view.update(visual, |v, cx| {
                v.open_comment_editor(0, 2, None, cx);
                v.editor.update(cx, |f, cx| f.set("Check this line.", cx));
            });
            visual.run_until_parked();

            view.update(visual, |v, cx| {
                assert!(v.add_pending_comment(cx));
                assert_eq!(v.comments().len(), 1);
                assert!(v.remove_comment(0, cx).is_some());
                assert!(v.comments().is_empty());
            });
            visual.run_until_parked();
        }
    }
}
