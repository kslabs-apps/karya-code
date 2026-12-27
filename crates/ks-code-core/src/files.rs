//! What the window's Files view shows (`specs/files.md`): one level of a project's folder, the beginning of a
//! file, and where its git stands. Everything reads from the disk, so never on the window's thread. Nothing
//! outside the project is shown, also not behind a link.

use std::collections::{HashMap, HashSet};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

use crate::git::git;
use crate::lookup::inside;

/// Strips Windows extended-length (`\\?\`) and UNC verbatim (`\\?\UNC\`) path prefixes so
/// canonicalized paths match user-facing and previously saved folder paths.
///
/// - `\\?\UNC\server\share\rest` -> `\\server\share\rest`
/// - `\\?\C:\rest` -> `C:\rest`
/// - `\\?\C:/rest` -> `C:/rest`
/// - Device paths and non-verbatim paths are returned unchanged.
pub fn strip_verbatim_prefix(path: &str) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = path.strip_prefix(r"\\?\unc\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        let bytes = rest.as_bytes();
        if bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/')
        {
            rest.to_owned()
        } else {
            path.to_owned()
        }
    } else {
        path.to_owned()
    }
}

/// Normalizes a [`Path`] by stripping any Windows verbatim prefix (`\\?\`, `\\?\UNC\`).
pub fn normalize_path(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    let stripped = strip_verbatim_prefix(&raw);
    if stripped.len() != raw.len() {
        PathBuf::from(stripped)
    } else {
        path.to_path_buf()
    }
}

/// Returns `true` when two folder strings refer to the same path after stripping Windows verbatim prefixes.
pub fn same_folder(a: &str, b: &str) -> bool {
    strip_verbatim_prefix(a) == strip_verbatim_prefix(b)
}

/// Enforces `"Only read"` project folders across file writes and shell commands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WritePolicy {
    pub writable_roots: Vec<PathBuf>,
    pub readonly_roots: Vec<PathBuf>,
    /// True when the project's sealed file could not be read; fails closed (blocks all writes).
    pub deny_all: bool,
}

const SYMLINK_HOPS: usize = 16;

impl WritePolicy {
    /// Fail-closed policy used when a project's sealed context file is corrupt or unreadable.
    pub fn deny_all() -> Self {
        Self {
            writable_roots: Vec::new(),
            readonly_roots: Vec::new(),
            deny_all: true,
        }
    }

    pub fn is_active(&self) -> bool {
        self.deny_all || !self.readonly_roots.is_empty()
    }

    /// Returns true if `deny_all` is set or any `"Only read"` root lies inside `working_root`
    /// (meaning `"Allow all file changes"` must NOT be offered).
    pub fn has_readonly_inside(&self, working_root: &Path) -> bool {
        if self.deny_all {
            return true;
        }
        let resolved_work = resolve_for_write(working_root);
        self.readonly_roots.iter().any(|ro| {
            let resolved_ro = resolve_for_write(ro);
            resolved_ro.starts_with(&resolved_work) || ro.starts_with(working_root)
        })
    }

    /// Checks whether a provider `Ask` (`Change` including `also`, or `Command`) violates this
    /// policy before any trust setting or `"allow beforehand"` check runs.
    pub fn check_ask(&self, working_root: Option<&Path>, ask: &crate::provider::Ask) -> Result<(), String> {
        if !self.is_active() {
            return Ok(());
        }
        match ask.kind {
            crate::provider::AskKind::Change => {
                if self.deny_all {
                    return Err("Project settings could not be read; writing is blocked.".into());
                }
                let check_one = |raw: &str| -> Result<(), String> {
                    let trimmed = raw.trim();
                    if trimmed.is_empty() {
                        return Ok(());
                    }
                    let p = Path::new(trimmed);
                    let candidate = if p.is_absolute() {
                        p.to_path_buf()
                    } else if let Some(root) = working_root {
                        root.join(p)
                    } else {
                        p.to_path_buf()
                    };
                    self.check_write_path(&candidate).map_err(|e| e.to_owned())
                };
                check_one(&ask.what)?;
                for extra in &ask.also {
                    check_one(extra)?;
                }
                Ok(())
            }
            crate::provider::AskKind::Command => {
                if self.deny_all {
                    return Err("Project settings could not be read; writing is blocked.".into());
                }
                if let Some(matched) = self.command_targets_readonly(&ask.what) {
                    return Err(format!("This folder is set to Only read: {matched}"));
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Checks whether writing to `target` would touch an `"Only read"` folder.
    ///
    /// Resolves symlinks (including dangling leaf symlinks) and canonicalizes the nearest
    /// existing ancestor for new files so a symlink inside a writable folder pointing into
    /// an `"Only read"` folder is also refused.
    pub fn check_write_path(&self, target: &Path) -> Result<(), &'static str> {
        if self.deny_all {
            return Err("Project settings could not be read; writing is blocked.");
        }
        if self.readonly_roots.is_empty() {
            return Ok(());
        }
        let resolved = resolve_for_write(target);
        for root in &self.readonly_roots {
            let resolved_root = resolve_for_write(root);
            if resolved.starts_with(&resolved_root) || target.starts_with(root) {
                return Err("This folder is set to Only read.");
            }
        }
        Ok(())
    }

    /// Detects shell commands referencing any `"Only read"` folder (literal, canonicalized,
    /// or `~/`-shortened form) and returns `Some(matched_path)` when matched.
    ///
    /// Uses shell/path boundary checks so sibling names (e.g. `/tmp/ro-other`) do not
    /// falsely match `/tmp/ro`.
    pub fn command_targets_readonly(&self, cmd: &str) -> Option<String> {
        if self.deny_all {
            return Some("<project settings unreadable>".into());
        }
        if self.readonly_roots.is_empty() || cmd.trim().is_empty() {
            return None;
        }
        let home = std::env::home_dir();
        let canonical_home = home.as_ref().and_then(|h| h.canonicalize().ok());
        let cmd_norm = cmd.replace('\\', "/");
        let cmd_cmp = if cfg!(windows) { cmd_norm.to_lowercase() } else { cmd_norm };

        for root in &self.readonly_roots {
            let mut candidates: Vec<PathBuf> = vec![root.clone()];
            if let Ok(canon) = root.canonicalize()
                && !candidates.contains(&canon)
            {
                candidates.push(canon);
            }
            let mut needles: Vec<String> = Vec::new();
            for cand in &candidates {
                push_needle(&mut needles, &cand.to_string_lossy());
                for h in [home.as_ref(), canonical_home.as_ref()].into_iter().flatten() {
                    if let Ok(rel) = cand.strip_prefix(h)
                        && !rel.as_os_str().is_empty()
                    {
                        push_needle(&mut needles, &format!("~/{}", rel.to_string_lossy()));
                    }
                }
            }
            for needle in needles {
                if contains_path_token(&cmd_cmp, &needle) {
                    return Some(root.to_string_lossy().into_owned());
                }
            }
        }
        None
    }
}

fn push_needle(needles: &mut Vec<String>, raw: &str) {
    let mut s = raw.replace('\\', "/");
    if s.len() > 1 && !(s.len() == 3 && s.as_bytes()[1] == b':' && s.ends_with('/')) {
        s = s.trim_end_matches('/').to_owned();
    }
    if cfg!(windows) {
        s = s.to_lowercase();
    }
    if !s.is_empty() && !needles.contains(&s) {
        needles.push(s);
    }
}

fn contains_path_token(haystack: &str, needle: &str) -> bool {
    let is_before = |c: char| c.is_whitespace() || matches!(c, '\'' | '"' | '=' | ':' | ';' | '&' | '|' | '(' | '>' | '<' | ',' | '`');
    let is_after = |c: char| c == '/' || c.is_whitespace() || matches!(c, '\'' | '"' | ';' | '&' | '|' | ')' | '>' | '<' | ',' | ':' | '=' | '`');
    let mut offset = 0;
    while let Some(pos) = haystack[offset..].find(needle) {
        let start = offset + pos;
        let end = start + needle.len();
        let before_ok = haystack[..start].chars().next_back().is_none_or(is_before);
        let after_ok = if needle == "/" {
            false
        } else {
            haystack[end..].chars().next().is_none_or(is_after)
        };
        if before_ok && after_ok {
            return true;
        }
        offset = start + needle.chars().next().map_or(1, char::len_utf8);
    }
    false
}

/// Resolves `path` for write-boundary checks:
/// - follows leaf symlinks even when dangling (up to `SYMLINK_HOPS`),
/// - canonicalizes the nearest existing ancestor when the full path does not exist,
/// - lexically normalizes remaining `.` and `..` segments.
fn resolve_for_write(path: &Path) -> PathBuf {
    let mut current = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map_or_else(|_| path.to_path_buf(), |cwd| cwd.join(path))
    };
    for _ in 0..SYMLINK_HOPS {
        if let Ok(canon) = current.canonicalize() {
            return canon;
        }
        match std::fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => match std::fs::read_link(&current) {
                Ok(target) if target.is_absolute() => current = target,
                Ok(target) => {
                    let parent = current.parent().unwrap_or(Path::new(""));
                    current = normalize_lexical(&parent.join(target));
                }
                Err(_) => break,
            },
            _ => break,
        }
    }
    let normalized = normalize_lexical(&current);
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut probe = normalized.as_path();
    loop {
        if let Ok(canon) = probe.canonicalize() {
            let mut out = canon;
            for part in tail.into_iter().rev() {
                out.push(part);
            }
            return out;
        }
        match (probe.parent(), probe.file_name()) {
            (Some(parent), Some(name)) => {
                tail.push(name.to_os_string());
                probe = parent;
            }
            _ => return normalized,
        }
    }
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// More of one folder is counted, not shown.
const MOST: usize = 1000;
/// Of a file only the beginning is read.
const LONGEST: usize = 256 << 10;
/// Maximum size of a single paged chunk read from a file (`Page 41` fault 4).
pub const PAGE_BYTES: usize = 256 << 10;
/// Maximum size of an untracked new file synthesized into a unified diff.
const MAX_NEW_FILE_DIFF_BYTES: usize = 256 << 10;
/// Maximum bytes read when counting lines in an untracked file for `+N` summary.
const MAX_COUNT_BYTES: usize = 2 << 20;
/// Never shown: what tools write there is not what a person looks for.
const NOISE: [&str; 10] = [".git", "target", "node_modules", "__pycache__", ".gradle", ".venv", ".idea", ".DS_Store", "Thumbs.db", "desktop.ini"];
/// Names for one run of git: Windows takes no longer command.
const AT_ONCE: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub name: String,
    pub folder: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Level {
    /// Folders first, each kind by name.
    pub items: Vec<Item>,
    /// How many are not among them.
    pub more: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Preview {
    /// `cut`: the file goes on.
    Text { text: String, cut: bool },
    Binary,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewPage {
    pub text: String,
    /// Byte offset to pass for the next chunk, or `None` when EOF was reached.
    pub next_offset: Option<u64>,
    pub total_bytes: u64,
    pub is_binary: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed,
}

impl ChangeKind {
    pub const fn letter(self) -> &'static str {
        match self {
            ChangeKind::Added => "A",
            ChangeKind::Modified => "M",
            ChangeKind::Deleted => "D",
            ChangeKind::Renamed => "R",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFile {
    pub path: String,
    pub kind: ChangeKind,
    pub added: usize,
    pub removed: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitState {
    /// Or the beginning of the commit, when no branch is checked out.
    pub branch: String,
    /// Files of the project that are not committed as they are.
    pub changed: usize,
}

/// One level: `within` is a folder of the project, written with `/`, and empty for the project itself.
pub fn level(project: &Path, within: &str) -> io::Result<Level> {
    let (root, here) = (project.canonicalize()?, inside(project, within)?);
    let mut items = Vec::new();
    for entry in std::fs::read_dir(&here)?.flatten() {
        // A name that is no text could not be asked for again.
        let Ok(name) = entry.file_name().into_string() else { continue };
        if NOISE.contains(&name.as_str()) {
            continue;
        }
        let Ok(kind) = entry.file_type() else { continue };
        let folder = if kind.is_symlink() {
            match entry.path().canonicalize() {
                Ok(to) if to.starts_with(&root) => to.is_dir(),
                _ => continue,
            }
        } else {
            kind.is_dir()
        };
        items.push(Item { name, folder });
    }
    let ignored = ignored(&here, &items);
    items.retain(|i| !ignored.contains(&i.name));
    items.sort_by_cached_key(|i| (!i.folder, i.name.to_lowercase(), i.name.clone()));
    let more = items.len().saturating_sub(MOST);
    items.truncate(MOST);
    Ok(Level { items, more })
}

/// What git ignores here. Nothing, when there is no git.
fn ignored(here: &Path, items: &[Item]) -> HashSet<String> {
    let mut out = HashSet::new();
    for some in items.chunks(AT_ONCE) {
        // `./` keeps a name from being read as an option or a pattern's magic.
        let names: Vec<String> = some.iter().map(|i| format!("./{}", i.name)).collect();
        let mut arguments = vec!["-c", "core.quotePath=false", "check-ignore", "--"];
        arguments.extend(names.iter().map(String::as_str));
        // It also fails when nothing is ignored.
        if let Ok(said) = git(here, &arguments) {
            out.extend(said.lines().filter_map(|n| n.strip_prefix("./")).map(str::to_owned));
        }
    }
    out
}

pub fn preview(project: &Path, path: &str) -> io::Result<Preview> {
    let page = preview_page(project, path, 0, LONGEST)?;
    if page.is_binary {
        return Ok(Preview::Binary);
    }
    Ok(Preview::Text {
        text: page.text,
        cut: page.next_offset.is_some(),
    })
}

/// Reads one chunk of a text file starting at `offset`, so huge files (e.g. 100 MB) open
/// immediately and can be scrolled page by page without loading the whole file into memory.
pub fn preview_page(project: &Path, path: &str, offset: u64, max_bytes: usize) -> io::Result<PreviewPage> {
    let file_path: PathBuf = inside(project, path)?;
    if !file_path.is_file() {
        return Err(io::Error::other("This is not a file."));
    }
    let mut file = std::fs::File::open(file_path)?;
    let total_bytes = file.metadata()?.len();
    if offset >= total_bytes {
        return Ok(PreviewPage {
            text: String::new(),
            next_offset: None,
            total_bytes,
            is_binary: false,
        });
    }
    let budget = max_bytes.max(1);
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = Vec::with_capacity(budget.min(total_bytes.saturating_sub(offset) as usize) + 1);
    file.take(budget as u64 + 1).read_to_end(&mut bytes)?;
    let has_more = bytes.len() > budget;
    bytes.truncate(budget);
    if offset == 0 && bytes.contains(&0) {
        return Ok(PreviewPage {
            text: String::new(),
            next_offset: None,
            total_bytes,
            is_binary: true,
        });
    }
    // When more remains, prefer cutting right after a newline so lines aren't split across pages.
    if has_more
        && let Some(pos) = bytes.iter().rposition(|&b| b == b'\n')
        && pos > 0
    {
        bytes.truncate(pos + 1);
    }
    let mut read_len = bytes.len();
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(e) if has_more && e.utf8_error().error_len().is_none() => {
            let good = e.utf8_error().valid_up_to();
            let mut bytes = e.into_bytes();
            bytes.truncate(good);
            read_len = good;
            String::from_utf8(bytes).map_err(io::Error::other)?
        }
        Err(_) if offset == 0 => {
            return Ok(PreviewPage {
                text: String::new(),
                next_offset: None,
                total_bytes,
                is_binary: true,
            });
        }
        Err(e) => {
            let bytes = e.into_bytes();
            read_len = bytes.len();
            String::from_utf8_lossy(&bytes).into_owned()
        }
    };
    let next = offset.saturating_add(read_len as u64);
    let next_offset = (has_more && next < total_bytes).then_some(next);
    Ok(PreviewPage {
        text,
        next_offset,
        total_bytes,
        is_binary: false,
    })
}

/// Only git itself is asked, so it is the same wherever the repository comes from. None without git.
pub fn git_state(project: &Path) -> Option<GitState> {
    // Without the lock it never gets in the way of a commit that runs meanwhile.
    let said = git(project, &["--no-optional-locks", "status", "--porcelain=v2", "--branch", "--untracked-files=all", "--", "."]).ok()?;
    let about = |what: &str| said.lines().find_map(|l| l.strip_prefix("# branch.")?.strip_prefix(what)?.strip_prefix(' '));
    let branch = match about("head")? {
        "(detached)" => about("oid")?.chars().take(7).collect(),
        name => name.to_owned(),
    };
    Some(GitState { branch, changed: said.lines().filter(|l| !l.starts_with('#')).count() })
}

fn has_head_commit(project: &Path) -> bool {
    git(project, &["--no-optional-locks", "rev-parse", "--verify", "HEAD"]).is_ok()
}

fn repo_prefix(project: &Path) -> String {
    let raw = git(project, &["--no-optional-locks", "rev-parse", "--show-prefix"]).unwrap_or_default();
    let trimmed = raw.trim_end_matches(['\r', '\n']);
    if trimmed.contains('\\') {
        trimmed.replace('\\', "/")
    } else {
        trimmed.to_owned()
    }
}

fn strip_repo_prefix(path: &str, prefix: &str) -> Option<String> {
    let norm = if path.contains('\\') { path.replace('\\', "/") } else { path.to_owned() };
    if prefix.is_empty() {
        Some(norm)
    } else {
        norm.strip_prefix(prefix).filter(|s| !s.is_empty()).map(str::to_owned)
    }
}

fn parse_numstat_z(raw: &str, prefix: &str, out: &mut HashMap<String, (usize, usize)>) {
    let mut parts = raw.split('\0');
    while let Some(rec) = parts.next() {
        if rec.is_empty() {
            continue;
        }
        let mut cols = rec.splitn(3, '\t');
        let (Some(add_s), Some(del_s), Some(path_part)) = (cols.next(), cols.next(), cols.next()) else {
            continue;
        };
        let raw_path = if path_part.is_empty() {
            // Rename format in `-z`: "<add>\t<del>\t\0<old>\0<new>\0"
            let _old = parts.next();
            match parts.next() {
                Some(new_p) if !new_p.is_empty() => new_p,
                _ => continue,
            }
        } else {
            path_part
        };
        let Some(path) = strip_repo_prefix(raw_path, prefix) else {
            continue;
        };
        let added = add_s.parse::<usize>().unwrap_or(0);
        let removed = del_s.parse::<usize>().unwrap_or(0);
        let entry = out.entry(path).or_insert((0, 0));
        entry.0 = entry.0.saturating_add(added);
        entry.1 = entry.1.saturating_add(removed);
    }
}

fn parse_status_z(
    status_raw: &str,
    prefix: &str,
    counts: &mut HashMap<String, (usize, usize)>,
    mut count_new: impl FnMut(&str) -> usize,
) -> Vec<ChangedFile> {
    let mut out = Vec::new();
    let mut parts = status_raw.split('\0');
    while let Some(entry) = parts.next() {
        if entry.len() < 4 {
            continue;
        }
        let x = entry.as_bytes()[0];
        let y = entry.as_bytes()[1];
        let raw_rel = &entry[3..];
        if matches!(x, b'R' | b'C') || matches!(y, b'R' | b'C') {
            // `git status --porcelain=v1 -z` emits `XY new\0old\0` — `entry` already holds `new`.
            let _old = parts.next();
        }
        let Some(rel) = strip_repo_prefix(raw_rel, prefix) else {
            continue;
        };
        let kind = if x == b'?' && y == b'?' {
            ChangeKind::Added
        } else if x == b'R' || y == b'R' {
            ChangeKind::Renamed
        } else if x == b'D' || y == b'D' {
            ChangeKind::Deleted
        } else if x == b'A' {
            ChangeKind::Added
        } else {
            ChangeKind::Modified
        };
        let (added, removed) = if x == b'?' && y == b'?' {
            (count_new(&rel), 0)
        } else {
            counts.remove(&rel).unwrap_or((0, 0))
        };
        out.push(ChangedFile {
            path: rel,
            kind,
            added,
            removed,
        });
    }
    out.sort_by(|a, b| a.path.to_lowercase().cmp(&b.path.to_lowercase()).then_with(|| a.path.cmp(&b.path)));
    out
}

fn count_new_file_lines(project: &Path, rel_path: &str) -> usize {
    let Ok(full) = inside(project, rel_path) else {
        return 0;
    };
    let Ok(file) = std::fs::File::open(full) else {
        return 0;
    };
    let mut bytes = Vec::new();
    if file.take(MAX_COUNT_BYTES as u64).read_to_end(&mut bytes).is_err() || bytes.contains(&0) {
        return 0;
    }
    if bytes.is_empty() {
        return 0;
    }
    let lines = bytes.iter().filter(|&&b| b == b'\n').count();
    if bytes.ends_with(b"\n") { lines } else { lines + 1 }
}

/// Lists all changed, staged, renamed, deleted, and untracked new files relative to `project`
/// compared against `HEAD` (`Page 41` fault 2). Returns `None` outside a Git repository.
pub fn git_changed_files(project: &Path) -> Option<Vec<ChangedFile>> {
    let status_raw = git(
        project,
        &[
            "--no-optional-locks",
            "-c",
            "core.quotePath=false",
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--",
            ".",
        ],
    )
    .ok()?;

    let prefix = repo_prefix(project);
    let mut counts: HashMap<String, (usize, usize)> = HashMap::new();
    if has_head_commit(project) {
        if let Ok(ns) = git(
            project,
            &["--no-optional-locks", "-c", "core.quotePath=false", "diff", "HEAD", "--numstat", "-z", "--", "."],
        ) {
            parse_numstat_z(&ns, &prefix, &mut counts);
        }
    } else {
        if let Ok(ns) = git(
            project,
            &["--no-optional-locks", "-c", "core.quotePath=false", "diff", "--cached", "--numstat", "-z", "--", "."],
        ) {
            parse_numstat_z(&ns, &prefix, &mut counts);
        }
        if let Ok(ns) = git(
            project,
            &["--no-optional-locks", "-c", "core.quotePath=false", "diff", "--numstat", "-z", "--", "."],
        ) {
            parse_numstat_z(&ns, &prefix, &mut counts);
        }
    }

    Some(parse_status_z(&status_raw, &prefix, &mut counts, |rel| count_new_file_lines(project, rel)))
}

fn synthetic_new_file_diff(project: &Path, rel_path: &str) -> Option<String> {
    let full = inside(project, rel_path).ok()?;
    if !full.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    let mut f = std::fs::File::open(full).ok()?;
    f.by_ref().take(MAX_NEW_FILE_DIFF_BYTES as u64 + 1).read_to_end(&mut bytes).ok()?;
    let cut = bytes.len() > MAX_NEW_FILE_DIFF_BYTES;
    bytes.truncate(MAX_NEW_FILE_DIFF_BYTES);
    if bytes.contains(&0) {
        return None;
    }
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().collect();
    if lines.is_empty() {
        return None;
    }
    let mut out = format!(
        "diff --git a/{rel_path} b/{rel_path}\nnew file mode 100644\n--- /dev/null\n+++ b/{rel_path}\n@@ -0,0 +1,{} @@\n",
        lines.len()
    );
    for line in lines {
        out.push('+');
        out.push_str(line);
        out.push('\n');
    }
    if cut {
        out.push_str("+\u{2026} (truncated)\n");
    }
    Some(out)
}

/// Returns a unified diff comparing working tree + staged changes against `HEAD`, PLUS
/// synthetic all-added hunks for untracked new text files (`Page 41` fault 2).
/// Intended to be called ONLY on a background thread (`Page 41` fault 1).
pub fn git_project_diff(project: &Path, only_path: Option<&str>) -> String {
    let mut out = String::new();
    let append_git = |args: &[&str], buf: &mut String| {
        if let Ok(said) = git(project, args)
            && !said.is_empty()
        {
            if !buf.is_empty() && !buf.ends_with('\n') {
                buf.push('\n');
            }
            buf.push_str(&said);
        }
    };
    let pathspec = only_path.unwrap_or(".");
    if has_head_commit(project) {
        append_git(
            &["--no-optional-locks", "-c", "core.quotePath=false", "diff", "HEAD", "--relative", "--no-color", "--", pathspec],
            &mut out,
        );
    } else {
        append_git(
            &["--no-optional-locks", "-c", "core.quotePath=false", "diff", "--cached", "--relative", "--no-color", "--", pathspec],
            &mut out,
        );
        append_git(
            &["--no-optional-locks", "-c", "core.quotePath=false", "diff", "--relative", "--no-color", "--", pathspec],
            &mut out,
        );
    }

    // Add untracked new files (git diff never emits them).
    if let Ok(untracked) = git(
        project,
        &[
            "--no-optional-locks",
            "-c",
            "core.quotePath=false",
            "ls-files",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
            pathspec,
        ],
    ) {
        for rel in untracked.split('\0').filter(|s| !s.is_empty()) {
            if let Some(only) = only_path
                && rel != only
            {
                continue;
            }
            if let Some(chunk) = synthetic_new_file_diff(project, rel) {
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                out.push_str(&chunk);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Place(PathBuf);

    impl Place {
        fn new(name: &str) -> Place {
            let place = std::env::temp_dir().join(format!("ks-code-files-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&place);
            std::fs::create_dir_all(place.join("project")).unwrap();
            Place(place)
        }

        fn project(&self) -> PathBuf {
            self.0.join("project")
        }

        fn put(&self, path: &str, text: impl AsRef<[u8]>) {
            let file = self.project().join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }

        fn names(&self, within: &str) -> Vec<String> {
            level(&self.project(), within).unwrap().items.into_iter().map(|i| if i.folder { i.name + "/" } else { i.name }).collect()
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn folders_come_first_and_noise_not_at_all() {
        let place = Place::new("order");
        for path in ["b.txt", "A.txt", "src/deep/x.rs", "Docs/y.md", "target/debug/z", "node_modules/z", ".env", "-n", "हिन्दी.md"] {
            place.put(path, "x");
        }
        assert_eq!(place.names(""), ["Docs/", "src/", "-n", ".env", "A.txt", "b.txt", "हिन्दी.md"]);
        assert_eq!(place.names("src"), ["deep/"], "one level at a time");
        assert!(level(&place.project(), "gone").is_err() && git_state(&place.project()).is_none());
    }

    #[test]
    fn a_large_folder_is_cut_and_counted() {
        let place = Place::new("large");
        for n in 0..MOST + 3 {
            place.put(&format!("{n:05}"), "");
        }
        let all = level(&place.project(), "").unwrap();
        assert_eq!((all.items.len(), all.more), (MOST, 3));
    }

    #[test]
    fn nothing_outside_the_project_is_shown() {
        let place = Place::new("outside");
        place.put("in/a.txt", "a");
        std::fs::write(place.0.join("secret.txt"), "secret").unwrap();
        for path in ["..", "../secret.txt", "in/../../secret.txt", "/etc/hosts"] {
            assert!(level(&place.project(), path).is_err() && preview(&place.project(), path).is_err(), "{path}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(&place.0, place.project().join("up")).unwrap();
            symlink(place.0.join("secret.txt"), place.project().join("out.txt")).unwrap();
            symlink(place.project().join("in"), place.project().join("same")).unwrap();
            assert_eq!(place.names(""), ["in/", "same/"], "links that lead out are not there");
            assert!(preview(&place.project(), "out.txt").is_err() && level(&place.project(), "up").is_err());
        }
    }

    #[test]
    fn the_beginning_of_a_text_is_read_and_no_binary() {
        let place = Place::new("preview");
        place.put("a.txt", "one\nदो\n");
        place.put("b.bin", [1, 0, 2]);
        place.put("c.txt", [0xff, 0xfe, b'a']);
        place.put("long.txt", format!("a{}", "द".repeat(LONGEST)));
        let read = |path: &str| preview(&place.project(), path).unwrap();
        assert_eq!(read("a.txt"), Preview::Text { text: "one\nदो\n".into(), cut: false });
        assert_eq!((read("b.bin"), read("c.txt")), (Preview::Binary, Preview::Binary));
        let Preview::Text { text, cut: true } = read("long.txt") else { panic!() };
        assert!(text.len() <= LONGEST && text.len() > LONGEST - 4 && text.ends_with('द'));
        assert!(preview(&place.project(), "").is_err());
    }

    #[test]
    fn git_says_the_branch_and_what_changed_whatever_the_host() {
        let place = Place::new("git");
        let run = |words: &[&str]| git(&place.project(), words).unwrap();
        run(&["init", "-q", "-b", "main"]);
        run(&["remote", "add", "origin", "https://bitbucket.example.com/scm/a/b.git"]);
        place.put(".gitignore", "*.log\nout/\n");
        place.put("a.txt", "a");
        assert_eq!(git_state(&place.project()), Some(GitState { branch: "main".into(), changed: 2 }), "before the first commit");
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "first"]);
        place.put("a.txt", "b");
        place.put("new folder/one.txt", "");
        place.put("new folder/two.txt", "");
        place.put("x.log", "");
        place.put("out/y", "");
        assert_eq!(git_state(&place.project()), Some(GitState { branch: "main".into(), changed: 3 }));
        assert_eq!(place.names(""), ["new folder/", ".gitignore", "a.txt"], "what git ignores is not shown");
        run(&["checkout", "-q", "--detach"]);
        assert_eq!(git_state(&place.project()).unwrap().branch, run(&["rev-parse", "HEAD"])[..7]);
        assert_eq!(git_state(&place.project().join("new folder")).unwrap().changed, 2, "only of the project's folder");
    }

    #[test]
    fn write_policy_blocks_readonly_paths_new_files_symlinks_and_commands() {
        let place = Place::new("write-policy");
        let ro = place.0.join("readonly");
        std::fs::create_dir_all(&ro).unwrap();
        std::fs::write(ro.join("keep.txt"), "original").unwrap();
        let policy = WritePolicy {
            writable_roots: vec![place.project()],
            readonly_roots: vec![ro.clone()],
            deny_all: false,
        };

        assert!(policy.check_write_path(&place.project().join("ok.txt")).is_ok());
        assert!(policy.check_write_path(&ro.join("keep.txt")).is_err());
        assert!(policy.check_write_path(&ro.join("deep/new.txt")).is_err());

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(&ro, place.project().join("link_dir")).unwrap();
            symlink(ro.join("keep.txt"), place.project().join("link_file")).unwrap();
            symlink(ro.join("future.txt"), place.project().join("dangling_link")).unwrap();
            assert!(policy.check_write_path(&place.project().join("link_dir/new.txt")).is_err());
            assert!(policy.check_write_path(&place.project().join("link_file")).is_err());
            assert!(policy.check_write_path(&place.project().join("dangling_link")).is_err());
        }

        let ro_str = ro.to_string_lossy();
        assert!(policy.command_targets_readonly(&format!("rm -rf \"{ro_str}/keep.txt\"")).is_some());
        assert!(policy.command_targets_readonly(&format!("echo hi > {ro_str}/new.txt")).is_some());
        assert!(policy.command_targets_readonly(&format!("ls {ro_str}-other")).is_none(), "sibling folder must not match");
        assert!(policy.command_targets_readonly("echo hello > ok.txt").is_none());
    }

    #[test]
    fn preview_page_reads_large_file_in_chunks_without_skipping() {
        let place = Place::new("paged");
        let content: String = (0..12_000).map(|i| format!("line-{i:05} hello world from karya\n")).collect();
        assert!(content.len() > PAGE_BYTES, "test file must exceed 256 KiB");
        place.put("big.txt", &content);

        let mut offset = 0u64;
        let mut rebuilt = String::new();
        let mut pages = 0usize;
        loop {
            let page = preview_page(&place.project(), "big.txt", offset, PAGE_BYTES).unwrap();
            assert!(!page.is_binary);
            assert_eq!(page.total_bytes, content.len() as u64);
            rebuilt.push_str(&page.text);
            pages += 1;
            match page.next_offset {
                Some(next) => {
                    assert!(next > offset);
                    offset = next;
                }
                None => break,
            }
        }
        assert!(pages >= 2, "expected multiple pages, got {pages}");
        assert_eq!(rebuilt, content);
    }

    #[test]
    fn git_changed_files_and_diff_include_modified_staged_new_and_deleted() {
        let place = Place::new("changed");
        let run = |words: &[&str]| git(&place.project(), words).unwrap();
        run(&["init", "-q", "-b", "main"]);
        run(&["config", "user.name", "t"]);
        run(&["config", "user.email", "t@localhost"]);
        run(&["config", "commit.gpgsign", "false"]);
        place.put("mod.txt", "one\ntwo\n");
        place.put("del.txt", "bye\n");
        place.put("staged.txt", "base\n");
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "initial"]);

        // Modify one, delete one, stage one, create one untracked.
        place.put("mod.txt", "one\ntwo updated\nthree\n");
        std::fs::remove_file(place.project().join("del.txt")).unwrap();
        place.put("staged.txt", "base\nstaged line\n");
        run(&["add", "staged.txt"]);
        place.put("new.txt", "brand new\nsecond line\n");

        let changed = git_changed_files(&place.project()).unwrap();
        let by_path: HashMap<_, _> = changed.iter().map(|c| (c.path.as_str(), c)).collect();
        assert_eq!(by_path["mod.txt"].kind, ChangeKind::Modified);
        assert_eq!((by_path["mod.txt"].added, by_path["mod.txt"].removed), (2, 1));
        assert_eq!(by_path["del.txt"].kind, ChangeKind::Deleted);
        assert_eq!(by_path["del.txt"].removed, 1);
        assert_eq!(by_path["staged.txt"].kind, ChangeKind::Modified);
        assert_eq!(by_path["staged.txt"].added, 1);
        assert_eq!(by_path["new.txt"].kind, ChangeKind::Added);
        assert_eq!((by_path["new.txt"].added, by_path["new.txt"].removed), (2, 0));

        let diff = git_project_diff(&place.project(), None);
        assert!(diff.contains("mod.txt"), "{diff}");
        assert!(diff.contains("del.txt"), "{diff}");
        assert!(diff.contains("staged.txt"), "{diff}");
        assert!(diff.contains("new.txt") && diff.contains("+brand new"), "{diff}");

        let only_new = git_project_diff(&place.project(), Some("new.txt"));
        assert!(only_new.contains("+brand new") && !only_new.contains("two updated"), "{only_new}");
    }

    #[test]
    fn strip_verbatim_prefix_normalizes_drive_and_unc_paths() {
        assert_eq!(strip_verbatim_prefix(r"C:\work\proj"), r"C:\work\proj");
        assert_eq!(strip_verbatim_prefix(r"\\?\C:\work\proj"), r"C:\work\proj");
        assert_eq!(strip_verbatim_prefix(r"\\?\UNC\srv\share\proj"), r"\\srv\share\proj");
        assert_eq!(strip_verbatim_prefix(r"\\srv\share\proj"), r"\\srv\share\proj");
        assert_eq!(strip_verbatim_prefix("/work/proj"), "/work/proj");
        assert_eq!(strip_verbatim_prefix(r"\\?\GLOBALROOT\Device\Harddisk0"), r"\\?\GLOBALROOT\Device\Harddisk0");

        assert!(same_folder(r"C:\work\proj", r"\\?\C:\work\proj"));
        assert!(same_folder(r"\\?\C:\work\proj", r"C:\work\proj"));
        assert!(same_folder(r"\\?\UNC\srv\share\proj", r"\\srv\share\proj"));
        assert!(!same_folder(r"C:\work\proj", r"C:\work\other"));

        assert_eq!(normalize_path(Path::new(r"\\?\C:\work\proj")), PathBuf::from(r"C:\work\proj"));
        assert_eq!(normalize_path(Path::new(r"\\?\UNC\srv\share\proj")), PathBuf::from(r"\\srv\share\proj"));
        assert_eq!(normalize_path(Path::new("/work/proj")), PathBuf::from("/work/proj"));
    }

    #[test]
    fn git_changed_files_keeps_neighbors_after_rename_and_copy() {
        // Real temp repo: rename `a.txt` -> `a_new.txt` while modifying `b.txt` and `c.txt`.
        let place = Place::new("rename-neighbors");
        let run = |words: &[&str]| git(&place.project(), words).unwrap();
        run(&["init", "-q", "-b", "main"]);
        run(&["config", "user.name", "t"]);
        run(&["config", "user.email", "t@localhost"]);
        run(&["config", "commit.gpgsign", "false"]);
        place.put("a.txt", "alpha\n");
        place.put("b.txt", "beta\n");
        place.put("c.txt", "gamma\n");
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "initial"]);

        run(&["mv", "a.txt", "a_new.txt"]);
        place.put("b.txt", "beta changed\n");
        place.put("c.txt", "gamma changed\n");

        let changed = git_changed_files(&place.project()).unwrap();
        let names: Vec<_> = changed.iter().map(|f| (f.path.as_str(), f.kind)).collect();
        assert_eq!(
            names,
            vec![
                ("a_new.txt", ChangeKind::Renamed),
                ("b.txt", ChangeKind::Modified),
                ("c.txt", ChangeKind::Modified),
            ],
            "rename must not swallow b.txt or c.txt"
        );

        // Copy (`C`) format: `C  c_copy.txt\0c_orig.txt\0 M b.txt\0`
        let mut counts = HashMap::new();
        counts.insert("c_copy.txt".to_owned(), (2, 0));
        counts.insert("b.txt".to_owned(), (1, 1));
        let parsed = parse_status_z("C  c_copy.txt\0c_orig.txt\0 M b.txt\0", "", &mut counts, |_| 0);
        let parsed_names: Vec<_> = parsed.iter().map(|f| (f.path.as_str(), f.added, f.removed)).collect();
        assert_eq!(parsed_names, vec![("b.txt", 1, 1), ("c_copy.txt", 2, 0)]);
    }

    #[test]
    fn git_subfolder_project_strips_repo_prefix_for_status_numstat_diff_and_preview() {
        let place = Place::new("subfolder-repo");
        let run = |words: &[&str]| git(&place.project(), words).unwrap();
        run(&["init", "-q", "-b", "main"]);
        run(&["config", "user.name", "t"]);
        run(&["config", "user.email", "t@localhost"]);
        run(&["config", "commit.gpgsign", "false"]);
        place.put("root.txt", "outside\n");
        place.put("sub/s.txt", "line one\n");
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "initial"]);

        place.put("root.txt", "outside changed\n");
        place.put("sub/s.txt", "line one\nline two\n");
        place.put("sub/new.txt", "hello\nworld\n");

        let sub = place.project().join("sub");
        let changed = git_changed_files(&sub).unwrap();
        let by_path: HashMap<_, _> = changed.iter().map(|c| (c.path.as_str(), c)).collect();
        assert_eq!(changed.len(), 2, "only subfolder files should appear: {changed:?}");
        assert_eq!(by_path["s.txt"].kind, ChangeKind::Modified);
        assert_eq!((by_path["s.txt"].added, by_path["s.txt"].removed), (1, 0));
        assert_eq!(by_path["new.txt"].kind, ChangeKind::Added);
        assert_eq!((by_path["new.txt"].added, by_path["new.txt"].removed), (2, 0));

        let diff = git_project_diff(&sub, None);
        assert!(diff.contains("a/s.txt") && diff.contains("+line two"), "{diff}");
        assert!(diff.contains("new.txt") && diff.contains("+hello"), "{diff}");
        assert!(!diff.contains("root.txt"), "{diff}");

        let page = preview_page(&sub, "s.txt", 0, PAGE_BYTES).unwrap();
        assert_eq!(page.text, "line one\nline two\n");
    }

    #[test]
    fn preview_page_advances_by_raw_bytes_not_lossy_utf8_len() {
        let place = Place::new("raw-byte-page");
        let mut raw = b"first\n".to_vec();
        // Page 2 contains invalid UTF-8 bytes (0xFF, 0xFE) which expand to 3-byte U+FFFD under lossy decode.
        raw.extend_from_slice(&[0xFF, 0xFE, b'x', b'\n']);
        raw.extend_from_slice(b"tail\n");
        std::fs::write(place.project().join("mixed.txt"), &raw).unwrap();

        let p2 = preview_page(&place.project(), "mixed.txt", 6, 4).unwrap();
        assert!(!p2.is_binary);
        assert!(p2.text.len() > 4, "lossy replacement should expand beyond 4 raw bytes");
        assert_eq!(p2.next_offset, Some(10), "next_offset must use raw bytes read (6+4=10), not text.len()");
        let p3 = preview_page(&place.project(), "mixed.txt", p2.next_offset.unwrap(), 16).unwrap();
        assert_eq!(p3.text, "tail\n");
        assert_eq!(p3.next_offset, None);
    }
}
