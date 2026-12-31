//! Host integration between Karya Code and the standalone `karya-codesweep` extension (`Spec 30`).
//!
//! Runs `karya-codesweep` one-shot over stdio JSON (nothing stays running; off costs nothing),
//! verifies `only_whitespace_changed` and unchanged file fingerprint before writing formatted files,
//! keeps 1-click Undo snapshots, sends `agent` findings once only, and enforces `"Only read"` roots.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::*;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub(super) struct CsEditSpan {
    pub start: usize,
    pub end: usize,
    pub replacement: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum CsAction {
    Remove,
    Change,
    Agent,
    Show,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub(super) struct CsFinding {
    pub id: String,
    pub file: String,
    pub line: usize,
    #[serde(default)]
    pub col: Option<usize>,
    #[serde(default)]
    pub end_line: Option<usize>,
    #[serde(default)]
    pub end_col: Option<usize>,
    #[serde(default)]
    pub edit_span: Option<CsEditSpan>,
    #[serde(default)]
    pub file_fingerprint: Option<String>,
    pub rule: String,
    #[serde(default)]
    pub name: Option<String>,
    pub message: String,
    pub action: CsAction,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub(super) struct CsLineRange {
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
struct CsFileReq {
    path: String,
    #[serde(default)]
    changed_lines: Option<Vec<CsLineRange>>,
}

#[derive(Debug, Clone, Serialize)]
struct CsRequest {
    folder: String,
    files: Vec<CsFileReq>,
    mode: &'static str,
    check: bool,
    format: bool,
    whole_file: bool,
    remove_ids: Vec<String>,
    auto_remove_changed: bool,
    rust_target_dir: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct CsFormattedFile {
    path: String,
    text: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct CsAutoEditFile {
    path: String,
    file_fingerprint: String,
    before_text: String,
    after_text: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct CsResponse {
    #[serde(default)]
    formatted_files: Vec<CsFormattedFile>,
    #[serde(default)]
    auto_edits: Vec<CsAutoEditFile>,
    #[serde(default)]
    findings: Vec<CsFinding>,
    #[serde(default)]
    syntax_errors: Vec<CsFinding>,
    #[serde(default)]
    rust_warnings: Vec<CsFinding>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct CodeSweepSummary {
    pub project_folder: PathBuf,
    pub formatted_count: usize,
    pub findings: Vec<CsFinding>,
    /// Maps relative path -> `(before_text, after_fingerprint)` for safe 1-click Undo.
    pub undo_snapshots: HashMap<String, (String, String)>,
    pub list_open: bool,
    pub notice: Option<SharedString>,
}

const MAX_CODESWEEP_FILE_BYTES: u64 = 1_048_576;

fn is_codesweep_file(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "js" | "mjs"
            | "cjs"
            | "jsx"
            | "ts"
            | "mts"
            | "cts"
            | "tsx"
            | "py"
            | "rs"
            | "json"
            | "jsonc"
            | "toml"
            | "kt"
            | "kts"
            | "sh"
            | "bash"
            | "zsh"
            | "yml"
            | "yaml"
            | "xml"
            | "cpp"
            | "cc"
            | "cxx"
            | "c"
            | "h"
            | "hpp"
            | "css"
            | "html"
            | "htm"
    )
}

fn within_codesweep_size_limit(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= MAX_CODESWEEP_FILE_BYTES)
}

fn select_agent_findings(
    findings: &[CsFinding],
    changed_lines: &HashMap<String, Vec<CsLineRange>>,
    allow_writes: bool,
) -> Vec<CsFinding> {
    if !allow_writes {
        return Vec::new();
    }
    findings
        .iter()
        .filter(|f| {
            f.action == CsAction::Agent
                && changed_lines
                    .get(&f.file)
                    .is_some_and(|ranges| ranges.iter().any(|r| r.start <= f.line && f.line <= r.end))
        })
        .cloned()
        .collect()
}

fn cs_fingerprint(bytes: &[u8]) -> String {
    const OFFSET: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;
    let mut hash = OFFSET;
    for &b in bytes {
        hash ^= u128::from(b);
        hash = hash.wrapping_mul(PRIME);
    }
    format!("{hash:032x}")
}

fn only_whitespace_changed(before: &str, after: &str) -> bool {
    before
        .chars()
        .filter(|c| !c.is_whitespace())
        .eq(after.chars().filter(|c| !c.is_whitespace()))
}

fn is_readonly_path(path: &Path, readonly_roots: &[PathBuf]) -> bool {
    let canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    readonly_roots.iter().any(|root| {
        let r = std::fs::canonicalize(root).unwrap_or_else(|_| root.clone());
        canon.starts_with(&r)
    })
}

struct DirtyRepoFile {
    proj_rel: String,
    repo_rel: String,
    full_path: PathBuf,
}

fn git_top_level(folder: &Path) -> Option<PathBuf> {
    let out = Command::new("git")
        .args(["--no-optional-locks", "rev-parse", "--show-toplevel"])
        .current_dir(folder)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?;
    let trimmed = text.trim_end_matches(['\r', '\n']);
    (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
}

fn dirty_files_in_repo(project_folder: &Path) -> Option<(PathBuf, Vec<DirtyRepoFile>)> {
    let repo_top = git_top_level(project_folder)?;
    let out = Command::new("git")
        .args(["--no-optional-locks", "status", "--porcelain", "-z", "-uall"])
        .current_dir(&repo_top)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let canon_proj =
        std::fs::canonicalize(project_folder).unwrap_or_else(|_| project_folder.to_path_buf());
    let mut files = Vec::new();
    let mut entries = out.stdout.split(|&b| b == 0);
    while let Some(entry) = entries.next() {
        if entry.len() < 4 || entry[2] != b' ' {
            continue;
        }
        let x = entry[0];
        let y = entry[1];
        let Ok(raw_path) = std::str::from_utf8(&entry[3..]) else {
            continue;
        };
        if matches!(x, b'R' | b'C') || matches!(y, b'R' | b'C') {
            // Skip original path token in NUL-delimited rename/copy entry.
            let _ = entries.next();
        }
        if raw_path.is_empty() {
            continue;
        }
        let full = repo_top.join(raw_path);
        if !full.is_file() {
            continue;
        }
        let canon_full = std::fs::canonicalize(&full).unwrap_or(full);
        if let Ok(rel) = canon_full.strip_prefix(&canon_proj) {
            files.push(DirtyRepoFile {
                proj_rel: rel.to_string_lossy().replace('\\', "/"),
                repo_rel: raw_path.replace('\\', "/"),
                full_path: canon_full,
            });
        }
    }
    Some((repo_top, files))
}

fn git_show_head(repo_top: &Path, repo_rel: &str) -> Option<String> {
    let spec = format!("HEAD:{repo_rel}");
    let out = Command::new("git")
        .args(["--no-optional-locks", "show", &spec])
        .current_dir(repo_top)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}

/// Captures uncommitted file contents inside `project_folder` before an answer starts.
pub(super) fn snapshot_uncommitted_files(project_folder: &Path) -> Option<HashMap<String, String>> {
    let (_, dirty) = dirty_files_in_repo(project_folder)?;
    let mut snap = HashMap::new();
    for f in dirty {
        if !is_codesweep_file(&f.full_path) || !within_codesweep_size_limit(&f.full_path) {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(&f.full_path) {
            snap.insert(f.proj_rel, text);
        }
    }
    Some(snap)
}

/// Computes exact 1-based line ranges in `after` that were added or modified compared to `before`.
/// Trims common prefix/suffix and runs Myers diff so untouched owner lines are never included.
fn compute_changed_lines(before: &str, after: &str) -> Vec<CsLineRange> {
    let b_lines: Vec<&str> = before.lines().collect();
    let a_lines: Vec<&str> = after.lines().collect();
    if a_lines.is_empty() {
        return Vec::new();
    }
    let mut prefix = 0usize;
    let min_len = b_lines.len().min(a_lines.len());
    while prefix < min_len && b_lines[prefix] == a_lines[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    let max_suffix = min_len - prefix;
    while suffix < max_suffix
        && b_lines[b_lines.len() - 1 - suffix] == a_lines[a_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let b_mid = &b_lines[prefix..b_lines.len() - suffix];
    let a_mid = &a_lines[prefix..a_lines.len() - suffix];
    if a_mid.is_empty() {
        return Vec::new();
    }
    if b_mid.is_empty() {
        return vec![CsLineRange {
            start: prefix + 1,
            end: a_lines.len() - suffix,
        }];
    }
    let changed_indices = myers_inserted_after_indices(b_mid, a_mid).unwrap_or_else(|| {
        (0..a_mid.len()).collect()
    });
    coalesce_line_ranges(prefix, &changed_indices)
}

/// Runs Myers shortest-edit-script diff and returns 0-based indices into `a` that are not matched
/// by an equality diagonal. Returns `None` if edit distance exceeds `MAX_D`.
fn myers_inserted_after_indices(b: &[&str], a: &[&str]) -> Option<Vec<usize>> {
    const MAX_D: usize = 1500;
    let n = b.len() as isize;
    let m = a.len() as isize;
    let max = (n + m) as usize;
    let limit = max.min(MAX_D);
    let offset = limit as isize;
    let mut v = vec![0isize; 2 * limit + 1];
    let mut trace: Vec<Vec<isize>> = Vec::new();

    for d in 0..=limit {
        let di = d as isize;
        for k in (-di..=di).step_by(2) {
            let idx = (k + offset) as usize;
            let mut x = if k == -di || (k != di && v[idx - 1] < v[idx + 1]) {
                v[idx + 1]
            } else {
                v[idx - 1] + 1
            };
            let mut y = x - k;
            while x < n && y < m && b[x as usize] == a[y as usize] {
                x += 1;
                y += 1;
            }
            v[idx] = x;
            if x >= n && y >= m {
                trace.push(v);
                // Backtrack to collect inserted `y` positions in `a`.
                let mut inserted = Vec::new();
                let mut cx = n;
                let mut cy = m;
                for step in (0..=d).rev() {
                    let prev_v = if step == 0 {
                        None
                    } else {
                        Some(&trace[step - 1])
                    };
                    let ck = cx - cy;
                    let step_i = step as isize;
                    if let Some(pv) = prev_v {
                        let k_idx = (ck + offset) as usize;
                        let prev_k = if ck == -step_i || (ck != step_i && pv[k_idx - 1] < pv[k_idx + 1]) {
                            ck + 1
                        } else {
                            ck - 1
                        };
                        let prev_x = pv[(prev_k + offset) as usize];
                        let prev_y = prev_x - prev_k;
                        while cx > prev_x && cy > prev_y {
                            cx -= 1;
                            cy -= 1;
                        }
                        if cy > prev_y {
                            inserted.push(prev_y as usize);
                        }
                        cx = prev_x;
                        cy = prev_y;
                    } else {
                        while cx > 0 && cy > 0 {
                            cx -= 1;
                            cy -= 1;
                        }
                    }
                }
                inserted.sort_unstable();
                return Some(inserted);
            }
        }
        trace.push(v.clone());
    }
    None
}

fn coalesce_line_ranges(prefix: usize, zero_based_indices: &[usize]) -> Vec<CsLineRange> {
    let mut ranges: Vec<CsLineRange> = Vec::new();
    for &i in zero_based_indices {
        let line_no = prefix + i + 1;
        if let Some(last) = ranges.last_mut()
            && line_no == last.end + 1
        {
            last.end = line_no;
            continue;
        }
        ranges.push(CsLineRange {
            start: line_no,
            end: line_no,
        });
    }
    ranges
}

#[cfg(test)]
fn build_post_answer_requests(
    project_folder: &Path,
    snapshot: &HashMap<String, String>,
    readonly_roots: &[PathBuf],
) -> Vec<CsFileReq> {
    build_post_answer_requests_with_before(project_folder, snapshot, readonly_roots).0
}

fn build_post_answer_requests_with_before(
    project_folder: &Path,
    snapshot: &HashMap<String, String>,
    readonly_roots: &[PathBuf],
) -> (Vec<CsFileReq>, HashMap<String, Option<String>>) {
    let Some((repo_top, dirty)) = dirty_files_in_repo(project_folder) else {
        return (Vec::new(), HashMap::new());
    };
    let mut reqs = Vec::new();
    let mut before_texts = HashMap::new();
    for f in dirty {
        if is_readonly_path(&f.full_path, readonly_roots)
            || !is_codesweep_file(&f.full_path)
            || !within_codesweep_size_limit(&f.full_path)
        {
            continue;
        }
        let Ok(after_text) = std::fs::read_to_string(&f.full_path) else {
            continue;
        };
        let (ranges, before_entry) = if let Some(before_text) = snapshot.get(&f.proj_rel) {
            if &after_text == before_text {
                continue;
            }
            (compute_changed_lines(before_text, &after_text), Some(before_text.clone()))
        } else if let Some(head_text) = git_show_head(&repo_top, &f.repo_rel) {
            if head_text == after_text {
                continue;
            }
            let ranges = compute_changed_lines(&head_text, &after_text);
            (ranges, Some(head_text))
        } else {
            let line_count = after_text.lines().count();
            if line_count == 0 {
                continue;
            }
            (
                vec![CsLineRange {
                    start: 1,
                    end: line_count,
                }],
                None,
            )
        };
        if ranges.is_empty() {
            continue;
        }
        before_texts.insert(f.proj_rel.clone(), before_entry);
        reqs.push(CsFileReq {
            path: f.proj_rel,
            changed_lines: Some(ranges),
        });
    }
    (reqs, before_texts)
}

fn run_codesweep_process(
    exe: &Path,
    req: &CsRequest,
    timeout: Duration,
    cancel: &Arc<AtomicBool>,
) -> Result<CsResponse, String> {
    let payload = serde_json::to_vec(req).map_err(|e| e.to_string())?;
    let mut child = Command::new(exe)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(&payload);
    }
    let stdout = child.stdout.take();
    let out_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = stdout {
            let _ = r.read_to_end(&mut buf);
        }
        buf
    });
    let start = Instant::now();
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("stopped".into());
        }
        if start.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err("timeout".into());
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                let bytes = out_handle.join().unwrap_or_default();
                if !status.success() {
                    return Err(format!("exited with {status}"));
                }
                return serde_json::from_slice(&bytes).map_err(|e| e.to_string());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e.to_string());
            }
        }
    }
}

fn apply_safe_response(
    folder: &Path,
    resp: &CsResponse,
    readonly_roots: &[PathBuf],
    before_hashes: &HashMap<String, String>,
    allow_writes: bool,
) -> (usize, HashMap<String, (String, String)>) {
    if !allow_writes {
        return (0, HashMap::new());
    }
    let mut formatted_count = 0usize;
    let mut undo = HashMap::new();

    for edit in &resp.auto_edits {
        let full = folder.join(&edit.path);
        if is_readonly_path(&full, readonly_roots) {
            continue;
        }
        let Ok(disk_bytes) = std::fs::read(&full) else { continue };
        if cs_fingerprint(&disk_bytes) != edit.file_fingerprint {
            continue;
        }
        let after_bytes = edit.after_text.as_bytes();
        if std::fs::write(&full, after_bytes).is_ok() {
            let after_fp = cs_fingerprint(after_bytes);
            undo.entry(edit.path.clone())
                .or_insert_with(|| (edit.before_text.clone(), after_fp));
            formatted_count += 1;
        }
    }

    for fmt in &resp.formatted_files {
        let full = folder.join(&fmt.path);
        if is_readonly_path(&full, readonly_roots) {
            continue;
        }
        let Ok(disk_bytes) = std::fs::read(&full) else { continue };
        if let Some(expected) = before_hashes.get(&fmt.path)
            && cs_fingerprint(&disk_bytes) != *expected
        {
            continue;
        }
        let Ok(current) = String::from_utf8(disk_bytes) else { continue };
        if current == fmt.text || !only_whitespace_changed(&current, &fmt.text) {
            continue;
        }
        let after_bytes = fmt.text.as_bytes();
        if std::fs::write(&full, after_bytes).is_ok() {
            let after_fp = cs_fingerprint(after_bytes);
            undo.entry(fmt.path.clone()).or_insert((current, after_fp));
            formatted_count += 1;
        }
    }

    (formatted_count, undo)
}

impl Shell {
    pub(super) fn codesweep_ready(&self) -> bool {
        self.settings.codesweep.on
            && self
                .data_folder()
                .and_then(|d| crate::extensions::codesweep_program_path(&d))
                .is_some()
    }

    fn codesweep_exe(&self) -> Option<PathBuf> {
        if !self.settings.codesweep.on {
            return None;
        }
        self.data_folder()
            .and_then(|d| crate::extensions::codesweep_program_path(&d))
    }

    fn project_readonly_roots(&self, project_id: &ProjectId) -> Vec<PathBuf> {
        let Some(file) = self.group_files.get(&project_id.0) else {
            return Vec::new();
        };
        file.context
            .items
            .iter()
            .filter_map(|i| match i {
                ks_code_core::projects_store::ContextItem::Folder { path, writable: false } => {
                    Some(PathBuf::from(path))
                }
                _ => None,
            })
            .collect()
    }

    /// Runs `karya-codesweep` after a finished answer (never creates the Rust build cache).
    pub(super) fn run_codesweep_after_answer(&mut self, thread: &ThreadId, cx: &mut Context<Self>) {
        if !self.settings.codesweep.check && !self.settings.codesweep.format {
            return;
        }
        let Some(exe) = self.codesweep_exe() else { return };
        let Some(project_id) = self.ledger.thread(thread).ok().flatten().map(|t| t.project) else {
            return;
        };
        let Some(folder) = self.project_folder_of(&project_id) else {
            return;
        };
        let Some(data) = self.data_folder() else { return };
        crate::extensions::prune_stale_codesweep_caches(&data, 14);
        let readonly_roots = self.project_readonly_roots(&project_id);
        let rust_target = crate::extensions::codesweep_cargo_cache_dir(&data, &folder);
        let rust_exists = rust_target.exists();
        let req_check = self.settings.codesweep.check;
        let req_format = self.settings.codesweep.format;
        let tid = thread.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        self.codesweep_runs.push(Arc::clone(&cancel));
        let ended = Arc::clone(&cancel);
        let snapshot = self.pre_answer_snapshots.remove(thread.as_str());
        let folder_bg = folder.clone();
        let bg = cx.background_executor().spawn(async move {
            let (files, allow_writes, before_texts) = if let Some(ref snap) = snapshot {
                let (reqs, before_texts) =
                    build_post_answer_requests_with_before(&folder_bg, snap, &readonly_roots);
                (reqs, true, before_texts)
            } else {
                // Without a pre-answer snapshot, run check-only and never auto-edit or format.
                let check_only = dirty_files_in_repo(&folder_bg)
                    .map(|(_, dirty)| {
                        dirty
                            .into_iter()
                            .filter(|f| {
                                !is_readonly_path(&f.full_path, &readonly_roots)
                                    && is_codesweep_file(&f.full_path)
                                    && within_codesweep_size_limit(&f.full_path)
                            })
                            .map(|f| CsFileReq {
                                path: f.proj_rel,
                                changed_lines: None,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                (check_only, false, HashMap::new())
            };
            if files.is_empty() {
                return None;
            }
            let changed_lines_map: HashMap<String, Vec<CsLineRange>> = if allow_writes {
                files
                    .iter()
                    .filter_map(|f| Some((f.path.clone(), f.changed_lines.clone()?)))
                    .collect()
            } else {
                HashMap::new()
            };
            let mut before_hashes = HashMap::new();
            for f in &files {
                let full = folder_bg.join(&f.path);
                if !is_codesweep_file(&full) || !within_codesweep_size_limit(&full) {
                    continue;
                }
                if let Ok(bytes) = std::fs::read(&full) {
                    before_hashes.insert(f.path.clone(), cs_fingerprint(&bytes));
                }
            }
            let req = CsRequest {
                folder: folder_bg.to_string_lossy().into_owned(),
                files,
                mode: "changed",
                check: req_check,
                format: allow_writes && req_format,
                whole_file: false,
                remove_ids: Vec::new(),
                auto_remove_changed: allow_writes && req_check,
                rust_target_dir: rust_exists.then(|| rust_target.to_string_lossy().into_owned()),
            };
            let timeout = if rust_exists {
                Duration::from_secs(120)
            } else {
                Duration::from_secs(10)
            };
            let res = run_codesweep_process(&exe, &req, timeout, &cancel);
            Some((
                res,
                readonly_roots,
                before_hashes,
                allow_writes,
                changed_lines_map,
                before_texts,
            ))
        });

        cx.spawn(async move |this, cx| {
            let done = bg.await;
            let _ = this.update(cx, |this, cx| {
                this.codesweep_runs.retain(|run| !Arc::ptr_eq(run, &ended));
                let Some((
                    res,
                    readonly_roots,
                    before_hashes,
                    allow_writes,
                    mut changed_lines_map,
                    before_texts,
                )) = done
                else {
                    return;
                };
                match res {
                    Ok(resp) => {
                        let (formatted_count, undo_snapshots) = apply_safe_response(
                            &folder,
                            &resp,
                            &readonly_roots,
                            &before_hashes,
                            allow_writes,
                        );
                        if allow_writes {
                            for rel in undo_snapshots.keys() {
                                let Ok(post_text) = std::fs::read_to_string(folder.join(rel))
                                else {
                                    continue;
                                };
                                let ranges = match before_texts.get(rel) {
                                    Some(Some(before_text)) => {
                                        compute_changed_lines(before_text, &post_text)
                                    }
                                    Some(None) => {
                                        let line_count = post_text.lines().count();
                                        if line_count == 0 {
                                            Vec::new()
                                        } else {
                                            vec![CsLineRange {
                                                start: 1,
                                                end: line_count,
                                            }]
                                        }
                                    }
                                    None => continue,
                                };
                                if ranges.is_empty() {
                                    changed_lines_map.remove(rel);
                                } else {
                                    changed_lines_map.insert(rel.clone(), ranges);
                                }
                            }
                        }
                        let mut all_findings = resp.findings;
                        for se in resp.syntax_errors {
                            if !all_findings.iter().any(|f| f.id == se.id) {
                                all_findings.push(se);
                            }
                        }
                        all_findings.extend(resp.rust_warnings);
                        let agent_items =
                            select_agent_findings(&all_findings, &changed_lines_map, allow_writes);
                        let summary = CodeSweepSummary {
                            project_folder: folder.clone(),
                            formatted_count,
                            findings: all_findings,
                            undo_snapshots,
                            list_open: false,
                            notice: None,
                        };
                        let send_once = !agent_items.is_empty()
                            && this.codesweep_sent_threads.insert(tid.0.clone());
                        this.codesweep_results.insert(tid.0.clone(), summary);
                        if send_once
                            && let Some(model) = this
                                .ledger
                                .thread(&tid)
                                .ok()
                                .flatten()
                                .and_then(|t| t.model)
                                .or_else(|| this.default_model())
                            && !this.running.contains_key(tid.as_str())
                        {
                            let mut msg = String::from(
                                "Karya CodeSweep found these items to look at. Fix them once (if unused code was meant to be called, connect it; otherwise remove it):\n",
                            );
                            for f in agent_items.iter().take(20) {
                                msg.push_str(&format!("- {}:{} — {}\n", f.file, f.line, f.message));
                            }
                            let mode = this.modes.get(tid.as_str()).copied().unwrap_or_default();
                            let _ = this.begin_on(&tid, &msg, &model, mode, cx);
                        }
                        cx.notify();
                    }
                    Err(e) if e == "timeout" => {
                        let msg = this.language().t("codesweep.timeout");
                        this.codesweep_results.insert(
                            tid.0.clone(),
                            CodeSweepSummary {
                                project_folder: folder,
                                notice: Some(msg),
                                ..Default::default()
                            },
                        );
                        cx.notify();
                    }
                    Err(_) => {}
                }
            });
        })
        .detach();
    }

    /// Runs `"Check the whole project"` (`Spec 30 §2 & §5`: only this creates the isolated Rust build cache).
    pub(super) fn check_whole_project_codesweep(&mut self, project_id: &ProjectId, cx: &mut Context<Self>) {
        let Some(exe) = self.codesweep_exe() else { return };
        let Some(folder) = self.project_folder_of(project_id) else { return };
        let Some(data) = self.data_folder() else { return };
        let Some(tid) = self
            .open
            .as_ref()
            .filter(|t| &t.project == project_id)
            .map(|t| t.id.clone())
            .or_else(|| {
                self.projects
                    .iter()
                    .find(|(p, _)| &p.id == project_id)
                    .and_then(|(_, ts)| ts.first().map(|t| t.id.clone()))
            })
        else {
            return;
        };
        let rust_target = crate::extensions::codesweep_cargo_cache_dir(&data, &folder);
        let will_create_cache = folder.join("Cargo.toml").is_file() && !rust_target.exists();
        if will_create_cache {
            self.codesweep_results.insert(
                tid.0.clone(),
                CodeSweepSummary {
                    project_folder: folder.clone(),
                    list_open: true,
                    notice: Some(self.language().t("codesweep.cache_notice")),
                    ..Default::default()
                },
            );
            cx.notify();
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.codesweep_runs.push(Arc::clone(&cancel));
        let ended = Arc::clone(&cancel);
        let folder_bg = folder.clone();
        let bg = cx.background_executor().spawn(async move {
            let req = CsRequest {
                folder: folder_bg.to_string_lossy().into_owned(),
                files: Vec::new(),
                mode: "whole_project",
                check: true,
                format: false,
                whole_file: false,
                remove_ids: Vec::new(),
                auto_remove_changed: false,
                rust_target_dir: folder_bg
                    .join("Cargo.toml")
                    .is_file()
                    .then(|| rust_target.to_string_lossy().into_owned()),
            };
            run_codesweep_process(&exe, &req, Duration::from_secs(120), &cancel)
        });
        cx.spawn(async move |this, cx| {
            let res = bg.await;
            let _ = this.update(cx, |this, cx| {
                this.codesweep_runs.retain(|run| !Arc::ptr_eq(run, &ended));
                match res {
                    Ok(resp) => {
                        let mut all = resp.findings;
                        for se in resp.syntax_errors {
                            if !all.iter().any(|f| f.id == se.id) {
                                all.push(se);
                            }
                        }
                        all.extend(resp.rust_warnings);
                        let notice = all
                            .is_empty()
                            .then(|| this.language().t("codesweep.nothing_found"));
                        this.codesweep_results.insert(
                            tid.0.clone(),
                            CodeSweepSummary {
                                project_folder: folder,
                                formatted_count: 0,
                                findings: all,
                                undo_snapshots: HashMap::new(),
                                list_open: true,
                                notice,
                            },
                        );
                    }
                    Err(e) if e == "timeout" => {
                        let msg = this.language().t("codesweep.timeout");
                        this.codesweep_results.insert(
                            tid.0.clone(),
                            CodeSweepSummary {
                                project_folder: folder,
                                list_open: true,
                                notice: Some(msg),
                                ..Default::default()
                            },
                        );
                    }
                    Err(e) => {
                        this.error = Some(e.into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Removes one or more CodeSweep findings by explicit click (`Remove` / `Remove all`).
    pub(super) fn remove_codesweep_ids(&mut self, thread_key: String, ids: Vec<String>, cx: &mut Context<Self>) {
        if ids.is_empty() {
            return;
        }
        let Some(exe) = self.codesweep_exe() else { return };
        let Some(summary) = self.codesweep_results.get(&thread_key).cloned() else { return };
        let folder = summary.project_folder.clone();
        let pid = self.open.as_ref().map(|t| t.project.clone());
        let readonly_roots = pid
            .as_ref()
            .map(|p| self.project_readonly_roots(p))
            .unwrap_or_default();
        let files: Vec<CsFileReq> = summary
            .findings
            .iter()
            .filter(|f| ids.contains(&f.id))
            .map(|f| CsFileReq {
                path: f.file.clone(),
                changed_lines: None,
            })
            .collect();
        let cancel = Arc::new(AtomicBool::new(false));
        let folder_bg = folder.clone();
        let bg = cx.background_executor().spawn(async move {
            let req = CsRequest {
                folder: folder_bg.to_string_lossy().into_owned(),
                files,
                mode: "whole_project",
                check: true,
                format: false,
                whole_file: false,
                remove_ids: ids,
                auto_remove_changed: false,
                rust_target_dir: None,
            };
            let res = run_codesweep_process(&exe, &req, Duration::from_secs(10), &cancel);
            (res, readonly_roots)
        });
        cx.spawn(async move |this, cx| {
            let (res, readonly_roots) = bg.await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(resp) = res {
                    let (count, undo) =
                        apply_safe_response(&folder, &resp, &readonly_roots, &HashMap::new(), true);
                    if let Some(entry) = this.codesweep_results.get_mut(&thread_key) {
                        entry.formatted_count += count;
                        for (k, v) in undo {
                            entry
                                .undo_snapshots
                                .entry(k)
                                .and_modify(|existing| existing.1 = v.1.clone())
                                .or_insert(v);
                        }
                        entry.findings = resp.findings;
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// One-click Undo of formatting/auto-removals from the latest CodeSweep run on `thread_key`.
    /// Restores only files whose current disk bytes still match the fingerprint written by CodeSweep;
    /// leaves user-modified files untouched and displays a localized notice.
    pub(super) fn undo_codesweep(&mut self, thread_key: &str, cx: &mut Context<Self>) {
        let skipped_msg = self.language().t("codesweep.undo_skipped");
        let Some(summary) = self.codesweep_results.get_mut(thread_key) else { return };
        let mut restored = 0usize;
        let mut skipped = 0usize;
        for (rel, (before, after_fp)) in std::mem::take(&mut summary.undo_snapshots) {
            let full = summary.project_folder.join(&rel);
            let Ok(disk_bytes) = std::fs::read(&full) else {
                skipped += 1;
                continue;
            };
            if cs_fingerprint(&disk_bytes) != after_fp {
                skipped += 1;
                continue;
            }
            if std::fs::write(&full, before.as_bytes()).is_ok() {
                restored += 1;
            } else {
                skipped += 1;
            }
        }
        summary.formatted_count = summary.formatted_count.saturating_sub(restored);
        if skipped > 0 {
            summary.notice = Some(skipped_msg);
        }
        cx.notify();
    }

    /// Formats the whole currently previewed file (`Files` view `"Format whole file"` button).
    pub(super) fn format_whole_preview_file(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let Some(exe) = self.codesweep_exe() else { return };
        let Some(open_tid) = self.open.as_ref().map(|t| t.id.clone()) else { return };
        let Some(project_id) = self.open.as_ref().map(|t| t.project.clone()) else { return };
        let Some(folder) = self.project_folder_of(&project_id) else { return };
        let readonly_roots = self.project_readonly_roots(&project_id);
        let full = folder.join(rel_path);
        if is_readonly_path(&full, &readonly_roots) {
            self.error = Some(self.language().t("files.format_readonly"));
            cx.notify();
            return;
        }
        let Ok(disk_bytes) = std::fs::read(&full) else { return };
        let before_hash = cs_fingerprint(&disk_bytes);
        let rel = rel_path.to_owned();
        let cancel = Arc::new(AtomicBool::new(false));
        let folder_bg = folder.clone();
        let bg = cx.background_executor().spawn(async move {
            let mut hashes = HashMap::new();
            hashes.insert(rel.clone(), before_hash);
            let req = CsRequest {
                folder: folder_bg.to_string_lossy().into_owned(),
                files: vec![CsFileReq {
                    path: rel,
                    changed_lines: None,
                }],
                mode: "changed",
                check: false,
                format: true,
                whole_file: true,
                remove_ids: Vec::new(),
                auto_remove_changed: false,
                rust_target_dir: None,
            };
            let res = run_codesweep_process(&exe, &req, Duration::from_secs(10), &cancel);
            (res, hashes, readonly_roots)
        });
        cx.spawn(async move |this, cx| {
            let (res, hashes, readonly_roots) = bg.await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(resp) = res {
                    let (count, undo) =
                        apply_safe_response(&folder, &resp, &readonly_roots, &hashes, true);
                    if count > 0 {
                        this.codesweep_results.insert(
                            open_tid.0.clone(),
                            CodeSweepSummary {
                                project_folder: folder,
                                formatted_count: count,
                                undo_snapshots: undo,
                                notice: Some(this.language().t("files.format_done")),
                                ..Default::default()
                            },
                        );
                        this.refresh_files(cx);
                    } else {
                        this.codesweep_results.insert(
                            open_tid.0.clone(),
                            CodeSweepSummary {
                                project_folder: folder,
                                notice: Some(this.language().t("files.format_unchanged")),
                                ..Default::default()
                            },
                        );
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Renders the 1-line CodeSweep summary bar + expandable clickable findings list (`Spec 30 §2`).
    pub(super) fn codesweep_banner(&self, l: Language, c: Colors, cx: &Context<Self>) -> Option<AnyElement> {
        let tid = self.open.as_ref()?.id.0.clone();
        let summary = self.codesweep_results.get(&tid)?;
        let count_findings = summary.findings.len();
        if summary.formatted_count == 0 && count_findings == 0 && summary.notice.is_none() {
            return None;
        }
        let key = if summary.formatted_count == 1 {
            "codesweep.summary_one"
        } else {
            "codesweep.summary"
        };
        let line: SharedString = l
            .t(key)
            .replace("{formatted}", &summary.formatted_count.to_string())
            .replace("{findings}", &count_findings.to_string())
            .into();
        let tid_toggle = tid.clone();
        let tid_undo = tid.clone();
        let tid_all = tid.clone();
        let has_undo = !summary.undo_snapshots.is_empty();
        let removable_ids: Vec<String> = summary
            .findings
            .iter()
            .filter(|f| matches!(f.action, CsAction::Remove | CsAction::Change))
            .map(|f| f.id.clone())
            .collect();
        let open_list = summary.list_open;

        Some(
            div()
                .id("codesweep-banner")
                .flex()
                .flex_col()
                .gap_1()
                .px_4()
                .py_1p5()
                .border_t_1()
                .border_color(c.hairline)
                .bg(c.surface)
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1().min_w_0().text_size(px(12.5)).text_color(c.subtle).child(line))
                        .when_some(summary.notice.clone(), |d, n| {
                            d.child(div().text_size(px(12.)).text_color(c.warning).child(n))
                        })
                        .when(has_undo, |d| {
                            d.child(
                                button("codesweep-undo", l.t("codesweep.undo"), c)
                                    .text_size(px(12.))
                                    .border_color(c.border)
                                    .on_click(cx.listener(move |this, _, _, cx| this.undo_codesweep(&tid_undo, cx))),
                            )
                        })
                        .when(count_findings > 0, |d| {
                            d.child(
                                button(
                                    "codesweep-toggle",
                                    l.t(if open_list { "codesweep.close_list" } else { "codesweep.open_list" }),
                                    c,
                                )
                                .text_size(px(12.))
                                .border_color(c.border)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(s) = this.codesweep_results.get_mut(&tid_toggle) {
                                        s.list_open = !s.list_open;
                                        cx.notify();
                                    }
                                })),
                            )
                        })
                        .when(open_list && !removable_ids.is_empty(), |d| {
                            d.child(
                                button("codesweep-remove-all", l.t("codesweep.remove_all"), c)
                                    .text_size(px(12.))
                                    .border_color(c.border)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.remove_codesweep_ids(tid_all.clone(), removable_ids.clone(), cx);
                                    })),
                            )
                        }),
                )
                .when(open_list && count_findings > 0, |d| {
                    let mut list_div = div()
                        .id("codesweep-findings-list")
                        .flex()
                        .flex_col()
                        .gap_1()
                        .max_h(px(180.))
                        .overflow_y_scroll();
                    for (i, f) in summary.findings.iter().enumerate() {
                        let f_path = f.file.clone();
                        let label = format!("{}:{} — {}", f.file, f.line, f.message);
                        let is_removable = matches!(f.action, CsAction::Remove | CsAction::Change);
                        let fid = f.id.clone();
                        let tid_one = tid.clone();
                        list_div = list_div.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    button(("cs-row", i), label.into(), c)
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(12.))
                                        .border_color(c.hairline)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.look_at_file(&f_path, cx);
                                        })),
                                )
                                .when(is_removable, |rd| {
                                    rd.child(
                                        button(("cs-rm", i), l.t("codesweep.remove"), c)
                                            .text_size(px(12.))
                                            .border_color(c.border)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.remove_codesweep_ids(tid_one.clone(), vec![fid.clone()], cx);
                                            })),
                                    )
                                }),
                        );
                    }
                    d.child(list_div)
                })
                .into_any_element(),
        )
    }

    // ---- Agni Forge pop-up wiring (`Spec 30 §6` + `10:33` + `10:36`) ----

    /// Checks whether to show the Agni Forge pop-up for `trigger`.
    /// Non-blocking: only opens the pop-up if Agni Forge is missing, choice is `Unset`,
    /// AND the newest `kslabs-apps/agni-forge` release is `>= 0.8.0` (else silently uses default terminal).
    pub(super) fn maybe_prompt_agni_forge(
        &mut self,
        trigger: crate::agni_popup_view::AgniTrigger,
        cx: &mut Context<Self>,
    ) {
        if self.agni_popup.is_some() || self.agni_check_in_flight {
            return;
        }
        if !crate::agni_popup_view::should_prompt_agni_forge(
            trigger,
            crate::agni_popup_view::is_agni_forge_installed(),
            self.settings.agni_terminal_choice,
        ) {
            return;
        }
        self.agni_check_in_flight = true;
        let bg = cx.background_executor().spawn(async move {
            let platform = ks_utility::app_update::Platform::current()?;
            let net = crate::updates::Curl::new();
            let rel = crate::agni_popup_view::find_latest_agni_release(&net, platform).ok()?;
            crate::agni_popup_view::agni_release_supports_command(&rel).then_some(rel)
        });
        cx.spawn(async move |this, cx| {
            let eligible = bg.await;
            let _ = this.update(cx, |this, cx| {
                this.agni_check_in_flight = false;
                if eligible.is_none() || this.agni_popup.is_some() {
                    return;
                }
                if !crate::agni_popup_view::should_prompt_agni_forge(
                    trigger,
                    crate::agni_popup_view::is_agni_forge_installed(),
                    this.settings.agni_terminal_choice,
                ) {
                    return;
                }
                let lang = this.language();
                let default_label = crate::agni_popup_view::current_default_terminal_label();
                let view = cx.new(|cx| {
                    crate::agni_popup_view::AgniPopupView::new(this.settings.theme.is_dark(false), lang, default_label, cx)
                });
                let sub = cx.subscribe(&view, |this, _, event: &crate::agni_popup_view::AgniPopupEvent, cx| {
                    match event {
                        crate::agni_popup_view::AgniPopupEvent::Install => {
                            this.settings.agni_terminal_choice = crate::settings::AgniTerminalChoice::InstallRequested;
                            this.save_settings();
                            this.start_agni_install(cx);
                        }
                        crate::agni_popup_view::AgniPopupEvent::UseDefault
                        | crate::agni_popup_view::AgniPopupEvent::Dismiss => {
                            this.settings.agni_terminal_choice = crate::settings::AgniTerminalChoice::UseDefault;
                            this.save_settings();
                            this.agni_popup = None;
                            cx.notify();
                        }
                    }
                });
                this._subscriptions.push(sub);
                this.agni_popup = Some(view);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn start_agni_install(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = &self.agni_popup {
            view.update(cx, |v, cx| v.set_installing(true, cx));
        }
        let progress = crate::updates::Progress::default();
        let bg = cx.background_executor().spawn(async move {
            crate::agni_popup_view::fetch_and_open_agni_installer(&progress)
        });
        cx.spawn(async move |this, cx| {
            let res = bg.await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(_) => {
                        this.agni_popup = None;
                        this.agni_install_status = Some(this.language().t("agni.settings.installed"));
                    }
                    Err(err) => {
                        let msg = err.localized(this.language());
                        this.agni_install_status = Some(msg.clone());
                        if let Some(view) = &this.agni_popup {
                            view.update(cx, |v, cx| v.set_error(Some(msg.to_string()), cx));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let st = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .status()
            .expect("git command");
        assert!(st.success(), "git {args:?} failed");
    }

    #[test]
    fn post_answer_diff_keeps_owner_lines_and_handles_subfolder_with_hindi_name() {
        let root = std::env::temp_dir().join(format!("ks-codesweep-glue-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let sub = root.join("subproj");
        std::fs::create_dir_all(&sub).unwrap();
        git(&root, &["init"]);

        let file_name = "फ़ाइल.js";
        let file_path = sub.join(file_name);
        let initial = "const kept = 1;\nconsole.log(kept);\n";
        std::fs::write(&file_path, initial).unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-m", "init"]);

        // Owner has an uncommitted unused line before the answer starts.
        let owner_dirty = "const ownerUnused = 10;\nconst kept = 1;\nconsole.log(kept);\n";
        std::fs::write(&file_path, owner_dirty).unwrap();

        let snap = snapshot_uncommitted_files(&sub).expect("snapshot should succeed in subfolder");
        assert!(snap.contains_key(file_name), "Hindi filename must be preserved without quoting: {snap:?}");

        // Answer adds its own unused line below line 3.
        let after_answer =
            "const ownerUnused = 10;\nconst kept = 1;\nconsole.log(kept);\nconst answerUnused = 20;\n";
        std::fs::write(&file_path, after_answer).unwrap();

        let reqs = build_post_answer_requests(&sub, &snap, &[]);
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].path, file_name);
        let ranges = reqs[0].changed_lines.as_ref().expect("changed_lines must always be Some");
        assert_eq!(ranges.len(), 1);
        assert_eq!((ranges[0].start, ranges[0].end), (4, 4), "owner line 1 must NOT be included");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn compute_changed_lines_reports_separate_hunks_only() {
        let before = "a\nb\nc\nd\ne\nf\n";
        let after = "a\nB_MOD\nc\nd\ne\nF_MOD\nG_NEW\n";
        let ranges = compute_changed_lines(before, after);
        assert_eq!(ranges.len(), 2);
        assert_eq!((ranges[0].start, ranges[0].end), (2, 2));
        assert_eq!((ranges[1].start, ranges[1].end), (6, 7));
    }

    #[test]
    fn old_agent_finding_outside_changed_lines_is_shown_not_sent() {
        let finding = |id: &str, file: &str, line: usize, action: CsAction| CsFinding {
            id: id.into(),
            file: file.into(),
            line,
            col: None,
            end_line: None,
            end_col: None,
            edit_span: None,
            file_fingerprint: None,
            rule: "unused_fn".into(),
            name: None,
            message: format!("finding {id}"),
            action,
        };
        let all_findings = vec![
            finding("old-4", "app.js", 4, CsAction::Agent),
            finding("new-7", "app.js", 7, CsAction::Agent),
            finding("show-7", "app.js", 7, CsAction::Show),
            finding("other-7", "other.js", 7, CsAction::Agent),
        ];
        let mut changed_lines = HashMap::new();
        changed_lines.insert("app.js".into(), vec![CsLineRange { start: 7, end: 7 }]);

        let selected = select_agent_findings(&all_findings, &changed_lines, true);
        let selected_ids: Vec<&str> = selected.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(selected_ids, vec!["new-7"]);
        assert_eq!(all_findings.len(), 4, "old finding stays in summary.findings");

        assert!(
            select_agent_findings(&all_findings, &changed_lines, false).is_empty(),
            "without snapshot / allow_writes=false nothing is sent to the agent"
        );
    }
}
