//! Per-project context and area notes stored outside the ledger in `<data>/projects/<project_id>`,
//! sealed with the ledger's key (`ProjectSeal`). Keeping it outside `conversations.db` ensures
//! older Karya Code releases still open the ledger without unknown events.
//!
//! Validation rules:
//! - `goal` is enforced at `<= 4000` Unicode scalar values (`chars().count()`): `set_goal` returns
//!   `Err` and `save_with_seal` returns `InvalidInput` when exceeded.
//! - Area notes are enforced at `<= 40` lines per area heading (`## Area: <name>`):
//!   `set_area_note` returns `Err` when exceeded (leaving any existing note untouched) and removes
//!   the note when given an empty/whitespace-only string.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use ks_utility::atomic::write_atomic;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::files::{WritePolicy, normalize_path, same_folder};
use crate::ledger::{Ledger, ModelRef, ProjectSeal};
use crate::provider::plainly;
use crate::workspaces::{WorkspaceError, WorkspaceRoots, canonicalize_root};

const DIR: &str = "projects";

/// Maximum length of a project goal in Unicode scalar values.
pub const MAX_GOAL_CHARS: usize = 4000;
/// Maximum number of lines allowed in a single area note (`## Area: <name>`).
pub const MAX_AREA_NOTE_LINES: usize = 40;

fn default_true() -> bool {
    true
}

/// One context item attached to a project. Never fetched or read on creation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ContextItem {
    Folder { path: String, writable: bool },
    GithubLink { url: String },
    Link { url: String },
    File { path: String },
}

/// An exact command permanently allowed within a single project folder (`D102`).
/// Both `folder` and `command` must match character-for-character (no prefix matching).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlwaysAllowedCommand {
    pub folder: String,
    pub command: String,
}

/// A named, collapsible group of conversations within a project (Spec 29 §3).
/// Each conversation belongs to at most one group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationGroup {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub collapsed: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub thread_ids: Vec<String>,
}

/// Per-project context and defaults stored in `<data>/projects/<project_id>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectContext {
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub items: Vec<ContextItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead_model: Option<ModelRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper_model: Option<ModelRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_once: Option<usize>,
    #[serde(default = "default_true")]
    pub second_look: bool,
    /// Exact commands permanently allowed in this project folder (`D102`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub always_allowed: Vec<AlwaysAllowedCommand>,
    /// Named conversation groups (Spec 29 §3). Omitted when empty so 1.5.0 files stay clean.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<ConversationGroup>,
    /// Currently active workspace folder path for multi-folder projects (Spec 84 Batch 3).
    /// Omitted when `None` so older project files stay clean.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_folder: Option<String>,
}

impl Default for ProjectContext {
    fn default() -> Self {
        ProjectContext {
            goal: String::new(),
            items: Vec::new(),
            lead_model: None,
            helper_model: None,
            at_once: None,
            second_look: true,
            always_allowed: Vec::new(),
            groups: Vec::new(),
            active_folder: None,
        }
    }
}

/// Full sealed per-project file persisted in `<data>/projects/<project_id>`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectFile {
    #[serde(default)]
    pub context: ProjectContext,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub area_notes: BTreeMap<String, String>,
}

/// Classifies a single pasted string into a [`ContextItem`].
///
/// Rules:
/// - `github.com/...` or `http(s)://(www.)github.com/...` -> [`ContextItem::GithubLink`]
/// - `http(s)://...` -> [`ContextItem::Link`]
/// - `~/...`, `/...`, or `X:\...` (`X:/...`) -> [`ContextItem::Folder`] with `writable = !has_existing_folder`
///
/// Pure string classification: never accesses the network or filesystem.
pub fn classify_pasted_item(raw: &str, has_existing_folder: bool) -> Option<ContextItem> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }

    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://")) {
        let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let host = &rest[..host_end];
        if host.is_empty() {
            return None;
        }
        if host == "github.com" || host == "www.github.com" {
            return Some(ContextItem::GithubLink { url: trimmed.to_owned() });
        }
        return Some(ContextItem::Link { url: trimmed.to_owned() });
    }
    if lower.starts_with("github.com/") || lower.starts_with("www.github.com/") {
        return Some(ContextItem::GithubLink { url: trimmed.to_owned() });
    }

    let bytes = trimmed.as_bytes();
    let is_windows_drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/');
    if trimmed.starts_with("~/") || trimmed.starts_with('/') || is_windows_drive {
        return Some(ContextItem::Folder {
            path: trimmed.to_owned(),
            writable: !has_existing_folder,
        });
    }

    None
}

fn expand_home(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/")
        && let Some(home) = std::env::home_dir()
    {
        return home.join(rest);
    }
    PathBuf::from(path)
}

impl ProjectContext {
    /// Sets `goal` only if its length is at most [`MAX_GOAL_CHARS`] Unicode scalar values.
    pub fn set_goal(&mut self, goal: impl Into<String>) -> Result<(), &'static str> {
        let goal = goal.into();
        if goal.chars().count() > MAX_GOAL_CHARS {
            return Err("goal exceeds 4000 characters");
        }
        self.goal = goal;
        Ok(())
    }

    /// Returns all writable folder roots from `items`.
    pub fn writable_roots(&self) -> Vec<PathBuf> {
        self.items
            .iter()
            .filter_map(|item| match item {
                ContextItem::Folder { path, writable: true } => Some(expand_home(path)),
                _ => None,
            })
            .collect()
    }

    /// Returns all `"Only read"` folder roots from `items`.
    pub fn readonly_roots(&self) -> Vec<PathBuf> {
        self.items
            .iter()
            .filter_map(|item| match item {
                ContextItem::Folder { path, writable: false } => Some(expand_home(path)),
                _ => None,
            })
            .collect()
    }

    /// Validates, canonicalizes, deduplicates, and attaches a workspace folder to `items`.
    pub fn add_folder(&mut self, path: &Path, writable: bool) -> Result<String, WorkspaceError> {
        let canon = canonicalize_root(path)?;
        let canon_str = canon.to_string_lossy().into_owned();
        let duplicate = self.items.iter().any(|item| match item {
            ContextItem::Folder { path: existing, .. } => {
                let norm = normalize_path(&expand_home(existing));
                same_folder(&norm.to_string_lossy(), &canon_str)
                    || canonicalize_root(Path::new(existing))
                        .is_ok_and(|c| same_folder(&c.to_string_lossy(), &canon_str))
            }
            _ => false,
        });
        if duplicate {
            return Err(WorkspaceError::DuplicateRoot);
        }
        self.items.push(ContextItem::Folder { path: canon_str.clone(), writable });
        Ok(canon_str)
    }

    /// Removes a workspace folder from `items` by path or derived label.
    /// Clears `active_folder` if it pointed to the removed folder.
    pub fn remove_folder(&mut self, path_or_label: &str) -> bool {
        let target_path = self
            .workspace_roots(None)
            .roots()
            .iter()
            .find(|r| {
                r.label == path_or_label
                    || same_folder(&r.path.to_string_lossy(), path_or_label)
                    || canonicalize_root(Path::new(path_or_label))
                        .is_ok_and(|c| same_folder(&r.path.to_string_lossy(), &c.to_string_lossy()))
            })
            .map(|r| r.path.clone());
        let before = self.items.len();
        self.items.retain(|item| match item {
            ContextItem::Folder { path, .. } => {
                if same_folder(path, path_or_label) {
                    return false;
                }
                if let Some(ref target) = target_path {
                    let item_norm = normalize_path(&expand_home(path));
                    if same_folder(&item_norm.to_string_lossy(), &target.to_string_lossy()) {
                        return false;
                    }
                    if let Ok(canon) = canonicalize_root(Path::new(path))
                        && same_folder(&canon.to_string_lossy(), &target.to_string_lossy())
                    {
                        return false;
                    }
                }
                true
            }
            _ => true,
        });
        let removed = self.items.len() != before;
        if removed && let Some(ref active) = self.active_folder {
            let matches_removed = same_folder(active, path_or_label)
                || target_path.as_ref().is_some_and(|t| {
                    same_folder(active, &t.to_string_lossy())
                        || canonicalize_root(Path::new(active))
                            .is_ok_and(|c| same_folder(&c.to_string_lossy(), &t.to_string_lossy()))
                });
            if matches_removed {
                self.active_folder = None;
            }
        }
        removed
    }

    /// Persists the active workspace folder (`None` resets to primary/first).
    pub fn set_active_folder(&mut self, path_or_label: Option<&str>) -> Result<(), WorkspaceError> {
        let Some(spec) = path_or_label else {
            self.active_folder = None;
            return Ok(());
        };
        let mut ws = self.workspace_roots(None);
        let root = ws.set_active(spec)?;
        self.active_folder = Some(root.path.to_string_lossy().into_owned());
        Ok(())
    }

    /// Returns the validated [`WorkspaceRoots`] for this project.
    pub fn workspace_roots(&self, primary: Option<&Path>) -> WorkspaceRoots {
        WorkspaceRoots::from_project(primary, self)
    }

    /// Exact match check for `"Always allow this command"` (`D102`).
    /// Every character of both `folder` and `command` must match identically.
    pub fn is_command_always_allowed(&self, folder: &str, command: &str) -> bool {
        self.always_allowed.iter().any(|e| e.folder == folder && e.command == command)
    }

    /// Adds an exact `(folder, command)` rule if not already present. Returns `true` if added.
    pub fn add_always_allowed(&mut self, folder: impl Into<String>, command: impl Into<String>) -> bool {
        let folder = folder.into();
        let command = command.into();
        if command.is_empty() || self.is_command_always_allowed(&folder, &command) {
            return false;
        }
        self.always_allowed.push(AlwaysAllowedCommand { folder, command });
        true
    }

    /// Removes an exact `(folder, command)` rule. Returns `true` if removed.
    pub fn remove_always_allowed(&mut self, folder: &str, command: &str) -> bool {
        let before = self.always_allowed.len();
        self.always_allowed.retain(|e| !(e.folder == folder && e.command == command));
        self.always_allowed.len() != before
    }

    /// Creates a new conversation group with a unique id and non-empty trimmed name.
    pub fn create_group(&mut self, name: &str) -> Result<String, &'static str> {
        let trimmed = name.trim();
        if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
            return Err("group name must be non-empty without control characters");
        }
        let mut next = self
            .groups
            .iter()
            .filter_map(|g| g.id.strip_prefix("grp-")?.parse::<u64>().ok())
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        let id = loop {
            let candidate = format!("grp-{next}");
            if !self.groups.iter().any(|g| g.id == candidate) {
                break candidate;
            }
            next = next.saturating_add(1);
        };
        self.groups.push(ConversationGroup {
            id: id.clone(),
            name: trimmed.to_owned(),
            collapsed: false,
            thread_ids: Vec::new(),
        });
        Ok(id)
    }

    /// Renames an existing conversation group. Returns `Ok(true)` if found and renamed,
    /// `Ok(false)` if no group matched `group_id`.
    pub fn rename_group(&mut self, group_id: &str, new_name: &str) -> Result<bool, &'static str> {
        let trimmed = new_name.trim();
        if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
            return Err("group name must be non-empty without control characters");
        }
        let Some(group) = self.groups.iter_mut().find(|g| g.id == group_id) else {
            return Ok(false);
        };
        group.name = trimmed.to_owned();
        Ok(true)
    }

    /// Removes a conversation group only; conversations previously in it stay ungrouped.
    pub fn remove_group(&mut self, group_id: &str) -> bool {
        let before = self.groups.len();
        self.groups.retain(|g| g.id != group_id);
        self.groups.len() != before
    }

    /// Moves `thread_id` into `group_id`, or removes it from all groups when `None`.
    /// Enforces the one-group-or-none invariant by removing `thread_id` from every other group.
    /// Returns `false` if `thread_id` is empty, `group_id` does not exist, or nothing changed.
    pub fn move_thread_to_group(&mut self, thread_id: &str, group_id: Option<&str>) -> bool {
        if thread_id.is_empty() {
            return false;
        }
        if let Some(target) = group_id
            && !self.groups.iter().any(|g| g.id == target)
        {
            return false;
        }
        let mut changed = false;
        for group in &mut self.groups {
            if Some(group.id.as_str()) == group_id {
                let mut seen = false;
                let before = group.thread_ids.len();
                group.thread_ids.retain(|id| {
                    if id == thread_id {
                        if seen {
                            return false;
                        }
                        seen = true;
                    }
                    true
                });
                if group.thread_ids.len() != before {
                    changed = true;
                }
                if !seen {
                    group.thread_ids.push(thread_id.to_owned());
                    changed = true;
                }
            } else {
                let before = group.thread_ids.len();
                group.thread_ids.retain(|id| id != thread_id);
                if group.thread_ids.len() != before {
                    changed = true;
                }
            }
        }
        changed
    }

    /// Sets whether a conversation group is collapsed. Returns `true` if the group exists.
    pub fn set_group_collapsed(&mut self, group_id: &str, collapsed: bool) -> bool {
        let Some(group) = self.groups.iter_mut().find(|g| g.id == group_id) else {
            return false;
        };
        group.collapsed = collapsed;
        true
    }

    /// Returns the group containing `thread_id`, if any.
    pub fn group_of_thread(&self, thread_id: &str) -> Option<&ConversationGroup> {
        self.groups.iter().find(|g| g.thread_ids.iter().any(|id| id == thread_id))
    }

    /// Derives a [`WritePolicy`] enforcing `"Only read"` folders for this project.
    pub fn write_policy(&self) -> WritePolicy {
        WritePolicy {
            writable_roots: self.writable_roots(),
            readonly_roots: self.readonly_roots(),
            deny_all: false,
        }
    }

    /// Formats the project goal and context item list for inclusion after project rules.
    /// Returns an empty string when both `goal` and `items` are empty.
    /// Never fetches links or reads files.
    pub fn format_for_prompt(&self) -> String {
        let goal = self.goal.trim();
        if goal.is_empty() && self.items.is_empty() {
            return String::new();
        }
        let mut out = String::from("Project context (information provided by the person; placed after project rules):");
        if !goal.is_empty() {
            out.push_str("\n\nGoal:\n");
            out.push_str(&plainly(goal));
        }
        if !self.items.is_empty() {
            out.push_str("\n\nContext items:");
            for item in &self.items {
                match item {
                    ContextItem::Folder { path, writable: true } => {
                        out.push_str(&format!("\n- Folder (can edit): {}", plainly(path)));
                    }
                    ContextItem::Folder { path, writable: false } => {
                        out.push_str(&format!("\n- Folder (Only read): {}", plainly(path)));
                    }
                    ContextItem::GithubLink { url } => {
                        out.push_str(&format!("\n- GitHub link: {}", plainly(url)));
                    }
                    ContextItem::Link { url } => {
                        out.push_str(&format!("\n- Link: {}", plainly(url)));
                    }
                    ContextItem::File { path } => {
                        out.push_str(&format!("\n- File: {}", plainly(path)));
                    }
                }
            }
        }
        out
    }
}

impl ProjectFile {
    /// Returns the stored note for `area`, if any.
    pub fn get_area_note(&self, area: &str) -> Option<&str> {
        self.area_notes.get(area.trim()).map(String::as_str)
    }

    /// Sets the note for `area` (`## Area: <name>`).
    ///
    /// - Rejects empty area names or area names containing control characters.
    /// - Removes the entry when `note.trim()` is empty.
    /// - Rejects notes with more than [`MAX_AREA_NOTE_LINES`] (`40`) lines, leaving any existing
    ///   note untouched.
    pub fn set_area_note(&mut self, area: &str, note: &str) -> Result<(), &'static str> {
        let name = area.trim();
        if name.is_empty() || name.chars().any(char::is_control) {
            return Err("area name must be non-empty without control characters");
        }
        let normalized = note.replace("\r\n", "\n");
        let trimmed = normalized.trim_end_matches('\n');
        if trimmed.trim().is_empty() {
            self.area_notes.remove(name);
            return Ok(());
        }
        if trimmed.lines().count() > MAX_AREA_NOTE_LINES {
            return Err("area note exceeds 40 lines");
        }
        self.area_notes.insert(name.to_owned(), trimmed.to_owned());
        Ok(())
    }

    /// Formats all area notes under `## Area: <name>` headings.
    /// Returns an empty string when there are no area notes.
    pub fn format_area_notes(&self) -> String {
        if self.area_notes.is_empty() {
            return String::new();
        }
        let mut sections = Vec::with_capacity(self.area_notes.len());
        for (area, note) in &self.area_notes {
            sections.push(format!("## Area: {}\n{}", plainly(area), plainly(note)));
        }
        sections.join("\n\n")
    }

    /// Creates a new conversation group with a unique id and non-empty trimmed name.
    pub fn create_group(&mut self, name: &str) -> Result<String, &'static str> {
        self.context.create_group(name)
    }

    /// Renames an existing conversation group. Returns `Ok(true)` if found and renamed,
    /// `Ok(false)` if no group matched `group_id`.
    pub fn rename_group(&mut self, group_id: &str, new_name: &str) -> Result<bool, &'static str> {
        self.context.rename_group(group_id, new_name)
    }

    /// Removes a conversation group only; conversations previously in it stay ungrouped.
    pub fn remove_group(&mut self, group_id: &str) -> bool {
        self.context.remove_group(group_id)
    }

    /// Moves `thread_id` into `group_id`, or removes it from all groups when `None`.
    pub fn move_thread_to_group(&mut self, thread_id: &str, group_id: Option<&str>) -> bool {
        self.context.move_thread_to_group(thread_id, group_id)
    }

    /// Sets whether a conversation group is collapsed. Returns `true` if the group exists.
    pub fn set_group_collapsed(&mut self, group_id: &str, collapsed: bool) -> bool {
        self.context.set_group_collapsed(group_id, collapsed)
    }

    /// Returns the group containing `thread_id`, if any.
    pub fn group_of_thread(&self, thread_id: &str) -> Option<&ConversationGroup> {
        self.context.group_of_thread(thread_id)
    }
}

/// Validates a project id before joining it onto `<data>/projects/`.
pub fn valid_project_id(project: &str) -> bool {
    !project.is_empty()
        && !project.contains(['/', '\\', '\0'])
        && !project.contains("..")
        && !project.chars().any(char::is_control)
}

pub fn file_path(data: &Path, project: &str) -> io::Result<PathBuf> {
    if !valid_project_id(project) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid project id"));
    }
    Ok(data.join(DIR).join(project))
}

/// Loads a project's sealed file. Returns `ProjectFile::default()` when missing.
/// Returns `Err` when corrupt, tampered, or belonging to another key/project/ledger; callers
/// must NOT overwrite the file after an error.
pub fn load(ledger: &Ledger, data: &Path, project: &str) -> io::Result<ProjectFile> {
    load_with_seal(&ledger.project_seal(project), data, project)
}

pub(crate) fn load_with_seal(seal: &ProjectSeal, data: &Path, project: &str) -> io::Result<ProjectFile> {
    let path = file_path(data, project)?;
    let sealed = match std::fs::read(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(ProjectFile::default()),
        other => other?,
    };
    let text = seal
        .open(&sealed)
        .ok_or_else(|| io::Error::other("the project file was changed or belongs to another ledger or project"))?;
    serde_json::from_slice(&text).map_err(io::Error::other)
}

/// Saves a project's sealed file atomically (`0700` dir, `0600` file on Unix).
/// Validates `goal <= 4000` chars and every area note `<= 40` lines before writing.
pub fn save(ledger: &Ledger, data: &Path, project: &str, file: &ProjectFile) -> io::Result<()> {
    save_with_seal(&ledger.project_seal(project), data, project, file)
}

pub(crate) fn save_with_seal(seal: &ProjectSeal, data: &Path, project: &str, file: &ProjectFile) -> io::Result<()> {
    if file.context.goal.chars().count() > MAX_GOAL_CHARS {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "goal exceeds 4000 characters"));
    }
    for note in file.area_notes.values() {
        if note.lines().count() > MAX_AREA_NOTE_LINES {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "area note exceeds 40 lines"));
        }
    }
    let path = file_path(data, project)?;
    let text = Zeroizing::new(serde_json::to_vec(file).map_err(io::Error::other)?);
    let sealed = seal.close(&text).map_err(io::Error::other)?;
    let mut folder = std::fs::DirBuilder::new();
    folder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
    folder.create(path.parent().expect("project file has a parent dir"))?;
    write_atomic(&path, &sealed)?;
    #[cfg(unix)]
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    Ok(())
}

/// Removes `<data>/projects/<project_id>` when a project is removed.
pub fn remove(data: &Path, project: &str) -> io::Result<()> {
    let path = file_path(data, project)?;
    match std::fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Handle to one project's sealed context file. Never overwrites a corrupt file.
pub struct ProjectStore {
    disk: Option<(PathBuf, String, ProjectSeal)>,
    pub file: ProjectFile,
    writable: bool,
    corrupt: bool,
}

impl ProjectStore {
    /// Opens `<data>/projects/<project_id>`. If the existing file fails to open, `writable` is
    /// set to `false` and `corrupt` to `true` so nothing ever overwrites it.
    pub fn open(data: PathBuf, project: String, seal: ProjectSeal) -> ProjectStore {
        match load_with_seal(&seal, &data, &project) {
            Ok(file) => ProjectStore { disk: Some((data, project, seal)), file, writable: true, corrupt: false },
            Err(_) => ProjectStore { disk: Some((data, project, seal)), file: ProjectFile::default(), writable: false, corrupt: true },
        }
    }

    pub fn in_memory() -> ProjectStore {
        ProjectStore { disk: None, file: ProjectFile::default(), writable: true, corrupt: false }
    }

    pub fn is_corrupt(&self) -> bool {
        self.corrupt
    }

    pub fn set_goal(&mut self, goal: impl Into<String>) -> Result<(), &'static str> {
        self.file.context.set_goal(goal)
    }

    pub fn get_area_note(&self, area: &str) -> Option<&str> {
        self.file.get_area_note(area)
    }

    pub fn set_area_note(&mut self, area: &str, note: &str) -> Result<(), &'static str> {
        self.file.set_area_note(area, note)
    }

    pub fn format_for_prompt(&self) -> String {
        self.file.context.format_for_prompt()
    }

    pub fn format_area_notes(&self) -> String {
        self.file.format_area_notes()
    }

    pub fn write_policy(&self) -> WritePolicy {
        self.file.context.write_policy()
    }

    pub fn create_group(&mut self, name: &str) -> Result<String, &'static str> {
        self.file.create_group(name)
    }

    pub fn rename_group(&mut self, group_id: &str, new_name: &str) -> Result<bool, &'static str> {
        self.file.rename_group(group_id, new_name)
    }

    pub fn remove_group(&mut self, group_id: &str) -> bool {
        self.file.remove_group(group_id)
    }

    pub fn move_thread_to_group(&mut self, thread_id: &str, group_id: Option<&str>) -> bool {
        self.file.move_thread_to_group(thread_id, group_id)
    }

    pub fn set_group_collapsed(&mut self, group_id: &str, collapsed: bool) -> bool {
        self.file.set_group_collapsed(group_id, collapsed)
    }

    pub fn group_of_thread(&self, thread_id: &str) -> Option<&ConversationGroup> {
        self.file.group_of_thread(thread_id)
    }

    pub fn persist(&self) -> io::Result<()> {
        if !self.writable {
            return Ok(());
        }
        let Some((data, project, seal)) = &self.disk else { return Ok(()) };
        save_with_seal(seal, data, project, &self.file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::Key;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ks-code-projects-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn validates_project_id_against_traversal() {
        for bad in ["", "..", "../x", "a/b", "a\\b", "a\0b", "a\nb"] {
            assert!(!valid_project_id(bad), "expected invalid: {bad:?}");
            assert!(file_path(Path::new("/tmp"), bad).is_err());
        }
        assert!(valid_project_id("0123456789abcdef"));
    }

    #[test]
    fn classifies_pasted_items_and_sets_first_folder_writable() {
        assert_eq!(
            classify_pasted_item("  github.com/org/repo  ", false),
            Some(ContextItem::GithubLink { url: "github.com/org/repo".into() })
        );
        assert_eq!(
            classify_pasted_item("https://github.com/org/repo/issues/1", false),
            Some(ContextItem::GithubLink { url: "https://github.com/org/repo/issues/1".into() })
        );
        assert_eq!(
            classify_pasted_item("https://www.github.com/org/repo", false),
            Some(ContextItem::GithubLink { url: "https://www.github.com/org/repo".into() })
        );
        assert_eq!(
            classify_pasted_item("https://example.com/github.com/fake", false),
            Some(ContextItem::Link { url: "https://example.com/github.com/fake".into() })
        );
        assert_eq!(
            classify_pasted_item("http://docs.rs/serde", false),
            Some(ContextItem::Link { url: "http://docs.rs/serde".into() })
        );
        assert_eq!(
            classify_pasted_item("~/projects/app", false),
            Some(ContextItem::Folder { path: "~/projects/app".into(), writable: true })
        );
        assert_eq!(
            classify_pasted_item("/opt/reference", true),
            Some(ContextItem::Folder { path: "/opt/reference".into(), writable: false })
        );
        assert_eq!(
            classify_pasted_item(r"C:\src\app", false),
            Some(ContextItem::Folder { path: r"C:\src\app".into(), writable: true })
        );
        assert_eq!(
            classify_pasted_item(r"D:\refs\lib", true),
            Some(ContextItem::Folder { path: r"D:\refs\lib".into(), writable: false })
        );
        assert_eq!(classify_pasted_item("", false), None);
        assert_eq!(classify_pasted_item("plain note text", false), None);
        assert_eq!(classify_pasted_item("https://", false), None);
        assert_eq!(classify_pasted_item("/bad\npath", false), None);
    }

    #[test]
    fn enforces_goal_limit_area_notes_limit_and_prompt_formatting() {
        let mut store = ProjectStore::in_memory();
        assert!(store.file.context.second_look, "second_look defaults to true");
        assert!(store.format_for_prompt().is_empty());
        assert!(store.format_area_notes().is_empty());

        let exact = "g".repeat(MAX_GOAL_CHARS);
        assert!(store.set_goal(exact.clone()).is_ok());
        assert_eq!(store.file.context.goal.len(), MAX_GOAL_CHARS);
        assert!(store.set_goal("g".repeat(MAX_GOAL_CHARS + 1)).is_err());
        assert_eq!(store.file.context.goal, exact, "rejected goal must leave existing goal intact");

        store.file.context.items.push(ContextItem::Folder { path: "/work/main".into(), writable: true });
        store.file.context.items.push(ContextItem::Folder { path: "/work/ref".into(), writable: false });
        store.file.context.items.push(ContextItem::GithubLink { url: "https://github.com/a/b".into() });
        store.file.context.items.push(ContextItem::Link { url: "https://example.com".into() });
        store.file.context.items.push(ContextItem::File { path: "specs/plan.md".into() });

        let policy = store.write_policy();
        assert_eq!(policy.writable_roots, vec![PathBuf::from("/work/main")]);
        assert_eq!(policy.readonly_roots, vec![PathBuf::from("/work/ref")]);

        let prompt = store.format_for_prompt();
        assert!(prompt.contains("Goal:"));
        assert!(prompt.contains("Folder (can edit): /work/main"));
        assert!(prompt.contains("Folder (Only read): /work/ref"));
        assert!(prompt.contains("GitHub link: https://github.com/a/b"));
        assert!(prompt.contains("Link: https://example.com"));
        assert!(prompt.contains("File: specs/plan.md"));

        // Area notes: exactly 40 lines accepted; 41 lines rejected cleanly leaving old note intact.
        let forty = (1..=40).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
        let forty_one = (1..=41).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
        assert!(store.set_area_note("auth", &forty).is_ok());
        assert_eq!(store.get_area_note("auth"), Some(forty.as_str()));
        assert!(store.set_area_note("auth", &forty_one).is_err());
        assert_eq!(store.get_area_note("auth"), Some(forty.as_str()), "rejected note must not overwrite");
        assert!(store.set_area_note("", "x").is_err());
        assert!(store.set_area_note("bad\narea", "x").is_err());

        assert!(store.set_area_note("ui", "Use theme tokens.\nKeep spacing tight.").is_ok());
        let formatted_notes = store.format_area_notes();
        assert!(formatted_notes.contains("## Area: auth\nline 1"));
        assert!(formatted_notes.contains("## Area: ui\nUse theme tokens.\nKeep spacing tight."));

        // Empty note removes the area note.
        assert!(store.set_area_note("auth", "   \n").is_ok());
        assert_eq!(store.get_area_note("auth"), None);
    }

    #[test]
    fn round_trips_sealed_and_never_overwrites_corrupt_file() {
        let dir = temp_dir("roundtrip");
        let key = Key::generate().unwrap();
        let ledger = Ledger::open(&dir, &key).unwrap();
        let project = "p1";

        let mut store = ProjectStore::open(dir.clone(), project.into(), ledger.project_seal(project));
        assert!(!store.is_corrupt());
        store.set_goal("Ship 1.6.0 safely").unwrap();
        store.file.context.lead_model = Some(ModelRef::new("claude", "sonnet"));
        store.file.context.helper_model = Some(ModelRef::new("claude", "haiku"));
        store.file.context.at_once = Some(3);
        store.file.context.second_look = false;
        store.file.context.items.push(ContextItem::Folder { path: "/tmp/main".into(), writable: true });
        store.set_area_note("billing", "Never round currency in floats.").unwrap();
        store.persist().unwrap();

        let loaded = load(&ledger, &dir, project).unwrap();
        assert_eq!(loaded.context.goal, "Ship 1.6.0 safely");
        assert_eq!(loaded.context.lead_model, Some(ModelRef::new("claude", "sonnet")));
        assert_eq!(loaded.context.helper_model, Some(ModelRef::new("claude", "haiku")));
        assert_eq!(loaded.context.at_once, Some(3));
        assert!(!loaded.context.second_look);
        assert_eq!(loaded.get_area_note("billing"), Some("Never round currency in floats."));

        // Wrong project id cannot open this sealed file.
        assert!(load(&ledger, &dir, "p2").is_ok()); // missing
        let path = file_path(&dir, project).unwrap();
        let raw = std::fs::read(&path).unwrap();
        assert!(!raw.windows(10).any(|w| w == b"Ship 1.6.0"), "plaintext leaked");
        let other_path = file_path(&dir, "p2").unwrap();
        std::fs::write(&other_path, &raw).unwrap();
        assert!(load(&ledger, &dir, "p2").is_err(), "sealed for p1 must not open as p2");

        // File and directory permissions on Unix.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
            let dir_mode = std::fs::metadata(path.parent().unwrap()).unwrap().permissions().mode() & 0o777;
            assert_eq!(dir_mode, 0o700);
        }

        // save() refuses oversized goal without touching disk.
        let mut oversized = loaded.clone();
        oversized.context.goal = "x".repeat(MAX_GOAL_CHARS + 1);
        assert!(save(&ledger, &dir, project, &oversized).is_err());
        assert_eq!(load(&ledger, &dir, project).unwrap().context.goal, "Ship 1.6.0 safely");

        // Corrupt file returns Err and ProjectStore never overwrites it.
        let garbage = b"corrupt-project-bytes";
        std::fs::write(&path, garbage).unwrap();
        assert!(load(&ledger, &dir, project).is_err());

        let mut corrupt_store = ProjectStore::open(dir.clone(), project.into(), ledger.project_seal(project));
        assert!(corrupt_store.is_corrupt());
        corrupt_store.set_goal("overwrite attempt").unwrap();
        corrupt_store.persist().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), garbage);

        remove(&dir, project).unwrap();
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn groups_crud_one_group_invariant_and_old_json_compat() {
        // 1.5.0 / older JSON without `groups` deserializes cleanly with `groups: vec![]`.
        let old_json = r#"{"context":{"goal":"Keep 1.5.0 working","items":[]},"area_notes":{"ui":"Clean"}}"#;
        let mut file: ProjectFile = serde_json::from_str(old_json).expect("old JSON must deserialize");
        assert!(file.context.groups.is_empty());

        // Serializing with no groups omits the field to stay clean for older readers.
        let clean_json = serde_json::to_string(&file).unwrap();
        assert!(!clean_json.contains("\"groups\""));

        // Invalid names are rejected.
        assert!(file.create_group("").is_err());
        assert!(file.create_group("   ").is_err());
        assert!(file.create_group("bad\nname").is_err());

        // Create two groups with unique ids and trimmed names.
        let g1 = file.create_group("  Backend  ").unwrap();
        let g2 = file.create_group("Frontend").unwrap();
        assert_ne!(g1, g2);
        assert_eq!(file.context.groups[0].name, "Backend");
        assert!(!file.context.groups[0].collapsed);
        assert_eq!(file.context.groups[1].name, "Frontend");

        // Rename works and rejects empty names; missing id returns Ok(false).
        assert_eq!(file.rename_group(&g1, "  API  "), Ok(true));
        assert_eq!(file.context.groups[0].name, "API");
        assert!(file.rename_group(&g1, "   ").is_err());
        assert_eq!(file.context.groups[0].name, "API");
        assert_eq!(file.rename_group("missing", "Other"), Ok(false));

        // Collapse state is remembered.
        assert!(file.set_group_collapsed(&g1, true));
        assert!(file.context.groups[0].collapsed);
        assert!(!file.set_group_collapsed("missing", true));

        // Moving enforces one-group-or-none invariant.
        assert!(file.move_thread_to_group("t1", Some(&g1)));
        assert_eq!(file.group_of_thread("t1").map(|g| g.id.as_str()), Some(g1.as_str()));
        assert!(!file.move_thread_to_group("t1", Some(&g1))); // already there

        // Moving to unknown group fails without dropping t1 from its current group.
        assert!(!file.move_thread_to_group("t1", Some("missing")));
        assert_eq!(file.group_of_thread("t1").map(|g| g.id.as_str()), Some(g1.as_str()));

        // Moving t1 to g2 removes it from g1.
        assert!(file.move_thread_to_group("t1", Some(&g2)));
        assert_eq!(file.group_of_thread("t1").map(|g| g.id.as_str()), Some(g2.as_str()));
        assert!(!file.context.groups[0].thread_ids.contains(&"t1".to_owned()));
        assert!(file.context.groups[1].thread_ids.contains(&"t1".to_owned()));

        // Hand-edited JSON containing duplicates in two groups is cleaned up on move.
        file.context.groups[0].thread_ids.push("t1".to_owned());
        file.context.groups[1].thread_ids.push("t1".to_owned());
        assert!(file.move_thread_to_group("t1", Some(&g1)));
        let total_occurrences: usize = file
            .context
            .groups
            .iter()
            .flat_map(|g| g.thread_ids.iter())
            .filter(|id| id.as_str() == "t1")
            .count();
        assert_eq!(total_occurrences, 1);
        assert_eq!(file.group_of_thread("t1").map(|g| g.id.as_str()), Some(g1.as_str()));

        // Moving to None ungroups t1.
        assert!(file.move_thread_to_group("t1", None));
        assert_eq!(file.group_of_thread("t1"), None);
        assert!(!file.move_thread_to_group("t1", None));

        // Put t2 in g1, then remove g1: conversation stays ungrouped (g2 untouched).
        assert!(file.move_thread_to_group("t2", Some(&g1)));
        assert!(file.move_thread_to_group("t3", Some(&g2)));
        assert!(file.remove_group(&g1));
        assert!(!file.remove_group(&g1));
        assert_eq!(file.group_of_thread("t2"), None);
        assert_eq!(file.group_of_thread("t3").map(|g| g.id.as_str()), Some(g2.as_str()));

        // Sealed round-trip through ProjectStore preserves groups & collapsed state.
        let dir = temp_dir("groups-roundtrip");
        let key = Key::generate().unwrap();
        let ledger = Ledger::open(&dir, &key).unwrap();
        let mut store = ProjectStore::open(dir.clone(), "pg".into(), ledger.project_seal("pg"));
        let sg = store.create_group("Specs").unwrap();
        assert!(store.move_thread_to_group("thread-a", Some(&sg)));
        assert!(store.set_group_collapsed(&sg, true));
        store.persist().unwrap();

        let reloaded = load(&ledger, &dir, "pg").unwrap();
        assert_eq!(reloaded.context.groups.len(), 1);
        assert_eq!(reloaded.context.groups[0].name, "Specs");
        assert!(reloaded.context.groups[0].collapsed);
        assert_eq!(reloaded.group_of_thread("thread-a").map(|g| g.id.as_str()), Some(sg.as_str()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn multifolder_workspace_persistence_dedup_and_compat() {
        // Older JSON without `active_folder` deserializes cleanly and omits it on re-serialize.
        let old_json = r#"{"context":{"goal":"Compat","items":[]}}"#;
        let file: ProjectFile = serde_json::from_str(old_json).unwrap();
        assert_eq!(file.context.active_folder, None);
        assert!(!serde_json::to_string(&file).unwrap().contains("\"active_folder\""));

        let dir = temp_dir("multifolder-roundtrip");
        let repo_a = dir.join("repo-a");
        let repo_b = dir.join("repo-b");
        std::fs::create_dir_all(&repo_a).unwrap();
        std::fs::create_dir_all(&repo_b).unwrap();

        let key = Key::generate().unwrap();
        let ledger = Ledger::open(&dir, &key).unwrap();
        let mut store = ProjectStore::open(dir.clone(), "pm".into(), ledger.project_seal("pm"));

        let canon_a = store.file.context.add_folder(&repo_a, true).unwrap();
        assert_eq!(store.file.context.add_folder(&repo_a, true), Err(WorkspaceError::DuplicateRoot));
        let canon_b = store.file.context.add_folder(&repo_b, false).unwrap();

        #[cfg(unix)]
        {
            let link = dir.join("link-a");
            std::os::unix::fs::symlink(&repo_a, &link).unwrap();
            assert_eq!(store.file.context.add_folder(&link, true), Err(WorkspaceError::SymlinkRefused));
        }

        // Switch active folder to repo-b and persist sealed.
        assert!(store.file.context.set_active_folder(Some("repo-b")).is_ok());
        assert_eq!(store.file.context.set_active_folder(Some("missing")), Err(WorkspaceError::RootNotFound));
        store.persist().unwrap();

        let reloaded = load(&ledger, &dir, "pm").unwrap();
        assert_eq!(reloaded.context.active_folder.as_deref(), Some(canon_b.as_str()));
        let ws = reloaded.context.workspace_roots(Some(&repo_a));
        assert_eq!(ws.len(), 2);
        assert!(ws.is_multi());
        assert_eq!(ws.primary().unwrap().path, PathBuf::from(&canon_a));
        assert_eq!(ws.active().unwrap().label, "repo-b");
        assert!(!ws.active().unwrap().writable);

        // Removing the active folder clears active_folder back to None.
        let mut store2 = ProjectStore::open(dir.clone(), "pm".into(), ledger.project_seal("pm"));
        assert!(store2.file.context.remove_folder("repo-b"));
        assert!(!store2.file.context.remove_folder("repo-b"));
        assert_eq!(store2.file.context.active_folder, None);
        store2.persist().unwrap();

        let reloaded2 = load(&ledger, &dir, "pm").unwrap();
        let ws2 = reloaded2.context.workspace_roots(Some(&repo_a));
        assert_eq!(ws2.len(), 1);
        assert!(!ws2.is_multi());
        assert_eq!(ws2.active().unwrap().label, "repo-a");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
