//! Sealed `/compact` summaries and T3 Code-style `/clear` cutoffs, compaction policy,
//! thresholds, Undo suppression, incremental re-compaction, and prompt/tail helpers.
//!
//! Summaries and `/clear` lines live outside the append-only ledger at `<data>/compact/<thread>`,
//! encrypted with the ledger's key and bound to the thread id. Missing or corrupt files always
//! fall back to `None` without overwriting or deleting the file on disk. All user-visible UI
//! strings live in `lang/{en,hi}.json` and are referenced via translation keys.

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
    /// Never compact automatically (offers instead when the window/budget is full).
    Never,
}

impl CompactPolicy {
    /// Translation key in `lang/{en,hi}.json`.
    pub fn label_key(self) -> &'static str {
        match self {
            CompactPolicy::Auto => "compact.policy.auto",
            CompactPolicy::AskMe => "compact.policy.ask_me",
            CompactPolicy::Never => "compact.policy.never",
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
    /// Translation key in `lang/{en,hi}.json`.
    pub fn label_key(self) -> &'static str {
        match self {
            CompactThreshold::Auto80 => "compact.threshold.auto80",
            CompactThreshold::At50k => "compact.threshold.at_50k",
            CompactThreshold::At100k => "compact.threshold.at_100k",
            CompactThreshold::At200k => "compact.threshold.at_200k",
            CompactThreshold::Never => "compact.threshold.never",
        }
    }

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
    #[serde(default)]
    pub is_clear: bool,
    pub original_tokens: u32,
    pub summary_tokens: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus_note: Option<String>,
    /// Unix timestamp (seconds) when a `/clear` cutoff was created, if recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleared_at_secs: Option<u64>,
    /// Earlier cutoffs so multiple `/clear` borders remain visible when revealing history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<Box<PreviousCompact>>,
}

/// Sealed summary or `/clear` cutoff persisted at `<data>/compact/<thread>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompactRecord {
    pub up_to_seq: Seq,
    /// Summary text (empty for a `/clear` record or after undoing the very first compact).
    pub summary: String,
    /// Explicit marker distinguishing a `/clear` ("New start" divider) from Undo of the first compact.
    #[serde(default)]
    pub is_clear: bool,
    pub original_tokens: u32,
    pub summary_tokens: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus_note: Option<String>,
    /// Unix timestamp (seconds) when this `/clear` cutoff was created.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleared_at_secs: Option<u64>,
    /// Optional per-thread override for the "Compact at" threshold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threshold_override: Option<CompactThreshold>,
    /// Set after Undo so auto-compact stays quiet until the user asks or the budget overflows.
    #[serde(default)]
    pub suppressed_after_undo: bool,
    /// Set after retrying once on a provider "too long" error.
    #[serde(default)]
    pub retried_too_long: bool,
    /// Prior cutoff/summary so Undo restores the previous state cleanly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<Box<PreviousCompact>>,
}

fn current_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

impl CompactRecord {
    /// Builds a T3 Code-style `/clear` record in the same thread with an empty summary.
    pub fn new_clear(up_to_seq: Seq, prior: Option<&CompactRecord>) -> Self {
        Self::new_clear_at(up_to_seq, prior, Some(current_unix_secs()))
    }

    /// Builds a `/clear` record with an explicit timestamp (useful for deterministic tests).
    pub fn new_clear_at(
        up_to_seq: Seq,
        prior: Option<&CompactRecord>,
        cleared_at_secs: Option<u64>,
    ) -> Self {
        Self {
            up_to_seq,
            summary: String::new(),
            is_clear: true,
            original_tokens: 0,
            summary_tokens: 0,
            focus_note: None,
            cleared_at_secs,
            threshold_override: prior.and_then(|p| p.threshold_override),
            suppressed_after_undo: false,
            retried_too_long: false,
            previous: prior.map(|p| Box::new(p.snapshot())),
        }
    }

    /// Collects earlier `/clear` cutoffs `(up_to_seq, cleared_at_secs)` from the `previous`
    /// chain, ordered oldest to newest (excluding `self`).
    pub fn earlier_clear_cutoffs(&self) -> Vec<(Seq, Option<u64>)> {
        let mut out = Vec::new();
        let mut cursor = self.previous.as_deref();
        while let Some(prev) = cursor {
            if prev.is_clear && prev.up_to_seq != self.up_to_seq && !out.iter().any(|(s, _)| *s == prev.up_to_seq) {
                out.push((prev.up_to_seq, prev.cleared_at_secs));
            }
            cursor = prev.previous.as_deref();
        }
        out.sort_by_key(|(seq, _)| *seq);
        out
    }

    /// True ONLY when this record represents an explicit `/clear` ("New start" dividing line).
    pub fn is_clear(&self) -> bool {
        self.is_clear
    }

    /// Translation key for the `/clear` dividing line; `None` for summaries and undone records.
    pub fn divider_label_key(&self) -> Option<&'static str> {
        self.is_clear.then_some("compact.divider.new_start")
    }

    /// Captures the core fields for Undo restoration.
    pub fn snapshot(&self) -> PreviousCompact {
        PreviousCompact {
            up_to_seq: self.up_to_seq,
            summary: self.summary.clone(),
            is_clear: self.is_clear,
            original_tokens: self.original_tokens,
            summary_tokens: self.summary_tokens,
            focus_note: self.focus_note.clone(),
            cleared_at_secs: self.cleared_at_secs,
            previous: self.previous.clone(),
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
    /// auto-compact in this thread until the user asks or the request no longer fits the budget.
    pub fn undo(&self) -> CompactRecord {
        match self.previous.as_deref() {
            Some(prev) => CompactRecord {
                up_to_seq: prev.up_to_seq,
                summary: prev.summary.clone(),
                is_clear: prev.is_clear,
                original_tokens: prev.original_tokens,
                summary_tokens: prev.summary_tokens,
                focus_note: prev.focus_note.clone(),
                cleared_at_secs: prev.cleared_at_secs,
                threshold_override: self.threshold_override,
                suppressed_after_undo: true,
                retried_too_long: false,
                previous: prev.previous.clone(),
            },
            None => CompactRecord {
                up_to_seq: 0,
                summary: String::new(),
                is_clear: false,
                original_tokens: 0,
                summary_tokens: 0,
                focus_note: None,
                cleared_at_secs: None,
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

impl ClearError {
    /// Translation key in `lang/{en,hi}.json`.
    pub fn message_key(self) -> &'static str {
        match self {
            ClearError::AnswerRunning => "compact.error.answer_running",
        }
    }
}

impl fmt::Display for ClearError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message_key())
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

/// Effective compaction trigger limit clamped to `min(threshold, input_budget, 400_000)`
/// so room for the model's answer is always reserved.
pub fn effective_trigger_limit(
    model_window: u32,
    input_budget: u32,
    threshold: CompactThreshold,
) -> Option<u32> {
    let budget = input_budget.min(model_window.min(MAX_EFFECTIVE_WINDOW));
    threshold.tokens(model_window).map(|t| t.min(budget))
}

/// Token threshold at which compaction triggers for the given `model_window`, `input_budget`, and `threshold`.
pub fn trigger_threshold(
    model_window: u32,
    input_budget: u32,
    threshold: CompactThreshold,
) -> Option<u32> {
    effective_trigger_limit(model_window, input_budget, threshold)
}

/// Returns `true` when `next_tokens` exceeds `min(threshold, input_budget)`.
pub fn should_offer(
    next_tokens: u32,
    model_window: u32,
    input_budget: u32,
    threshold: CompactThreshold,
) -> bool {
    effective_trigger_limit(model_window, input_budget, threshold)
        .is_some_and(|limit| next_tokens > limit)
}

/// Combines policy, threshold (clamped to `input_budget`), Undo suppression, and explicit user intent.
///
/// `Never` (`CompactThreshold::Never` or `CompactPolicy::Never`) NEVER auto-compacts even when the
/// window or input budget is full — it shows [`CompactAction::Offer`] instead.
pub fn decide(
    policy: CompactPolicy,
    threshold: CompactThreshold,
    next_tokens: u32,
    model_window: u32,
    input_budget: u32,
    suppressed_after_undo: bool,
    user_requested: bool,
) -> CompactAction {
    if user_requested {
        return CompactAction::AutoCompact;
    }
    let effective_budget = input_budget.min(model_window.min(MAX_EFFECTIVE_WINDOW));
    let overflows_budget = next_tokens > effective_budget;

    if threshold == CompactThreshold::Never || policy == CompactPolicy::Never {
        return if overflows_budget {
            CompactAction::Offer
        } else {
            CompactAction::None
        };
    }

    if suppressed_after_undo && !overflows_budget {
        return CompactAction::None;
    }
    if !overflows_budget && !should_offer(next_tokens, model_window, input_budget, threshold) {
        return CompactAction::None;
    }
    match policy {
        CompactPolicy::Auto => CompactAction::AutoCompact,
        CompactPolicy::AskMe => CompactAction::Offer,
        CompactPolicy::Never => CompactAction::Offer,
    }
}

/// Handles a provider "too long" error: `Auto` compacts and retries once only; `AskMe` and `Never` offer.
pub fn on_too_long_error(
    policy: CompactPolicy,
    threshold: CompactThreshold,
    retried_too_long: bool,
) -> CompactAction {
    if retried_too_long {
        return CompactAction::None;
    }
    if threshold == CompactThreshold::Never {
        return CompactAction::Offer;
    }
    match policy {
        CompactPolicy::Auto => CompactAction::AutoCompact,
        CompactPolicy::AskMe | CompactPolicy::Never => CompactAction::Offer,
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
    let split_at = if split_at > 0
        && !entries[..split_at]
            .iter()
            .any(|e| format_summary_entry(e, false).is_some())
    {
        0
    } else {
        split_at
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

/// Reads and unseals `<data>/compact/<thread>`, distinguishing missing files (`Ok(None)`)
/// from unreadable, tampered, wrong-key, or invalid-JSON files (`Err(reason)`).
/// Never overwrites or deletes the file on disk.
pub fn read_checked(ledger: &Ledger, data: &Path, thread: &ThreadId) -> Result<Option<CompactRecord>, String> {
    let file = file_path(data, thread).map_err(|e| format!("invalid /clear record path: {e}"))?;
    let sealed = match fs::read(&file) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("could not read /clear record for thread {}: {e}", thread.as_str())),
    };
    let text = ledger
        .open_compact(thread, &sealed)
        .ok_or_else(|| format!("could not unlock /clear record for thread {} (corrupt or wrong key)", thread.as_str()))?;
    serde_json::from_slice(&text)
        .map(Some)
        .map_err(|e| format!("could not parse /clear record for thread {}: {e}", thread.as_str()))
}

/// Reads a summary and fails closed when an existing file cannot be read or parsed.
pub fn read_for_branch_checked(
    ledger: &Ledger,
    data: &Path,
    thread: &ThreadId,
    branch_at_seq: Option<Seq>,
) -> Result<Option<CompactRecord>, String> {
    Ok(read_checked(ledger, data, thread)?.and_then(|r| r.if_applicable(branch_at_seq)))
}

/// Resolves the newest applicable `/clear` or non-empty summary cutoff for `thread` or any
/// ancestor branch (failing closed on corrupt records or parent thread read errors).
pub fn resolve_cutoff_for_thread(
    ledger: &Ledger,
    data: &Path,
    thread: &Thread,
) -> Result<Option<CompactRecord>, String> {
    resolve_cutoff_with(ledger, data, thread, |id| ledger.thread(id))
}

/// Like [`resolve_cutoff_for_thread`], with injectable parent-thread lookup for tests.
pub fn resolve_cutoff_with(
    ledger: &Ledger,
    data: &Path,
    thread: &Thread,
    mut read_thread: impl FnMut(&ThreadId) -> crate::ledger::Result<Option<Thread>>,
) -> Result<Option<CompactRecord>, String> {
    // Always honor the thread's own record when present — even after undoing the first
    // `/compact` or `/clear` (empty summary, `!is_clear`) — so `suppressed_after_undo` and
    // `threshold_override` survive and a branch does not fall back to its parent's summary.
    if let Some(rec) = read_for_branch_checked(ledger, data, &thread.id, None)? {
        return Ok(Some(rec));
    }
    let mut next = thread.branch.clone();
    let mut effective_at: Option<Seq> = None;
    let mut seen = std::collections::HashSet::new();
    while let Some((parent_id, at_seq)) = next {
        if !seen.insert(parent_id.clone()) || seen.len() > 32 {
            break;
        }
        let bound = effective_at.map_or(at_seq, |prev| prev.min(at_seq));
        effective_at = Some(bound);
        if let Some(rec) = read_for_branch_checked(ledger, data, &parent_id, Some(bound))?
            && (rec.is_clear() || !rec.summary.is_empty())
        {
            return Ok(Some(rec));
        }
        next = read_thread(&parent_id)
            .map_err(|e| format!("could not read parent thread {}: {e}", parent_id.as_str()))?
            .and_then(|t| t.branch);
    }
    Ok(None)
}

const TOOL_SNIPPET_EDGE: usize = 200;

fn shorten_tool_output(out: &str) -> String {
    let count = out.chars().count();
    if count <= TOOL_SNIPPET_EDGE * 3 {
        return out.to_owned();
    }
    let at = |n: usize| out.char_indices().nth(n).map_or(out.len(), |(i, _)| i);
    let head_end = text::snap_to_grapheme_boundary(&out[..at(TOOL_SNIPPET_EDGE + 64)], at(TOOL_SNIPPET_EDGE));
    let tail_from = at(count - TOOL_SNIPPET_EDGE);
    let tail_start = tail_from + text::next_grapheme_offset(&out[tail_from..], 0);
    let gone = out[head_end..tail_start].chars().count();
    format!("{}\n[… {gone} characters omitted …]\n{}", &out[..head_end], &out[tail_start..])
}

/// Formats one entry as plain text for the summarizer, optionally shortening long tool outputs.
pub fn format_summary_entry(entry: &Entry, shorten_tools: bool) -> Option<String> {
    match &entry.body {
        Body::Message { role, text, .. } => {
            let who = if *role == Role::User { "User" } else { "Assistant" };
            Some(format!("{who}: {text}"))
        }
        Body::Tool { name, input, result, .. } => {
            let raw_out = result.as_ref().map_or("", |(_, o)| o.as_str());
            let out = if shorten_tools { shorten_tool_output(raw_out) } else { raw_out.to_owned() };
            if out.is_empty() {
                Some(format!("Tool {name}({input})"))
            } else {
                Some(format!("Tool {name}({input}) -> {out}"))
            }
        }
        Body::Spec { text, .. } => Some(format!("Locked spec: {text}")),
        _ => None,
    }
}

/// Splits `text` at grapheme boundaries into pieces each estimating `<= max_tokens`.
pub fn slice_to_token_budget(text_in: &str, max_tokens: u32) -> Vec<String> {
    let limit = max_tokens.max(16);
    if context::estimate(text_in) <= limit {
        return vec![text_in.to_owned()];
    }
    let mut out = Vec::new();
    let mut rest = text_in;
    while !rest.is_empty() {
        if context::estimate(rest) <= limit {
            out.push(rest.to_owned());
            break;
        }
        let indices: Vec<usize> = rest.char_indices().map(|(i, _)| i).collect();
        let (mut low, mut high) = (1usize, indices.len());
        while low < high {
            let mid = low + (high - low).div_ceil(2);
            let cut = indices.get(mid).copied().unwrap_or(rest.len());
            if context::estimate(&rest[..cut]) <= limit {
                low = mid;
            } else {
                high = mid - 1;
            }
        }
        let approx = indices.get(low).copied().unwrap_or(rest.len());
        let mut cut = text::snap_to_grapheme_boundary(rest, approx);
        if cut == 0 {
            cut = text::next_grapheme_offset(rest, 0).max(1).min(rest.len());
        }
        out.push(rest[..cut].to_owned());
        rest = &rest[cut..];
    }
    out
}

/// Builds one or more ordered summarization transcripts that each fit inside `input_budget`
/// after reserving room for `system_prompt` and message framing.
///
/// Shortens old tool results first; if still over budget, splits sequentially into chunks that
/// each fit so the caller can summarize incrementally (rolling summary from chunk 1 -> chunk N).
pub fn build_summary_chunks(
    entries: &[&Entry],
    system_prompt: &str,
    input_budget: u32,
) -> Vec<String> {
    let reserve = context::estimate(system_prompt).saturating_add(32);
    let max_chunk_tokens = input_budget.saturating_sub(reserve).max(16);
    let deduped = dedup_file_reads(entries);

    let full_blocks: Vec<String> = deduped
        .iter()
        .filter_map(|e| format_summary_entry(e, false))
        .collect();
    if full_blocks.is_empty() {
        return Vec::new();
    }
    let full_joined = full_blocks.join("\n\n");
    if context::estimate(&full_joined) <= max_chunk_tokens {
        return vec![full_joined];
    }

    // Shorten old tool outputs first before resorting to multi-chunk rolling summaries.
    let short_blocks: Vec<String> = deduped
        .iter()
        .filter_map(|e| format_summary_entry(e, true))
        .collect();
    let short_joined = short_blocks.join("\n\n");
    if context::estimate(&short_joined) <= max_chunk_tokens {
        return vec![short_joined];
    }

    let mut chunks = Vec::new();
    let mut cur = String::new();
    for block in short_blocks {
        let candidate_tokens = if cur.is_empty() {
            context::estimate(&block)
        } else {
            context::estimate(&cur).saturating_add(context::estimate("\n\n")).saturating_add(context::estimate(&block))
        };
        if candidate_tokens <= max_chunk_tokens {
            if !cur.is_empty() {
                cur.push_str("\n\n");
            }
            cur.push_str(&block);
        } else {
            if !cur.is_empty() {
                chunks.push(std::mem::take(&mut cur));
            }
            if context::estimate(&block) <= max_chunk_tokens {
                cur = block;
            } else {
                chunks.extend(slice_to_token_budget(&block, max_chunk_tokens));
            }
        }
    }
    if !cur.is_empty() {
        chunks.push(cur);
    }
    chunks
}

/// Reads and unseals `<data>/compact/<thread>`.
///
/// Missing, unreadable, tampered, or wrong-key/wrong-thread files return `None` without
/// overwriting or deleting the file on disk.
pub fn read(ledger: &Ledger, data: &Path, thread: &ThreadId) -> Option<CompactRecord> {
    read_checked(ledger, data, thread).ok().flatten()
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
        is_clear: false,
        original_tokens: parent_summary.original_tokens,
        summary_tokens,
        focus_note: parent_summary.focus_note.clone(),
        cleared_at_secs: None,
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

/// Structured draft for `"Send result to parent"` (placed in the message box; never sent automatically).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParentReportDraft {
    /// Translation key for the heading template (`"compact.child.report_heading"`).
    pub heading_key: &'static str,
    pub child_title: String,
    pub result_summary: String,
}

/// Builds a structured draft for `"Send result to parent"` using `lang/{en,hi}.json` keys.
pub fn parent_result_draft(child_title: &str, result_summary: &str) -> ParentReportDraft {
    ParentReportDraft {
        heading_key: "compact.child.report_heading",
        child_title: child_title.trim().to_owned(),
        result_summary: result_summary.trim().to_owned(),
    }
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
    if let Err(ref err) = done {
        crate::offline_ledger::record_io_fault_configured(err);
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
            is_clear: false,
            original_tokens: 120_000,
            summary_tokens: 400,
            focus_note: Some("keep branch safety".into()),
            cleared_at_secs: None,
            threshold_override: None,
            suppressed_after_undo: false,
            retried_too_long: false,
            previous: None,
        }
    }

    #[test]
    fn default_policy_is_auto_and_thresholds_clamp_to_input_budget() {
        assert_eq!(CompactPolicy::default(), CompactPolicy::Auto);
        assert_eq!(CompactPolicy::Auto.label_key(), "compact.policy.auto");
        assert_eq!(CompactThreshold::default(), CompactThreshold::Auto80);
        assert_eq!(CompactThreshold::Auto80.label_key(), "compact.threshold.auto80");

        // Auto80: 80% of min(model_window, 400_000).
        assert_eq!(CompactThreshold::Auto80.tokens(128_000), Some(102_400));
        assert_eq!(CompactThreshold::Auto80.tokens(200_000), Some(160_000));
        assert_eq!(CompactThreshold::Auto80.tokens(400_000), Some(320_000));
        assert_eq!(CompactThreshold::Auto80.tokens(1_000_000), Some(320_000));

        // Clamped to input_budget so answer room is always reserved.
        assert_eq!(trigger_threshold(200_000, 158_000, CompactThreshold::Auto80), Some(158_000));
        assert_eq!(trigger_threshold(200_000, 158_000, CompactThreshold::At200k), Some(158_000));
        assert_eq!(trigger_threshold(200_000, 158_000, CompactThreshold::At50k), Some(50_000));
        assert_eq!(trigger_threshold(400_000, 350_000, CompactThreshold::Never), None);

        // Per-thread override wins over global default.
        assert_eq!(
            effective_threshold(CompactThreshold::Auto80, Some(CompactThreshold::At50k)),
            CompactThreshold::At50k
        );
        assert_eq!(
            effective_threshold(CompactThreshold::At100k, None),
            CompactThreshold::At100k
        );

        assert!(!should_offer(158_000, 200_000, 158_000, CompactThreshold::Auto80));
        assert!(should_offer(158_001, 200_000, 158_000, CompactThreshold::Auto80));
        assert!(!should_offer(500_000, 400_000, 350_000, CompactThreshold::Never));

        assert_eq!(
            decide(CompactPolicy::Auto, CompactThreshold::Auto80, 158_001, 200_000, 158_000, false, false),
            CompactAction::AutoCompact
        );
        assert_eq!(
            decide(CompactPolicy::AskMe, CompactThreshold::Auto80, 158_001, 200_000, 158_000, false, false),
            CompactAction::Offer
        );
    }

    #[test]
    fn never_threshold_and_policy_never_auto_compact_even_when_full() {
        // Fits budget -> None.
        assert_eq!(
            decide(CompactPolicy::Auto, CompactThreshold::Never, 150_000, 200_000, 158_000, false, false),
            CompactAction::None
        );
        // Full / overflowing window with Never threshold -> Offer (NEVER AutoCompact!).
        assert_eq!(
            decide(CompactPolicy::Auto, CompactThreshold::Never, 210_000, 200_000, 158_000, false, false),
            CompactAction::Offer
        );
        // Full / overflowing window with Never policy -> Offer (NEVER AutoCompact!).
        assert_eq!(
            decide(CompactPolicy::Never, CompactThreshold::Auto80, 210_000, 200_000, 158_000, false, false),
            CompactAction::Offer
        );
        // Too-long error with Never threshold/policy -> Offer once, then None.
        assert_eq!(on_too_long_error(CompactPolicy::Auto, CompactThreshold::Never, false), CompactAction::Offer);
        assert_eq!(on_too_long_error(CompactPolicy::Never, CompactThreshold::Auto80, false), CompactAction::Offer);
        assert_eq!(on_too_long_error(CompactPolicy::Auto, CompactThreshold::Never, true), CompactAction::None);
    }

    #[test]
    fn undo_suppression_blocks_auto_until_user_asks_or_budget_overflows() {
        // Suppressed and still fits 158k budget -> stays quiet.
        assert_eq!(
            decide(CompactPolicy::Auto, CompactThreshold::Auto80, 155_000, 200_000, 158_000, true, false),
            CompactAction::None
        );
        // User explicitly asks -> runs even when suppressed.
        assert_eq!(
            decide(CompactPolicy::Never, CompactThreshold::Never, 5_000, 200_000, 158_000, true, true),
            CompactAction::AutoCompact
        );
        // Request no longer fits input_budget -> auto-compact wakes up again.
        assert_eq!(
            decide(CompactPolicy::Auto, CompactThreshold::Auto80, 158_001, 200_000, 158_000, true, false),
            CompactAction::AutoCompact
        );
        // Capped window at 400k: 400_001 overflows even for 1M model.
        assert_eq!(
            decide(CompactPolicy::Auto, CompactThreshold::Auto80, 400_001, 1_000_000, 400_000, true, false),
            CompactAction::AutoCompact
        );
    }

    #[test]
    fn clear_uses_explicit_flag_distinct_from_undo_of_first_compact() {
        let dir = TempDir::new("clear");
        let ledger = Ledger::in_memory().unwrap();
        let thread = ThreadId("thread-clear".into());

        // Refuses while answer is running.
        assert_eq!(prepare_clear(10, None, true), Err(ClearError::AnswerRunning));
        assert_eq!(ClearError::AnswerRunning.message_key(), "compact.error.answer_running");

        // Prior summary preserved for Undo.
        let mut prior = record(5, "Existing summary");
        prior.threshold_override = Some(CompactThreshold::At100k);
        let cleared = prepare_clear(12, Some(&prior), false).unwrap();
        assert!(cleared.is_clear());
        assert_eq!(cleared.divider_label_key(), Some("compact.divider.new_start"));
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

        // Undo restores prior summary (is_clear = false), keeps threshold override, sets suppression.
        let undone = loaded.undo();
        assert_eq!(undone.up_to_seq, 5);
        assert_eq!(undone.summary, "Existing summary");
        assert!(!undone.is_clear());
        assert_eq!(undone.threshold_override, Some(CompactThreshold::At100k));
        assert!(undone.suppressed_after_undo);

        // Undo of the FIRST compact (no prior record) has empty summary AND is_clear == false!
        let first_compact = record(8, "first summary");
        let undone_first = first_compact.undo();
        assert_eq!(undone_first.up_to_seq, 0);
        assert!(undone_first.summary.is_empty());
        assert!(!undone_first.is_clear());
        assert_eq!(undone_first.divider_label_key(), None);
        assert!(undone_first.suppressed_after_undo);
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
        assert_eq!(on_too_long_error(CompactPolicy::Auto, CompactThreshold::Auto80, false), CompactAction::AutoCompact);
        assert_eq!(on_too_long_error(CompactPolicy::Auto, CompactThreshold::Auto80, true), CompactAction::None);
        assert_eq!(on_too_long_error(CompactPolicy::AskMe, CompactThreshold::Auto80, false), CompactAction::Offer);
        assert_eq!(on_too_long_error(CompactPolicy::AskMe, CompactThreshold::Auto80, true), CompactAction::None);
    }

    #[test]
    fn split_keeps_about_15k_tokens_at_least_last_question_and_locked_spec() {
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

        let split = split_for_compaction(&entries, KEPT_TAIL_TOKENS);
        assert_eq!(split.up_to_seq, Some(6));
        assert_eq!(
            split.kept_tail.iter().map(|e| e.seq).collect::<Vec<_>>(),
            vec![7, 8, 9, 10]
        );
        assert_eq!(split.locked_spec.unwrap().seq, 2);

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

        let other_path = file_path(&dir.0, &other_thread).unwrap();
        fs::write(&other_path, &raw).unwrap();
        assert_eq!(read(&ledger, &dir.0, &other_thread), None);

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
        assert!(!loaded.is_clear());
        assert!(!loaded.suppressed_after_undo);
        assert!(!loaded.retried_too_long);
        assert!(loaded.threshold_override.is_none());

        let cross = ledger.close_deleted(b"{}").unwrap();
        assert!(ledger.open_compact(&thread, &cross).is_none());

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
        assert_eq!(EVENT_VERSION, 2);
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

        let ev = child_branch_event(&child, &parent, 15, "Child task");
        assert!(matches!(ev, Event::ThreadBranched { at: 15, .. }));
        assert_eq!(EVENT_VERSION, 2);

        let parent_rec = record(15, &"x".repeat(20_000));
        let seed = prepare_child_compact(&parent_rec, Some("Keep exact spec line"), 15);
        assert!(context::estimate(&seed.record.summary) <= MAX_SUMMARY_TOKENS);
        assert_eq!(seed.record.up_to_seq, 15);
        assert_eq!(seed.locked_spec.as_deref(), Some("Keep exact spec line"));
        save(&ledger, &dir.0, &child, &seed.record).unwrap();
        assert_eq!(read(&ledger, &dir.0, &child), Some(seed.record));

        let draft = parent_result_draft("Fix login", "Updated auth check; tests pass.");
        assert_eq!(draft.heading_key, "compact.child.report_heading");
        assert_eq!(draft.child_title, "Fix login");
        assert_eq!(draft.result_summary, "Updated auth check; tests pass.");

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
            msg(7, Role::User, "follow up"),
            read_entry(8, "read_file", r#"{"path":"src/app.rs"}"#, "v4 in tail"),
            read_entry(9, "read_file", r#"{"path":"src/app.rs"}"#, "v5 in tail"),
        ];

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

        assert_eq!(output_of(&entries[1]), "v1 old");
        assert_eq!(output_of(&entries[3]), "v2 older");
        assert_eq!(output_of(split.kept_tail[1]), "v4 in tail");
        assert_eq!(output_of(split.kept_tail[2]), "v5 in tail");
    }

    #[test]
    fn resolve_cutoff_keeps_undone_record_and_blocks_parent_fallback() {
        let tmp = TempDir::new("resolve-undo");
        let key = crate::ledger::Key::generate().unwrap();
        let mut ledger = Ledger::open(&tmp.0, &key).unwrap();
        let proj = ledger.add_project("p", None).unwrap();
        let parent = ledger.start_thread(&proj, None).unwrap();
        let t1 = ledger.begin_turn(&parent, "hello", &ModelRef::new("p", "m"), crate::ledger::Mode::Quick).unwrap();
        ledger.end_turn(&parent, &t1, &ModelRef::new("p", "m"), "world", crate::ledger::TurnOutcome::Done, "").unwrap();
        let at_seq = ledger.entries(&parent).unwrap().last().unwrap().seq;
        let child = ledger.branch(&parent, at_seq).unwrap();

        let parent_rec = CompactRecord {
            up_to_seq: at_seq,
            summary: "PARENT_SUMMARY".into(),
            is_clear: false,
            original_tokens: 1_000,
            summary_tokens: 50,
            focus_note: None,
            cleared_at_secs: None,
            threshold_override: Some(CompactThreshold::At50k),
            suppressed_after_undo: false,
            retried_too_long: false,
            previous: None,
        };
        save(&ledger, &tmp.0, &parent, &parent_rec).unwrap();

        // Child with no own record inherits parent summary.
        let child_meta = ledger.thread(&child).unwrap().unwrap();
        assert_eq!(
            resolve_cutoff_for_thread(&ledger, &tmp.0, &child_meta).unwrap().unwrap().summary,
            "PARENT_SUMMARY"
        );

        // Once child undoes (empty summary, !is_clear, suppressed_after_undo=true, threshold_override=At100k),
        // child's own record MUST win — never dropped and never falling back to parent's summary!
        let undone_child = CompactRecord {
            up_to_seq: 0,
            summary: String::new(),
            is_clear: false,
            original_tokens: 0,
            summary_tokens: 0,
            focus_note: None,
            cleared_at_secs: None,
            threshold_override: Some(CompactThreshold::At100k),
            suppressed_after_undo: true,
            retried_too_long: false,
            previous: None,
        };
        save(&ledger, &tmp.0, &child, &undone_child).unwrap();
        let got = resolve_cutoff_for_thread(&ledger, &tmp.0, &child_meta).unwrap().unwrap();
        assert!(got.suppressed_after_undo, "suppressed_after_undo must survive resolve_cutoff_for_thread");
        assert_eq!(got.threshold_override, Some(CompactThreshold::At100k));
        assert!(got.summary.is_empty(), "parent summary must NOT come back after child undo");
    }

    #[test]
    fn build_summary_chunks_shortens_tools_and_splits_oversized_history() {
        let long_tool_out = "log line 1234567890\n".repeat(300); // ~6,000 chars (~2,000 tokens)
        let tool_entry = Entry {
            seq: 2,
            at_ms: 2_000,
            inherited: false,
            body: Body::Tool {
                id: crate::ledger::CallId("c1".into()),
                name: "bash".into(),
                input: "{}".into(),
                result: Some((crate::ledger::ToolStatus::Done, long_tool_out)),
            },
        };
        let entries = [
            msg(1, Role::User, "check logs"),
            tool_entry,
            msg(3, Role::Assistant, "DECISION_A: keep api stable."),
        ];
        let refs: Vec<&Entry> = entries.iter().collect();
        let prompt = build_summary_prompt(None);

        // 1. Tight budget where shortening old tool output alone makes it fit in 1 chunk.
        let one = build_summary_chunks(&refs, &prompt, 1_200);
        assert_eq!(one.len(), 1, "expected tool shortening to fit in 1 chunk");
        assert!(one[0].contains("omitted"), "expected shortened tool output marker");
        assert!(one[0].contains("DECISION_A"));

        // 2. Oversized history exceeding the budget splits into multiple ordered chunks each within budget.
        let huge = "detailed context segment. ".repeat(400); // ~10,400 chars (~3,467 tokens)
        let big_entries = [
            msg(1, Role::User, &format!("FIRST_PART {huge}")),
            msg(2, Role::Assistant, &format!("MIDDLE_PART {huge}")),
            msg(3, Role::User, &format!("TAIL_DECISION {huge}")),
        ];
        let big_refs: Vec<&Entry> = big_entries.iter().collect();
        let budget = 2_000u32;
        let chunks = build_summary_chunks(&big_refs, &prompt, budget);
        assert!(chunks.len() > 2, "expected multiple chunks, got {}", chunks.len());
        let reserve = context::estimate(&prompt) + 32;
        for (i, ch) in chunks.iter().enumerate() {
            assert!(
                context::estimate(ch) + reserve <= budget,
                "chunk {i} exceeded budget: {} + {reserve} > {budget}",
                context::estimate(ch)
            );
        }
        assert!(chunks.first().unwrap().contains("FIRST_PART"));
        assert!(chunks.iter().any(|c| c.contains("TAIL_DECISION")));
    }

    #[test]
    fn split_for_compaction_ignores_leading_model_switched_without_messages() {
        let entries = [
            Entry {
                seq: 1,
                at_ms: 1000,
                inherited: false,
                body: Body::ModelSwitched {
                    to: ModelRef::new("fake", "narrow"),
                },
            },
            msg(2, Role::User, "first question"),
            msg(3, Role::Assistant, "first answer"),
        ];
        let split = split_for_compaction(&entries, KEPT_TAIL_TOKENS);
        assert_eq!(split.up_to_seq, None);
        assert!(split.to_summarize.is_empty());
        assert_eq!(split.kept_tail.len(), entries.len());
    }
}
