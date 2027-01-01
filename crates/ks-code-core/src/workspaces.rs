//! Multi-folder workspace roots for a single project (Spec 84 Batch 3).
//!
//! Keeps single-folder projects 100% backwards compatible while letting a project attach
//! secondary workspace roots (e.g. `ks-utility` + `ks-streamflix`) with scoped `label/path`
//! (or `@label/path`) lookup, canonical path deduplication, symlink refusal, and strict
//! per-root containment checks.

use std::fmt;
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::files::{normalize_path, same_folder};
use crate::projects_store::{ContextItem, ProjectContext};

/// Errors produced when validating, mutating, or resolving multi-folder workspace roots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceError {
    EmptyPath,
    InvalidPath,
    NotFound,
    NotADirectory,
    SymlinkRefused,
    DuplicateRoot,
    InvalidLabel,
    BoundaryViolation,
    RootNotFound,
    CannotRemovePrimary,
    Io(String),
}

impl fmt::Display for WorkspaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WorkspaceError::EmptyPath => write!(f, "Workspace folder path cannot be empty."),
            WorkspaceError::InvalidPath => write!(f, "Workspace folder path is invalid."),
            WorkspaceError::NotFound => write!(f, "Workspace folder does not exist."),
            WorkspaceError::NotADirectory => write!(f, "Workspace path is not a directory."),
            WorkspaceError::SymlinkRefused => write!(f, "Symlink workspace folders are refused."),
            WorkspaceError::DuplicateRoot => write!(f, "This workspace folder is already attached."),
            WorkspaceError::InvalidLabel => write!(f, "Workspace label is invalid."),
            WorkspaceError::BoundaryViolation => write!(f, "This path is outside the workspace folder."),
            WorkspaceError::RootNotFound => write!(f, "No matching workspace folder is attached."),
            WorkspaceError::CannotRemovePrimary => write!(f, "The primary project folder cannot be removed here."),
            WorkspaceError::Io(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for WorkspaceError {}

impl From<io::Error> for WorkspaceError {
    fn from(err: io::Error) -> Self {
        match err.kind() {
            io::ErrorKind::NotFound => WorkspaceError::NotFound,
            _ => WorkspaceError::Io(err.to_string()),
        }
    }
}

/// One attached workspace root folder belonging to a project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceRoot {
    /// Unique, safe, single-segment label used in `label/path` and `@label/path` mentions.
    pub label: String,
    /// Normalized absolute (canonicalized when existing) path to the root directory.
    pub path: PathBuf,
    /// Whether agents may edit inside this folder (`false` means `"Only read"`).
    pub writable: bool,
    /// `true` for the project's primary folder (`Project.folder`).
    pub primary: bool,
}

/// Ordered collection of validated workspace roots for a project.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkspaceRoots {
    roots: Vec<WorkspaceRoot>,
    active_index: usize,
}

/// Expands a leading `~/` against the current user's home directory.
pub(crate) fn expand_home_path(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/")
        && let Some(home) = std::env::home_dir()
    {
        return home.join(rest);
    }
    PathBuf::from(raw)
}

/// Validates and canonicalizes a workspace root directory.
///
/// Safety rules:
/// - Rejects empty paths, NUL bytes, and control characters.
/// - Refuses symlink leaf directories (`fs::symlink_metadata`).
/// - Requires the target to exist and be a real directory.
/// - Canonicalizes and strips Windows verbatim (`\\?\`) prefixes for reliable deduplication.
pub fn canonicalize_root(raw: &Path) -> Result<PathBuf, WorkspaceError> {
    let raw_str = raw.to_string_lossy();
    let trimmed = raw_str.trim();
    if trimmed.is_empty() {
        return Err(WorkspaceError::EmptyPath);
    }
    if trimmed.chars().any(|c| c == '\0' || c.is_control()) {
        return Err(WorkspaceError::InvalidPath);
    }
    let expanded = expand_home_path(trimmed);
    let meta = std::fs::symlink_metadata(&expanded).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            WorkspaceError::NotFound
        } else {
            WorkspaceError::Io(e.to_string())
        }
    })?;
    if meta.file_type().is_symlink() {
        return Err(WorkspaceError::SymlinkRefused);
    }
    if !meta.is_dir() {
        return Err(WorkspaceError::NotADirectory);
    }
    let canon = std::fs::canonicalize(&expanded)?;
    Ok(normalize_path(&canon))
}

/// Normalizes a root path for comparison without requiring it to exist on disk.
/// Still refuses symlink leaf directories when the path does exist.
fn resolve_existing_or_normalized(raw: &Path) -> Result<PathBuf, WorkspaceError> {
    let raw_str = raw.to_string_lossy();
    let trimmed = raw_str.trim();
    if trimmed.is_empty() {
        return Err(WorkspaceError::EmptyPath);
    }
    if trimmed.chars().any(|c| c == '\0' || c.is_control()) {
        return Err(WorkspaceError::InvalidPath);
    }
    let expanded = expand_home_path(trimmed);
    match std::fs::symlink_metadata(&expanded) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(WorkspaceError::SymlinkRefused);
            }
            if !meta.is_dir() {
                return Err(WorkspaceError::NotADirectory);
            }
            let canon = std::fs::canonicalize(&expanded)?;
            Ok(normalize_path(&canon))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(normalize_path(&expanded)),
        Err(e) => Err(WorkspaceError::Io(e.to_string())),
    }
}

/// Validates an explicit workspace label.
/// Labels must be a single non-empty path-safe segment with no separators or traversal.
pub fn validate_label(label: &str) -> Result<String, WorkspaceError> {
    let trimmed = label.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains(['/', '\\', '\0'])
        || trimmed.contains("..")
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(WorkspaceError::InvalidLabel);
    }
    Ok(trimmed.to_owned())
}

/// Derives a safe, unique label from a folder path's final component.
pub fn derive_label(path: &Path, existing: &[WorkspaceRoot]) -> String {
    let raw_name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut base: String = raw_name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    while base.contains("..") {
        base = base.replace("..", ".");
    }
    let base = base.trim_matches(['-', '.']);
    let stem = if base.is_empty() { "folder" } else { base };
    if !existing.iter().any(|r| r.label == stem) {
        return stem.to_owned();
    }
    let mut n = 2usize;
    loop {
        let candidate = format!("{stem}-{n}");
        if !existing.iter().any(|r| r.label == candidate) {
            return candidate;
        }
        n = n.saturating_add(1);
    }
}

/// Parses a scoped path (`repo/sub/file.rs` or `repo`) into `(label, relative_path)`.
/// Never matches empty labels, `.`, or `..`.
pub fn parse_scoped_path(spec: &str) -> Option<(&str, &str)> {
    let trimmed = spec.trim();
    if trimmed.is_empty() || trimmed.starts_with(['/', '\\']) {
        return None;
    }
    let (label, rest) = match trimmed.find(['/', '\\']) {
        Some(idx) => (&trimmed[..idx], trimmed[idx + 1..].trim_start_matches(['/', '\\'])),
        None => (trimmed, ""),
    };
    if label.is_empty() || label == "." || label == ".." || label.contains(':') {
        return None;
    }
    Some((label, rest))
}

/// Parses a scoped `@repo/path` mention token into `(label, relative_path)`.
pub fn parse_scoped_mention(token: &str) -> Option<(&str, &str)> {
    let without_at = token.trim().strip_prefix('@')?;
    if without_at.starts_with('@') {
        return None;
    }
    parse_scoped_path(without_at)
}

fn is_safe_relative(rel: &str) -> bool {
    if rel.chars().any(|c| c == '\0' || c.is_control()) {
        return false;
    }
    let bytes = rel.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return false;
    }
    if rel.starts_with(['/', '\\']) {
        return false;
    }
    // Check both forward and backslash segments so Windows-style traversal is refused on Unix too.
    if rel.split(['/', '\\']).any(|seg| seg == "..") {
        return false;
    }
    Path::new(rel)
        .components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

fn path_matches(a: &Path, b: &Path) -> bool {
    let na = normalize_path(a);
    let nb = normalize_path(b);
    same_folder(&na.to_string_lossy(), &nb.to_string_lossy())
}

impl WorkspaceRoots {
    /// Builds a single-folder workspace for backwards compatibility.
    pub fn single(primary: &Path) -> Self {
        let path = resolve_existing_or_normalized(primary)
            .unwrap_or_else(|_| normalize_path(primary));
        let label = derive_label(&path, &[]);
        Self {
            roots: vec![WorkspaceRoot {
                label,
                path,
                writable: true,
                primary: true,
            }],
            active_index: 0,
        }
    }

    /// Combines an optional primary project folder with all `ContextItem::Folder` items in `ctx`.
    ///
    /// Deduplicates canonically, refuses symlink leaf directories, and restores `ctx.active_folder`
    /// when it matches an attached root.
    pub fn from_project(primary: Option<&Path>, ctx: &ProjectContext) -> Self {
        let mut ws = WorkspaceRoots::default();
        if let Some(p) = primary
            && let Ok(canon) = resolve_existing_or_normalized(p)
        {
            // If the primary folder also appears in ctx.items, honour its writable flag.
            let writable = ctx
                .items
                .iter()
                .find_map(|item| match item {
                    ContextItem::Folder { path, writable } => {
                        let resolved = resolve_existing_or_normalized(Path::new(path)).ok()?;
                        path_matches(&resolved, &canon).then_some(*writable)
                    }
                    _ => None,
                })
                .unwrap_or(true);
            let label = derive_label(&canon, &ws.roots);
            ws.roots.push(WorkspaceRoot {
                label,
                path: canon,
                writable,
                primary: true,
            });
        }
        for item in &ctx.items {
            let ContextItem::Folder { path, writable } = item else {
                continue;
            };
            let Ok(canon) = resolve_existing_or_normalized(Path::new(path)) else {
                // Skip symlink/invalid folders safely.
                continue;
            };
            if ws.roots.iter().any(|r| path_matches(&r.path, &canon)) {
                continue;
            }
            let is_primary = ws.roots.is_empty();
            let label = derive_label(&canon, &ws.roots);
            ws.roots.push(WorkspaceRoot {
                label,
                path: canon,
                writable: *writable,
                primary: is_primary,
            });
        }
        if let Some(active) = ctx.active_folder.as_deref() {
            let _ = ws.set_active(active);
        }
        ws
    }

    pub fn roots(&self) -> &[WorkspaceRoot] {
        &self.roots
    }

    pub fn len(&self) -> usize {
        self.roots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.roots.is_empty()
    }

    pub fn is_multi(&self) -> bool {
        self.roots.len() > 1
    }

    pub fn primary(&self) -> Option<&WorkspaceRoot> {
        self.roots.iter().find(|r| r.primary).or_else(|| self.roots.first())
    }

    pub fn active(&self) -> Option<&WorkspaceRoot> {
        self.roots.get(self.active_index).or_else(|| self.roots.first())
    }

    pub fn by_label(&self, label: &str) -> Option<&WorkspaceRoot> {
        self.roots.iter().find(|r| r.label == label)
    }

    /// Validates, canonicalizes, deduplicates, and attaches a workspace root.
    pub fn add_root(
        &mut self,
        raw: &Path,
        label: Option<&str>,
        writable: bool,
    ) -> Result<&WorkspaceRoot, WorkspaceError> {
        let canon = canonicalize_root(raw)?;
        if self.roots.iter().any(|r| path_matches(&r.path, &canon)) {
            return Err(WorkspaceError::DuplicateRoot);
        }
        let chosen_label = match label {
            Some(l) => {
                let valid = validate_label(l)?;
                if self.roots.iter().any(|r| r.label == valid) {
                    return Err(WorkspaceError::InvalidLabel);
                }
                valid
            }
            None => derive_label(&canon, &self.roots),
        };
        let is_primary = self.roots.is_empty();
        self.roots.push(WorkspaceRoot {
            label: chosen_label,
            path: canon,
            writable,
            primary: is_primary,
        });
        Ok(self.roots.last().expect("root was just pushed"))
    }

    /// Removes a secondary workspace root by label or path.
    /// Refuses removing the primary root (`CannotRemovePrimary`).
    pub fn remove_root(&mut self, label_or_path: &str) -> Result<WorkspaceRoot, WorkspaceError> {
        let idx = self
            .find_index(label_or_path)
            .ok_or(WorkspaceError::RootNotFound)?;
        if self.roots[idx].primary {
            return Err(WorkspaceError::CannotRemovePrimary);
        }
        let removed = self.roots.remove(idx);
        if self.roots.is_empty() {
            self.active_index = 0;
        } else if self.active_index == idx {
            self.active_index = self.roots.iter().position(|r| r.primary).unwrap_or(0);
        } else if self.active_index > idx {
            self.active_index -= 1;
        }
        Ok(removed)
    }

    /// Switches the active workspace root by label or path.
    pub fn set_active(&mut self, label_or_path: &str) -> Result<&WorkspaceRoot, WorkspaceError> {
        let idx = self
            .find_index(label_or_path)
            .ok_or(WorkspaceError::RootNotFound)?;
        self.active_index = idx;
        Ok(&self.roots[idx])
    }

    fn find_index(&self, label_or_path: &str) -> Option<usize> {
        let trimmed = label_or_path.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some(idx) = self.roots.iter().position(|r| r.label == trimmed) {
            return Some(idx);
        }
        let candidate = resolve_existing_or_normalized(Path::new(trimmed))
            .unwrap_or_else(|_| normalize_path(&expand_home_path(trimmed)));
        self.roots
            .iter()
            .position(|r| path_matches(&r.path, &candidate))
    }

    /// Resolves a scoped path (`label/rel` or `rel`) strictly inside its target root.
    ///
    /// Canonicalizes both root and target so symlinks escaping the root are refused.
    pub fn resolve_scoped(&self, spec: &str) -> Result<(&WorkspaceRoot, PathBuf), WorkspaceError> {
        let trimmed = spec.trim();
        if trimmed.is_empty() {
            return Err(WorkspaceError::EmptyPath);
        }
        if !is_safe_relative(trimmed) {
            return Err(WorkspaceError::BoundaryViolation);
        }
        let (root, rel) = match parse_scoped_path(trimmed) {
            Some((label, rest)) if self.by_label(label).is_some() => {
                (self.by_label(label).expect("checked"), rest)
            }
            _ => (self.active().ok_or(WorkspaceError::RootNotFound)?, trimmed),
        };
        let target = if rel.is_empty() || rel == "." {
            root.path.clone()
        } else {
            root.path.join(rel)
        };
        let canon_root = root.path.canonicalize().map_err(|_| WorkspaceError::NotFound)?;
        let canon_target = target.canonicalize().map_err(|_| WorkspaceError::NotFound)?;
        if !canon_target.starts_with(&canon_root) {
            return Err(WorkspaceError::BoundaryViolation);
        }
        Ok((root, normalize_path(&canon_target)))
    }

    /// Resolves a scoped `@label/rel` mention strictly inside its target root.
    pub fn resolve_mention(&self, token: &str) -> Result<(&WorkspaceRoot, PathBuf), WorkspaceError> {
        let without_at = token.trim().strip_prefix('@').ok_or(WorkspaceError::InvalidPath)?;
        if without_at.starts_with('@') {
            return Err(WorkspaceError::InvalidPath);
        }
        self.resolve_scoped(without_at)
    }

    /// Resolves an optional `folder` filter for `search_code` and `repo_map`.
    ///
    /// - Empty or `"."` returns `Ok(None)` meaning "search/map across all attached roots".
    /// - `"<label>"` or `"<label>/<sub>"` scopes strictly to that root.
    /// - `"<sub>"` scopes strictly to the active/primary root.
    pub fn resolve_optional_root(
        &self,
        folder_spec: &str,
    ) -> Result<Option<(&WorkspaceRoot, String)>, WorkspaceError> {
        let trimmed = folder_spec.trim().trim_matches('/');
        if trimmed.is_empty() || trimmed == "." {
            return Ok(None);
        }
        if !is_safe_relative(trimmed) {
            return Err(WorkspaceError::BoundaryViolation);
        }
        if let Some((label, rest)) = parse_scoped_path(trimmed)
            && let Some(root) = self.by_label(label)
        {
            if !rest.is_empty() {
                let canon_root = root.path.canonicalize().map_err(|_| WorkspaceError::NotFound)?;
                let canon_sub = root
                    .path
                    .join(rest)
                    .canonicalize()
                    .map_err(|_| WorkspaceError::NotFound)?;
                if !canon_sub.starts_with(&canon_root) {
                    return Err(WorkspaceError::BoundaryViolation);
                }
            }
            return Ok(Some((root, rest.replace('\\', "/"))));
        }
        let active = self.active().ok_or(WorkspaceError::RootNotFound)?;
        let canon_root = active.path.canonicalize().map_err(|_| WorkspaceError::NotFound)?;
        let canon_sub = active
            .path
            .join(trimmed)
            .canonicalize()
            .map_err(|_| WorkspaceError::NotFound)?;
        if !canon_sub.starts_with(&canon_root) {
            return Err(WorkspaceError::BoundaryViolation);
        }
        Ok(Some((active, trimmed.replace('\\', "/"))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ks-code-workspaces-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn single_folder_backwards_compatibility() {
        let base = mk_temp("single");
        let app = base.join("my-app");
        std::fs::create_dir_all(app.join("src")).unwrap();
        std::fs::write(app.join("src/main.rs"), "fn main() {}\n").unwrap();

        let ws = WorkspaceRoots::single(&app);
        assert_eq!(ws.len(), 1);
        assert!(!ws.is_multi());
        assert_eq!(ws.primary().unwrap().label, "my-app");
        assert_eq!(ws.active().unwrap().label, "my-app");
        assert!(ws.active().unwrap().primary);
        assert!(ws.active().unwrap().writable);

        let (root, path) = ws.resolve_scoped("src/main.rs").unwrap();
        assert_eq!(root.label, "my-app");
        assert!(path.ends_with("src/main.rs"));

        let (root2, path2) = ws.resolve_scoped("my-app/src/main.rs").unwrap();
        assert_eq!(root2.label, "my-app");
        assert_eq!(path, path2);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn add_remove_dedup_disambiguate_and_switch_active() {
        let base = mk_temp("multi");
        let primary = base.join("a").join("app");
        let secondary = base.join("b").join("app");
        let lib = base.join("ks-utility");
        let file = base.join("notes.txt");
        std::fs::create_dir_all(&primary).unwrap();
        std::fs::create_dir_all(&secondary).unwrap();
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(&file, "not a dir").unwrap();

        let mut ws = WorkspaceRoots::single(&primary);
        assert_eq!(ws.add_root(&primary, None, true), Err(WorkspaceError::DuplicateRoot));
        assert_eq!(ws.add_root(&file, None, true), Err(WorkspaceError::NotADirectory));
        assert_eq!(ws.add_root(Path::new(""), None, true), Err(WorkspaceError::EmptyPath));
        assert_eq!(ws.add_root(&base.join("missing"), None, true), Err(WorkspaceError::NotFound));
        assert_eq!(ws.add_root(&lib, Some("bad/label"), true), Err(WorkspaceError::InvalidLabel));
        assert_eq!(ws.add_root(&lib, Some(".."), true), Err(WorkspaceError::InvalidLabel));

        let added = ws.add_root(&secondary, None, false).unwrap();
        assert_eq!(added.label, "app-2");
        assert!(!added.writable);
        assert!(!added.primary);
        assert!(ws.is_multi());

        // Deduplicates dot-normalized equivalent paths.
        assert_eq!(
            ws.add_root(&base.join("b").join(".").join("app"), None, true),
            Err(WorkspaceError::DuplicateRoot)
        );

        ws.add_root(&lib, Some("util"), true).unwrap();
        assert_eq!(ws.len(), 3);

        // Switching active root updates active() and removing active falls back to primary.
        ws.set_active("util").unwrap();
        assert_eq!(ws.active().unwrap().label, "util");
        assert_eq!(ws.remove_root("app"), Err(WorkspaceError::CannotRemovePrimary));
        let removed = ws.remove_root("util").unwrap();
        assert_eq!(removed.label, "util");
        assert_eq!(ws.active().unwrap().label, "app");
        assert_eq!(ws.len(), 2);

        // Remove by path also works.
        ws.remove_root(&secondary.to_string_lossy()).unwrap();
        assert_eq!(ws.len(), 1);
        assert!(!ws.is_multi());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn refuses_symlink_roots_traversal_and_escaping_symlinks() {
        let base = mk_temp("security");
        let repo = base.join("repo");
        let secret = base.join("secret");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::create_dir_all(&secret).unwrap();
        std::fs::write(repo.join("src/lib.rs"), "pub fn ok() {}\n").unwrap();
        std::fs::write(secret.join("token.txt"), "TOPSECRET").unwrap();

        let ws = WorkspaceRoots::single(&repo);
        assert_eq!(ws.resolve_scoped("../secret/token.txt"), Err(WorkspaceError::BoundaryViolation));
        assert_eq!(ws.resolve_scoped("repo/../secret/token.txt"), Err(WorkspaceError::BoundaryViolation));
        assert_eq!(ws.resolve_scoped("/etc/passwd"), Err(WorkspaceError::BoundaryViolation));
        assert_eq!(ws.resolve_scoped("src\\..\\..\\secret\\token.txt"), Err(WorkspaceError::BoundaryViolation));
        assert_eq!(ws.resolve_scoped("src/\0bad"), Err(WorkspaceError::BoundaryViolation));
        assert_eq!(ws.resolve_mention("@repo/../secret/token.txt"), Err(WorkspaceError::BoundaryViolation));
        assert_eq!(ws.resolve_mention("@@repo/src/lib.rs"), Err(WorkspaceError::InvalidPath));
        assert_eq!(ws.resolve_optional_root("../secret"), Err(WorkspaceError::BoundaryViolation));
        assert!(ws.resolve_mention("@repo/src/lib.rs").is_ok());

        #[cfg(unix)]
        {
            let mut ws = ws;
            let link_root = base.join("repo-link");
            std::os::unix::fs::symlink(&secret, &link_root).unwrap();
            assert_eq!(ws.add_root(&link_root, None, true), Err(WorkspaceError::SymlinkRefused));

            let escape_link = repo.join("src/escape.txt");
            std::os::unix::fs::symlink(secret.join("token.txt"), &escape_link).unwrap();
            assert_eq!(ws.resolve_scoped("src/escape.txt"), Err(WorkspaceError::BoundaryViolation));
            assert_eq!(ws.resolve_scoped("repo/src/escape.txt"), Err(WorkspaceError::BoundaryViolation));
            assert_eq!(ws.resolve_mention("@repo/src/escape.txt"), Err(WorkspaceError::BoundaryViolation));
        }

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn parses_scoped_paths_and_mentions() {
        assert_eq!(parse_scoped_path("ks-utility/src/lib.rs"), Some(("ks-utility", "src/lib.rs")));
        assert_eq!(parse_scoped_path("ks-utility"), Some(("ks-utility", "")));
        assert_eq!(parse_scoped_path("/abs/path"), None);
        assert_eq!(parse_scoped_path("../escape"), None);
        assert_eq!(parse_scoped_path("./local"), None);
        assert_eq!(parse_scoped_path("C:\\win\\path"), None);
        assert_eq!(parse_scoped_mention("@ks-streamflix/README.md"), Some(("ks-streamflix", "README.md")));
        assert_eq!(parse_scoped_mention("@@double/path"), None);
        assert_eq!(parse_scoped_mention("plain/path"), None);
    }
}
