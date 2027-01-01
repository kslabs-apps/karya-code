//! Standalone New Project / Edit Context view (`mockups/karya-projects.html`, Spec 24 §4).
//!
//! Uses real [`Field`] entities for Project name, Goal (multiline, capped at 4,000 characters), and
//! Add link / folder. Supports two explicit modes:
//! - **New Project mode** ([`ProjectFormView::for_new`]): starts completely empty and never copies
//!   another project's `always_allowed` list.
//! - **Edit Project Context mode** ([`ProjectFormView::for_editing_context`]): pre-populated from an
//!   existing [`ProjectContext`], preserving saved models, folder permissions, and `always_allowed`
//!   commands with per-row Remove buttons.
//!
//! Model choices come strictly from the caller (`available_models: Vec<(id, label)>`) — never
//! hardcoded. All user-facing text is localized through [`Language`] and `lang/{en,hi}.json`.

use std::path::PathBuf;

use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Render, Role, SharedString, StatefulInteractiveElement, Styled, Subscription,
    Window, div, px, relative,
};
use ks_code_core::ledger::ModelRef;
use ks_code_core::projects_store::{AlwaysAllowedCommand, ContextItem, ProjectContext};

use crate::birds_view::{AreaKind, BirdState, render_bird};
use crate::field::{Field, FieldEvent};
use crate::shell::Look;
use crate::strings::{Language, Texts};
use crate::theme::{BODY_LINE, COMPACT_LINE, Colors};

/// Maximum goal length specified in Spec 24 §4.
pub const MAX_GOAL_CHARS: usize = 4_000;

/// Concurrency choices matching the mockup.
pub const AT_ONCE_OPTIONS: &[usize] = &[3, 5, 8];

/// Encodes a [`ModelRef`] as a stable string ID suitable for `available_models` `(id, label)`.
pub fn model_ref_id(m: &ModelRef) -> String {
    format!("{}::{}", m.provider, m.model)
}

/// Decodes a model ID produced by [`model_ref_id`] back into a [`ModelRef`].
/// Returns `None` for empty strings (meaning unset / "Same as the lead").
pub fn parse_model_ref_id(id: &str) -> Option<ModelRef> {
    let trimmed = id.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (provider, model) = trimmed.split_once("::")?;
    if provider.is_empty() || model.is_empty() {
        return None;
    }
    Some(ModelRef::new(provider, model))
}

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

    pub const fn label_key(self) -> &'static str {
        match self {
            FormItemKind::Folder => "project_form.kind.folder",
            FormItemKind::Github => "project_form.kind.github",
            FormItemKind::Link => "project_form.kind.link",
            FormItemKind::File => "project_form.kind.file",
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

    pub const fn hint_key(self) -> &'static str {
        match self {
            FormItemKind::Folder => "project_form.hint.folder",
            FormItemKind::Github => "project_form.hint.github",
            FormItemKind::Link => "project_form.hint.link",
            FormItemKind::File => "project_form.hint.file",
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

    pub const fn permission_key(&self) -> &'static str {
        if self.writable {
            "project_form.perm.writable"
        } else {
            "project_form.perm.readonly"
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
    /// Selected lead model ID from `available_models`, or empty when unset.
    pub lead_model: String,
    /// Selected agent model ID from `available_models`, or empty for "Same as the lead".
    pub agent_model: String,
    pub at_once: usize,
    pub second_look: bool,
    /// Exact commands permanently allowed in this project (`D102`). Empty in New Project mode.
    pub always_allowed: Vec<String>,
    /// Full `(folder, command)` entries retained in Edit mode so removal preserves folder scoping.
    pub always_allowed_entries: Vec<AlwaysAllowedCommand>,
    /// Currently active workspace folder for multi-folder projects (Spec 84 Batch 3).
    pub active_folder: Option<String>,
}

impl ProjectFormDraft {
    /// Completely empty draft for creating a new project.
    /// Never copies another project's `always_allowed` list or hardcoded model names.
    pub fn empty() -> Self {
        Self {
            name: String::new(),
            goal: String::new(),
            items: Vec::new(),
            add_kind: FormItemKind::Folder,
            pending_input: String::new(),
            name_error: None,
            item_error: None,
            lead_model: String::new(),
            agent_model: String::new(),
            at_once: 5,
            second_look: true,
            always_allowed: Vec::new(),
            always_allowed_entries: Vec::new(),
            active_folder: None,
        }
    }

    /// Builds a draft pre-populated from an existing project's [`ProjectContext`].
    pub fn from_context(name: impl Into<String>, pctx: &ProjectContext) -> Self {
        let items = pctx
            .items
            .iter()
            .map(|it| match it {
                ContextItem::Folder { path, writable } => FormItem {
                    kind: FormItemKind::Folder,
                    value: path.clone(),
                    writable: *writable,
                },
                ContextItem::GithubLink { url } => FormItem {
                    kind: FormItemKind::Github,
                    value: url.clone(),
                    writable: false,
                },
                ContextItem::Link { url } => FormItem {
                    kind: FormItemKind::Link,
                    value: url.clone(),
                    writable: false,
                },
                ContextItem::File { path } => FormItem {
                    kind: FormItemKind::File,
                    value: path.clone(),
                    writable: false,
                },
            })
            .collect();
        Self {
            name: name.into(),
            goal: pctx.goal.clone(),
            items,
            add_kind: FormItemKind::Folder,
            pending_input: String::new(),
            name_error: None,
            item_error: None,
            lead_model: pctx.lead_model.as_ref().map(model_ref_id).unwrap_or_default(),
            agent_model: pctx.helper_model.as_ref().map(model_ref_id).unwrap_or_default(),
            at_once: pctx.at_once.unwrap_or(5),
            second_look: pctx.second_look,
            always_allowed: pctx.always_allowed.iter().map(|e| e.command.clone()).collect(),
            always_allowed_entries: pctx.always_allowed.clone(),
            active_folder: pctx.active_folder.clone(),
        }
    }

    /// Converts this draft into a validated [`ProjectContext`] preserving models, folder
    /// permissions, concurrency, second-look setting, and remaining `always_allowed` entries.
    pub fn to_context(&self) -> Result<ProjectContext, &'static str> {
        let mut pctx = ProjectContext {
            lead_model: parse_model_ref_id(&self.lead_model),
            helper_model: parse_model_ref_id(&self.agent_model),
            at_once: Some(self.at_once),
            second_look: self.second_look,
            always_allowed: self.always_allowed_entries.clone(),
            active_folder: self.active_folder.clone(),
            ..Default::default()
        };
        pctx.set_goal(self.goal.clone())?;
        for it in &self.items {
            pctx.items.push(match it.kind {
                FormItemKind::Folder => ContextItem::Folder {
                    path: it.value.clone(),
                    writable: it.writable,
                },
                FormItemKind::Github => ContextItem::GithubLink {
                    url: it.value.clone(),
                },
                FormItemKind::Link => ContextItem::Link {
                    url: it.value.clone(),
                },
                FormItemKind::File => ContextItem::File {
                    path: it.value.clone(),
                },
            });
        }
        Ok(pctx)
    }

    pub fn has_folder(&self) -> bool {
        self.items.iter().any(|i| i.kind == FormItemKind::Folder)
    }

    pub fn folder_count(&self) -> usize {
        self.items.iter().filter(|i| i.kind == FormItemKind::Folder).count()
    }

    pub fn is_active_folder(&self, path: &str) -> bool {
        self.active_folder
            .as_deref()
            .is_some_and(|a| ks_code_core::files::same_folder(a, path))
    }

    pub fn set_active_folder(&mut self, index: usize) -> bool {
        let Some(item) = self.items.get(index) else {
            return false;
        };
        if item.kind != FormItemKind::Folder {
            return false;
        }
        self.active_folder = Some(ks_code_core::files::strip_verbatim_prefix(&item.value));
        true
    }

    /// Adds `raw` using auto-classification with `self.add_kind` as fallback for plain text.
    /// Returns the translation key on error.
    pub fn add_raw_item_in(&mut self, raw: &str, lang: Language) -> Result<FormItem, &'static str> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            let key = "project_form.error.empty_item";
            self.item_error = Some(lang.t(key).to_string());
            return Err(key);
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
            let key = "project_form.error.duplicate_item";
            self.item_error = Some(lang.t(key).to_string());
            return Err(key);
        }
        self.item_error = None;
        self.pending_input.clear();
        self.items.push(item.clone());
        Ok(item)
    }

    pub fn add_raw_item(&mut self, raw: &str) -> Result<FormItem, &'static str> {
        self.add_raw_item_in(raw, Language::English)
    }

    pub fn add_pending(&mut self) -> Result<FormItem, &'static str> {
        let text = self.pending_input.clone();
        self.add_raw_item(&text)
    }

    pub fn add_folder_path(&mut self, path: &str, lang: Language) -> Result<FormItem, &'static str> {
        let trimmed = ks_code_core::files::strip_verbatim_prefix(path.trim());
        if trimmed.is_empty() {
            let key = "project_form.error.empty_item";
            self.item_error = Some(lang.t(key).to_string());
            return Err(key);
        }
        if self.items.iter().any(|i| {
            i.kind == FormItemKind::Folder
                && ks_code_core::files::same_folder(&i.value, &trimmed)
        }) {
            let key = "project_form.error.duplicate_item";
            self.item_error = Some(lang.t(key).to_string());
            return Err(key);
        }
        let item = FormItem {
            kind: FormItemKind::Folder,
            value: trimmed,
            writable: !self.has_folder(),
        };
        self.item_error = None;
        self.items.push(item.clone());
        Ok(item)
    }

    pub fn add_file(&mut self, file_name: &str) -> Result<FormItem, &'static str> {
        self.add_file_in(file_name, Language::English)
    }

    pub fn add_file_in(&mut self, file_name: &str, lang: Language) -> Result<FormItem, &'static str> {
        let trimmed = file_name.trim();
        if trimmed.is_empty() {
            let key = "project_form.error.empty_item";
            self.item_error = Some(lang.t(key).to_string());
            return Err(key);
        }
        if self.items.iter().any(|i| i.value == trimmed) {
            let key = "project_form.error.duplicate_item";
            self.item_error = Some(lang.t(key).to_string());
            return Err(key);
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
            let removed = self.items.remove(index);
            if removed.kind == FormItemKind::Folder && self.is_active_folder(&removed.value) {
                self.active_folder = None;
            }
            Some(removed)
        } else {
            None
        }
    }

    pub fn remove_always_allowed(&mut self, index: usize) -> Option<String> {
        if index < self.always_allowed.len() {
            let removed = self.always_allowed.remove(index);
            if index < self.always_allowed_entries.len()
                && self.always_allowed_entries[index].command == removed
            {
                self.always_allowed_entries.remove(index);
            } else if let Some(pos) = self
                .always_allowed_entries
                .iter()
                .position(|e| e.command == removed)
            {
                self.always_allowed_entries.remove(pos);
            }
            Some(removed)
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
        self.submit_in(Language::English)
    }

    pub fn submit_in(&mut self, lang: Language) -> Result<(), &'static str> {
        match validate_draft_key(self) {
            Ok(()) => {
                self.name_error = None;
                Ok(())
            }
            Err(key) => {
                self.name_error = Some(lang.t(key).to_string());
                Err(key)
            }
        }
    }
}

/// Events emitted by [`ProjectFormView`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectFormEvent {
    Create(ProjectFormDraft),
    SaveContext {
        project_id: String,
        draft: ProjectFormDraft,
    },
    Cancel,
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

/// Validates a project draft and returns a translation key on failure.
pub fn validate_draft_key(draft: &ProjectFormDraft) -> Result<(), &'static str> {
    if draft.name.trim().is_empty() {
        return Err("project_form.error.empty_name");
    }
    if draft.goal.chars().count() > MAX_GOAL_CHARS {
        return Err("project_form.error.goal_too_long");
    }
    for (idx, item) in draft.items.iter().enumerate() {
        if draft.items[..idx].iter().any(|prev| prev.value == item.value) {
            return Err("project_form.error.duplicate_item");
        }
    }
    Ok(())
}

/// Validates a project draft and returns an English message on failure.
pub fn validate_draft(draft: &ProjectFormDraft) -> Result<(), &'static str> {
    match validate_draft_key(draft) {
        Ok(()) => Ok(()),
        Err("project_form.error.empty_name") => Err("Give the project a name."),
        Err("project_form.error.goal_too_long") => Err("Goal must be 4,000 characters or fewer."),
        Err("project_form.error.duplicate_item") => Err("This is already in the list."),
        Err(other) => Err(other),
    }
}

type EventCallback = Box<dyn Fn(&ProjectFormEvent, &mut App)>;

/// Standalone 2-column GPUI view for creating a project or editing its context.
pub struct ProjectFormView {
    pub draft: ProjectFormDraft,
    pub dark: bool,
    pub language: Language,
    language_explicit: bool,
    pub reduced_motion: bool,
    pub editing_context: bool,
    pub editing_project_id: Option<String>,
    /// Caller-supplied real user models as `(id, label)` pairs (e.g. from `Shell::ordered_models`).
    pub available_models: Vec<(String, String)>,
    /// Form-level error surfaced by validation or the caller on save/create failure.
    pub error: Option<String>,
    /// Real text fields (lazily created on first render if constructed via legacy `new`).
    name_field: Option<Entity<Field>>,
    goal_field: Option<Entity<Field>>,
    add_item_field: Option<Entity<Field>>,
    last_pick_kind: Option<FormItemKind>,
    field_subs: Vec<Subscription>,
    on_event: Option<EventCallback>,
}

impl EventEmitter<ProjectFormEvent> for ProjectFormView {}

impl ProjectFormView {
    /// Legacy-compatible constructor (initializes real [`Field`] entities lazily on first render).
    pub fn new(draft: ProjectFormDraft, dark: bool) -> Self {
        Self {
            draft,
            dark,
            language: Language::English,
            language_explicit: false,
            reduced_motion: false,
            editing_context: false,
            editing_project_id: None,
            available_models: Vec::new(),
            error: None,
            name_field: None,
            goal_field: None,
            add_item_field: None,
            last_pick_kind: None,
            field_subs: Vec::new(),
            on_event: None,
        }
    }

    /// Creates a **New Project** form with real [`Field`] entities and an empty draft
    /// (never copies another project's `always_allowed` list).
    pub fn for_new(
        available_models: Vec<(String, String)>,
        dark: bool,
        language: Language,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self {
            draft: ProjectFormDraft::empty(),
            dark,
            language,
            language_explicit: true,
            reduced_motion: false,
            editing_context: false,
            editing_project_id: None,
            available_models,
            error: None,
            name_field: None,
            goal_field: None,
            add_item_field: None,
            last_pick_kind: None,
            field_subs: Vec::new(),
            on_event: None,
        };
        view.ensure_fields(language, cx);
        view
    }

    /// Creates an **Edit Project Context** form pre-populated from an existing [`ProjectContext`].
    pub fn for_editing_context(
        project_id: impl Into<String>,
        name: impl Into<String>,
        context: &ProjectContext,
        available_models: Vec<(String, String)>,
        dark: bool,
        language: Language,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self {
            draft: ProjectFormDraft::from_context(name, context),
            dark,
            language,
            language_explicit: true,
            reduced_motion: false,
            editing_context: true,
            editing_project_id: Some(project_id.into()),
            available_models,
            error: None,
            name_field: None,
            goal_field: None,
            add_item_field: None,
            last_pick_kind: None,
            field_subs: Vec::new(),
            on_event: None,
        };
        view.ensure_fields(language, cx);
        view
    }

    pub fn with_reduced_motion(mut self, reduced_motion: bool) -> Self {
        self.reduced_motion = reduced_motion;
        self
    }

    pub fn with_editing_context(mut self, editing: bool) -> Self {
        self.editing_context = editing;
        self
    }

    pub fn with_available_models(mut self, models: Vec<(String, String)>) -> Self {
        self.available_models = models;
        self
    }

    pub fn on_event(mut self, callback: impl Fn(&ProjectFormEvent, &mut App) + 'static) -> Self {
        self.on_event = Some(Box::new(callback));
        self
    }

    /// Returns the real `Entity<Field>` for the project name (initializing if needed).
    pub fn name_field(&mut self, cx: &mut Context<Self>) -> Entity<Field> {
        let lang = self.language;
        self.ensure_fields(lang, cx);
        self.name_field.clone().expect("initialized")
    }

    /// Returns the real multiline `Entity<Field>` for the project goal (initializing if needed).
    pub fn goal_field(&mut self, cx: &mut Context<Self>) -> Entity<Field> {
        let lang = self.language;
        self.ensure_fields(lang, cx);
        self.goal_field.clone().expect("initialized")
    }

    /// Returns the real `Entity<Field>` for adding a folder/link/file (initializing if needed).
    pub fn add_item_field(&mut self, cx: &mut Context<Self>) -> Entity<Field> {
        let lang = self.language;
        self.ensure_fields(lang, cx);
        self.add_item_field.clone().expect("initialized")
    }

    /// Updates caller-supplied user model options `(id, label)`.
    pub fn set_available_models(&mut self, models: Vec<(String, String)>, cx: &mut Context<Self>) {
        self.available_models = models;
        cx.notify();
    }

    /// Sets or clears the form-level error while keeping the form open with all user input intact.
    pub fn set_error(&mut self, err: Option<String>, cx: &mut Context<Self>) {
        self.error = err;
        cx.notify();
    }

    /// Updates the form language and refreshes field labels/placeholders.
    pub fn set_language(&mut self, language: Language, cx: &mut Context<Self>) {
        self.language = language;
        self.language_explicit = true;
        self.refresh_field_words(language, cx);
        cx.notify();
    }

    /// Feeds paths returned by the system folder/file picker (`cx.prompt_for_paths`) into the form.
    /// Existing directories (or paths returned after `PickFolder`) are added as folders; others as files.
    pub fn add_picked_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let lang = self.language;
        let pick_kind = self.last_pick_kind.take();
        for path in paths {
            let path_str = path.to_string_lossy().into_owned();
            let treat_as_folder = path.is_dir() || pick_kind == Some(FormItemKind::Folder);
            let res = if treat_as_folder {
                self.draft.add_folder_path(&path_str, lang)
            } else {
                self.draft.add_file_in(&path_str, lang)
            };
            match res {
                Ok(item) => self.emit_event(ProjectFormEvent::ItemAdded(item), cx),
                Err(key) => self.emit_event(ProjectFormEvent::ValidationError(lang.t(key).to_string()), cx),
            }
        }
        cx.notify();
    }

    fn effective_language(&self, cx: &App) -> Language {
        if self.language_explicit {
            self.language
        } else {
            cx.try_global::<Look>().map_or(self.language, |look| look.language)
        }
    }

    fn ensure_fields(&mut self, lang: Language, cx: &mut Context<Self>) {
        if self.name_field.is_some() {
            self.refresh_field_words(lang, cx);
            return;
        }
        let name_init = self.draft.name.clone();
        let goal_init = self.draft.goal.clone();
        let pending_init = self.draft.pending_input.clone();

        let name_field = cx.new(|cx| {
            let mut f = Field::new("project-form-name", 1, cx);
            f.set_words(
                lang.t("project_form.name.label"),
                lang.t("project_form.name.placeholder"),
                cx,
            );
            if !name_init.is_empty() {
                f.set(&name_init, cx);
            }
            f
        });
        let goal_field = cx.new(|cx| {
            let mut f = Field::new("project-form-goal", 5, cx);
            f.set_words(
                lang.t("project_form.goal.label"),
                lang.t("project_form.goal.placeholder"),
                cx,
            );
            if !goal_init.is_empty() {
                f.set(&goal_init, cx);
            }
            f
        });
        let add_item_field = cx.new(|cx| {
            let mut f = Field::new("project-form-add-item", 1, cx);
            f.set_words(
                lang.t("project_form.items.label"),
                lang.t(self.draft.add_kind.hint_key()),
                cx,
            );
            if !pending_init.is_empty() {
                f.set(&pending_init, cx);
            }
            f
        });

        let name_sub = cx.subscribe(&name_field, |this, field, ev: &FieldEvent, cx| match ev {
            FieldEvent::Changed => {
                this.draft.name = field.read(cx).text().to_string();
                if !this.draft.name.trim().is_empty() {
                    this.draft.name_error = None;
                }
                cx.notify();
            }
            FieldEvent::Submit => this.trigger_submit(cx),
            FieldEvent::AltSubmit | FieldEvent::Cancel | FieldEvent::SuggestionAccepted | FieldEvent::Up | FieldEvent::Down | FieldEvent::ImagePasted => {}
        });
        let goal_sub = cx.subscribe(&goal_field, |this, field, ev: &FieldEvent, cx| {
            if matches!(ev, FieldEvent::Changed) {
                this.draft.goal = field.read(cx).text().to_string();
                if this.draft.goal.chars().count() <= MAX_GOAL_CHARS {
                    this.error = None;
                }
                cx.notify();
            }
        });
        let add_sub = cx.subscribe(&add_item_field, |this, field, ev: &FieldEvent, cx| match ev {
            FieldEvent::Changed => {
                this.draft.pending_input = field.read(cx).text().to_string();
                this.draft.item_error = None;
                cx.notify();
            }
            FieldEvent::Submit => this.trigger_add_pending(cx),
            FieldEvent::AltSubmit | FieldEvent::Cancel | FieldEvent::SuggestionAccepted | FieldEvent::Up | FieldEvent::Down | FieldEvent::ImagePasted => {}
        });

        self.field_subs = vec![name_sub, goal_sub, add_sub];
        self.name_field = Some(name_field);
        self.goal_field = Some(goal_field);
        self.add_item_field = Some(add_item_field);
    }

    fn refresh_field_words(&self, lang: Language, cx: &mut Context<Self>) {
        if let Some(f) = &self.name_field {
            f.update(cx, |f, cx| {
                f.set_words(
                    lang.t("project_form.name.label"),
                    lang.t("project_form.name.placeholder"),
                    cx,
                );
            });
        }
        if let Some(f) = &self.goal_field {
            f.update(cx, |f, cx| {
                f.set_words(
                    lang.t("project_form.goal.label"),
                    lang.t("project_form.goal.placeholder"),
                    cx,
                );
            });
        }
        if let Some(f) = &self.add_item_field {
            let hint_key = self.draft.add_kind.hint_key();
            f.update(cx, |f, cx| {
                f.set_words(lang.t("project_form.items.label"), lang.t(hint_key), cx);
            });
        }
    }

    fn sync_from_fields(&mut self, cx: &App) {
        if let Some(f) = &self.name_field {
            self.draft.name = f.read(cx).text().to_string();
        }
        if let Some(f) = &self.goal_field {
            self.draft.goal = f.read(cx).text().to_string();
        }
        if let Some(f) = &self.add_item_field {
            self.draft.pending_input = f.read(cx).text().to_string();
        }
    }

    pub fn trigger_add_pending(&mut self, cx: &mut Context<Self>) {
        let lang = self.effective_language(cx);
        if let Some(f) = &self.add_item_field {
            self.draft.pending_input = f.read(cx).text().to_string();
        }
        let text = self.draft.pending_input.clone();
        match self.draft.add_raw_item_in(&text, lang) {
            Ok(item) => {
                if let Some(f) = &self.add_item_field {
                    f.update(cx, |f, cx| f.set("", cx));
                }
                self.emit_event(ProjectFormEvent::ItemAdded(item), cx);
            }
            Err(key) => {
                self.emit_event(ProjectFormEvent::ValidationError(lang.t(key).to_string()), cx);
            }
        }
        cx.notify();
    }

    pub fn trigger_submit(&mut self, cx: &mut Context<Self>) {
        let lang = self.effective_language(cx);
        self.sync_from_fields(cx);
        match self.draft.submit_in(lang) {
            Ok(()) => {
                self.error = None;
                let draft = self.draft.clone();
                if self.editing_context
                    && let Some(project_id) = self.editing_project_id.clone()
                {
                    self.emit_event(ProjectFormEvent::SaveContext { project_id, draft }, cx);
                } else {
                    self.emit_event(ProjectFormEvent::Create(draft), cx);
                }
            }
            Err(key) => {
                let msg = lang.t(key).to_string();
                self.error = Some(msg.clone());
                self.emit_event(ProjectFormEvent::ValidationError(msg), cx);
            }
        }
        cx.notify();
    }

    fn emit_event(&self, event: ProjectFormEvent, cx: &mut Context<Self>) {
        if let Some(cb) = &self.on_event {
            cb(&event, cx);
        }
        cx.emit(event);
    }

    fn render_add_buttons(
        &self,
        lang: Language,
        c: Colors,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let kinds = [
            (FormItemKind::Folder, "project_form.btn.add_folder", "add-kind-folder"),
            (FormItemKind::Github, "project_form.btn.add_github", "add-kind-github"),
            (FormItemKind::Link, "project_form.btn.add_link", "add-kind-link"),
        ];
        let mut row = div().flex().flex_wrap().gap_2().mb_2();
        for (kind, key, id) in kinds {
            let active = self.draft.add_kind == kind;
            let label = lang.t(key);
            row = row.child(
                div()
                    .id(id)
                    .role(Role::Button)
                    .aria_label(label.clone())
                    .px_3()
                    .py_1p5()
                    .rounded_lg()
                    .border_1()
                    .border_color(if active { c.accent } else { c.border })
                    .bg(if active { c.accent.opacity(0.14) } else { c.bg })
                    .text_color(if active { c.accent } else { c.text })
                    .text_size(px(13.5))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .line_height(relative(COMPACT_LINE))
                    .cursor_pointer()
                    .hover(|s| s.bg(c.raised))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.draft.add_kind = kind;
                        this.draft.item_error = None;
                        let lang = this.effective_language(cx);
                        this.refresh_field_words(lang, cx);
                        if kind == FormItemKind::Folder {
                            this.last_pick_kind = Some(FormItemKind::Folder);
                            this.emit_event(ProjectFormEvent::PickFolder, cx);
                        }
                        cx.notify();
                    }))
                    .child(label),
            );
        }
        let add_files_label = lang.t("project_form.btn.add_files");
        row.child(
            div()
                .id("add-files")
                .role(Role::Button)
                .aria_label(add_files_label.clone())
                .px_3()
                .py_1p5()
                .rounded_lg()
                .border_1()
                .border_color(c.border)
                .bg(c.bg)
                .text_color(c.text)
                .text_size(px(13.5))
                .line_height(relative(COMPACT_LINE))
                .cursor_pointer()
                .hover(|s| s.bg(c.raised))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.last_pick_kind = Some(FormItemKind::File);
                    this.emit_event(ProjectFormEvent::PickFiles, cx);
                }))
                .child(add_files_label),
        )
    }

    fn render_items(&self, lang: Language, c: Colors, cx: &Context<Self>) -> impl IntoElement {
        let remove_label = lang.t("project_form.btn.remove");
        let mut container = div().flex().flex_col().gap_1();
        if self.draft.items.is_empty() {
            container = container.child(
                div()
                    .text_size(px(13.0))
                    .line_height(relative(BODY_LINE))
                    .text_color(c.subtle)
                    .pt_2()
                    .child(lang.t("project_form.items.empty")),
            );
        } else {
            let multi_folders = self.draft.folder_count() >= 2;
            let active_label = lang.t("project_form.workspace.active");
            let set_active_label = lang.t("project_form.workspace.set_active");
            let mut list = div().flex().flex_col().pt_2();
            for (idx, item) in self.draft.items.iter().enumerate() {
                let value_label: SharedString = item.value.clone().into();
                let rm_aria: SharedString =
                    lang.with("project_form.remove_aria", "value", &item.value);
                let mut row = div()
                    .id(("form-item", idx))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2p5()
                    .py_2()
                    .px_2()
                    .rounded_lg()
                    .border_t_1()
                    .border_color(c.hairline)
                    .hover(|s| s.bg(c.raised.opacity(0.6)))
                    .child(
                        div()
                            .px_2()
                            .py(px(2.0))
                            .rounded_md()
                            .bg(c.accent.opacity(0.12))
                            .flex_none()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .line_height(relative(COMPACT_LINE))
                            .text_color(c.accent)
                            .child(lang.t(item.kind.label_key())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(120.0))
                            .text_size(px(13.5))
                            .line_height(relative(COMPACT_LINE))
                            .text_color(c.text)
                            .overflow_hidden()
                            .child(value_label),
                    );
                if item.kind == FormItemKind::Folder {
                    if multi_folders {
                        let is_active = self.draft.is_active_folder(&item.value)
                            || (self.draft.active_folder.is_none()
                                && self.draft.items.iter().position(|i| i.kind == FormItemKind::Folder) == Some(idx));
                        let btn_text = if is_active {
                            active_label.clone()
                        } else {
                            set_active_label.clone()
                        };
                        let active_aria: SharedString = lang
                            .text("project_form.workspace.active_aria")
                            .replace("{path}", &item.value)
                            .into();
                        row = row.child(
                            div()
                                .id(("form-item-active", idx))
                                .role(Role::Button)
                                .aria_label(active_aria)
                                .px_2p5()
                                .py_1()
                                .rounded_md()
                                .border_1()
                                .border_color(if is_active { c.accent } else { c.hairline })
                                .bg(if is_active {
                                    c.accent.opacity(0.14)
                                } else {
                                    c.bg
                                })
                                .text_size(px(12.5))
                                .font_weight(if is_active {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .line_height(relative(COMPACT_LINE))
                                .text_color(if is_active { c.accent } else { c.subtle })
                                .cursor_pointer()
                                .hover(|s| s.bg(c.raised))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.draft.set_active_folder(idx);
                                    cx.notify();
                                }))
                                .child(btn_text),
                        );
                    }
                    let perm_text = lang.t(item.permission_key());
                    let perm_aria: SharedString = lang
                        .text("project_form.perm.aria")
                        .replace("{path}", &item.value)
                        .replace("{perm}", perm_text.as_ref())
                        .into();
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
                            .bg(if item.writable {
                                c.accent.opacity(0.14)
                            } else {
                                c.bg
                            })
                            .text_size(px(12.5))
                            .font_weight(if item.writable {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .line_height(relative(COMPACT_LINE))
                            .text_color(if item.writable { c.accent } else { c.subtle })
                            .cursor_pointer()
                            .hover(|s| s.bg(c.raised))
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
                        .px_2p5()
                        .py_1()
                        .rounded_md()
                        .border_1()
                        .border_color(c.hairline)
                        .text_size(px(12.5))
                        .line_height(relative(COMPACT_LINE))
                        .text_color(c.subtle)
                        .cursor_pointer()
                        .hover(|s| s.bg(c.raised).text_color(c.text).border_color(c.border))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(removed) = this.draft.remove_item(idx) {
                                this.emit_event(ProjectFormEvent::ItemRemoved(removed), cx);
                            }
                            cx.notify();
                        }))
                        .child(remove_label.clone()),
                );
                list = list.child(row);
            }
            if multi_folders {
                list = list.child(
                    div()
                        .pt_1()
                        .px_2()
                        .text_size(px(12.0))
                        .line_height(relative(COMPACT_LINE))
                        .text_color(c.subtle)
                        .child(lang.t("project_form.workspace.multi_hint")),
                );
            }
            container = container.child(list);
        }

        if !self.draft.always_allowed.is_empty() {
            let mut aa = div()
                .mt_3()
                .pt_3()
                .border_t_1()
                .border_color(c.border)
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .line_height(relative(COMPACT_LINE))
                        .text_color(c.text)
                        .child(lang.t("project_form.always_allowed")),
                );
            for (idx, cmd) in self.draft.always_allowed.iter().enumerate() {
                let cmd_label: SharedString = cmd.clone().into();
                let rm_aria: SharedString =
                    lang.with("project_form.always_allowed.remove_aria", "cmd", cmd);
                aa = aa.child(
                    div()
                        .id(("form-always-allowed", idx))
                        .flex()
                        .items_center()
                        .gap_2p5()
                        .py_1p5()
                        .px_2()
                        .rounded_md()
                        .bg(c.bg)
                        .border_1()
                        .border_color(c.hairline)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(13.0))
                                .line_height(relative(COMPACT_LINE))
                                .text_color(c.text)
                                .overflow_hidden()
                                .child(cmd_label),
                        )
                        .child(
                            div()
                                .id(("form-always-allowed-remove", idx))
                                .role(Role::Button)
                                .aria_label(rm_aria)
                                .px_2p5()
                                .py_1()
                                .rounded_md()
                                .border_1()
                                .border_color(c.hairline)
                                .text_size(px(12.5))
                                .line_height(relative(COMPACT_LINE))
                                .text_color(c.subtle)
                                .cursor_pointer()
                                .hover(|s| s.bg(c.raised).text_color(c.text).border_color(c.border))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(removed) = this.draft.remove_always_allowed(idx) {
                                        this.emit_event(
                                            ProjectFormEvent::AlwaysAllowedRemoved(removed),
                                            cx,
                                        );
                                    }
                                    cx.notify();
                                }))
                                .child(remove_label.clone()),
                        ),
                );
            }
            container = container.child(aa);
        }

        container
    }

    fn render_model_pills(
        &self,
        id_prefix: &'static str,
        selected: &str,
        lang: Language,
        c: Colors,
        cx: &Context<Self>,
        is_lead: bool,
    ) -> impl IntoElement {
        let include_same_as_lead = !is_lead;
        if self.available_models.is_empty() && !include_same_as_lead && selected.is_empty() {
            return div()
                .text_size(px(12.5))
                .line_height(relative(BODY_LINE))
                .text_color(c.subtle)
                .child(lang.t("project_form.models.empty"));
        }

        let mut options: Vec<(String, SharedString)> = Vec::new();
        if include_same_as_lead {
            options.push((String::new(), lang.t("project_form.models.same_as_lead")));
        }
        for (id, label) in &self.available_models {
            options.push((id.clone(), label.clone().into()));
        }
        // Preserve a previously saved model ID even if its provider is temporarily absent.
        if !selected.is_empty() && !options.iter().any(|(id, _)| id == selected) {
            options.push((selected.to_string(), selected.to_string().into()));
        }

        if options.is_empty() {
            return div()
                .text_size(px(12.5))
                .line_height(relative(BODY_LINE))
                .text_color(c.subtle)
                .child(lang.t("project_form.models.empty"));
        }

        let mut row = div().flex().flex_wrap().gap_1p5().pt_0p5();
        for (idx, (id, label)) in options.into_iter().enumerate() {
            let active = selected == id;
            let aria = label.clone();
            row = row.child(
                div()
                    .id((id_prefix, idx))
                    .role(Role::Button)
                    .aria_label(aria)
                    .px_2p5()
                    .py_1()
                    .rounded_md()
                    .border_1()
                    .border_color(if active { c.accent } else { c.border })
                    .bg(if active { c.accent.opacity(0.14) } else { c.bg })
                    .text_size(px(12.5))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .line_height(relative(COMPACT_LINE))
                    .text_color(if active { c.accent } else { c.text })
                    .cursor_pointer()
                    .hover(|s| s.bg(c.raised))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if is_lead {
                            this.draft.lead_model = id.clone();
                        } else {
                            this.draft.agent_model = id.clone();
                        }
                        cx.notify();
                    }))
                    .child(label),
            );
        }
        row
    }

    fn render_right_column(
        &self,
        lang: Language,
        c: Colors,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let bird_state = BirdState {
            working: false,
            reduced_motion: self.reduced_motion,
            phase: 0.0,
        };
        let lead_card = div()
            .flex()
            .items_start()
            .gap_3()
            .p_3p5()
            .rounded_xl()
            .bg(c.surface)
            .border_1()
            .border_color(c.hairline)
            .child(div().pt_0p5().child(render_bird(AreaKind::Lead, bird_state, 42.0)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .line_height(relative(COMPACT_LINE))
                            .text_color(c.text)
                            .child(lang.t("project_form.lead.label")),
                    )
                    .child(self.render_model_pills(
                        "lead-model",
                        &self.draft.lead_model,
                        lang,
                        c,
                        cx,
                        true,
                    ))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .line_height(relative(BODY_LINE))
                            .text_color(c.subtle)
                            .child(lang.t("project_form.lead.hint")),
                    ),
            );

        let agent_card = div()
            .flex()
            .items_start()
            .gap_3()
            .p_3p5()
            .rounded_xl()
            .bg(c.surface)
            .border_1()
            .border_color(c.hairline)
            .child(div().pt_0p5().child(render_bird(AreaKind::Player, bird_state, 42.0)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .line_height(relative(COMPACT_LINE))
                            .text_color(c.text)
                            .child(lang.t("project_form.agents.label")),
                    )
                    .child(self.render_model_pills(
                        "agent-model",
                        &self.draft.agent_model,
                        lang,
                        c,
                        cx,
                        false,
                    ))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .line_height(relative(BODY_LINE))
                            .text_color(c.subtle)
                            .child(lang.t("project_form.agents.hint")),
                    ),
            );

        let mut at_once_row = div().flex().flex_wrap().gap_2();
        for &count in AT_ONCE_OPTIONS {
            let active = self.draft.at_once == count;
            let count_str: SharedString = count.to_string().into();
            let aria: SharedString =
                lang.with("project_form.at_once.aria", "count", &count.to_string());
            at_once_row = at_once_row.child(
                div()
                    .id(("at-once", count))
                    .role(Role::Button)
                    .aria_label(aria)
                    .min_w(px(48.0))
                    .px_3p5()
                    .py_1p5()
                    .rounded_lg()
                    .border_1()
                    .border_color(if active { c.accent } else { c.border })
                    .bg(if active { c.accent } else { c.surface })
                    .text_color(if active { c.on_accent } else { c.text })
                    .text_size(px(14.0))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .line_height(relative(COMPACT_LINE))
                    .flex()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| if active { s } else { s.bg(c.raised) })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.draft.at_once = count;
                        cx.notify();
                    }))
                    .child(count_str),
            );
        }

        div()
            .flex_grow(1.0)
            .flex_basis(px(280.0))
            .min_w(px(260.0))
            .flex()
            .flex_col()
            .gap_4()
            .child(lead_card)
            .child(agent_card)
            .child(
                div()
                    .p_3p5()
                    .rounded_xl()
                    .bg(c.surface)
                    .border_1()
                    .border_color(c.hairline)
                    .flex()
                    .flex_col()
                    .gap_3p5()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .line_height(relative(COMPACT_LINE))
                                    .text_color(c.text)
                                    .child(lang.t("project_form.at_once.label")),
                            )
                            .child(at_once_row),
                    ),
            )
    }
}

impl Render for ProjectFormView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let lang = self.effective_language(cx);
        let c = Colors::new(self.dark);
        self.ensure_fields(lang, cx);

        let heading = if self.editing_context {
            lang.t("project_form.title.edit")
        } else {
            lang.t("project_form.title.new")
        };
        let goal_count = self.draft.goal.chars().count();
        let name_field = self.name_field.clone().expect("initialized");
        let goal_field = self.goal_field.clone().expect("initialized");
        let add_item_field = self.add_item_field.clone().expect("initialized");

        let form_error = self.error.clone();

        let left_column = div()
            .flex_grow(1.3)
            .flex_basis(px(360.0))
            .min_w(px(280.0))
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .line_height(relative(COMPACT_LINE))
                            .text_color(c.text)
                            .child(lang.t("project_form.name.label")),
                    )
                    .child(name_field)
                    .children(self.draft.name_error.as_ref().map(|err| {
                        div()
                            .id("project-name-error")
                            .role(Role::Status)
                            .aria_label(err.clone())
                            .text_size(px(13.0))
                            .line_height(relative(COMPACT_LINE))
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
                    .gap_4()
                    .child(
                        div()
                            .text_size(px(16.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .line_height(relative(COMPACT_LINE))
                            .text_color(c.text)
                            .child(lang.t("project_form.context")),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_baseline()
                                    .justify_between()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_size(px(14.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .line_height(relative(COMPACT_LINE))
                                            .text_color(c.text)
                                            .child(lang.t("project_form.goal.label")),
                                    )
                                    .child(
                                        div()
                                            .id("project-goal-counter")
                                            .text_size(px(12.0))
                                            .line_height(relative(COMPACT_LINE))
                                            .font_weight(if goal_count > MAX_GOAL_CHARS {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::NORMAL
                                            })
                                            .text_color(if goal_count > MAX_GOAL_CHARS {
                                                c.warning
                                            } else {
                                                c.muted
                                            })
                                            .child(format!("{goal_count} / {MAX_GOAL_CHARS}")),
                                    ),
                            )
                            .child(goal_field),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .line_height(relative(COMPACT_LINE))
                                    .text_color(c.text)
                                    .child(lang.t("project_form.items.label")),
                            )
                            .child(self.render_add_buttons(lang, c, cx))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(div().flex_1().min_w(px(180.0)).child(add_item_field))
                                    .child(
                                        div()
                                            .id("add-item-btn")
                                            .role(Role::Button)
                                            .aria_label(lang.t("project_form.btn.add"))
                                            .px_4()
                                            .py_2()
                                            .rounded_lg()
                                            .border_1()
                                            .border_color(c.border)
                                            .bg(c.bg)
                                            .text_size(px(14.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .line_height(relative(COMPACT_LINE))
                                            .text_color(c.text)
                                            .cursor_pointer()
                                            .hover(|s| s.bg(c.raised).border_color(c.accent))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.trigger_add_pending(cx);
                                            }))
                                            .child(lang.t("project_form.btn.add")),
                                    ),
                            )
                            .children(self.draft.item_error.as_ref().map(|err| {
                                div()
                                    .id("item-add-error")
                                    .role(Role::Status)
                                    .aria_label(err.clone())
                                    .text_size(px(13.0))
                                    .line_height(relative(COMPACT_LINE))
                                    .text_color(c.warning)
                                    .child(err.clone())
                            }))
                            .child(self.render_items(lang, c, cx)),
                    ),
            );

        let primary_label = if self.editing_context {
            lang.t("project_form.btn.save")
        } else {
            lang.t("project_form.btn.create")
        };
        let cancel_label = lang.t("group.cancel");

        let header = div()
            .flex_none()
            .w_full()
            .px_6()
            .pt_5()
            .pb_3()
            .border_b_1()
            .border_color(c.hairline)
            .flex()
            .justify_center()
            .child(
                div()
                    .w_full()
                    .max_w(px(1120.0))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(24.0))
                            .font_weight(FontWeight::BOLD)
                            .line_height(relative(COMPACT_LINE))
                            .text_color(c.text)
                            .child(heading),
                    )
                    .children(form_error.map(|err| {
                        div()
                            .id("project-form-error")
                            .role(Role::Status)
                            .aria_label(err.clone())
                            .px_3p5()
                            .py_2()
                            .rounded_lg()
                            .border_1()
                            .border_color(c.warning)
                            .bg(c.warning.opacity(0.12))
                            .text_size(px(13.5))
                            .line_height(relative(BODY_LINE))
                            .text_color(c.warning)
                            .child(err)
                    })),
            );

        let body = div()
            .id("project-form-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_6()
            .py_5()
            .flex()
            .justify_center()
            .child(
                div()
                    .w_full()
                    .max_w(px(1120.0))
                    .flex()
                    .flex_wrap()
                    .gap_6()
                    .items_start()
                    .child(left_column)
                    .child(self.render_right_column(lang, c, cx)),
            );

        let footer = div()
            .flex_none()
            .w_full()
            .px_6()
            .py_3()
            .border_t_1()
            .border_color(c.hairline)
            .bg(c.surface)
            .flex()
            .justify_center()
            .child(
                div()
                    .w_full()
                    .max_w(px(1120.0))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .text_size(px(13.0))
                            .line_height(relative(BODY_LINE))
                            .text_color(c.subtle)
                            .child(lang.t("project_form.footer_hint")),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2p5()
                            .child(
                                div()
                                    .id("cancel-project-btn")
                                    .role(Role::Button)
                                    .aria_label(cancel_label.clone())
                                    .py_2()
                                    .px_4()
                                    .rounded_lg()
                                    .border_1()
                                    .border_color(c.border)
                                    .bg(c.bg)
                                    .text_color(c.text)
                                    .text_size(px(14.0))
                                    .line_height(relative(COMPACT_LINE))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c.raised))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.emit_event(ProjectFormEvent::Cancel, cx);
                                    }))
                                    .child(cancel_label),
                            )
                            .child(
                                div()
                                    .id("create-project-btn")
                                    .role(Role::Button)
                                    .aria_label(primary_label.clone())
                                    .py_2()
                                    .px_5()
                                    .rounded_lg()
                                    .bg(c.accent)
                                    .text_color(c.on_accent)
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .line_height(relative(COMPACT_LINE))
                                    .cursor_pointer()
                                    .hover(|s| s.opacity(0.92))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.trigger_submit(cx);
                                    }))
                                    .child(primary_label),
                            ),
                    ),
            );

        div()
            .id("project-form-view")
            .size_full()
            .bg(c.bg)
            .text_color(c.text)
            .flex()
            .flex_col()
            .child(header)
            .child(body)
            .child(footer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[test]
    fn new_mode_is_empty_and_edit_mode_round_trips_context_models_and_always_allowed() {
        let empty = ProjectFormDraft::empty();
        assert!(empty.always_allowed.is_empty());
        assert!(empty.always_allowed_entries.is_empty());
        assert!(empty.lead_model.is_empty());
        assert!(empty.agent_model.is_empty());

        let mut pctx = ProjectContext {
            lead_model: Some(ModelRef::new("anthropic", "opus-4")),
            helper_model: Some(ModelRef::new("deepseek", "chat")),
            at_once: Some(8),
            second_look: false,
            always_allowed: vec![
                AlwaysAllowedCommand {
                    folder: "/work/app".into(),
                    command: "cargo test".into(),
                },
                AlwaysAllowedCommand {
                    folder: "/work/app".into(),
                    command: "git status".into(),
                },
            ],
            items: vec![
                ContextItem::Folder {
                    path: "/work/app".into(),
                    writable: true,
                },
                ContextItem::Folder {
                    path: "/work/docs".into(),
                    writable: false,
                },
            ],
            ..Default::default()
        };
        pctx.set_goal("Ship 1.6.0").unwrap();

        let mut draft = ProjectFormDraft::from_context("Karya", &pctx);
        assert_eq!(draft.folder_count(), 2);
        assert!(draft.set_active_folder(1));
        assert!(draft.is_active_folder("/work/docs"));
        assert_eq!(draft.to_context().unwrap().active_folder.as_deref(), Some("/work/docs"));
        // Verbatim prefix deduplication for added folders.
        assert_eq!(draft.add_folder_path(r"\\?\C:\repo", Language::English).unwrap().value, r"C:\repo");
        assert_eq!(draft.add_folder_path(r"C:\repo", Language::English), Err("project_form.error.duplicate_item"));
        let _ = draft.remove_item(draft.items.len() - 1);
        // Removing active folder clears active_folder.
        let mut draft_rm = draft.clone();
        let _ = draft_rm.remove_item(1);
        assert_eq!(draft_rm.active_folder, None);
        draft.active_folder = None;
        assert_eq!(draft.name, "Karya");
        assert_eq!(draft.goal, "Ship 1.6.0");
        assert_eq!(draft.lead_model, "anthropic::opus-4");
        assert_eq!(draft.agent_model, "deepseek::chat");
        assert_eq!(draft.at_once, 8);
        assert!(!draft.second_look);
        assert_eq!(draft.always_allowed, vec!["cargo test", "git status"]);

        assert_eq!(draft.remove_always_allowed(0), Some("cargo test".into()));
        draft.toggle_writable(1);
        let saved = draft.to_context().unwrap();
        assert_eq!(saved.lead_model, Some(ModelRef::new("anthropic", "opus-4")));
        assert_eq!(saved.helper_model, Some(ModelRef::new("deepseek", "chat")));
        assert_eq!(saved.always_allowed.len(), 1);
        assert_eq!(saved.always_allowed[0].command, "git status");
        assert_eq!(
            saved.items[1],
            ContextItem::Folder {
                path: "/work/docs".into(),
                writable: true,
            }
        );

        let mut too_long = ProjectFormDraft::empty();
        too_long.name = "Long".into();
        too_long.goal = "a".repeat(MAX_GOAL_CHARS + 1);
        assert_eq!(too_long.submit(), Err("project_form.error.goal_too_long"));
    }

    #[gpui::test]
    fn real_fields_model_selection_toggle_and_submit_work_in_light_and_dark(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            cx.set_global(Look::new(Language::English, false));
        });
        let events = Rc::new(RefCell::new(Vec::<ProjectFormEvent>::new()));
        let events_cb = events.clone();
        let models = vec![
            ("openai::gpt-5".into(), "My Lead Model".into()),
            ("local::qwen".into(), "My Local Model".into()),
        ];

        let (view, visual) = cx.add_window_view(move |_, cx| {
            ProjectFormView::for_new(models.clone(), false, Language::English, cx).on_event(
                move |ev, _| {
                    events_cb.borrow_mut().push(ev.clone());
                },
            )
        });
        visual.run_until_parked();

        view.update(visual, |v, cx| {
            assert!(v.draft.always_allowed.is_empty());
            let name_f = v.name_field(cx);
            let goal_f = v.goal_field(cx);
            let add_f = v.add_item_field(cx);

            name_f.update(cx, |f, cx| f.set("Griha Hub", cx));
            goal_f.update(cx, |f, cx| f.set("Finish subtitles and TV remote.", cx));
            add_f.update(cx, |f, cx| f.set("https://github.com/kslabs-apps/griha-hub", cx));
            v.trigger_add_pending(cx);

            v.add_picked_paths(
                vec![std::env::temp_dir(), PathBuf::from("design-2.0.pdf")],
                cx,
            );
            assert!(v.draft.items[1].writable);
            v.draft.toggle_writable(1); // "Agents work here" -> "Only read"
            assert!(!v.draft.items[1].writable);
            v.draft.lead_model = "openai::gpt-5".into();
            v.draft.agent_model = "local::qwen".into();
            v.set_error(Some("Disk full".into()), cx);
            assert_eq!(v.error.as_deref(), Some("Disk full"));
            assert_eq!(v.draft.name, ""); // synced from real Field on submit
            v.trigger_submit(cx);
        });
        visual.run_until_parked();

        let emitted = events.borrow();
        let created = emitted
            .iter()
            .find_map(|ev| match ev {
                ProjectFormEvent::Create(d) => Some(d),
                _ => None,
            })
            .expect("Create event emitted");
        assert_eq!(created.name, "Griha Hub");
        assert_eq!(created.goal, "Finish subtitles and TV remote.");
        assert_eq!(created.lead_model, "openai::gpt-5");
        assert_eq!(created.agent_model, "local::qwen");
        assert!(created.always_allowed.is_empty());
        assert_eq!(created.items[0].kind, FormItemKind::Github);
        assert_eq!(created.items[1].kind, FormItemKind::Folder);
        assert!(!created.items[1].writable);
        assert_eq!(created.items[2].kind, FormItemKind::File);
        drop(emitted);

        // Dark mode + Hindi rendering smoke check with Edit context mode.
        let mut pctx = ProjectContext {
            lead_model: Some(ModelRef::new("openai", "gpt-5")),
            always_allowed: vec![AlwaysAllowedCommand {
                folder: "/work".into(),
                command: "ls".into(),
            }],
            ..Default::default()
        };
        pctx.set_goal("हिंदी लक्ष्य").unwrap();
        let (_, visual_dark) = cx.add_window_view(move |_, cx| {
            ProjectFormView::for_editing_context(
                "proj-1",
                "Griha Hub",
                &pctx,
                vec![("openai::gpt-5".into(), "My Lead Model".into())],
                true,
                Language::Hindi,
                cx,
            )
        });
        visual_dark.run_until_parked();
    }
}
