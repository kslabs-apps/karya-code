//! Isolated per-thread undo snapshot store (`Spec 09 §3`).
//!
//! Snapshots live exclusively inside `<data>/undo/<thread_id>/` using an isolated bare git store
//! (`GIT_DIR`, `GIT_INDEX_FILE`, `GIT_WORK_TREE`). The user's own `.git` directory, index, HEAD,
//! config, and branches are NEVER modified. Read-only inspection of the user's repository runs with
//! `--no-optional-locks` and `GIT_OPTIONAL_LOCKS=0`.
//!
//! Safety rules:
//! - Files ignored by git are excluded and recorded in [`SnapshotMeta::skipped_ignored`].
//! - Untracked files larger than [`MAX_UNTRACKED_BYTES`] (2 MB) are excluded and recorded in
//!   [`SnapshotMeta::skipped_too_large`].
//! - Files modified both by the answer AND afterwards externally are reported as [`UndoConflict`]
//!   entries and are NEVER auto-overwritten; [`apply_undo`] defaults missing conflict resolutions
//!   to [`ConflictChoice::KeepCurrent`].
//! - Non-git folders (or missing folders / missing `git` binary) return `no_git = true` so the
//!   caller can perform a clean conversation-only branch undo (`Event::ThreadBranched`).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::compact::write_atomic_0600;
use crate::ledger::Seq;
use crate::provider::{find, no_window};

/// Subfolder inside the app's data directory holding per-thread undo stores.
pub const FOLDER: &str = "undo";
/// Metadata file written beside each thread's isolated bare git store.
pub const META_FILE: &str = "meta.json";
/// Current schema version for `meta.json`.
pub const META_VERSION: u32 = 1;
/// Untracked files larger than 2 MB are excluded from snapshots.
pub const MAX_UNTRACKED_BYTES: u64 = 2 * 1024 * 1024;
/// Maximum bytes decoded into a text preview for conflict comparison.
pub const MAX_PREVIEW_BYTES: usize = 64 * 1024;

const STORE_GIT_DIR: &str = "git";
const STORE_INDEX_FILE: &str = "index";
const STORE_ATTRIBUTES: &str = "* -text -filter -ident -working-tree-encoding\n";
const STORE_EXCLUDE: &str = ".git\n";

const GIT_SAFETY_CONFIG: &[&str] = &[
    "core.hooksPath=/nowhere/karya",
    "core.fsmonitor=false",
    "core.longpaths=true",
    "commit.gpgsign=false",
    "maintenance.auto=false",
    "gc.auto=0",
    "core.quotepath=false",
    "core.autocrlf=false",
    "user.name=Karya Code",
    "user.email=karya@localhost",
];

/// Errors returned by the undo store.
#[derive(Debug)]
pub enum UndoError {
    /// Thread id is empty or not a safe single path segment.
    InvalidThreadId,
    /// No before/after snapshot exists for `turn_seq`.
    MissingSnapshot { turn_seq: Seq },
    /// A path attempted to escape the project folder or touch `.git`.
    UnsafePath(PathBuf),
    /// Existing `meta.json` could not be parsed; never overwritten silently.
    CorruptMeta(String),
    /// A `git` command failed.
    Git(String),
    /// Filesystem I/O failed.
    Io(io::Error),
}

impl fmt::Display for UndoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UndoError::InvalidThreadId => f.write_str("invalid thread id for undo store"),
            UndoError::MissingSnapshot { turn_seq } => {
                write!(f, "no undo snapshot recorded for turn {turn_seq}")
            }
            UndoError::UnsafePath(path) => {
                write!(f, "refused unsafe path: {}", path.display())
            }
            UndoError::CorruptMeta(reason) => {
                write!(f, "undo metadata is unreadable: {reason}")
            }
            UndoError::Git(reason) => write!(f, "git failed: {reason}"),
            UndoError::Io(e) => write!(f, "file error: {e}"),
        }
    }
}

impl std::error::Error for UndoError {}

impl From<io::Error> for UndoError {
    fn from(e: io::Error) -> Self {
        UndoError::Io(e)
    }
}

/// Summary returned by [`snapshot_before_turn`] and [`snapshot_after_turn`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotMeta {
    pub thread_id: String,
    pub turn_seq: Seq,
    pub tree: Option<String>,
    pub commit: Option<String>,
    pub at_secs: i64,
    pub skipped_ignored: Vec<String>,
    pub skipped_too_large: Vec<String>,
    pub no_git: bool,
}

impl SnapshotMeta {
    pub fn skipped_ignored_count(&self) -> usize {
        self.skipped_ignored.len()
    }

    pub fn skipped_too_large_count(&self) -> usize {
        self.skipped_too_large.len()
    }
}

/// Persisted snapshot pair for one turn in `<data>/undo/<thread_id>/meta.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnSnapshot {
    pub turn_seq: Seq,
    pub before_tree: Option<String>,
    pub before_commit: Option<String>,
    pub before_at_secs: i64,
    pub after_tree: Option<String>,
    pub after_commit: Option<String>,
    pub after_at_secs: Option<i64>,
    #[serde(default)]
    pub skipped_ignored: Vec<String>,
    #[serde(default)]
    pub skipped_too_large: Vec<String>,
    #[serde(default)]
    pub before_skipped_too_large: Vec<String>,
    #[serde(default)]
    pub after_skipped_too_large: Vec<String>,
    #[serde(default)]
    pub no_git: bool,
}

fn default_meta_version() -> u32 {
    META_VERSION
}

/// Per-thread undo metadata persisted at `<data>/undo/<thread_id>/meta.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoMeta {
    #[serde(default = "default_meta_version")]
    pub version: u32,
    #[serde(default)]
    pub turns: BTreeMap<Seq, TurnSnapshot>,
}

impl Default for UndoMeta {
    fn default() -> Self {
        Self { version: META_VERSION, turns: BTreeMap::new() }
    }
}

/// Git tree entry for one file or symlink.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeEntry {
    pub mode: String,
    pub blob: String,
}

/// User choice for a conflicting file during undo.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ConflictChoice {
    /// Keep what is currently on disk (safe default).
    #[default]
    KeepCurrent,
    /// Restore the pre-turn state (or remove if the file did not exist before the turn).
    UseUndoVersion,
}

/// Why a file is flagged as a conflict instead of auto-restored/deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictKind {
    /// Modified by the answer and modified again afterwards.
    ModifiedAndChanged,
    /// Modified by the answer and deleted afterwards.
    ModifiedAndDeleted,
    /// Created by the answer and modified afterwards.
    CreatedAndModified,
    /// Deleted by the answer and recreated with different content afterwards.
    DeletedAndRecreated,
}

impl ConflictKind {
    /// Translation key in `lang/{en,hi}.json`.
    pub fn label_key(self) -> &'static str {
        match self {
            ConflictKind::ModifiedAndChanged => "undo.conflict.kind.modified_and_changed",
            ConflictKind::ModifiedAndDeleted => "undo.conflict.kind.modified_and_deleted",
            ConflictKind::CreatedAndModified => "undo.conflict.kind.created_and_modified",
            ConflictKind::DeletedAndRecreated => "undo.conflict.kind.deleted_and_recreated",
        }
    }
}

/// Side-by-side preview of one version of a conflicting file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilePreview {
    Text { content: String, truncated: bool },
    Binary { bytes: u64 },
    Symlink(String),
    Missing,
}

/// A file changed both by the answer and externally afterwards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoConflict {
    pub path: PathBuf,
    pub kind: ConflictKind,
    pub undo_version: FilePreview,
    pub current_version: FilePreview,
    /// Pre-turn entry (`None` means the file did not exist before the turn).
    before_entry: Option<TreeEntry>,
    /// Current on-disk entry observed when planning (`None` if missing).
    current_entry: Option<TreeEntry>,
}

/// Plan returned by [`plan_undo`] describing safe rollbacks, conflicts, and skipped files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoPlan {
    pub thread_id: String,
    pub turn_seq: Seq,
    pub project_folder: PathBuf,
    pub store_git_dir: PathBuf,
    /// Files modified/deleted by the turn and unchanged since — safe to restore.
    pub will_restore: Vec<PathBuf>,
    /// Files created by the turn and unchanged since — safe to remove.
    pub will_delete: Vec<PathBuf>,
    /// Files changed both by the turn and afterwards — NEVER auto-overwritten.
    pub conflicts: Vec<UndoConflict>,
    /// Git-ignored paths excluded from the snapshot.
    pub skipped_ignored: Vec<String>,
    /// Untracked files larger than [`MAX_UNTRACKED_BYTES`] excluded from the snapshot.
    pub skipped_too_large: Vec<String>,
    /// True when the project folder is missing, not in git, or `git` is unavailable.
    pub no_git: bool,
    /// Maps each `will_restore` path to `(before_entry, expected_current_entry)`.
    restore_entries: HashMap<PathBuf, (TreeEntry, Option<TreeEntry>)>,
    /// Maps each `will_delete` path to `expected_current_entry`.
    delete_entries: HashMap<PathBuf, TreeEntry>,
}

impl UndoPlan {
    pub fn has_conflicts(&self) -> bool {
        !self.conflicts.is_empty()
    }

    pub fn has_file_changes(&self) -> bool {
        !self.will_restore.is_empty() || !self.will_delete.is_empty() || !self.conflicts.is_empty()
    }
}

/// Result of executing [`apply_undo`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UndoOutcome {
    pub restored: Vec<PathBuf>,
    pub deleted: Vec<PathBuf>,
    pub kept_current: Vec<PathBuf>,
    /// Files that changed between `plan_undo` and `apply_undo` and were left untouched.
    pub skipped_changed_since: Vec<PathBuf>,
    pub no_git: bool,
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

fn validate_thread_id(thread_id: &str) -> Result<(), UndoError> {
    if thread_id.is_empty()
        || thread_id == "."
        || thread_id == ".."
        || thread_id.len() > 128
        || !thread_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(UndoError::InvalidThreadId);
    }
    Ok(())
}

/// Returns `<data_dir>/undo/<thread_id>`.
pub fn thread_store_dir(data_dir: &Path, thread_id: &str) -> Result<PathBuf, UndoError> {
    validate_thread_id(thread_id)?;
    Ok(data_dir.join(FOLDER).join(thread_id))
}

fn canonical_lock_key(path: &Path) -> PathBuf {
    let mut existing = path.to_path_buf();
    let mut tail = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            return path.to_path_buf();
        };
        tail.push(name.to_os_string());
        if !existing.pop() {
            return path.to_path_buf();
        }
    }
    let mut resolved = fs::canonicalize(&existing).unwrap_or(existing);
    for part in tail.into_iter().rev() {
        resolved.push(part);
    }
    resolved
}

fn thread_lock(store_dir: &Path) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let key = canonical_lock_key(store_dir);
    let map = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(PoisonError::into_inner);
    guard
        .entry(key)
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

fn meta_path(store_dir: &Path) -> PathBuf {
    store_dir.join(META_FILE)
}

fn store_git_dir(store_dir: &Path) -> PathBuf {
    store_dir.join(STORE_GIT_DIR)
}

fn store_index_path(store_dir: &Path) -> PathBuf {
    store_dir.join(STORE_INDEX_FILE)
}

fn ensure_private_dir(path: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

fn load_meta(store_dir: &Path) -> Result<UndoMeta, UndoError> {
    let path = meta_path(store_dir);
    let raw = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(UndoMeta::default()),
        Err(e) => return Err(UndoError::Io(e)),
    };
    let meta: UndoMeta =
        serde_json::from_str(&raw).map_err(|e| UndoError::CorruptMeta(e.to_string()))?;
    if meta.version > META_VERSION {
        return Err(UndoError::CorruptMeta(format!(
            "unsupported version {}",
            meta.version
        )));
    }
    Ok(meta)
}

fn save_meta(store_dir: &Path, meta: &UndoMeta) -> Result<(), UndoError> {
    ensure_private_dir(store_dir)?;
    let bytes = serde_json::to_vec_pretty(meta)
        .map_err(|e| UndoError::CorruptMeta(e.to_string()))?;
    write_atomic_0600(&meta_path(store_dir), &bytes)?;
    Ok(())
}

fn git_program() -> Option<PathBuf> {
    find("git", &[])
}

fn strip_git_env(cmd: &mut Command) {
    for var in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_PREFIX",
    ] {
        cmd.env_remove(var);
    }
}

fn base_git_command(program: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(program);
    no_window(&mut cmd);
    cmd.args(GIT_SAFETY_CONFIG.iter().flat_map(|c| ["-c", c]));
    cmd.args(args);
    cmd.env("GIT_TERMINAL_PROMPT", "0");
    cmd.env("GIT_OPTIONAL_LOCKS", "0");
    cmd
}

/// Runs a read-only git command against the user's project folder without ever taking index locks.
fn git_project_readonly(
    program: &Path,
    project_folder: &Path,
    args: &[&str],
) -> Result<Vec<u8>, UndoError> {
    let mut cmd = base_git_command(program, &[]);
    strip_git_env(&mut cmd);
    cmd.arg("--no-optional-locks").args(args);
    let out = cmd
        .current_dir(project_folder)
        .stdin(Stdio::null())
        .output()?;
    if out.status.success() {
        return Ok(out.stdout);
    }
    Err(UndoError::Git(
        String::from_utf8_lossy(&out.stderr).trim().to_owned(),
    ))
}

/// Runs a git command against the isolated bare store under `<data>/undo/<thread_id>/`.
fn git_store(
    program: &Path,
    git_dir: &Path,
    index_file: Option<&Path>,
    work_tree: Option<&Path>,
    args: &[&str],
    stdin_bytes: Option<&[u8]>,
) -> Result<Vec<u8>, UndoError> {
    let mut cmd = base_git_command(program, args);
    strip_git_env(&mut cmd);
    cmd.env("GIT_DIR", git_dir);
    if let Some(idx) = index_file {
        cmd.env("GIT_INDEX_FILE", idx);
    }
    if let Some(wt) = work_tree {
        cmd.env("GIT_WORK_TREE", wt);
    }
    cmd.stdin(if stdin_bytes.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

    let mut child = cmd.spawn()?;
    if let Some(bytes) = stdin_bytes
        && let Some(mut stdin) = child.stdin.take()
    {
        stdin.write_all(bytes)?;
    }
    let out = child.wait_with_output()?;
    if out.status.success() {
        return Ok(out.stdout);
    }
    Err(UndoError::Git(
        String::from_utf8_lossy(&out.stderr).trim().to_owned(),
    ))
}

/// Checks read-only whether `project_folder` exists and sits inside a git work tree.
fn is_git_project(program: &Path, project_folder: &Path) -> bool {
    if !project_folder.is_dir() {
        return false;
    }
    match git_project_readonly(program, project_folder, &["rev-parse", "--is-inside-work-tree"]) {
        Ok(out) => String::from_utf8_lossy(&out).trim() == "true",
        Err(_) => false,
    }
}

fn write_if_changed(path: &Path, content: &str) -> io::Result<()> {
    if fs::read_to_string(path).ok().as_deref() == Some(content) {
        return Ok(());
    }
    fs::write(path, content)
}

fn ensure_store_info_files(git_dir: &Path) -> Result<(), UndoError> {
    let info_dir = git_dir.join("info");
    ensure_private_dir(&info_dir)?;
    write_if_changed(&info_dir.join("exclude"), STORE_EXCLUDE)?;
    // Highest-precedence gitattributes in our isolated store: disables text/CRLF, LFS/filters,
    // ident expansion, and working-tree encoding so snapshots stay byte-identical.
    write_if_changed(&info_dir.join("attributes"), STORE_ATTRIBUTES)?;
    Ok(())
}

fn ensure_store_git(program: &Path, store_dir: &Path) -> Result<PathBuf, UndoError> {
    ensure_private_dir(store_dir)?;
    let git_dir = store_git_dir(store_dir);
    if !git_dir.join("HEAD").exists() {
        ensure_private_dir(&git_dir)?;
        let git_dir_str = git_dir
            .to_str()
            .ok_or_else(|| UndoError::Git("undo store path is not valid UTF-8".into()))?;
        let mut cmd = base_git_command(program, &["init", "--bare", "--quiet", git_dir_str]);
        strip_git_env(&mut cmd);
        let out = cmd.stdin(Stdio::null()).output()?;
        if !out.status.success() {
            return Err(UndoError::Git(
                String::from_utf8_lossy(&out.stderr).trim().to_owned(),
            ));
        }
    }
    // Always enforce info/exclude and info/attributes idempotently, including pre-existing stores.
    ensure_store_info_files(&git_dir)?;
    Ok(git_dir)
}

fn has_git_component(rel: &str) -> bool {
    Path::new(rel)
        .components()
        .any(|c| matches!(c, Component::Normal(name) if name == ".git"))
}

fn is_safe_relative_path(rel: &Path) -> bool {
    if rel.as_os_str().is_empty() {
        return false;
    }
    rel.components().all(|c| match c {
        Component::Normal(name) => name != ".git",
        _ => false,
    })
}

fn normalize_rel_str(raw: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(raw).ok()?;
    let trimmed = text.strip_prefix("./").unwrap_or(text);
    if trimmed.is_empty() {
        return None;
    }
    let normalized = trimmed.replace('\\', "/");
    let path = Path::new(&normalized);
    if !path
        .components()
        .all(|c| matches!(c, Component::Normal(_)))
        || has_git_component(&normalized)
    {
        return None;
    }
    Some(normalized)
}

fn split_nul_strings(bytes: &[u8]) -> Vec<&[u8]> {
    bytes
        .split(|&b| b == 0)
        .filter(|slice| !slice.is_empty())
        .collect()
}

fn merge_sorted_unique(a: &[String], b: &[String]) -> Vec<String> {
    let mut set = BTreeSet::new();
    for item in a.iter().chain(b.iter()) {
        set.insert(item.clone());
    }
    set.into_iter().collect()
}

struct CapturedSnapshot {
    tree: String,
    commit: String,
    skipped_ignored: Vec<String>,
    skipped_too_large: Vec<String>,
}

fn capture_tree(
    program: &Path,
    store_dir: &Path,
    project_folder: &Path,
    label: &str,
) -> Result<CapturedSnapshot, UndoError> {
    let git_dir = ensure_store_git(program, store_dir)?;
    let index_file = store_index_path(store_dir);

    // Collect ignored paths for reporting (read-only on user's repo).
    let ignored_raw = git_project_readonly(
        program,
        project_folder,
        &[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "-z",
        ],
    )?;
    let mut skipped_ignored: BTreeSet<String> = BTreeSet::new();
    for item in split_nul_strings(&ignored_raw) {
        let text = String::from_utf8_lossy(item).into_owned();
        if !text.is_empty() && text != ".git" && text != ".git/" {
            skipped_ignored.insert(text);
        }
    }

    // Tracked files in the user's repo (read-only).
    let tracked_raw =
        git_project_readonly(program, project_folder, &["ls-files", "--cached", "-z"])?;
    // Untracked, non-ignored files in the user's repo (read-only).
    let untracked_raw = git_project_readonly(
        program,
        project_folder,
        &["ls-files", "--others", "--exclude-standard", "-z"],
    )?;
    let untracked_set: HashSet<String> = split_nul_strings(&untracked_raw)
        .into_iter()
        .filter_map(normalize_rel_str)
        .collect();

    let mut to_stage: BTreeSet<String> = BTreeSet::new();
    let mut skipped_too_large: BTreeSet<String> = BTreeSet::new();

    // Candidate tracked files: include all existing regular files and symlinks.
    for item in split_nul_strings(&tracked_raw) {
        let Some(rel) = normalize_rel_str(item) else {
            continue;
        };
        let full = project_folder.join(&rel);
        let Ok(meta) = fs::symlink_metadata(&full) else {
            continue;
        };
        if meta.file_type().is_dir() {
            continue;
        }
        to_stage.insert(rel);
    }

    // Candidate untracked files: skip directories/nested repos and files > MAX_UNTRACKED_BYTES.
    for rel in untracked_set {
        let full = project_folder.join(&rel);
        let Ok(meta) = fs::symlink_metadata(&full) else {
            continue;
        };
        if meta.file_type().is_dir() {
            continue;
        }
        if meta.file_type().is_file() && meta.len() > MAX_UNTRACKED_BYTES {
            skipped_too_large.insert(rel);
            continue;
        }
        to_stage.insert(rel);
    }

    // Start from an empty isolated index so deletions never carry over.
    if index_file.exists() {
        let _ = fs::remove_file(&index_file);
    }
    git_store(
        program,
        &git_dir,
        Some(&index_file),
        Some(project_folder),
        &["read-tree", "--empty"],
        None,
    )?;

    if !to_stage.is_empty() {
        let mut stdin = Vec::new();
        for rel in &to_stage {
            stdin.extend_from_slice(rel.as_bytes());
            stdin.push(0);
        }
        git_store(
            program,
            &git_dir,
            Some(&index_file),
            Some(project_folder),
            &["add", "-f", "--pathspec-from-file=-", "--pathspec-file-nul"],
            Some(&stdin),
        )?;
    }

    let tree_out = git_store(
        program,
        &git_dir,
        Some(&index_file),
        Some(project_folder),
        &["write-tree"],
        None,
    )?;
    let tree = String::from_utf8_lossy(&tree_out).trim().to_owned();
    if tree.is_empty() {
        return Err(UndoError::Git("write-tree returned empty SHA".into()));
    }

    let commit_out = git_store(
        program,
        &git_dir,
        None,
        None,
        &["commit-tree", &tree, "-m", label],
        None,
    )?;
    let commit = String::from_utf8_lossy(&commit_out).trim().to_owned();

    // Pin commit under an isolated ref so gc never collects it.
    let ref_name = format!("refs/karya/{label}");
    git_store(
        program,
        &git_dir,
        None,
        None,
        &["update-ref", &ref_name, &commit],
        None,
    )?;

    Ok(CapturedSnapshot {
        tree,
        commit,
        skipped_ignored: skipped_ignored.into_iter().collect(),
        skipped_too_large: skipped_too_large.into_iter().collect(),
    })
}

fn no_git_meta(thread_id: &str, turn_seq: Seq) -> SnapshotMeta {
    SnapshotMeta {
        thread_id: thread_id.to_owned(),
        turn_seq,
        tree: None,
        commit: None,
        at_secs: now_secs(),
        skipped_ignored: Vec::new(),
        skipped_too_large: Vec::new(),
        no_git: true,
    }
}

/// Returns `Some(true)` if the recorded git snapshots for `turn_seq` differ (`before_tree != after_tree`),
/// `Some(false)` if they are identical, or `None` if unavailable / non-git.
pub fn turn_changed_files(data_dir: &Path, thread_id: &str, turn_seq: Seq) -> Option<bool> {
    let store_dir = thread_store_dir(data_dir, thread_id).ok()?;
    let lock = thread_lock(&store_dir);
    let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
    let meta = load_meta(&store_dir).ok()?;
    let turn = meta.turns.get(&turn_seq)?;
    if turn.no_git {
        return None;
    }
    let before = turn.before_tree.as_deref()?;
    let after = turn.after_tree.as_deref()?;
    Some(before != after)
}

/// Records the pre-turn state of `project_folder` in `<data_dir>/undo/<thread_id>/`.
///
/// Never modifies the user's `.git`, index, or branches. Returns `no_git = true` when
/// `project_folder` is missing, not in git, or `git` is unavailable.
pub fn snapshot_before_turn(
    data_dir: &Path,
    thread_id: &str,
    turn_seq: Seq,
    project_folder: &Path,
) -> Result<SnapshotMeta, UndoError> {
    let store_dir = thread_store_dir(data_dir, thread_id)?;
    let lock = thread_lock(&store_dir);
    let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(program) = git_program() else {
        return Ok(no_git_meta(thread_id, turn_seq));
    };
    if !is_git_project(&program, project_folder) {
        return Ok(no_git_meta(thread_id, turn_seq));
    }

    let captured = capture_tree(
        &program,
        &store_dir,
        project_folder,
        &format!("turn-{turn_seq}-before"),
    )?;
    let at_secs = now_secs();

    let mut meta = load_meta(&store_dir)?;
    meta.turns.insert(
        turn_seq,
        TurnSnapshot {
            turn_seq,
            before_tree: Some(captured.tree.clone()),
            before_commit: Some(captured.commit.clone()),
            before_at_secs: at_secs,
            after_tree: None,
            after_commit: None,
            after_at_secs: None,
            skipped_ignored: captured.skipped_ignored.clone(),
            skipped_too_large: captured.skipped_too_large.clone(),
            before_skipped_too_large: captured.skipped_too_large.clone(),
            after_skipped_too_large: Vec::new(),
            no_git: false,
        },
    );
    save_meta(&store_dir, &meta)?;

    Ok(SnapshotMeta {
        thread_id: thread_id.to_owned(),
        turn_seq,
        tree: Some(captured.tree),
        commit: Some(captured.commit),
        at_secs,
        skipped_ignored: captured.skipped_ignored,
        skipped_too_large: captured.skipped_too_large,
        no_git: false,
    })
}

/// Records the post-turn state of `project_folder` so [`plan_undo`] can distinguish files changed
/// by the answer from files edited externally afterwards.
pub fn snapshot_after_turn(
    data_dir: &Path,
    thread_id: &str,
    turn_seq: Seq,
    project_folder: &Path,
) -> Result<SnapshotMeta, UndoError> {
    let store_dir = thread_store_dir(data_dir, thread_id)?;
    let lock = thread_lock(&store_dir);
    let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(program) = git_program() else {
        return Ok(no_git_meta(thread_id, turn_seq));
    };
    if !is_git_project(&program, project_folder) {
        return Ok(no_git_meta(thread_id, turn_seq));
    }

    let mut meta = load_meta(&store_dir)?;
    let Some(existing) = meta.turns.get(&turn_seq) else {
        return Err(UndoError::MissingSnapshot { turn_seq });
    };
    if existing.no_git {
        return Ok(no_git_meta(thread_id, turn_seq));
    }

    let captured = capture_tree(
        &program,
        &store_dir,
        project_folder,
        &format!("turn-{turn_seq}-after"),
    )?;
    let at_secs = now_secs();

    let entry = meta
        .turns
        .get_mut(&turn_seq)
        .ok_or(UndoError::MissingSnapshot { turn_seq })?;
    entry.after_tree = Some(captured.tree.clone());
    entry.after_commit = Some(captured.commit.clone());
    entry.after_at_secs = Some(at_secs);
    entry.skipped_ignored = merge_sorted_unique(&entry.skipped_ignored, &captured.skipped_ignored);
    entry.skipped_too_large =
        merge_sorted_unique(&entry.skipped_too_large, &captured.skipped_too_large);
    entry.after_skipped_too_large = captured.skipped_too_large.clone();
    save_meta(&store_dir, &meta)?;

    Ok(SnapshotMeta {
        thread_id: thread_id.to_owned(),
        turn_seq,
        tree: Some(captured.tree),
        commit: Some(captured.commit),
        at_secs,
        skipped_ignored: captured.skipped_ignored,
        skipped_too_large: captured.skipped_too_large,
        no_git: false,
    })
}

fn read_tree_map(
    program: &Path,
    git_dir: &Path,
    tree_sha: &str,
) -> Result<BTreeMap<String, TreeEntry>, UndoError> {
    let raw = git_store(
        program,
        git_dir,
        None,
        None,
        &["ls-tree", "-r", "-z", tree_sha],
        None,
    )?;
    let mut map = BTreeMap::new();
    for record in split_nul_strings(&raw) {
        let Some(tab_pos) = record.iter().position(|&b| b == b'\t') else {
            continue;
        };
        let header = String::from_utf8_lossy(&record[..tab_pos]);
        let Some(rel) = normalize_rel_str(&record[tab_pos + 1..]) else {
            continue;
        };
        let mut parts = header.split_whitespace();
        let (Some(mode), Some(obj_type), Some(blob)) =
            (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if obj_type != "blob" {
            continue;
        }
        map.insert(
            rel,
            TreeEntry {
                mode: mode.to_owned(),
                blob: blob.to_owned(),
            },
        );
    }
    Ok(map)
}

fn hash_bytes_as_blob(program: &Path, bytes: &[u8]) -> Result<String, UndoError> {
    let mut cmd = base_git_command(program, &["hash-object", "--stdin"]);
    strip_git_env(&mut cmd);
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(bytes)?;
    }
    let out = child.wait_with_output()?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned());
    }
    Err(UndoError::Git(
        String::from_utf8_lossy(&out.stderr).trim().to_owned(),
    ))
}

fn inspect_disk_entry(
    program: &Path,
    project_folder: &Path,
    rel: &Path,
) -> Result<Option<TreeEntry>, UndoError> {
    if !is_safe_relative_path(rel) {
        return Err(UndoError::UnsafePath(rel.to_path_buf()));
    }
    let full = project_folder.join(rel);
    let meta = match fs::symlink_metadata(&full) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(UndoError::Io(e)),
    };
    let ft = meta.file_type();
    if ft.is_symlink() {
        let target = fs::read_link(&full)?;
        #[cfg(unix)]
        let bytes = {
            use std::os::unix::ffi::OsStrExt;
            target.as_os_str().as_bytes().to_vec()
        };
        #[cfg(not(unix))]
        let bytes = target.to_string_lossy().as_bytes().to_vec();
        let blob = hash_bytes_as_blob(program, &bytes)?;
        return Ok(Some(TreeEntry { mode: "120000".into(), blob }));
    }
    if ft.is_dir() {
        return Ok(None);
    }
    let bytes = fs::read(&full)?;
    let blob = hash_bytes_as_blob(program, &bytes)?;
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 != 0 {
            "100755"
        } else {
            "100644"
        }
    };
    #[cfg(not(unix))]
    let mode = "100644";
    Ok(Some(TreeEntry { mode: mode.into(), blob }))
}

fn read_blob_bytes(program: &Path, git_dir: &Path, blob_sha: &str) -> Result<Vec<u8>, UndoError> {
    git_store(program, git_dir, None, None, &["cat-file", "blob", blob_sha], None)
}

fn preview_from_bytes(bytes: &[u8], is_symlink: bool) -> FilePreview {
    if is_symlink {
        return FilePreview::Symlink(String::from_utf8_lossy(bytes).into_owned());
    }
    let check_len = bytes.len().min(8192);
    if bytes[..check_len].contains(&0) {
        return FilePreview::Binary { bytes: bytes.len() as u64 };
    }
    let truncated = bytes.len() > MAX_PREVIEW_BYTES;
    let slice = if truncated {
        &bytes[..MAX_PREVIEW_BYTES]
    } else {
        bytes
    };
    match std::str::from_utf8(slice) {
        Ok(text) => FilePreview::Text {
            content: text.to_owned(),
            truncated,
        },
        Err(_) if truncated => FilePreview::Text {
            content: String::from_utf8_lossy(slice).into_owned(),
            truncated: true,
        },
        Err(_) => FilePreview::Binary { bytes: bytes.len() as u64 },
    }
}

fn preview_from_blob(
    program: &Path,
    git_dir: &Path,
    entry: Option<&TreeEntry>,
) -> FilePreview {
    let Some(entry) = entry else {
        return FilePreview::Missing;
    };
    match read_blob_bytes(program, git_dir, &entry.blob) {
        Ok(bytes) => preview_from_bytes(&bytes, entry.mode == "120000"),
        Err(_) => FilePreview::Missing,
    }
}

fn preview_from_disk(project_folder: &Path, rel: &Path) -> FilePreview {
    let full = project_folder.join(rel);
    let Ok(meta) = fs::symlink_metadata(&full) else {
        return FilePreview::Missing;
    };
    if meta.file_type().is_symlink() {
        return match fs::read_link(&full) {
            Ok(target) => FilePreview::Symlink(target.to_string_lossy().into_owned()),
            Err(_) => FilePreview::Missing,
        };
    }
    if meta.file_type().is_dir() {
        return FilePreview::Missing;
    }
    match fs::read(&full) {
        Ok(bytes) => preview_from_bytes(&bytes, false),
        Err(_) => FilePreview::Missing,
    }
}

/// Builds a conversation-only [`UndoPlan`] (`no_git: true`) when no project folder,
/// git repository, or pre-turn snapshot is available.
pub fn no_git_plan(thread_id: &str, turn_seq: Seq, project_folder: &Path) -> UndoPlan {
    UndoPlan {
        thread_id: thread_id.to_owned(),
        turn_seq,
        project_folder: project_folder.to_path_buf(),
        store_git_dir: PathBuf::new(),
        will_restore: Vec::new(),
        will_delete: Vec::new(),
        conflicts: Vec::new(),
        skipped_ignored: Vec::new(),
        skipped_too_large: Vec::new(),
        no_git: true,
        restore_entries: HashMap::new(),
        delete_entries: HashMap::new(),
    }
}

/// Computes an [`UndoPlan`] for rolling back `turn_seq` (and all subsequent recorded turns
/// `>= turn_seq`) on `project_folder`.
///
/// Compares the full sequence `[T_k, T_{k+1}, ..., T_last]` against the current disk:
/// - Target state is `T_k.before_tree`.
/// - Any file whose hash differs between `T_i.after_tree` and `T_{i+1}.before_tree` was edited
///   externally between answers -> flagged as a conflict (never auto-overwritten).
/// - Any file touched by `[T_k..=T_last]` whose current disk content differs from
///   `T_last.after_tree` -> flagged as a conflict.
/// - Files touched only by `[T_k..=T_last]` with no manual edit between or after ->
///   `will_restore` (to `T_k.before_tree`) or `will_delete` (if absent in `T_k.before_tree`).
/// - Non-git folders (or missing `git` / missing folder) return `no_git = true`.
pub fn plan_undo(
    data_dir: &Path,
    thread_id: &str,
    turn_seq: Seq,
    project_folder: &Path,
) -> Result<UndoPlan, UndoError> {
    let store_dir = thread_store_dir(data_dir, thread_id)?;
    let lock = thread_lock(&store_dir);
    let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
    let git_dir = store_git_dir(&store_dir);

    let empty_no_git = || UndoPlan {
        thread_id: thread_id.to_owned(),
        turn_seq,
        project_folder: project_folder.to_path_buf(),
        store_git_dir: git_dir.clone(),
        will_restore: Vec::new(),
        will_delete: Vec::new(),
        conflicts: Vec::new(),
        skipped_ignored: Vec::new(),
        skipped_too_large: Vec::new(),
        no_git: true,
        restore_entries: HashMap::new(),
        delete_entries: HashMap::new(),
    };

    let Some(program) = git_program() else {
        return Ok(empty_no_git());
    };
    if !is_git_project(&program, project_folder) {
        return Ok(empty_no_git());
    }

    let meta = load_meta(&store_dir)?;
    let Some(target_turn) = meta.turns.get(&turn_seq) else {
        return Err(UndoError::MissingSnapshot { turn_seq });
    };
    if target_turn.no_git {
        return Ok(empty_no_git());
    }

    // Collect target turn and all subsequent recorded non-`no_git` turns in ascending order.
    let turns: Vec<&TurnSnapshot> = meta
        .turns
        .range(turn_seq..)
        .map(|(_, t)| t)
        .filter(|t| !t.no_git)
        .collect();
    if turns.is_empty() {
        return Err(UndoError::MissingSnapshot { turn_seq });
    }
    if target_turn.before_tree.is_none() || target_turn.after_tree.is_none() {
        return Err(UndoError::MissingSnapshot { turn_seq });
    }

    struct TurnTreePair {
        before: BTreeMap<String, TreeEntry>,
        after: BTreeMap<String, TreeEntry>,
        has_after: bool,
    }

    let mut range_maps: Vec<TurnTreePair> = Vec::with_capacity(turns.len());
    let mut skipped_ignored: BTreeSet<String> = BTreeSet::new();
    let mut skipped_too_large: BTreeSet<String> = BTreeSet::new();
    let mut excluded_too_large: HashSet<String> = HashSet::new();
    let mut all_paths: BTreeSet<String> = BTreeSet::new();

    for turn in &turns {
        let Some(before_sha) = turn.before_tree.as_deref() else {
            return Err(UndoError::MissingSnapshot { turn_seq: turn.turn_seq });
        };
        let before = read_tree_map(&program, &git_dir, before_sha)?;
        let (after, has_after) = match turn.after_tree.as_deref() {
            Some(after_sha) => (read_tree_map(&program, &git_dir, after_sha)?, true),
            // Incomplete later turn (e.g. interrupted before after-snapshot): never silently
            // assume what it touched; flag any difference from before_tree as a conflict.
            None => (before.clone(), false),
        };
        all_paths.extend(before.keys().cloned());
        all_paths.extend(after.keys().cloned());
        for item in &turn.skipped_ignored {
            skipped_ignored.insert(item.clone());
        }
        for item in &turn.skipped_too_large {
            skipped_too_large.insert(item.clone());
            excluded_too_large.insert(item.clone());
        }
        for item in &turn.before_skipped_too_large {
            excluded_too_large.insert(item.clone());
        }
        for item in &turn.after_skipped_too_large {
            excluded_too_large.insert(item.clone());
        }
        range_maps.push(TurnTreePair { before, after, has_after });
    }

    let target_map = &range_maps[0].before;
    let last_after_map = &range_maps[range_maps.len() - 1].after;
    let last_turn_complete = range_maps[range_maps.len() - 1].has_after;

    let mut will_restore = Vec::new();
    let mut will_delete = Vec::new();
    let mut conflicts = Vec::new();
    let mut restore_entries = HashMap::new();
    let mut delete_entries = HashMap::new();

    for rel_str in &all_paths {
        // Never touch files excluded for exceeding MAX_UNTRACKED_BYTES in any turn of the range.
        if excluded_too_large.contains(rel_str.as_str()) {
            continue;
        }
        let target_entry = target_map.get(rel_str);
        let last_after_entry = last_after_map.get(rel_str);
        let touched_by_any_turn = range_maps
            .iter()
            .any(|t| !t.has_after || t.before.get(rel_str) != t.after.get(rel_str));
        let edited_between_turns = range_maps
            .windows(2)
            .any(|w| w[0].after.get(rel_str) != w[1].before.get(rel_str));

        // Check whether any complete turn or gap touched this path; for an incomplete tail turn,
        // inspect disk against before_tree so any unrecorded change is flagged as a conflict.
        let possibly_changed_in_incomplete_tail = !last_turn_complete;
        if !touched_by_any_turn && !edited_between_turns && !possibly_changed_in_incomplete_tail {
            continue;
        }

        let rel = PathBuf::from(rel_str);
        if !is_safe_relative_path(&rel) {
            return Err(UndoError::UnsafePath(rel));
        }
        let current = inspect_disk_entry(&program, project_folder, &rel)?;
        let edited_after_last = current.as_ref() != last_after_entry;

        // If the only reason we looked was an incomplete tail turn and nothing changed, skip.
        if !edited_between_turns
            && !edited_after_last
            && range_maps.iter().all(|t| t.before.get(rel_str) == t.after.get(rel_str))
        {
            continue;
        }

        if edited_between_turns || edited_after_last || !last_turn_complete {
            // Already matches target pre-turn state -> nothing to do.
            if current.as_ref() == target_entry {
                continue;
            }
            let kind = match (target_entry, last_after_entry, current.as_ref()) {
                (None, _, Some(_)) => ConflictKind::CreatedAndModified,
                (Some(_), None, Some(_)) => ConflictKind::DeletedAndRecreated,
                (Some(_), _, None) => ConflictKind::ModifiedAndDeleted,
                (Some(_), _, Some(_)) => ConflictKind::ModifiedAndChanged,
                (None, _, None) => continue,
            };
            conflicts.push(UndoConflict {
                path: rel.clone(),
                kind,
                undo_version: preview_from_blob(&program, &git_dir, target_entry),
                current_version: preview_from_disk(project_folder, &rel),
                before_entry: target_entry.cloned(),
                current_entry: current,
            });
            continue;
        }

        // Safe rollback: no manual edit between turns or after the last turn.
        if current.as_ref() == target_entry {
            // Net change across [T_k..=T_last] is zero.
            continue;
        }
        match target_entry {
            Some(b) => {
                will_restore.push(rel.clone());
                restore_entries.insert(rel, (b.clone(), last_after_entry.cloned()));
            }
            None => {
                if let Some(a) = last_after_entry {
                    will_delete.push(rel.clone());
                    delete_entries.insert(rel, a.clone());
                }
            }
        }
    }

    Ok(UndoPlan {
        thread_id: thread_id.to_owned(),
        turn_seq,
        project_folder: project_folder.to_path_buf(),
        store_git_dir: git_dir,
        will_restore,
        will_delete,
        conflicts,
        skipped_ignored: skipped_ignored.into_iter().collect(),
        skipped_too_large: skipped_too_large.into_iter().collect(),
        no_git: false,
        restore_entries,
        delete_entries,
    })
}

/// Ensures no ancestor directory between `project_folder` and `full` is a symlink that could
/// escape the project root.
fn ensure_no_escaping_parent(project_folder: &Path, rel: &Path) -> Result<(), UndoError> {
    let mut cursor = project_folder.to_path_buf();
    let components: Vec<_> = rel.components().collect();
    for comp in components.iter().take(components.len().saturating_sub(1)) {
        let Component::Normal(name) = comp else {
            return Err(UndoError::UnsafePath(rel.to_path_buf()));
        };
        cursor.push(name);
        match fs::symlink_metadata(&cursor) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(UndoError::UnsafePath(rel.to_path_buf()));
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => break,
            Err(e) => return Err(UndoError::Io(e)),
        }
    }
    Ok(())
}

fn write_entry_atomic(
    program: &Path,
    git_dir: &Path,
    project_folder: &Path,
    rel: &Path,
    entry: &TreeEntry,
) -> Result<(), UndoError> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    static TURN: Mutex<()> = Mutex::new(());

    if !is_safe_relative_path(rel) {
        return Err(UndoError::UnsafePath(rel.to_path_buf()));
    }
    ensure_no_escaping_parent(project_folder, rel)?;

    let target = project_folder.join(rel);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let bytes = read_blob_bytes(program, git_dir, &entry.blob)?;

    if entry.mode == "120000" {
        if fs::symlink_metadata(&target).is_ok() {
            fs::remove_file(&target)?;
        }
        #[cfg(unix)]
        {
            use std::ffi::OsStr;
            use std::os::unix::ffi::OsStrExt;
            std::os::unix::fs::symlink(OsStr::from_bytes(&bytes), &target)?;
            return Ok(());
        }
        #[cfg(not(unix))]
        {
            let _ = bytes;
            return Err(UndoError::Io(io::Error::other(
                "restoring symlinks is not supported on this platform",
            )));
        }
    }

    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| UndoError::UnsafePath(rel.to_path_buf()))?;
    let parent = target
        .parent()
        .ok_or_else(|| UndoError::UnsafePath(rel.to_path_buf()))?;
    let tmp = parent.join(format!(
        ".{name}.karya-undo-{}-{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));

    let write_res = (|| -> io::Result<()> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            let mode = if entry.mode == "100755" { 0o755 } else { 0o644 };
            options.mode(mode);
        }
        let mut file = options.open(&tmp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
        fs::rename(&tmp, &target)
    })();

    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(UndoError::Io(e));
    }
    Ok(())
}

fn remove_file_and_empty_parents(project_folder: &Path, rel: &Path) -> Result<(), UndoError> {
    if !is_safe_relative_path(rel) {
        return Err(UndoError::UnsafePath(rel.to_path_buf()));
    }
    ensure_no_escaping_parent(project_folder, rel)?;

    let target = project_folder.join(rel);
    match fs::remove_file(&target) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(UndoError::Io(e)),
    }
    let mut parent = target.parent();
    while let Some(dir) = parent {
        if dir == project_folder || !dir.starts_with(project_folder) {
            break;
        }
        if fs::remove_dir(dir).is_err() {
            break;
        }
        parent = dir.parent();
    }
    Ok(())
}

/// Applies `plan` respecting per-conflict `resolutions`.
///
/// Any conflict absent from `resolutions` defaults to [`ConflictChoice::KeepCurrent`] so no
/// external edit is ever overwritten without explicit approval. Safe `will_restore` / `will_delete`
/// entries are re-checked against disk to avoid overwriting edits made after `plan_undo`.
pub fn apply_undo(
    plan: &UndoPlan,
    resolutions: &HashMap<PathBuf, ConflictChoice>,
) -> Result<UndoOutcome, UndoError> {
    if plan.no_git {
        return Ok(UndoOutcome { no_git: true, ..UndoOutcome::default() });
    }
    let store_dir = plan
        .store_git_dir
        .parent()
        .ok_or(UndoError::InvalidThreadId)?;
    let lock = thread_lock(store_dir);
    let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
    let program = git_program()
        .ok_or_else(|| UndoError::Git("git is not on this computer".into()))?;

    let mut outcome = UndoOutcome::default();

    for rel in &plan.will_restore {
        let Some((before, expected_current)) = plan.restore_entries.get(rel) else {
            continue;
        };
        let now = inspect_disk_entry(&program, &plan.project_folder, rel)?;
        if &now != expected_current {
            outcome.skipped_changed_since.push(rel.clone());
            continue;
        }
        write_entry_atomic(&program, &plan.store_git_dir, &plan.project_folder, rel, before)?;
        outcome.restored.push(rel.clone());
    }

    for rel in &plan.will_delete {
        let Some(expected_current) = plan.delete_entries.get(rel) else {
            continue;
        };
        let now = inspect_disk_entry(&program, &plan.project_folder, rel)?;
        if now.as_ref() != Some(expected_current) {
            outcome.skipped_changed_since.push(rel.clone());
            continue;
        }
        remove_file_and_empty_parents(&plan.project_folder, rel)?;
        outcome.deleted.push(rel.clone());
    }

    for conflict in &plan.conflicts {
        let choice = resolutions
            .get(&conflict.path)
            .copied()
            .unwrap_or(ConflictChoice::KeepCurrent);
        match choice {
            ConflictChoice::KeepCurrent => {
                outcome.kept_current.push(conflict.path.clone());
            }
            ConflictChoice::UseUndoVersion => {
                match &conflict.before_entry {
                    Some(before) => {
                        write_entry_atomic(
                            &program,
                            &plan.store_git_dir,
                            &plan.project_folder,
                            &conflict.path,
                            before,
                        )?;
                        outcome.restored.push(conflict.path.clone());
                    }
                    None => {
                        remove_file_and_empty_parents(&plan.project_folder, &conflict.path)?;
                        outcome.deleted.push(conflict.path.clone());
                    }
                }
            }
        }
    }

    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "ks-code-undo-{label}-{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn run_user_git(repo: &Path, args: &[&str]) -> String {
        let program = git_program().expect("git must be installed for undo_store tests");
        let mut cmd = base_git_command(&program, args);
        strip_git_env(&mut cmd);
        let out = cmd.current_dir(repo).stdin(Stdio::null()).output().unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn init_repo(path: &Path) {
        run_user_git(path, &["init", "-b", "main"]);
        fs::write(path.join("hello.txt"), "original line\n").unwrap();
        fs::write(path.join("keep.txt"), "unchanged\n").unwrap();
        run_user_git(path, &["add", "--all"]);
        run_user_git(path, &["commit", "-m", "initial"]);
    }

    fn snapshot_user_git_dir(repo: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for entry in fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                if path.is_dir() {
                    walk(root, &path, out);
                } else {
                    let rel = path.strip_prefix(root).unwrap().to_path_buf();
                    out.insert(rel, fs::read(&path).unwrap());
                }
            }
        }
        let git_dir = repo.join(".git");
        let mut out = BTreeMap::new();
        walk(&git_dir, &git_dir, &mut out);
        out
    }

    #[test]
    fn modifies_and_creates_files_rollback_without_touching_user_git() {
        let data = TempDir::new("data-basic");
        let repo = TempDir::new("repo-basic");
        init_repo(&repo.0);

        let before_head = run_user_git(&repo.0, &["rev-parse", "HEAD"]);
        let before_branches = run_user_git(&repo.0, &["branch", "--list"]);
        let before_git_tree = snapshot_user_git_dir(&repo.0);

        let before_meta = snapshot_before_turn(&data.0, "thread-1", 10, &repo.0).unwrap();
        assert!(!before_meta.no_git);
        assert!(before_meta.tree.is_some());

        // Simulate answer: modify hello.txt + create sub/created.txt.
        fs::write(repo.0.join("hello.txt"), "edited by model\n").unwrap();
        fs::create_dir_all(repo.0.join("sub")).unwrap();
        fs::write(repo.0.join("sub/created.txt"), "brand new file\n").unwrap();

        let after_meta = snapshot_after_turn(&data.0, "thread-1", 10, &repo.0).unwrap();
        assert!(!after_meta.no_git);
        assert_ne!(before_meta.tree, after_meta.tree);

        let plan = plan_undo(&data.0, "thread-1", 10, &repo.0).unwrap();
        assert!(!plan.no_git);
        assert_eq!(plan.will_restore, vec![PathBuf::from("hello.txt")]);
        assert_eq!(plan.will_delete, vec![PathBuf::from("sub/created.txt")]);
        assert!(plan.conflicts.is_empty());

        let outcome = apply_undo(&plan, &HashMap::new()).unwrap();
        assert_eq!(outcome.restored, vec![PathBuf::from("hello.txt")]);
        assert_eq!(outcome.deleted, vec![PathBuf::from("sub/created.txt")]);
        assert!(outcome.kept_current.is_empty());
        assert!(outcome.skipped_changed_since.is_empty());

        assert_eq!(fs::read_to_string(repo.0.join("hello.txt")).unwrap(), "original line\n");
        assert_eq!(fs::read_to_string(repo.0.join("keep.txt")).unwrap(), "unchanged\n");
        assert!(!repo.0.join("sub/created.txt").exists());
        assert!(!repo.0.join("sub").exists());

        // User's .git directory, HEAD, index, and branches MUST be byte-for-byte untouched.
        assert_eq!(run_user_git(&repo.0, &["rev-parse", "HEAD"]), before_head);
        assert_eq!(run_user_git(&repo.0, &["branch", "--list"]), before_branches);
        assert_eq!(snapshot_user_git_dir(&repo.0), before_git_tree);
    }

    #[test]
    fn external_edit_after_turn_is_conflict_and_respects_user_choice() {
        let data = TempDir::new("data-conflict");
        let repo = TempDir::new("repo-conflict");
        init_repo(&repo.0);

        snapshot_before_turn(&data.0, "thread-conflict", 5, &repo.0).unwrap();
        fs::write(repo.0.join("hello.txt"), "model edit\n").unwrap();
        fs::write(repo.0.join("new.txt"), "model created\n").unwrap();
        snapshot_after_turn(&data.0, "thread-conflict", 5, &repo.0).unwrap();

        // External edits after turn ends.
        fs::write(repo.0.join("hello.txt"), "owner edit\n").unwrap();
        fs::write(repo.0.join("new.txt"), "owner edited new file\n").unwrap();

        let plan = plan_undo(&data.0, "thread-conflict", 5, &repo.0).unwrap();
        assert!(plan.will_restore.is_empty());
        assert!(plan.will_delete.is_empty());
        assert_eq!(plan.conflicts.len(), 2);

        let hello_conflict = plan
            .conflicts
            .iter()
            .find(|c| c.path == Path::new("hello.txt"))
            .unwrap();
        assert_eq!(hello_conflict.kind, ConflictKind::ModifiedAndChanged);
        assert_eq!(
            hello_conflict.undo_version,
            FilePreview::Text { content: "original line\n".into(), truncated: false }
        );
        assert_eq!(
            hello_conflict.current_version,
            FilePreview::Text { content: "owner edit\n".into(), truncated: false }
        );

        let new_conflict = plan
            .conflicts
            .iter()
            .find(|c| c.path == Path::new("new.txt"))
            .unwrap();
        assert_eq!(new_conflict.kind, ConflictKind::CreatedAndModified);
        assert_eq!(new_conflict.undo_version, FilePreview::Missing);
        assert_eq!(
            new_conflict.current_version,
            FilePreview::Text { content: "owner edited new file\n".into(), truncated: false }
        );

        // Under empty resolutions (defaults to KeepCurrent) AND explicit KeepCurrent: NEVER overwrite!
        let mut keep = HashMap::new();
        keep.insert(PathBuf::from("hello.txt"), ConflictChoice::KeepCurrent);
        let outcome = apply_undo(&plan, &keep).unwrap();
        assert_eq!(outcome.kept_current.len(), 2);
        assert!(outcome.restored.is_empty());
        assert!(outcome.deleted.is_empty());
        assert_eq!(fs::read_to_string(repo.0.join("hello.txt")).unwrap(), "owner edit\n");
        assert_eq!(fs::read_to_string(repo.0.join("new.txt")).unwrap(), "owner edited new file\n");

        // Under UseUndoVersion: restore hello.txt and remove new.txt.
        let mut use_old = HashMap::new();
        use_old.insert(PathBuf::from("hello.txt"), ConflictChoice::UseUndoVersion);
        use_old.insert(PathBuf::from("new.txt"), ConflictChoice::UseUndoVersion);
        let outcome2 = apply_undo(&plan, &use_old).unwrap();
        assert_eq!(outcome2.restored, vec![PathBuf::from("hello.txt")]);
        assert_eq!(outcome2.deleted, vec![PathBuf::from("new.txt")]);
        assert_eq!(fs::read_to_string(repo.0.join("hello.txt")).unwrap(), "original line\n");
        assert!(!repo.0.join("new.txt").exists());
    }

    #[test]
    fn ignored_and_untracked_files_over_2mb_are_excluded_and_reported() {
        let data = TempDir::new("data-skip");
        let repo = TempDir::new("repo-skip");
        init_repo(&repo.0);

        fs::write(repo.0.join(".gitignore"), "ignored.log\nbuild/\n").unwrap();
        fs::write(repo.0.join("ignored.log"), "secret log\n").unwrap();
        fs::create_dir_all(repo.0.join("build")).unwrap();
        fs::write(repo.0.join("build/out.bin"), "artifact").unwrap();
        let big_bytes = vec![b'x'; (MAX_UNTRACKED_BYTES as usize) + 1];
        fs::write(repo.0.join("huge.bin"), &big_bytes).unwrap();
        fs::write(repo.0.join("small.txt"), "fits\n").unwrap();

        let before = snapshot_before_turn(&data.0, "thread-skip", 2, &repo.0).unwrap();
        assert!(before.skipped_ignored.iter().any(|p| p == "ignored.log"));
        assert!(before.skipped_ignored.iter().any(|p| p.starts_with("build")));
        assert_eq!(before.skipped_too_large, vec!["huge.bin".to_owned()]);

        // Verify ignored & >2MB blobs are NOT stored in our isolated git store tree.
        let program = git_program().unwrap();
        let git_dir = store_git_dir(&thread_store_dir(&data.0, "thread-skip").unwrap());
        let tree = read_tree_map(&program, &git_dir, before.tree.as_deref().unwrap()).unwrap();
        assert!(tree.contains_key("small.txt"));
        assert!(tree.contains_key("hello.txt"));
        assert!(!tree.contains_key("ignored.log"));
        assert!(!tree.contains_key("build/out.bin"));
        assert!(!tree.contains_key("huge.bin"));

        // Modify ignored, huge, and small files during turn.
        fs::write(repo.0.join("ignored.log"), "updated log\n").unwrap();
        let mut bigger = big_bytes.clone();
        bigger.push(b'y');
        fs::write(repo.0.join("huge.bin"), &bigger).unwrap();
        fs::write(repo.0.join("small.txt"), "changed\n").unwrap();

        snapshot_after_turn(&data.0, "thread-skip", 2, &repo.0).unwrap();
        let plan = plan_undo(&data.0, "thread-skip", 2, &repo.0).unwrap();
        assert_eq!(plan.will_restore, vec![PathBuf::from("small.txt")]);
        assert!(plan.skipped_ignored.iter().any(|p| p == "ignored.log"));
        assert_eq!(plan.skipped_too_large, vec!["huge.bin".to_owned()]);

        apply_undo(&plan, &HashMap::new()).unwrap();
        assert_eq!(fs::read_to_string(repo.0.join("small.txt")).unwrap(), "fits\n");
        // Excluded files stay untouched on disk.
        assert_eq!(fs::read_to_string(repo.0.join("ignored.log")).unwrap(), "updated log\n");
        assert_eq!(fs::read(repo.0.join("huge.bin")).unwrap().len(), bigger.len());
    }

    #[test]
    fn non_git_project_returns_conversation_only_undo() {
        let data = TempDir::new("data-nogit");
        let plain_dir = TempDir::new("plain-folder");
        fs::write(plain_dir.0.join("notes.txt"), "hello").unwrap();

        let before = snapshot_before_turn(&data.0, "thread-nogit", 1, &plain_dir.0).unwrap();
        assert!(before.no_git);
        assert!(before.tree.is_none());

        let after = snapshot_after_turn(&data.0, "thread-nogit", 1, &plain_dir.0).unwrap();
        assert!(after.no_git);

        let plan = plan_undo(&data.0, "thread-nogit", 1, &plain_dir.0).unwrap();
        assert!(plan.no_git);
        assert!(!plan.has_file_changes());

        let outcome = apply_undo(&plan, &HashMap::new()).unwrap();
        assert!(outcome.no_git);
        assert!(outcome.restored.is_empty());
        assert!(outcome.deleted.is_empty());
        assert_eq!(fs::read_to_string(plain_dir.0.join("notes.txt")).unwrap(), "hello");
    }

    #[test]
    fn rejects_invalid_thread_id_and_preserves_file_changed_after_plan() {
        let data = TempDir::new("data-extra");
        let repo = TempDir::new("repo-extra");
        init_repo(&repo.0);

        assert!(matches!(
            snapshot_before_turn(&data.0, "../escape", 1, &repo.0),
            Err(UndoError::InvalidThreadId)
        ));

        snapshot_before_turn(&data.0, "thread-race", 1, &repo.0).unwrap();
        fs::write(repo.0.join("hello.txt"), "model edit\n").unwrap();
        snapshot_after_turn(&data.0, "thread-race", 1, &repo.0).unwrap();

        let plan = plan_undo(&data.0, "thread-race", 1, &repo.0).unwrap();
        assert_eq!(plan.will_restore, vec![PathBuf::from("hello.txt")]);

        // Simulate edit happening between plan_undo and apply_undo.
        fs::write(repo.0.join("hello.txt"), "late external edit\n").unwrap();
        let outcome = apply_undo(&plan, &HashMap::new()).unwrap();
        assert!(outcome.restored.is_empty());
        assert_eq!(outcome.skipped_changed_since, vec![PathBuf::from("hello.txt")]);
        assert_eq!(
            fs::read_to_string(repo.0.join("hello.txt")).unwrap(),
            "late external edit\n"
        );
    }

    #[test]
    fn file_growing_over_2mb_during_turn_is_not_treated_as_deleted() {
        let data = TempDir::new("data-grow");
        let repo = TempDir::new("repo-grow");
        init_repo(&repo.0);

        fs::write(repo.0.join("grow.bin"), b"tiny").unwrap();
        snapshot_before_turn(&data.0, "thread-grow", 3, &repo.0).unwrap();

        let big = vec![b'z'; (MAX_UNTRACKED_BYTES as usize) + 10];
        fs::write(repo.0.join("grow.bin"), &big).unwrap();
        snapshot_after_turn(&data.0, "thread-grow", 3, &repo.0).unwrap();

        let plan = plan_undo(&data.0, "thread-grow", 3, &repo.0).unwrap();
        assert!(plan.will_restore.is_empty());
        assert!(plan.will_delete.is_empty());
        assert!(plan.conflicts.is_empty());
        assert_eq!(plan.skipped_too_large, vec!["grow.bin".to_owned()]);
    }

    #[test]
    fn concurrent_after_and_next_before_serialize_per_thread() {
        let data = TempDir::new("data-concurrent");
        let repo = TempDir::new("repo-concurrent");
        init_repo(&repo.0);

        snapshot_before_turn(&data.0, "thread-conc", 1, &repo.0).unwrap();
        fs::write(repo.0.join("hello.txt"), "turn 1 edit\n").unwrap();

        let barrier = Arc::new(std::sync::Barrier::new(2));
        let d1 = data.0.clone();
        let r1 = repo.0.clone();
        let b1 = barrier.clone();
        let h1 = std::thread::spawn(move || {
            b1.wait();
            snapshot_after_turn(&d1, "thread-conc", 1, &r1)
        });

        let d2 = data.0.clone();
        let r2 = repo.0.clone();
        let b2 = barrier.clone();
        let h2 = std::thread::spawn(move || {
            b2.wait();
            snapshot_before_turn(&d2, "thread-conc", 2, &r2)
        });

        let after_1 = h1.join().unwrap().unwrap();
        let before_2 = h2.join().unwrap().unwrap();
        assert!(after_1.tree.is_some());
        assert!(before_2.tree.is_some());

        let store_dir = thread_store_dir(&data.0, "thread-conc").unwrap();
        let meta = load_meta(&store_dir).unwrap();
        assert!(meta.turns.contains_key(&1));
        assert!(meta.turns.contains_key(&2));
        assert!(meta.turns[&1].before_tree.is_some());
        assert!(meta.turns[&1].after_tree.is_some());
        assert!(meta.turns[&2].before_tree.is_some());
    }

    #[test]
    fn preserves_crlf_byte_identically_with_text_auto_gitattributes() {
        let data = TempDir::new("data-crlf");
        let repo = TempDir::new("repo-crlf");
        run_user_git(&repo.0, &["init", "-b", "main"]);
        fs::write(repo.0.join(".gitattributes"), "* text=auto\n").unwrap();
        let original = b"line one\r\nline two\r\n";
        fs::write(repo.0.join("win.txt"), original).unwrap();
        run_user_git(&repo.0, &["add", "--all"]);
        run_user_git(&repo.0, &["commit", "-m", "init crlf"]);

        // First snapshot creates the store; simulate a pre-existing store missing info/attributes.
        snapshot_before_turn(&data.0, "thread-crlf", 1, &repo.0).unwrap();
        let attrs_path = store_git_dir(&thread_store_dir(&data.0, "thread-crlf").unwrap())
            .join("info")
            .join("attributes");
        assert_eq!(fs::read_to_string(&attrs_path).unwrap(), STORE_ATTRIBUTES);
        fs::remove_file(&attrs_path).unwrap();

        // Next snapshot must re-create info/attributes idempotently.
        snapshot_before_turn(&data.0, "thread-crlf", 2, &repo.0).unwrap();
        assert_eq!(fs::read_to_string(&attrs_path).unwrap(), STORE_ATTRIBUTES);

        // Turn modifies CRLF file; rollback must show clean will_restore (no false conflict)
        // and restore exact CRLF bytes.
        fs::write(repo.0.join("win.txt"), b"changed\r\nline two\r\n").unwrap();
        snapshot_after_turn(&data.0, "thread-crlf", 2, &repo.0).unwrap();

        let plan = plan_undo(&data.0, "thread-crlf", 2, &repo.0).unwrap();
        assert_eq!(plan.will_restore, vec![PathBuf::from("win.txt")]);
        assert!(plan.conflicts.is_empty());

        let outcome = apply_undo(&plan, &HashMap::new()).unwrap();
        assert_eq!(outcome.restored, vec![PathBuf::from("win.txt")]);
        assert_eq!(fs::read(repo.0.join("win.txt")).unwrap(), original);

        // Also verify conflict preview / Restore old preserves CRLF byte-identically.
        snapshot_before_turn(&data.0, "thread-crlf", 3, &repo.0).unwrap();
        fs::write(repo.0.join("win.txt"), b"ai\r\nline two\r\n").unwrap();
        snapshot_after_turn(&data.0, "thread-crlf", 3, &repo.0).unwrap();
        fs::write(repo.0.join("win.txt"), b"user\r\nline two\r\n").unwrap();
        let conflict_plan = plan_undo(&data.0, "thread-crlf", 3, &repo.0).unwrap();
        assert_eq!(conflict_plan.conflicts.len(), 1);
        let mut pick_old = HashMap::new();
        pick_old.insert(PathBuf::from("win.txt"), ConflictChoice::UseUndoVersion);
        apply_undo(&conflict_plan, &pick_old).unwrap();
        assert_eq!(fs::read(repo.0.join("win.txt")).unwrap(), original);
    }

    #[test]
    fn multi_turn_undo_flags_manual_edit_between_answers_and_rolls_back_ai_changes() {
        let data = TempDir::new("data-multiturn");
        let repo = TempDir::new("repo-multiturn");
        init_repo(&repo.0);
        fs::write(repo.0.join("ai_a.txt"), "a0\n").unwrap();
        fs::write(repo.0.join("ai_b.txt"), "b0\n").unwrap();
        fs::write(repo.0.join("manual.txt"), "m0\n").unwrap();
        run_user_git(&repo.0, &["add", "--all"]);
        run_user_git(&repo.0, &["commit", "-m", "multi-turn base"]);

        // T1: AI edits ai_a.txt and creates ai_new.txt.
        snapshot_before_turn(&data.0, "thread-multi", 10, &repo.0).unwrap();
        fs::write(repo.0.join("ai_a.txt"), "a1\n").unwrap();
        fs::write(repo.0.join("ai_new.txt"), "created in t1\n").unwrap();
        snapshot_after_turn(&data.0, "thread-multi", 10, &repo.0).unwrap();

        // T2: AI edits ai_b.txt.
        snapshot_before_turn(&data.0, "thread-multi", 20, &repo.0).unwrap();
        fs::write(repo.0.join("ai_b.txt"), "b2\n").unwrap();
        snapshot_after_turn(&data.0, "thread-multi", 20, &repo.0).unwrap();

        // Person manually edits manual.txt between T2 and T3.
        fs::write(repo.0.join("manual.txt"), "user edit between t2 and t3\n").unwrap();

        // T3: AI edits ai_a.txt again.
        snapshot_before_turn(&data.0, "thread-multi", 30, &repo.0).unwrap();
        fs::write(repo.0.join("ai_a.txt"), "a3\n").unwrap();
        snapshot_after_turn(&data.0, "thread-multi", 30, &repo.0).unwrap();

        // Undo from T1: rolls back T1/T2/T3 AI-only changes, flags manual.txt as conflict!
        let plan = plan_undo(&data.0, "thread-multi", 10, &repo.0).unwrap();
        assert_eq!(
            plan.will_restore,
            vec![PathBuf::from("ai_a.txt"), PathBuf::from("ai_b.txt")]
        );
        assert_eq!(plan.will_delete, vec![PathBuf::from("ai_new.txt")]);
        assert_eq!(plan.conflicts.len(), 1);
        assert_eq!(plan.conflicts[0].path, PathBuf::from("manual.txt"));
        assert_eq!(plan.conflicts[0].kind, ConflictKind::ModifiedAndChanged);
        assert_eq!(
            plan.conflicts[0].undo_version,
            FilePreview::Text { content: "m0\n".into(), truncated: false }
        );
        assert_eq!(
            plan.conflicts[0].current_version,
            FilePreview::Text {
                content: "user edit between t2 and t3\n".into(),
                truncated: false
            }
        );

        let outcome = apply_undo(&plan, &HashMap::new()).unwrap();
        assert_eq!(
            outcome.restored,
            vec![PathBuf::from("ai_a.txt"), PathBuf::from("ai_b.txt")]
        );
        assert_eq!(outcome.deleted, vec![PathBuf::from("ai_new.txt")]);
        assert_eq!(outcome.kept_current, vec![PathBuf::from("manual.txt")]);

        assert_eq!(fs::read_to_string(repo.0.join("ai_a.txt")).unwrap(), "a0\n");
        assert_eq!(fs::read_to_string(repo.0.join("ai_b.txt")).unwrap(), "b0\n");
        assert!(!repo.0.join("ai_new.txt").exists());
        assert_eq!(
            fs::read_to_string(repo.0.join("manual.txt")).unwrap(),
            "user edit between t2 and t3\n"
        );
    }
}
