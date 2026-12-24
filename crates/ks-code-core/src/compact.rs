//! Sealed `/compact` summaries and T3 Code-style `/clear` cutoffs, compaction policy,
//! thresholds, Undo suppression, incremental re-compaction, and prompt/tail helpers.
//!
//! Summaries and `/clear` lines live outside the append-only ledger at `<data>/compact/<thread>`,
//! encrypted with the ledger's key and bound to the thread id. Missing or corrupt files always
//! fall back to `None` without overwriting or deleting the file on disk.

use std::fmt;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::context;
use crate::ledger::{Body, Entry, Event, Ledger, Role, Seq, Thread, ThreadId};
use crate::text;

/// Maximum nesting steps shown in the thread list for child sessions.
pub const MAX_DISPLAY_DEPTH: usize = 2;

/// Subfolder inside the app's data directory holding per-thread sealed summaries.
pub const FOLDER: &str = "compact";
/// Effective window cap matching the context compiler (400,000 tokens).
pub const MAX_EFFECTIVE_WINDOW: u32 = 400_000;
/// Share of the capped window used by [`CompactThreshold::Auto80`].
pub const AUTO_WINDOW_PERCENT: u32 = 80;
/// Maximum token budget allowed for a generated summary.
pub const MAX_SUMMARY_TOKENS: u32 = 4_000;
/// Target number of newest tokens preserved word for word when compacting.
pub const KEPT_TAIL_TOKENS: u32 = 15_000;
/// Label drawn at the dividing line for a `/clear` record (empty summary).
pub const NEW_START_LABEL: &str = "New start";
/// Marker replacing superseded earlier reads of the same file path inside a compacted range.
pub const EARLIER_READ_MARKER: &str = "[earlier read omitted; newer copy kept]";

/// User preference for when compaction runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CompactPolicy {
    /// Compact automatically ("By itself", default).
    #[default]
    Auto,
    /// Prompt the user before compacting.
    AskMe,
    /// Never compact automatically or offer compaction.
    Never,
}

impl CompactPolicy {
    pub fn label(self) -> &'static str {
        match self {
            CompactPolicy::Auto => "By itself",
            CompactPolicy::AskMe => "Ask me",
            CompactPolicy::Never => "Never",
        }
    }
}

/// "Compact at" threshold — global default with optional per-thread override.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CompactThreshold {
    /// 80% of `min(model_window, 400_000)` (default):
    /// 128k -> 102,400; 200k -> 160,000; >=400k -> 320,000.
    #[default]
    Auto80,
    At50k,
    At100k,
    At200k,
    Never,
}

impl CompactThreshold {
    /// Concrete token threshold for `model_window`, or `None` for [`CompactThreshold::Never`].
    pub fn tokens(self, model_window: u32) -> Option<u32> {
        match self {
            CompactThreshold::Auto80 => {
                let capped = u64::from(model_window.min(MAX_EFFECTIVE_WINDOW));
                let scaled = capped * u64::from(AUTO_WINDOW_PERCENT) / 100;
                Some(u32::try_from(scaled).unwrap_or(u32::MAX))
            }
            CompactThreshold::At50k => Some(50_000),
            CompactThreshold::At100k => Some(100_000),
            CompactThreshold::At200k => Some(200_000),
            CompactThreshold::Never => None,
        }
    }
}

/// Resolves the effective threshold from global default and per-thread override.
pub fn effective_threshold(
    global: CompactThreshold,
    thread_override: Option<CompactThreshold>,
) -> CompactThreshold {
    thread_override.unwrap_or(global)
}

/// Action to take for a given policy and next-request token estimate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactAction {
    None,
    Offer,
    AutoCompact,
}

/// Snapshot kept inside a record so Undo can restore the previous summary or clear line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviousCompact {
    pub up_to_seq: Seq,
    pub summary: String,
    pub original_tokens: u32,
    pub summary_tokens: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus_note: Option<String>,
}

/// Sealed summary or `/clear` cutoff persisted at `<data>/compact/<thread>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompactRecord {
    pub up_to_seq: Seq,
    /// Empty string for a T3 Code-style `/clear` ("New start" dividing line).
    pub summary: String,
    pub original_tokens: u32,
    pub summary_tokens: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus_note: Option<String>,
    /// Optional per-thread override for the "Compact at" threshold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threshold_override: Option<CompactThreshold>,
    /// Set after Undo so auto-compact stays quiet until the user asks or the window overflows.
    #[serde(default)]
    pub suppressed_after_undo: bool,
    /// Set after retrying once on a provider "too long" error.
    #[serde(default)]
    pub retried_too_long: bool,
    /// Prior cutoff/summary so Undo restores the previous state cleanly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<Box<PreviousCompact>>,
}

impl CompactRecord {
    /// Builds a T3 Code-style `/clear` record in the same thread with an empty summary.
    pub fn new_clear(up_to_seq: Seq, prior: Option<&CompactRecord>) -> Self {
        Self {
            up_to_seq,
            summary: String::new(),
            original_tokens: 0,
            summary_tokens: 0,
            focus_note: None,
            threshold_override: prior.and_then(|p| p.threshold_override),
            suppressed_after_undo: false,
            retried_too_long: false,
            previous: prior.map(|p| Box::new(p.snapshot())),
        }
    }

    /// True when this record represents a `/clear` ("New start" dividing line).
    pub fn is_clear(&self) -> bool {
        self.summary.is_empty()
    }

    /// Dividing line label for `/clear` records; `None` for non-empty summaries.
    pub fn divider_label(&self) -> Option<&'static str> {
        self.is_clear().then_some(NEW_START_LABEL)
    }

    /// Captures the core fields for Undo restoration.
    pub fn snapshot(&self) -> PreviousCompact {
        PreviousCompact {
            up_to_seq: self.up_to_seq,
            summary: self.summary.clone(),
            original_tokens: self.original_tokens,
            summary_tokens: self.summary_tokens,
            focus_note: self.focus_note.clone(),
        }
    }

    /// Returns `true` if this summary/clear is safe to use for a branch.
    ///
    /// A branch forked before `up_to_seq` does not contain all summarized/cleared events,
    /// so the record must be ignored.
    pub fn applicable_for_branch(&self, branch_at_seq: Option<Seq>) -> bool {
        match branch_at_seq {
            Some(at) => at >= self.up_to_seq,
            None => true,
        }
    }

    /// Consumes `self`, returning `None` when a branch starts before `up_to_seq`.
    pub fn if_applicable(self, branch_at_seq: Option<Seq>) -> Option<Self> {
        self.applicable_for_branch(branch_at_seq).then_some(self)
    }

    /// Clears Undo suppression (called when the user explicitly requests `/compact`).
    pub fn clear_suppression(&mut self) {
        self.suppressed_after_undo = false;
    }

    /// Undoes the latest `/compact` or `/clear`, restoring `previous` (if any) and suppressing
    /// auto-compact in this thread until the user asks or the request no longer fits the window.
    pub fn undo(&self) -> CompactRecord {
        match self.previous.as_deref() {
            Some(prev) => CompactRecord {
                up_to_seq: prev.up_to_seq,
                summary: prev.summary.clone(),
                original_tokens: prev.original_tokens,
                summary_tokens: prev.summary_tokens,
                focus_note: prev.focus_note.clone(),
                threshold_override: self.threshold_override,
                suppressed_after_undo: true,
                retried_too_long: false,
                previous: None,
            },
            None => CompactRecord {
                up_to_seq: 0,
                summary: String::new(),
                original_tokens: 0,
                summary_tokens: 0,
                focus_note: None,
                threshold_override: self.threshold_override,
                suppressed_after_undo: true,
                retried_too_long: false,
                previous: None,
            },
        }
    }
}

/// Error returned when `/clear` cannot be applied immediately.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClearError {
    /// Wait for the running answer to finish before applying `/clear`.
    AnswerRunning,
}

impl fmt::Display for ClearError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ClearError::AnswerRunning => {
                f.write_str("Wait for the current answer to finish before clearing")
            }
        }
    }
}

impl std::error::Error for ClearError {}

/// Prepares a T3 Code-style `/clear` record, refusing while an answer is still running.
pub fn prepare_clear(
    up_to_seq: Seq,
    prior: Option<&CompactRecord>,
    answer_running: bool,
) -> Result<CompactRecord, ClearError> {
    if answer_running {
        return Err(ClearError::AnswerRunning);
    }
    Ok(CompactRecord::new_clear(up_to_seq, prior))
}

/// Returns only entries after `record.up_to_seq` (for `/clear`, the model sees nothing before it).
pub fn entries_after_cutoff<'a>(entries: &'a [Entry], record: &CompactRecord) -> Vec<&'a Entry> {
    entries.iter().filter(|e| e.seq > record.up_to_seq).collect()
}

/// Token threshold at which compaction triggers for the given `model_window` and `threshold`.
pub fn trigger_threshold(model_window: u32, threshold: CompactThreshold) -> Option<u32> {
    threshold.tokens(model_window)
}

/// Returns `true` when `next_tokens` exceeds the configured threshold.
pub fn should_offer(next_tokens: u32, model_window: u32, threshold: CompactThreshold) -> bool {
    threshold
        .tokens(model_window)
        .is_some_and(|limit| next_tokens > limit)
}

/// Combines policy, threshold, Undo suppression, and explicit user intent.
pub fn decide(
    policy: CompactPolicy,
    threshold: CompactThreshold,
    next_tokens: u32,
    model_window: u32,
    suppressed_after_undo: bool,
    user_requested: bool,
) -> CompactAction {
    if user_requested {
        return CompactAction::AutoCompact;
    }
    let effective_window = model_window.min(MAX_EFFECTIVE_WINDOW);
    let overflows_window = next_tokens > effective_window;
    if suppressed_after_undo && !overflows_window {
        return CompactAction::None;
    }
    if !overflows_window && !should_offer(next_tokens, model_window, threshold) {
        return CompactAction::None;
    }
    match policy {
        CompactPolicy::Auto => CompactAction::AutoCompact,
        CompactPolicy::AskMe => CompactAction::Offer,
        CompactPolicy::Never => CompactAction::None,
    }
}

/// Handles a provider "too long" error: `Auto` compacts and retries once only; `AskMe` offers.
pub fn on_too_long_error(policy: CompactPolicy, retried_too_long: bool) -> CompactAction {
    if retried_too_long {
        return CompactAction::None;
    }
    match policy {
        CompactPolicy::Auto => CompactAction::AutoCompact,
        CompactPolicy::AskMe => CompactAction::Offer,
        CompactPolicy::Never => CompactAction::None,
    }
}

/// Why a finished compaction attempt was not applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeepReason {
    Failed,
    Stopped,
    NotSmaller,
}

/// Outcome of the smaller-or-keep guard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyOutcome {
    Applied(CompactRecord),
    KeptPrevious { reason: KeepReason },
}

/// Applies a finished summary only if it succeeded, was not stopped, and makes the request smaller.
pub fn guard_apply(
    candidate: Option<CompactRecord>,
    stopped: bool,
    before_tokens: u32,
    after_tokens: u32,
) -> ApplyOutcome {
    if stopped {
        return ApplyOutcome::KeptPrevious { reason: KeepReason::Stopped };
    }
    let Some(record) = candidate else {
        return ApplyOutcome::KeptPrevious { reason: KeepReason::Failed };
    };
    if after_tokens >= before_tokens {
        return ApplyOutcome::KeptPrevious { reason: KeepReason::NotSmaller };
    }
    ApplyOutcome::Applied(record)
}

/// Caps a summary generation budget at [`MAX_SUMMARY_TOKENS`] (4,000 tokens).
pub fn summary_budget(requested: u32) -> u32 {
    requested.min(MAX_SUMMARY_TOKENS)
}

/// Builds the instruction prompt for summarizing older turns.
///
/// Asks for aim, decisions, changed files, what is open, and (when given) the user's focus note,
/// with an explicit 4,000-token summary cap.
pub fn build_summary_prompt(focus_note: Option<&str>) -> String {
    build_incremental_summary_prompt(None, focus_note)
}

/// Builds an incremental compaction prompt that updates `existing_summary` when present
/// (never restarting from nothing on a second `/compact`).
pub fn build_incremental_summary_prompt(
    existing_summary: Option<&str>,
    focus_note: Option<&str>,
) -> String {
    let mut prompt = match existing_summary.map(str::trim).filter(|s| !s.is_empty()) {
        Some(prev) => format!(
            "Update the existing summary below by folding in the newer conversation entries.\n\
Do not discard still-relevant decisions or open items from the existing summary.\n\
Existing summary:\n{prev}\n\n\
Keep the updated summary under {MAX_SUMMARY_TOKENS} tokens and cover:"
        ),
        None => format!(
            "Summarize the earlier conversation so work can continue without losing context.\n\
Keep the summary under {MAX_SUMMARY_TOKENS} tokens and cover:"
        ),
    };
    prompt.push_str(
        "\n1. Aim — what the user is trying to accomplish.\n\
2. Decisions — choices already made and constraints agreed upon.\n\
3. Changed files — files created, edited, or inspected that still matter.\n\
4. What is open — unfinished tasks, failing checks, and next steps.",
    );
    if let Some(note) = focus_note.map(str::trim).filter(|s| !s.is_empty()) {
        prompt.push_str("\n5. Focus note (preserve carefully) — ");
        prompt.push_str(note);
    }
    prompt
}

/// Selects entries after the existing record's `up_to_seq` for incremental re-compaction.
pub fn incremental_entries<'a>(
    entries: &'a [Entry],
    existing: Option<&CompactRecord>,
) -> Vec<&'a Entry> {
    match existing {
        Some(rec) => entries_after_cutoff(entries, rec),
        None => entries.iter().collect(),
    }
}

/// Trims a summary at a grapheme boundary if it exceeds `min(max_tokens, 4_000)` estimated tokens.
pub fn cap_summary(summary: &str, max_tokens: u32) -> String {
    let limit = summary_budget(max_tokens);
    if context::estimate(summary) <= limit {
        return summary.to_owned();
    }
    let indices: Vec<usize> = summary.char_indices().map(|(i, _)| i).collect();
    let (mut low, mut high) = (0usize, indices.len());
    while low < high {
        let mid = low + (high - low).div_ceil(2);
        let cut = indices.get(mid).copied().unwrap_or(summary.len());
        if context::estimate(&summary[..cut]) <= limit {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    let approx = indices.get(low).copied().unwrap_or(summary.len());
    let snapped = text::snap_to_grapheme_boundary(summary, approx);
    summary[..snapped].trim_end().to_owned()
}

/// Result of splitting a thread's entries into the prefix to summarize and verbatim tail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionSplit<'a> {
    /// Highest `seq` among `to_summarize`; `None` when nothing precedes the kept tail.
    pub up_to_seq: Option<Seq>,
    /// Older entries eligible to be folded into the summary.
    pub to_summarize: Vec<&'a Entry>,
    /// Newest ~`keep_tail_tokens` tokens (and at least the last question) preserved word for word.
    pub kept_tail: Vec<&'a Entry>,
    /// Latest locked spec entry preserved verbatim even if its `seq <= up_to_seq`.
    pub locked_spec: Option<&'a Entry>,
}

fn entry_tokens(entry: &Entry) -> u32 {
    match &entry.body {
        Body::Message { text, .. } => context::estimate(text),
        Body::Tool { name, input, result, .. } => {
            let out = result.as_ref().map_or(0, |(_, o)| context::estimate(o));
            context::estimate(name)
                .saturating_add(context::estimate(input))
                .saturating_add(out)
        }
        Body::Spec { text, .. } => context::estimate(text),
        Body::TurnEnded { detail, .. } => context::estimate(detail),
        Body::ModelSwitched { .. } => 0,
    }
}

/// Splits `entries` so about `keep_tail_tokens` (default [`KEPT_TAIL_TOKENS`], 15,000) of the
/// newest part — and always at least the last question — plus the latest locked spec stay verbatim.
pub fn split_for_compaction(entries: &[Entry], keep_tail_tokens: u32) -> CompactionSplit<'_> {
    let locked_spec = entries.iter().rev().find(|e| matches!(e.body, Body::Spec { .. }));
    let mut turn_starts = Vec::new();
    let mut saw_step = true;
    for (idx, entry) in entries.iter().enumerate() {
        match &entry.body {
            Body::Message { role: Role::User, .. } => {
                if saw_step {
                    turn_starts.push(idx);
                    saw_step = false;
                }
            }
            Body::Message { role: Role::Assistant, .. }
            | Body::Tool { .. }
            | Body::TurnEnded { .. } => {
                saw_step = true;
            }
            Body::ModelSwitched { .. } | Body::Spec { .. } => {}
        }
    }
    let split_at = if turn_starts.is_empty() {
        0
    } else {
        // Always keep at least the last question turn verbatim.
        let mut chosen = *turn_starts.last().unwrap();
        let mut kept_tokens: u32 = entries[chosen..].iter().map(entry_tokens).fold(0, u32::saturating_add);
        for &start in turn_starts[..turn_starts.len() - 1].iter().rev() {
            let end = chosen;
            let turn_tokens: u32 = entries[start..end].iter().map(entry_tokens).fold(0, u32::saturating_add);
            if kept_tokens.saturating_add(turn_tokens) <= keep_tail_tokens {
                kept_tokens = kept_tokens.saturating_add(turn_tokens);
                chosen = start;
            } else {
                break;
            }
        }
        chosen
    };
    let to_summarize: Vec<&Entry> = entries[..split_at].iter().collect();
    let kept_tail: Vec<&Entry> = entries[split_at..].iter().collect();
    let up_to_seq = to_summarize.last().map(|e| e.seq);
    CompactionSplit { up_to_seq, to_summarize, kept_tail, locked_spec }
}

/// Estimates `(original_tokens, summary_tokens)` for a compacted prefix and its summary text.
pub fn token_stats(entries: &[&Entry], summary: &str) -> (u32, u32) {
    let original = entries.iter().fold(0u32, |acc, entry| acc.saturating_add(entry_tokens(entry)));
    (original, context::estimate(summary))
}

fn read_tool_path(name: &str, input: &str) -> Option<String> {
    let lower = name.trim().to_ascii_lowercase();
    if !matches!(lower.as_str(), "read" | "read_file" | "readfile" | "view_file" | "cat") {
        return None;
    }
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
        for key in ["path", "file_path", "file", "filename", "Path"] {
            if let Some(p) = val
                .get(key)
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(p.to_owned());
            }
        }
        return None;
    }
    Some(trimmed.to_owned())
}

/// Deduplicates repeated file reads inside the compacted range (`Spec 10 Row B3`):
/// keeps only the newest copy of each file path and replaces earlier reads with
/// [`EARLIER_READ_MARKER`]. Never mutates the original entries or uncompacted tail.
pub fn dedup_file_reads(entries: &[&Entry]) -> Vec<Entry> {
    let mut newest_by_path: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    let mut paths: Vec<Option<String>> = Vec::with_capacity(entries.len());
    for (idx, entry) in entries.iter().enumerate() {
        let path = match &entry.body {
            Body::Tool { name, input, result: Some(_), .. } => read_tool_path(name, input),
            _ => None,
        };
        if let Some(ref p) = path {
            newest_by_path.insert(p.clone(), idx);
        }
        paths.push(path);
    }

    entries
        .iter()
        .enumerate()
        .map(|(idx, entry)| {
            let mut cloned = (*entry).clone();
            if let Some(ref p) = paths[idx]
                && newest_by_path.get(p).copied() != Some(idx)
                && let Body::Tool { result: Some((_, output)), .. } = &mut cloned.body
            {
                *output = EARLIER_READ_MARKER.to_owned();
            }
            cloned
        })
        .collect()
}

/// Returns the sealed summary path `<data>/compact/<thread>`, rejecting unsafe thread ids.
pub fn file_path(data: &Path, thread: &ThreadId) -> io::Result<PathBuf> {
    let id = thread.as_str();
    if id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid thread id for compact file",
        ));
    }
    Ok(data.join(FOLDER).join(id))
}

/// Writes `record` sealed with `ledger`'s key atomically to `<data>/compact/<thread>` (`0600` on Unix).
pub fn save(ledger: &Ledger, data: &Path, thread: &ThreadId, record: &CompactRecord) -> io::Result<()> {
    let file = file_path(data, thread)?;
    let text = Zeroizing::new(serde_json::to_vec(record).map_err(io::Error::other)?);
    let sealed = ledger.close_compact(thread, &text).map_err(io::Error::other)?;
    write_atomic_0600(&file, &sealed)
}

/// Reads and unseals `<data>/compact/<thread>`.
///
/// Missing, unreadable, tampered, or wrong-key/wrong-thread files return `None` without
/// overwriting or deleting the file on disk.
pub fn read(ledger: &Ledger, data: &Path, thread: &ThreadId) -> Option<CompactRecord> {
    let file = file_path(data, thread).ok()?;
    let sealed = fs::read(file).ok()?;
    let text = ledger.open_compact(thread, &sealed)?;
    serde_json::from_slice(&text).ok()
}

/// Reads a summary and drops it if a branch starts before `up_to_seq`.
pub fn read_for_branch(
    ledger: &Ledger,
    data: &Path,
    thread: &ThreadId,
    branch_at_seq: Option<Seq>,
) -> Option<CompactRecord> {
    read(ledger, data, thread)?.if_applicable(branch_at_seq)
}

/// Companion ledger event starting a child session using the existing `ThreadBranched` event
/// (zero new ledger events; older apps see a normal branch).
pub fn child_branch_event(
    child: &ThreadId,
    parent: &ThreadId,
    at_seq: Seq,
    title: &str,
) -> Event {
    Event::ThreadBranched {
        thread: child.clone(),
        from: parent.clone(),
        at: at_seq,
        title: title.into(),
    }
}

/// Seed data copied to `<data>/compact/<child>` when opening a child session from a parent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildSessionSeed {
    pub record: CompactRecord,
    /// Locked spec carried over verbatim (never truncated by the 4,000-token summary cap).
    pub locked_spec: Option<String>,
}

/// Reuses the parent's up-to-date summary (capped at 4,000 tokens) and locked spec for a child.
pub fn prepare_child_compact(
    parent_summary: &CompactRecord,
    locked_spec: Option<&str>,
    branch_at_seq: Seq,
) -> ChildSessionSeed {
    let summary = cap_summary(&parent_summary.summary, MAX_SUMMARY_TOKENS);
    let summary_tokens = context::estimate(&summary);
    let record = CompactRecord {
        up_to_seq: branch_at_seq,
        summary,
        original_tokens: parent_summary.original_tokens,
        summary_tokens,
        focus_note: parent_summary.focus_note.clone(),
        threshold_override: None,
        suppressed_after_undo: false,
        retried_too_long: false,
        previous: None,
    };
    ChildSessionSeed {
        record,
        locked_spec: locked_spec.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned),
    }
}

/// Formats draft text for `"Send result to parent"` (placed in the message box; never sent automatically).
pub fn format_parent_result_draft(child_title: &str, result_summary: &str) -> String {
    let title = child_title.trim();
    let heading = if title.is_empty() { "Child session" } else { title };
    format!("Result from child session \"{heading}\":\n\n{}", result_summary.trim())
}

/// Computes display nesting depth for a thread, clamped to [`MAX_DISPLAY_DEPTH`] (2 steps).
pub fn display_depth(threads: &[Thread], target: &ThreadId) -> usize {
    let mut depth = 0usize;
    let mut current = target.clone();
    let mut seen = std::collections::HashSet::new();
    seen.insert(current.clone());
    while depth < MAX_DISPLAY_DEPTH {
        let Some(parent) = threads
            .iter()
            .find(|t| t.id == current)
            .and_then(|t| t.branch.as_ref().map(|(p, _)| p.clone()))
        else {
            break;
        };
        if !seen.insert(parent.clone()) {
            break;
        }
        depth += 1;
        current = parent;
    }
    depth
}

/// Atomic write-beside-and-rename with owner-only (`0600`) file permissions on Unix.
pub(crate) fn write_atomic_0600(file: &Path, bytes: &[u8]) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    // Windows refuses concurrent renames onto the same destination.
    static TURN: Mutex<()> = Mutex::new(());

    let folder = file
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no parent"))?;
    let name = file
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))?;

    let mut dir = DirBuilder::new();
    dir.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut dir, 0o700);
    dir.create(folder)?;

    let beside = folder.join(format!(
        ".{name}.{}-{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);

    let done = (|| {
        let mut out = options.open(&beside)?;
        out.write_all(bytes)?;
        out.sync_all()?;
        drop(out);
        let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
        fs::rename(&beside, file)
    })();
    if done.is_err() {
        let _ = fs::remove_file(&beside);
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::{EVENT_VERSION, MessageId, ModelRef, ToolStatus, TurnOutcome};

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "ks-code-compact-{label}-{}-{}",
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

    fn msg(seq: Seq, role: Role, text: &str) -> Entry {
        Entry {
            seq,
            at_ms: seq * 1000,
            inherited: false,
            body: Body::Message {
                id: MessageId(format!("m{seq}")),
                role,
                text: text.into(),
                model: (role == Role::Assistant).then(|| ModelRef::new("p", "m")),
            },
        }
    }

    fn spec(seq: Seq, text: &str) -> Entry {
        Entry {
            seq,
            at_ms: seq * 1000,
            inherited: false,
            body: Body::Spec {
                text: text.into(),
                path: Some("specs/locked.md".into()),
            },
        }
    }

    fn record(up_to_seq: Seq, summary: &str) -> CompactRecord {
        CompactRecord {
            up_to_seq,
            summary: summary.into(),
            original_tokens: 120_000,
            summary_tokens: 400,
            focus_note: Some("keep branch safety".into()),
            threshold_override: None,
            suppressed_after_undo: false,
            retried_too_long: false,
            previous: None,
        }
    }

    #[test]
    fn default_policy_is_auto_and_thresholds_follow_spec() {
        assert_eq!(CompactPolicy::default(), CompactPolicy::Auto);
        assert_eq!(CompactPolicy::Auto.label(), "By itself");
        assert_eq!(CompactThreshold::default(), CompactThreshold::Auto80);

        // Auto80: 80% of min(model_window, 400_000).
        assert_eq!(CompactThreshold::Auto80.tokens(128_000), Some(102_400));
        assert_eq!(CompactThreshold::Auto80.tokens(200_000), Some(160_000));
        assert_eq!(CompactThreshold::Auto80.tokens(400_000), Some(320_000));
        assert_eq!(CompactThreshold::Auto80.tokens(1_000_000), Some(320_000));

        // Explicit thresholds & Never.
        assert_eq!(CompactThreshold::At50k.tokens(200_000), Some(50_000));
        assert_eq!(CompactThreshold::At100k.tokens(200_000), Some(100_000));
        assert_eq!(CompactThreshold::At200k.tokens(400_000), Some(200_000));
        assert_eq!(CompactThreshold::Never.tokens(400_000), None);

        // Per-thread override wins over global default.
        assert_eq!(
            effective_threshold(CompactThreshold::Auto80, Some(CompactThreshold::At50k)),
            CompactThreshold::At50k
        );
        assert_eq!(
            effective_threshold(CompactThreshold::At100k, None),
            CompactThreshold::At100k
        );

        assert!(!should_offer(160_000, 200_000, CompactThreshold::Auto80));
        assert!(should_offer(160_001, 200_000, CompactThreshold::Auto80));
        assert!(!should_offer(500_000, 400_000, CompactThreshold::Never));

        assert_eq!(
            decide(CompactPolicy::Auto, CompactThreshold::Auto80, 160_001, 200_000, false, false),
            CompactAction::AutoCompact
        );
        assert_eq!(
            decide(CompactPolicy::AskMe, CompactThreshold::Auto80, 160_001, 200_000, false, false),
            CompactAction::Offer
        );
        assert_eq!(
            decide(CompactPolicy::Never, CompactThreshold::Auto80, 160_001, 200_000, false, false),
            CompactAction::None
        );
    }

    #[test]
    fn undo_suppression_blocks_auto_until_user_asks_or_window_overflows() {
        // Suppressed and still fits 200k window -> stays quiet.
        assert_eq!(
            decide(CompactPolicy::Auto, CompactThreshold::Auto80, 180_000, 200_000, true, false),
            CompactAction::None
        );
        // User explicitly asks -> runs even when suppressed.
        assert_eq!(
            decide(CompactPolicy::Never, CompactThreshold::Never, 5_000, 200_000, true, true),
            CompactAction::AutoCompact
        );
        // Request no longer fits capped window -> auto-compact wakes up again.
        assert_eq!(
            decide(CompactPolicy::Auto, CompactThreshold::Auto80, 200_001, 200_000, true, false),
            CompactAction::AutoCompact
        );
        // Capped window at 400k: 400_001 overflows even for 1M model.
        assert_eq!(
            decide(CompactPolicy::Auto, CompactThreshold::Auto80, 400_001, 1_000_000, true, false),
            CompactAction::AutoCompact
        );
    }

    #[test]
    fn clear_stores_empty_summary_supports_undo_and_waits_for_running_answer() {
        let dir = TempDir::new("clear");
        let ledger = Ledger::in_memory().unwrap();
        let thread = ThreadId("thread-clear".into());

        // Refuses while answer is running.
        assert_eq!(prepare_clear(10, None, true), Err(ClearError::AnswerRunning));

        // Prior summary preserved for Undo.
        let mut prior = record(5, "Existing summary");
        prior.threshold_override = Some(CompactThreshold::At100k);
        let cleared = prepare_clear(12, Some(&prior), false).unwrap();
        assert!(cleared.is_clear());
        assert_eq!(cleared.divider_label(), Some("New start"));
        assert_eq!(cleared.up_to_seq, 12);

        save(&ledger, &dir.0, &thread, &cleared).unwrap();
        let loaded = read(&ledger, &dir.0, &thread).unwrap();
        assert!(loaded.is_clear());

        // Model sees nothing at or before up_to_seq.
        let entries = vec![
            msg(10, Role::User, "old"),
            msg(12, Role::Assistant, "last before clear"),
            msg(13, Role::User, "after clear"),
        ];
        let after = entries_after_cutoff(&entries, &loaded);
        assert_eq!(after.iter().map(|e| e.seq).collect::<Vec<_>>(), vec![13]);

        // Undo restores prior summary, keeps threshold override, and sets suppression.
        let undone = loaded.undo();
        assert_eq!(undone.up_to_seq, 5);
        assert_eq!(undone.summary, "Existing summary");
        assert_eq!(undone.threshold_override, Some(CompactThreshold::At100k));
        assert!(undone.suppressed_after_undo);

        // Undo with no prior record drops back to seq 0 empty with suppression.
        let fresh_clear = prepare_clear(8, None, false).unwrap();
        let fresh_undone = fresh_clear.undo();
        assert_eq!(fresh_undone.up_to_seq, 0);
        assert!(fresh_undone.is_clear());
        assert!(fresh_undone.suppressed_after_undo);
    }

    #[test]
    fn incremental_recompact_smaller_guard_and_too_long_retry() {
        let entries = vec![
            msg(1, Role::User, "old q"),
            msg(2, Role::Assistant, "old a"),
            msg(3, Role::User, "new q"),
            msg(4, Role::Assistant, "new a"),
        ];
        let existing = record(2, "Decisions: use sealed files.");
        let delta = incremental_entries(&entries, Some(&existing));
        assert_eq!(delta.iter().map(|e| e.seq).collect::<Vec<_>>(), vec![3, 4]);

        let prompt = build_incremental_summary_prompt(Some(&existing.summary), Some("keep undo"));
        assert!(prompt.contains("Existing summary:"));
        assert!(prompt.contains("Decisions: use sealed files."));
        assert!(prompt.contains("keep undo"));
        assert!(prompt.contains("4000 tokens"));

        // Smaller-or-keep guard.
        let candidate = record(4, "Updated summary");
        assert!(matches!(
            guard_apply(Some(candidate.clone()), false, 100_000, 100_000),
            ApplyOutcome::KeptPrevious { reason: KeepReason::NotSmaller }
        ));
        assert!(matches!(
            guard_apply(Some(candidate.clone()), false, 100_000, 110_000),
            ApplyOutcome::KeptPrevious { reason: KeepReason::NotSmaller }
        ));
        assert!(matches!(
            guard_apply(Some(candidate.clone()), true, 100_000, 20_000),
            ApplyOutcome::KeptPrevious { reason: KeepReason::Stopped }
        ));
        assert!(matches!(
            guard_apply(None, false, 100_000, 20_000),
            ApplyOutcome::KeptPrevious { reason: KeepReason::Failed }
        ));
        assert!(matches!(
            guard_apply(Some(candidate), false, 100_000, 20_000),
            ApplyOutcome::Applied(_)
        ));

        // Too-long retry: once only.
        assert_eq!(on_too_long_error(CompactPolicy::Auto, false), CompactAction::AutoCompact);
        assert_eq!(on_too_long_error(CompactPolicy::Auto, true), CompactAction::None);
        assert_eq!(on_too_long_error(CompactPolicy::AskMe, false), CompactAction::Offer);
        assert_eq!(on_too_long_error(CompactPolicy::AskMe, true), CompactAction::None);
        assert_eq!(on_too_long_error(CompactPolicy::Never, false), CompactAction::None);
    }

    #[test]
    fn split_keeps_about_15k_tokens_at_least_last_question_and_locked_spec() {
        // Each ASCII message of 18,000 chars is ~6,000 tokens.
        let six_k = "a".repeat(18_000);
        let entries = vec![
            msg(1, Role::User, &six_k),
            spec(2, "MUST keep this spec verbatim"),
            msg(3, Role::Assistant, "short"),
            msg(4, Role::User, &six_k),
            Entry {
                seq: 5,
                at_ms: 5000,
                inherited: false,
                body: Body::Tool {
                    id: crate::ledger::CallId("c1".into()),
                    name: "read".into(),
                    input: "a.rs".into(),
                    result: Some((ToolStatus::Done, "ok".into())),
                },
            },
            msg(6, Role::Assistant, "done"),
            msg(7, Role::User, &six_k),
            msg(8, Role::Assistant, "reply"),
            msg(9, Role::User, &six_k),
            Entry {
                seq: 10,
                at_ms: 10000,
                inherited: false,
                body: Body::TurnEnded {
                    outcome: TurnOutcome::Cancelled,
                    detail: String::new(),
                },
            },
        ];

        // Turns: [1,2,3] (~6k), [4,5,6] (~6k), [7,8] (~6k), [9,10] (~6k).
        // Under 15k token budget, last 2 turns (12k) fit; adding a 3rd (18k) exceeds 15k.
        let split = split_for_compaction(&entries, KEPT_TAIL_TOKENS);
        assert_eq!(split.up_to_seq, Some(6));
        assert_eq!(
            split.kept_tail.iter().map(|e| e.seq).collect::<Vec<_>>(),
            vec![7, 8, 9, 10]
        );
        assert_eq!(split.locked_spec.unwrap().seq, 2);

        // Even if the last question alone exceeds 15k tokens, it stays verbatim.
        let twenty_k = "b".repeat(60_000);
        let giant_last = vec![
            msg(1, Role::User, "early"),
            msg(2, Role::Assistant, "early reply"),
            msg(3, Role::User, &twenty_k),
        ];
        let giant_split = split_for_compaction(&giant_last, KEPT_TAIL_TOKENS);
        assert_eq!(giant_split.up_to_seq, Some(2));
        assert_eq!(
            giant_split.kept_tail.iter().map(|e| e.seq).collect::<Vec<_>>(),
            vec![3]
        );

        let (orig, sum) = token_stats(&split.to_summarize, "brief");
        assert!(orig > sum);
    }

    #[test]
    fn seal_unseal_permissions_domain_and_corrupt_fallback() {
        let dir = TempDir::new("seal");
        let ledger = Ledger::in_memory().unwrap();
        let other_ledger = Ledger::in_memory().unwrap();
        let thread = ThreadId("thread-abc".into());
        let other_thread = ThreadId("thread-xyz".into());

        // Missing file -> None.
        assert_eq!(read(&ledger, &dir.0, &thread), None);

        let rec = record(42, "Aim: add /compact. Decided: sealed files.");
        save(&ledger, &dir.0, &thread, &rec).unwrap();

        let path = file_path(&dir.0, &thread).unwrap();
        let raw = fs::read(&path).unwrap();
        assert!(!raw.windows(7).any(|w| w == b"compact"), "plaintext leaked");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        assert_eq!(read(&ledger, &dir.0, &thread), Some(rec));
        assert_eq!(read(&other_ledger, &dir.0, &thread), None);

        // Cross-thread swap -> None.
        let other_path = file_path(&dir.0, &other_thread).unwrap();
        fs::write(&other_path, &raw).unwrap();
        assert_eq!(read(&ledger, &dir.0, &other_thread), None);

        // Corrupt file must NOT be overwritten or deleted.
        let corrupt = b"not-sealed-corrupt-bytes";
        fs::write(&path, corrupt).unwrap();
        assert_eq!(read(&ledger, &dir.0, &thread), None);
        assert_eq!(fs::read(&path).unwrap(), corrupt);

        // Backwards compat: old minimal JSON without new optional fields still deserializes.
        let minimal = br#"{"up_to_seq":7,"summary":"old","original_tokens":100,"summary_tokens":10}"#;
        let sealed_minimal = ledger.close_compact(&thread, minimal).unwrap();
        fs::write(&path, &sealed_minimal).unwrap();
        let loaded = read(&ledger, &dir.0, &thread).unwrap();
        assert_eq!(loaded.up_to_seq, 7);
        assert!(!loaded.suppressed_after_undo);
        assert!(!loaded.retried_too_long);
        assert!(loaded.threshold_override.is_none());

        // Domain separation: deleted seal does not open as compact.
        let cross = ledger.close_deleted(b"{}").unwrap();
        assert!(ledger.open_compact(&thread, &cross).is_none());

        // Path traversal rejected.
        assert!(file_path(&dir.0, &ThreadId("../escape".into())).is_err());
        assert!(file_path(&dir.0, &ThreadId("a/b".into())).is_err());
    }

    #[test]
    fn branch_cutoff_ignores_summary_when_branch_starts_before_up_to_seq() {
        let dir = TempDir::new("branch");
        let ledger = Ledger::in_memory().unwrap();
        let thread = ThreadId("thread-main".into());
        let rec = record(10, "summary");
        assert!(rec.applicable_for_branch(None));
        assert!(rec.applicable_for_branch(Some(10)));
        assert!(rec.applicable_for_branch(Some(15)));
        assert!(!rec.applicable_for_branch(Some(9)));

        save(&ledger, &dir.0, &thread, &rec).unwrap();
        assert_eq!(read_for_branch(&ledger, &dir.0, &thread, Some(9)), None);
        assert_eq!(read_for_branch(&ledger, &dir.0, &thread, Some(10)), Some(rec.clone()));
        assert_eq!(read_for_branch(&ledger, &dir.0, &thread, None), Some(rec));
        assert_eq!(EVENT_VERSION, 1);
    }

    #[test]
    fn summary_prompt_and_budget_cap() {
        assert_eq!(summary_budget(10_000), 4_000);
        assert_eq!(summary_budget(1_500), 1_500);
        let prompt = build_summary_prompt(Some("Keep all DB schema decisions"));
        for needle in ["4000 tokens", "Aim", "Decisions", "Changed files", "What is open", "Keep all DB schema decisions"] {
            assert!(prompt.contains(needle), "missing {needle:?} in {prompt}");
        }
        assert!(!build_summary_prompt(None).contains("Focus note"));
        let huge = "a".repeat(20_000);
        let capped = cap_summary(&huge, 10_000);
        assert!(context::estimate(&capped) <= MAX_SUMMARY_TOKENS);
        assert!(!capped.is_empty());
        assert_eq!(cap_summary("short summary", 4_000), "short summary");
    }

    #[test]
    fn child_session_reuses_capped_summary_drafts_parent_report_and_clamps_depth() {
        let dir = TempDir::new("child");
        let ledger = Ledger::in_memory().unwrap();
        let parent = ThreadId("parent-1".into());
        let child = ThreadId("child-1".into());

        // Existing ThreadBranched event with EVENT_VERSION = 1.
        let ev = child_branch_event(&child, &parent, 15, "Child task");
        assert!(matches!(ev, Event::ThreadBranched { at: 15, .. }));
        assert_eq!(EVENT_VERSION, 1);

        // Oversized parent summary is capped to <= 4,000 tokens while locked spec stays verbatim.
        let parent_rec = record(15, &"x".repeat(20_000));
        let seed = prepare_child_compact(&parent_rec, Some("Keep exact spec line"), 15);
        assert!(context::estimate(&seed.record.summary) <= MAX_SUMMARY_TOKENS);
        assert_eq!(seed.record.up_to_seq, 15);
        assert_eq!(seed.locked_spec.as_deref(), Some("Keep exact spec line"));
        save(&ledger, &dir.0, &child, &seed.record).unwrap();
        assert_eq!(read(&ledger, &dir.0, &child), Some(seed.record));

        let draft = format_parent_result_draft("Fix login", "Updated auth check; tests pass.");
        assert!(draft.contains("Fix login"));
        assert!(draft.contains("Updated auth check; tests pass."));

        // Display depth clamped to 2 steps.
        let mk = |id: &str, parent: Option<&str>| Thread {
            id: ThreadId(id.into()),
            project: crate::ledger::ProjectId("p".into()),
            title: id.into(),
            branch: parent.map(|p| (ThreadId(p.into()), 1)),
            model: None,
            archived: false,
            private: false,
        };
        let threads = vec![
            mk("r", None),
            mk("c1", Some("r")),
            mk("c2", Some("c1")),
            mk("c3", Some("c2")),
        ];
        assert_eq!(display_depth(&threads, &ThreadId("r".into())), 0);
        assert_eq!(display_depth(&threads, &ThreadId("c1".into())), 1);
        assert_eq!(display_depth(&threads, &ThreadId("c2".into())), 2);
        assert_eq!(display_depth(&threads, &ThreadId("c3".into())), 2);
    }

    #[test]
    fn dedup_file_reads_collapses_duplicates_only_in_compacted_range() {
        let read_entry = |seq: Seq, name: &str, input: &str, output: &str| Entry {
            seq,
            at_ms: seq * 1000,
            inherited: false,
            body: Body::Tool {
                id: crate::ledger::CallId(format!("c{seq}")),
                name: name.into(),
                input: input.into(),
                result: Some((ToolStatus::Done, output.into())),
            },
        };
        let entries = vec![
            msg(1, Role::User, "start"),
            read_entry(2, "read_file", r#"{"path":"src/app.rs"}"#, "v1 old"),
            read_entry(3, "read_file", r#"{"path":"src/other.rs"}"#, "other only"),
            read_entry(4, "read_file", r#"{"path":"src/app.rs"}"#, "v2 older"),
            read_entry(5, "read_file", r#"{"path":"src/app.rs"}"#, "v3 newest in prefix"),
            msg(6, Role::Assistant, "done"),
            // Uncompacted tail (last question turn): must stay completely untouched.
            msg(7, Role::User, "follow up"),
            read_entry(8, "read_file", r#"{"path":"src/app.rs"}"#, "v4 in tail"),
            read_entry(9, "read_file", r#"{"path":"src/app.rs"}"#, "v5 in tail"),
        ];

        // Budget of 1 token forces only the last question turn (seq 7..=9) into kept_tail.
        let split = split_for_compaction(&entries, 1);
        assert_eq!(split.to_summarize.len(), 6);
        assert_eq!(split.kept_tail.len(), 3);
        let deduped = dedup_file_reads(&split.to_summarize);
        fn output_of(e: &Entry) -> &str {
            match &e.body {
                Body::Tool { result: Some((_, o)), .. } => o.as_str(),
                _ => "",
            }
        }

        assert_eq!(output_of(&deduped[1]), EARLIER_READ_MARKER);
        assert_eq!(output_of(&deduped[2]), "other only");
        assert_eq!(output_of(&deduped[3]), EARLIER_READ_MARKER);
        assert_eq!(output_of(&deduped[4]), "v3 newest in prefix");

        // Original uncompacted entries and kept tail remain untouched for prompt cache integrity.
        assert_eq!(output_of(&entries[1]), "v1 old");
        assert_eq!(output_of(&entries[3]), "v2 older");
        assert_eq!(output_of(split.kept_tail[1]), "v4 in tail");
        assert_eq!(output_of(split.kept_tail[2]), "v5 in tail");
    }
}
