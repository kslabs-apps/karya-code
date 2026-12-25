//! Standalone New Project / Edit Context view (`mockups/karya-projects.html`, Spec 24 §4).
//!
//! Keeps draft state and validation pure so it can be wired into `Shell` later without touching
//! `shell.rs` here. Uses `crate::theme::Colors` for Light & Dark themes and vector birds from
//! `crate::birds_view`.

use gpui::{
    App, Context, EventEmitter, InteractiveElement, IntoElement, ParentElement, Render, Role,
    SharedString, StatefulInteractiveElement, Styled, Window, div, px,
};

use crate::birds_view::{AreaKind, BirdState, render_bird};
use crate::theme::Colors;

/// Maximum goal length specified in Spec 24 §4.
pub const MAX_GOAL_CHARS: usize = 4_000;

/// Lead model choices matching the mockup.
pub const LEAD_MODELS: &[&str] = &["Claude Opus", "DeepSeek", "Gemini"];
/// Agent model choices matching the mockup.
pub const AGENT_MODELS: &[&str] = &["DeepSeek Flash", "Claude Sonnet", "Same as the lead"];
/// Concurrency choices matching the mockup.
pub const AT_ONCE_OPTIONS: &[usize] = &[3, 5, 8];

/// Kind of context item attached to a project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FormItemKind {
    Folder,
    Github,
    Link,
    File,
}

impl FormItemKind {
    pub const fn label(self) -> &'static str {
        match self {
            FormItemKind::Folder => "Folder",
            FormItemKind::Github => "GitHub",
            FormItemKind::Link => "Link",
            FormItemKind::File => "File",
        }
    }

    pub const fn hint(self) -> &'static str {
        match self {
            FormItemKind::Folder => "Folder path, such as ~/Projects/my-app",
            FormItemKind::Github => "GitHub link, such as github.com/name/project",
            FormItemKind::Link => "Any web link: a design, a guide, a ticket",
            FormItemKind::File => "File name or path",
        }
    }
}

/// One folder, GitHub link, web link, or file inside the project's context list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormItem {
    pub kind: FormItemKind,
    pub value: String,
    /// Relevant for `Folder`: `true` means "Agents work here", `false` means "Only read".
    pub writable: bool,
}

impl FormItem {
    pub const fn permission_label(&self) -> &'static str {
        if self.writable {
            "Agents work here"
        } else {
            "Only read"
        }
    }
}

/// Editable draft for the New Project / Edit Context form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectFormDraft {
    pub name: String,
    pub goal: String,
    pub items: Vec<FormItem>,
    pub add_kind: FormItemKind,
    pub pending_input: String,
    pub name_error: Option<String>,
    pub item_error: Option<String>,
    pub lead_model: String,
    pub agent_model: String,
    pub at_once: usize,
    pub second_look: bool,
    /// Exact commands permanently allowed in this project (`D102`).
    pub always_allowed: Vec<String>,
}

impl ProjectFormDraft {
    pub fn empty() -> Self {
        Self {
            name: String::new(),
            goal: String::new(),
            items: Vec::new(),
            add_kind: FormItemKind::Folder,
            pending_input: String::new(),
            name_error: None,
            item_error: None,
            lead_model: LEAD_MODELS[0].to_string(),
            agent_model: AGENT_MODELS[0].to_string(),
            at_once: 5,
            second_look: true,
            always_allowed: Vec::new(),
        }
    }

    /// Sample draft matching `P0()` in `mockups/karya-projects.html`.
    pub fn sample_griha_hub() -> Self {
        Self {
            name: "Griha Hub".to_string(),
            goal: "Get version 2.0 ready: subtitles, faster start, the TV remote and simpler Hindi. Never delete a film.".to_string(),
            items: vec![
                FormItem {
                    kind: FormItemKind::Folder,
                    value: "~/Projects/griha-hub".to_string(),
                    writable: true,
                },
                FormItem {
                    kind: FormItemKind::Folder,
                    value: "~/Projects/shared-designs".to_string(),
                    writable: false,
                },
                FormItem {
                    kind: FormItemKind::Github,
                    value: "github.com/kslabs-apps/griha-hub".to_string(),
                    writable: false,
                },
                FormItem {
                    kind: FormItemKind::Link,
                    value: "developer.android.com/training/tv".to_string(),
                    writable: false,
                },
                FormItem {
                    kind: FormItemKind::File,
                    value: "design-2.0.pdf".to_string(),
                    writable: false,
                },
                FormItem {
                    kind: FormItemKind::File,
                    value: "test-films.csv".to_string(),
                    writable: false,
                },
            ],
            ..Self::empty()
        }
    }

    pub fn has_folder(&self) -> bool {
        self.items.iter().any(|i| i.kind == FormItemKind::Folder)
    }

    /// Adds `raw` using auto-classification with `self.add_kind` as fallback for plain text.
    pub fn add_raw_item(&mut self, raw: &str) -> Result<FormItem, &'static str> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            let msg = "Type or paste something first.";
            self.item_error = Some(msg.to_string());
            return Err(msg);
        }
        let existing_folder = self.has_folder();
        let item = classify_input(trimmed, existing_folder).unwrap_or_else(|| {
            let stripped = strip_scheme(trimmed).to_string();
            FormItem {
                kind: self.add_kind,
                value: stripped,
                writable: self.add_kind == FormItemKind::Folder && !existing_folder,
            }
        });
        if self.items.iter().any(|i| i.value == item.value) {
            let msg = "This is already in the list.";
            self.item_error = Some(msg.to_string());
            return Err(msg);
        }
        self.item_error = None;
        self.pending_input.clear();
        self.items.push(item.clone());
        Ok(item)
    }

    pub fn add_pending(&mut self) -> Result<FormItem, &'static str> {
        let text = self.pending_input.clone();
        self.add_raw_item(&text)
    }

    pub fn add_file(&mut self, file_name: &str) -> Result<FormItem, &'static str> {
        let trimmed = file_name.trim();
        if trimmed.is_empty() {
            let msg = "Type or paste something first.";
            self.item_error = Some(msg.to_string());
            return Err(msg);
        }
        if self.items.iter().any(|i| i.value == trimmed) {
            let msg = "This is already in the list.";
            self.item_error = Some(msg.to_string());
            return Err(msg);
        }
        let item = FormItem {
            kind: FormItemKind::File,
            value: trimmed.to_string(),
            writable: false,
        };
        self.item_error = None;
        self.items.push(item.clone());
        Ok(item)
    }

    pub fn remove_item(&mut self, index: usize) -> Option<FormItem> {
        if index < self.items.len() {
            self.item_error = None;
            Some(self.items.remove(index))
        } else {
            None
        }
    }

    pub fn remove_always_allowed(&mut self, index: usize) -> Option<String> {
        if index < self.always_allowed.len() {
            Some(self.always_allowed.remove(index))
        } else {
            None
        }
    }

    pub fn toggle_writable(&mut self, index: usize) {
        if let Some(item) = self.items.get_mut(index)
            && item.kind == FormItemKind::Folder
        {
            item.writable = !item.writable;
        }
    }

    pub fn submit(&mut self) -> Result<(), &'static str> {
        match validate_draft(self) {
            Ok(()) => {
                self.name_error = None;
                Ok(())
            }
            Err(msg) => {
                self.name_error = Some(msg.to_string());
                Err(msg)
            }
        }
    }
}

/// Events emitted by [`ProjectFormView`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectFormEvent {
    Create(ProjectFormDraft),
    PickFolder,
    PickFiles,
    ItemAdded(FormItem),
    ItemRemoved(FormItem),
    AlwaysAllowedRemoved(String),
    ValidationError(String),
}

fn strip_scheme(raw: &str) -> &str {
    if let Some(rest) = raw.strip_prefix("https://") {
        rest
    } else if let Some(rest) = raw.strip_prefix("http://") {
        rest
    } else if raw.len() >= 8 && raw[..8].eq_ignore_ascii_case("https://") {
        &raw[8..]
    } else if raw.len() >= 7 && raw[..7].eq_ignore_ascii_case("http://") {
        &raw[7..]
    } else {
        raw
    }
}

fn is_folder_path(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    raw == "~"
        || raw.starts_with("~/")
        || raw.starts_with('/')
        || (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/'))
}

/// Classifies pasted text as a GitHub link, web link, or folder path.
///
/// The first folder added to a project defaults to `writable = true` ("Agents work here"); any
/// subsequent folder defaults to `writable = false` ("Only read"). Returns `None` for empty text
/// or strings that do not match a GitHub link, URL, or folder path.
pub fn classify_input(raw: &str, existing_folder: bool) -> Option<FormItem> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let without_scheme = strip_scheme(trimmed);
    let had_scheme = without_scheme.len() != trimmed.len();
    if without_scheme.len() >= 11 && without_scheme[..11].eq_ignore_ascii_case("github.com/") {
        return Some(FormItem {
            kind: FormItemKind::Github,
            value: without_scheme.to_string(),
            writable: false,
        });
    }
    if had_scheme {
        return Some(FormItem {
            kind: FormItemKind::Link,
            value: without_scheme.to_string(),
            writable: false,
        });
    }
    if is_folder_path(trimmed) {
        return Some(FormItem {
            kind: FormItemKind::Folder,
            value: trimmed.to_string(),
            writable: !existing_folder,
        });
    }
    None
}

/// Validates a project draft before creating or saving it.
pub fn validate_draft(draft: &ProjectFormDraft) -> Result<(), &'static str> {
    if draft.name.trim().is_empty() {
        return Err("Give the project a name.");
    }
    if draft.goal.chars().count() > MAX_GOAL_CHARS {
        return Err("Goal must be 4,000 characters or fewer.");
    }
    for (idx, item) in draft.items.iter().enumerate() {
        if draft.items[..idx].iter().any(|prev| prev.value == item.value) {
            return Err("This is already in the list.");
        }
    }
    Ok(())
}

type EventCallback = Box<dyn Fn(&ProjectFormEvent, &mut App)>;

/// Standalone 2-column GPUI view for creating a project or editing its context.
pub struct ProjectFormView {
    pub draft: ProjectFormDraft,
    pub dark: bool,
    pub reduced_motion: bool,
    pub editing_context: bool,
    on_event: Option<EventCallback>,
}

impl EventEmitter<ProjectFormEvent> for ProjectFormView {}

impl ProjectFormView {
    pub fn new(draft: ProjectFormDraft, dark: bool) -> Self {
        Self {
            draft,
            dark,
            reduced_motion: false,
            editing_context: false,
            on_event: None,
        }
    }

    pub fn with_reduced_motion(mut self, reduced_motion: bool) -> Self {
        self.reduced_motion = reduced_motion;
        self
    }

    pub fn with_editing_context(mut self, editing: bool) -> Self {
        self.editing_context = editing;
        self
    }

    pub fn on_event(mut self, callback: impl Fn(&ProjectFormEvent, &mut App) + 'static) -> Self {
        self.on_event = Some(Box::new(callback));
        self
    }

    fn emit_event(&self, event: ProjectFormEvent, cx: &mut Context<Self>) {
        if let Some(cb) = &self.on_event {
            cb(&event, cx);
        }
        cx.emit(event);
    }

    fn render_add_buttons(&self, c: Colors, cx: &Context<Self>) -> impl IntoElement {
        let kinds = [
            (FormItemKind::Folder, "Add folder", "add-kind-folder"),
            (FormItemKind::Github, "Add GitHub link", "add-kind-github"),
            (FormItemKind::Link, "Add other link", "add-kind-link"),
        ];
        let mut row = div().flex().flex_wrap().gap_2().mb_2();
        for (kind, label, id) in kinds {
            let active = self.draft.add_kind == kind;
            row = row.child(
                div()
                    .id(id)
                    .role(Role::Button)
                    .aria_label(label)
                    .px_3()
                    .py_1p5()
                    .rounded_lg()
                    .border_1()
                    .border_color(if active { c.accent } else { c.border })
                    .bg(c.surface)
                    .text_color(if active { c.accent } else { c.text })
                    .text_size(px(14.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(c.raised))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.draft.add_kind = kind;
                        this.draft.item_error = None;
                        if kind == FormItemKind::Folder {
                            this.emit_event(ProjectFormEvent::PickFolder, cx);
                        }
                        cx.notify();
                    }))
                    .child(label),
            );
        }
        row.child(
            div()
                .id("add-files")
                .role(Role::Button)
                .aria_label("Add files")
                .px_3()
                .py_1p5()
                .rounded_lg()
                .border_1()
                .border_color(c.border)
                .bg(c.surface)
                .text_color(c.text)
                .text_size(px(14.0))
                .cursor_pointer()
                .hover(|s| s.bg(c.raised))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.emit_event(ProjectFormEvent::PickFiles, cx);
                }))
                .child("Add files"),
        )
    }

    fn render_items(&self, c: Colors, cx: &Context<Self>) -> impl IntoElement {
        if self.draft.items.is_empty() {
            return div()
                .text_size(px(13.0))
                .text_color(c.subtle)
                .pt_1()
                .child("Nothing added yet. You can also start without anything.");
        }
        let mut list = div().flex().flex_col();
        for (idx, item) in self.draft.items.iter().enumerate() {
            let value_label: SharedString = item.value.clone().into();
            let rm_aria: SharedString = format!("Remove {}", item.value).into();
            let mut row = div()
                .id(("form-item", idx))
                .flex()
                .items_center()
                .gap_3()
                .py_2()
                .border_t_1()
                .border_color(c.hairline)
                .child(
                    div()
                        .w(px(64.0))
                        .flex_none()
                        .text_size(px(13.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(c.accent)
                        .child(item.kind.label()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(14.0))
                        .text_color(c.text)
                        .child(value_label),
                );
            if item.kind == FormItemKind::Folder {
                let perm_text = item.permission_label();
                let perm_aria: SharedString =
                    format!("What agents may do in {}: {}", item.value, perm_text).into();
                row = row.child(
                    div()
                        .id(("form-item-perm", idx))
                        .role(Role::Button)
                        .aria_label(perm_aria)
                        .px_2p5()
                        .py_1()
                        .rounded_md()
                        .border_1()
                        .border_color(if item.writable { c.accent } else { c.border })
                        .bg(c.bg)
                        .text_size(px(13.0))
                        .text_color(if item.writable { c.accent } else { c.subtle })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.draft.toggle_writable(idx);
                            cx.notify();
                        }))
                        .child(perm_text),
                );
            }
            row = row.child(
                div()
                    .id(("form-item-remove", idx))
                    .role(Role::Button)
                    .aria_label(rm_aria)
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .text_size(px(13.0))
                    .text_color(c.subtle)
                    .cursor_pointer()
                    .hover(|s| s.bg(c.raised).text_color(c.text))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(removed) = this.draft.remove_item(idx) {
                            this.emit_event(ProjectFormEvent::ItemRemoved(removed), cx);
                        }
                        cx.notify();
                    }))
                    .child("Remove"),
            );
            list = list.child(row);
        }
        if !self.draft.always_allowed.is_empty() {
            list = list.child(
                div()
                    .pt_3()
                    .text_size(px(13.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(c.text)
                    .child("Always allowed"),
            );
            for (idx, cmd) in self.draft.always_allowed.iter().enumerate() {
                let cmd_label: SharedString = cmd.clone().into();
                let rm_aria: SharedString = format!("Remove always allowed command {cmd}").into();
                list = list.child(
                    div()
                        .id(("form-always-allowed", idx))
                        .flex()
                        .items_center()
                        .gap_3()
                        .py_1p5()
                        .border_t_1()
                        .border_color(c.hairline)
                        .child(div().flex_1().min_w_0().text_size(px(13.0)).text_color(c.text).child(cmd_label))
                        .child(
                            div()
                                .id(("form-always-allowed-remove", idx))
                                .role(Role::Button)
                                .aria_label(rm_aria)
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .text_size(px(13.0))
                                .text_color(c.subtle)
                                .cursor_pointer()
                                .hover(|s| s.bg(c.raised).text_color(c.text))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(removed) = this.draft.remove_always_allowed(idx) {
                                        this.emit_event(ProjectFormEvent::AlwaysAllowedRemoved(removed), cx);
                                    }
                                    cx.notify();
                                }))
                                .child("Remove"),
                        ),
                );
            }
        }
        list
    }

    fn render_right_column(&self, c: Colors, cx: &Context<Self>) -> impl IntoElement {
        let bird_state = BirdState {
            working: false,
            reduced_motion: self.reduced_motion,
            phase: 0.0,
        };
        let lead_card = div()
            .flex()
            .items_center()
            .gap_3()
            .p_3()
            .rounded_xl()
            .bg(c.surface)
            .border_1()
            .border_color(c.hairline)
            .child(render_bird(AreaKind::Lead, bird_state, 44.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(c.text)
                            .child("Lead"),
                    )
                    .child(self.render_model_pills("lead-model", LEAD_MODELS, &self.draft.lead_model, c, cx, true))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(c.subtle)
                            .child("Plans, gives out tasks, talks to you"),
                    ),
            );

        let agent_card = div()
            .flex()
            .items_center()
            .gap_3()
            .p_3()
            .rounded_xl()
            .bg(c.surface)
            .border_1()
            .border_color(c.hairline)
            .child(render_bird(AreaKind::Player, bird_state, 44.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(c.text)
                            .child("Agents"),
                    )
                    .child(self.render_model_pills("agent-model", AGENT_MODELS, &self.draft.agent_model, c, cx, false))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(c.subtle)
                            .child("Each one does one task in its own copy"),
                    ),
            );

        let mut at_once_row = div().flex().gap_2();
        for &count in AT_ONCE_OPTIONS {
            let active = self.draft.at_once == count;
            let count_str: SharedString = count.to_string().into();
            at_once_row = at_once_row.child(
                div()
                    .id(("at-once", count))
                    .role(Role::Button)
                    .aria_label(format!("{count} agents at the same time"))
                    .px_3()
                    .py_1p5()
                    .rounded_lg()
                    .border_1()
                    .border_color(if active { c.accent } else { c.border })
                    .bg(if active { c.accent } else { c.surface })
                    .text_color(if active { c.on_accent } else { c.text })
                    .text_size(px(14.0))
                    .font_weight(if active {
                        gpui::FontWeight::SEMIBOLD
                    } else {
                        gpui::FontWeight::NORMAL
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.draft.at_once = count;
                        cx.notify();
                    }))
                    .child(count_str),
            );
        }

        let second_look_label = if self.draft.second_look {
            "Another model takes a second look"
        } else {
            "Straight to me"
        };
        let primary_label = if self.editing_context {
            "Save context"
        } else {
            "Create project"
        };

        div()
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_w_0()
            .flex()
            .flex_col()
            .gap_4()
            .child(lead_card)
            .child(agent_card)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(c.text)
                            .child("Agents at the same time"),
                    )
                    .child(at_once_row),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(c.text)
                            .child("Before a task comes to you"),
                    )
                    .child(
                        div()
                            .id("second-look-toggle")
                            .role(Role::Switch)
                            .aria_label("Before a task comes to you")
                            .px_3()
                            .py_2()
                            .rounded_lg()
                            .border_1()
                            .border_color(if self.draft.second_look {
                                c.accent
                            } else {
                                c.border
                            })
                            .bg(c.surface)
                            .text_size(px(14.0))
                            .text_color(c.text)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.draft.second_look = !this.draft.second_look;
                                cx.notify();
                            }))
                            .child(second_look_label),
                    ),
            )
            .child(
                div()
                    .id("create-project-btn")
                    .role(Role::Button)
                    .aria_label(primary_label)
                    .w_full()
                    .py_2p5()
                    .px_4()
                    .rounded_lg()
                    .bg(c.accent)
                    .text_color(c.on_accent)
                    .text_size(px(15.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .flex()
                    .justify_center()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        match this.draft.submit() {
                            Ok(()) => {
                                let draft = this.draft.clone();
                                this.emit_event(ProjectFormEvent::Create(draft), cx);
                            }
                            Err(msg) => {
                                this.emit_event(
                                    ProjectFormEvent::ValidationError(msg.to_string()),
                                    cx,
                                );
                            }
                        }
                        cx.notify();
                    }))
                    .child(primary_label),
            )
            .child(
                div()
                    .text_size(px(13.0))
                    .text_color(c.subtle)
                    .child("You can change all of this later."),
            )
    }

    fn render_model_pills(
        &self,
        id_prefix: &'static str,
        choices: &'static [&'static str],
        selected: &str,
        c: Colors,
        cx: &Context<Self>,
        is_lead: bool,
    ) -> impl IntoElement {
        let mut row = div().flex().flex_wrap().gap_1p5();
        for (idx, &choice) in choices.iter().enumerate() {
            let active = selected == choice;
            row = row.child(
                div()
                    .id((id_prefix, idx))
                    .role(Role::Button)
                    .aria_label(choice)
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .border_1()
                    .border_color(if active { c.accent } else { c.border })
                    .bg(if active { c.raised } else { c.bg })
                    .text_size(px(13.0))
                    .text_color(if active { c.text } else { c.subtle })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if is_lead {
                            this.draft.lead_model = choice.to_string();
                        } else {
                            this.draft.agent_model = choice.to_string();
                        }
                        cx.notify();
                    }))
                    .child(choice),
            );
        }
        row
    }
}

impl Render for ProjectFormView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = Colors::new(self.dark);
        let heading = if self.editing_context {
            "Project context"
        } else {
            "New project"
        };
        let name_text: SharedString = if self.draft.name.is_empty() {
            "Enter a project name".into()
        } else {
            self.draft.name.clone().into()
        };
        let goal_text: SharedString = if self.draft.goal.is_empty() {
            "Describe what you want to achieve...".into()
        } else {
            self.draft.goal.clone().into()
        };
        let hint_text: SharedString = if self.draft.pending_input.is_empty() {
            self.draft.add_kind.hint().into()
        } else {
            self.draft.pending_input.clone().into()
        };
        let goal_count = self.draft.goal.chars().count();

        let left_column = div()
            .flex_grow(1.25)
            .flex_basis(px(0.0))
            .min_w_0()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(c.text)
                            .child("Project name"),
                    )
                    .child(
                        div()
                            .id("project-name-input")
                            .role(Role::TextInput)
                            .aria_label("Project name")
                            .px_3()
                            .py_2()
                            .rounded_lg()
                            .bg(c.bg)
                            .border_1()
                            .border_color(if self.draft.name_error.is_some() {
                                c.warning
                            } else {
                                c.border
                            })
                            .text_size(px(15.0))
                            .text_color(if self.draft.name.is_empty() {
                                c.muted
                            } else {
                                c.text
                            })
                            .child(name_text),
                    )
                    .children(self.draft.name_error.as_ref().map(|err| {
                        div()
                            .id("project-name-error")
                            .role(Role::Status)
                            .aria_label(err.clone())
                            .text_size(px(13.0))
                            .text_color(c.warning)
                            .child(err.clone())
                    })),
            )
            .child(
                div()
                    .p_4()
                    .rounded_xl()
                    .bg(c.surface)
                    .border_1()
                    .border_color(c.hairline)
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .text_size(px(16.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(c.text)
                            .child("Context"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(14.0))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(c.text)
                                            .child("What do you want to achieve?"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(if goal_count > MAX_GOAL_CHARS {
                                                c.warning
                                            } else {
                                                c.muted
                                            })
                                            .child(format!("{goal_count} / {MAX_GOAL_CHARS}")),
                                    ),
                            )
                            .child(
                                div()
                                    .id("project-goal-input")
                                    .role(Role::TextInput)
                                    .aria_label("What do you want to achieve?")
                                    .min_h(px(88.0))
                                    .p_3()
                                    .rounded_lg()
                                    .bg(c.bg)
                                    .border_1()
                                    .border_color(c.border)
                                    .text_size(px(14.0))
                                    .text_color(if self.draft.goal.is_empty() {
                                        c.muted
                                    } else {
                                        c.text
                                    })
                                    .child(goal_text),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(c.text)
                                    .child("Folders, links and files"),
                            )
                            .child(self.render_add_buttons(c, cx))
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .px_3()
                                            .py_2()
                                            .rounded_lg()
                                            .bg(c.bg)
                                            .border_1()
                                            .border_color(c.border)
                                            .text_size(px(14.0))
                                            .text_color(if self.draft.pending_input.is_empty() {
                                                c.muted
                                            } else {
                                                c.text
                                            })
                                            .child(hint_text),
                                    )
                                    .child(
                                        div()
                                            .id("add-item-btn")
                                            .role(Role::Button)
                                            .aria_label("Add")
                                            .px_3()
                                            .py_2()
                                            .rounded_lg()
                                            .border_1()
                                            .border_color(c.border)
                                            .bg(c.surface)
                                            .text_size(px(14.0))
                                            .text_color(c.text)
                                            .cursor_pointer()
                                            .hover(|s| s.bg(c.raised))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                match this.draft.add_pending() {
                                                    Ok(item) => this.emit_event(
                                                        ProjectFormEvent::ItemAdded(item),
                                                        cx,
                                                    ),
                                                    Err(msg) => this.emit_event(
                                                        ProjectFormEvent::ValidationError(
                                                            msg.to_string(),
                                                        ),
                                                        cx,
                                                    ),
                                                }
                                                cx.notify();
                                            }))
                                            .child("Add"),
                                    ),
                            )
                            .children(self.draft.item_error.as_ref().map(|err| {
                                div()
                                    .id("item-add-error")
                                    .role(Role::Status)
                                    .aria_label(err.clone())
                                    .text_size(px(13.0))
                                    .text_color(c.warning)
                                    .child(err.clone())
                            }))
                            .child(self.render_items(c, cx)),
                    ),
            );

        div()
            .id("project-form-view")
            .size_full()
            .p_6()
            .bg(c.bg)
            .text_color(c.text)
            .flex()
            .flex_col()
            .gap_5()
            .child(
                div()
                    .text_size(px(24.0))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(c.text)
                    .child(heading),
            )
            .child(
                div()
                    .flex()
                    .gap_8()
                    .items_start()
                    .child(left_column)
                    .child(self.render_right_column(c, cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[test]
    fn empty_name_is_rejected_with_inline_error() {
        let mut draft = ProjectFormDraft::empty();
        draft.name = "   ".to_string();
        assert_eq!(validate_draft(&draft), Err("Give the project a name."));
        assert_eq!(draft.submit(), Err("Give the project a name."));
        assert_eq!(draft.name_error.as_deref(), Some("Give the project a name."));

        draft.name = "Griha Hub".to_string();
        assert_eq!(draft.submit(), Ok(()));
        assert_eq!(draft.name_error, None);
    }

    #[test]
    fn goal_length_cap_matches_spec_24() {
        let mut draft = ProjectFormDraft::sample_griha_hub();
        draft.goal = "a".repeat(MAX_GOAL_CHARS);
        assert_eq!(validate_draft(&draft), Ok(()));
        draft.goal.push('b');
        assert_eq!(
            validate_draft(&draft),
            Err("Goal must be 4,000 characters or fewer.")
        );
    }

    #[test]
    fn duplicate_items_are_refused() {
        let mut draft = ProjectFormDraft::empty();
        assert!(draft.add_raw_item("https://github.com/kslabs-apps/karya").is_ok());
        assert_eq!(
            draft.add_raw_item("github.com/kslabs-apps/karya"),
            Err("This is already in the list.")
        );
        assert_eq!(
            draft.item_error.as_deref(),
            Some("This is already in the list.")
        );
        assert_eq!(draft.items.len(), 1);
    }

    #[test]
    fn first_folder_is_writable_and_second_is_only_read() {
        let first = classify_input("~/Projects/one", false).expect("folder");
        assert_eq!(first.kind, FormItemKind::Folder);
        assert!(first.writable);
        assert_eq!(first.permission_label(), "Agents work here");

        let second = classify_input("/Users/sumit/two", true).expect("folder");
        assert_eq!(second.kind, FormItemKind::Folder);
        assert!(!second.writable);
        assert_eq!(second.permission_label(), "Only read");

        let mut draft = ProjectFormDraft::empty();
        assert!(draft.add_raw_item("~/Projects/first").unwrap().writable);
        assert!(!draft.add_raw_item("~/Projects/second").unwrap().writable);
        draft.toggle_writable(1);
        assert!(draft.items[1].writable);
    }

    #[test]
    fn classify_input_recognizes_github_urls_and_folders() {
        assert_eq!(classify_input("   ", false), None);
        assert_eq!(classify_input("plain note", false), None);

        let gh = classify_input("https://github.com/kslabs-apps/griha-hub", false).unwrap();
        assert_eq!(gh.kind, FormItemKind::Github);
        assert_eq!(gh.value, "github.com/kslabs-apps/griha-hub");
        assert!(!gh.writable);

        let gh_bare = classify_input("github.com/kslabs-apps/karya", true).unwrap();
        assert_eq!(gh_bare.kind, FormItemKind::Github);
        assert_eq!(gh_bare.value, "github.com/kslabs-apps/karya");

        let url = classify_input("https://developer.android.com/training/tv", false).unwrap();
        assert_eq!(url.kind, FormItemKind::Link);
        assert_eq!(url.value, "developer.android.com/training/tv");

        let win = classify_input(r"C:\Projects\griha-hub", false).unwrap();
        assert_eq!(win.kind, FormItemKind::Folder);
        assert!(win.writable);
    }

    #[gpui::test]
    fn renders_cleanly_in_light_and_dark(cx: &mut TestAppContext) {
        let (_, visual_light) =
            cx.add_window_view(|_, _| ProjectFormView::new(ProjectFormDraft::sample_griha_hub(), false));
        visual_light.run_until_parked();

        let (_, visual_dark) =
            cx.add_window_view(|_, _| ProjectFormView::new(ProjectFormDraft::sample_griha_hub(), true));
        visual_dark.run_until_parked();
    }
}
