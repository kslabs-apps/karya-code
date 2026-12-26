//! Problem journal & token usage log (`Spec 09 Sections 7 & 8`): a small, local-only, append-only
//! JSONL record under `<data>/journal/`.
//!
//! Nothing here ever leaves the computer.
//! - Automatic problem entries take NO free-form error text, prompt, answer, file name, project
//!   name, path, URL, or API key — only allowlisted tags and sanitized provider/model identifiers.
//! - Token usage entries store numbers only (`input_tokens`, `cache_creation_input_tokens`,
//!   `cache_read_input_tokens`, `output_tokens`, `seconds`, `is_helper`).
//! - User-written `"Report a problem"` notes are the ONLY free text in the journal, and they are
//!   always encrypted with the ledger's key (`note_sealed`) — never stored in plain JSONL. Obvious
//!   API key or password patterns are refused before saving.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use ks_utility::atomic::write_atomic;
use serde::{Deserialize, Serialize};

use crate::ledger::Ledger;
use crate::provider::{Problem, Usage};

/// Folder inside the app's data directory.
pub const DIR: &str = "journal";
/// Append-only JSONL file inside [`DIR`].
pub const FILE: &str = "journal.jsonl";
/// Entries older than 30 days are dropped.
pub const MAX_AGE_SECS: u64 = 30 * 24 * 60 * 60;
/// Total size under `<data>/journal/` is capped at 5 MB.
pub const MAX_BYTES: u64 = 5 * 1024 * 1024;
/// Minimum UI freeze duration recorded in the journal (seconds).
pub const FREEZE_SECS: f64 = 2.0;
/// Maximum length of a user-written report note (characters).
pub const MAX_NOTE_CHARS: usize = 200;
/// Maximum length of sanitized provider/model identifiers (characters).
pub const MAX_ID_CHARS: usize = 64;

const KEY_PREFIXES: &[&str] = &["sk-", "pk-", "rk-", "ak-", "AIza", "ghp_", "gho_", "ghu_", "ghs_", "xox", "AKIA", "hf_"];

/// How bad a user-reported problem is (`Spec 09 §7`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Severity {
    CannotWork,
    #[default]
    Annoying,
    Idea,
}

impl Severity {
    pub const ALL: [Severity; 3] = [Severity::CannotWork, Severity::Annoying, Severity::Idea];

    pub const fn key(self) -> &'static str {
        match self {
            Severity::CannotWork => "cannot_work",
            Severity::Annoying => "annoying",
            Severity::Idea => "idea",
        }
    }

    pub const fn word(self) -> &'static str {
        match self {
            Severity::CannotWork => "cannot-work",
            Severity::Annoying => "annoying",
            Severity::Idea => "idea",
        }
    }

    pub fn from_word(word: &str) -> Option<Severity> {
        match word {
            "cannot-work" => Some(Severity::CannotWork),
            "annoying" => Some(Severity::Annoying),
            "idea" => Some(Severity::Idea),
            _ => None,
        }
    }
}

/// Auto-added metadata shown to the user before saving a `"Report a problem"` entry.
#[derive(Debug, Clone, Default)]
pub struct ReportContext<'a> {
    pub place: &'a str,
    pub provider: Option<&'a str>,
    pub model: Option<&'a str>,
}

/// Why saving a user report was refused.
#[derive(Debug)]
pub enum ReportError {
    Empty,
    ContainsSecret,
    Io(io::Error),
}

/// Where a problem or usage record happened. Only fixed allowlisted tags are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Turn,
    Worker,
    Handover,
    Crash,
    Freeze,
    UserReport,
    Attention,
    Startup,
}

impl Place {
    pub const fn word(self) -> &'static str {
        match self {
            Place::Turn => "turn",
            Place::Worker => "worker",
            Place::Handover => "handover",
            Place::Crash => "crash",
            Place::Freeze => "freeze",
            Place::UserReport => "user_report",
            Place::Attention => "attention",
            Place::Startup => "startup",
        }
    }
}

/// What happened. Only fixed allowlisted tags are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    LimitReached,
    Unreachable,
    Broken,
    NotAllowed,
    Rejected,
    NoModel,
    NoProgram,
    OldProgram,
    SignedOut,
    SignedOutHere,
    NoFolder,
    TooLong,
    TooManyRounds,
    Panic,
    Freeze2s,
    HelperFailed,
    Handover,
    Report,
    Usage,
    WaitingStarted,
    WaitingAnswered,
    AgentStoppedWaiting,
    LateAnswerRestarted,
    LateAnswerFailed,
    AppStarted,
    KeyNotOwn,
    KeyNotHandedOver,
    Unknown,
}

impl Kind {
    pub const fn word(self) -> &'static str {
        match self {
            Kind::LimitReached => "limit-reached",
            Kind::Unreachable => "unreachable",
            Kind::Broken => "broken",
            Kind::NotAllowed => "not-allowed",
            Kind::Rejected => "rejected",
            Kind::NoModel => "no-model",
            Kind::NoProgram => "no-program",
            Kind::OldProgram => "old-program",
            Kind::SignedOut => "signed-out",
            Kind::SignedOutHere => "signed-out-here",
            Kind::NoFolder => "no-folder",
            Kind::TooLong => "too-long",
            Kind::TooManyRounds => "too-many-rounds",
            Kind::Panic => "panic",
            Kind::Freeze2s => "freeze-2s",
            Kind::HelperFailed => "helper-failed",
            Kind::Handover => "handover",
            Kind::Report => "report",
            Kind::Usage => "usage",
            Kind::WaitingStarted => "waiting-started",
            Kind::WaitingAnswered => "waiting-answered",
            Kind::AgentStoppedWaiting => "agent-stopped-waiting",
            Kind::LateAnswerRestarted => "late-answer-restarted",
            Kind::LateAnswerFailed => "late-answer-failed",
            Kind::AppStarted => "app-started",
            Kind::KeyNotOwn => "key-not-own",
            Kind::KeyNotHandedOver => "key-not-handed-over",
            Kind::Unknown => "unknown",
        }
    }

    pub fn from_problem(problem: Problem) -> Kind {
        match problem {
            Problem::Unreachable => Kind::Unreachable,
            Problem::NotAllowed => Kind::NotAllowed,
            Problem::LimitReached => Kind::LimitReached,
            Problem::NoModel => Kind::NoModel,
            Problem::Rejected => Kind::Rejected,
            Problem::Broken => Kind::Broken,
            Problem::NoProgram => Kind::NoProgram,
            Problem::OldProgram => Kind::OldProgram,
            Problem::SignedOut => Kind::SignedOut,
            Problem::SignedOutHere => Kind::SignedOutHere,
            Problem::NoFolder => Kind::NoFolder,
        }
    }

    /// Maps an allowlisted problem word to its [`Kind`]. Anything unknown becomes [`Kind::Unknown`]
    /// so arbitrary error text can never slip into the journal.
    pub fn from_word(word: &str) -> Kind {
        match word {
            "limit-reached" => Kind::LimitReached,
            "unreachable" => Kind::Unreachable,
            "broken" => Kind::Broken,
            "not-allowed" => Kind::NotAllowed,
            "rejected" => Kind::Rejected,
            "no-model" => Kind::NoModel,
            "no-program" => Kind::NoProgram,
            "old-program" => Kind::OldProgram,
            "signed-out" => Kind::SignedOut,
            "signed-out-here" => Kind::SignedOutHere,
            "no-folder" => Kind::NoFolder,
            "too-long" => Kind::TooLong,
            "too-many-rounds" => Kind::TooManyRounds,
            "panic" => Kind::Panic,
            "freeze-2s" => Kind::Freeze2s,
            "helper-failed" => Kind::HelperFailed,
            "handover" => Kind::Handover,
            "report" => Kind::Report,
            "usage" => Kind::Usage,
            "waiting-started" => Kind::WaitingStarted,
            "waiting-answered" => Kind::WaitingAnswered,
            "agent-stopped-waiting" => Kind::AgentStoppedWaiting,
            "late-answer-restarted" => Kind::LateAnswerRestarted,
            "late-answer-failed" => Kind::LateAnswerFailed,
            "app-started" => Kind::AppStarted,
            "key-not-own" => Kind::KeyNotOwn,
            "key-not-handed-over" => Kind::KeyNotHandedOver,
            _ => Kind::Unknown,
        }
    }
}

/// One JSONL line in `<data>/journal/journal.jsonl`. Only safe, allowlisted fields exist.
/// Plain free-form text never appears anywhere in this struct.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    pub time: u64,
    pub version: String,
    pub system: String,
    pub place: String,
    pub problem: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seconds: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_creation_input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_read_input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_helper: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_you: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub severity: Option<String>,
    /// Allowlisted attention reason word (`release`, `permission`, `question`, `review`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Hex-encoded XChaCha20-Poly1305 ciphertext sealed with the ledger's key.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note_sealed: Option<String>,
}

impl Entry {
    fn base(place: &str, kind: Kind, now: u64) -> Entry {
        Entry {
            time: now,
            version: env!("CARGO_PKG_VERSION").into(),
            system: system_label().into(),
            place: place.into(),
            problem: kind.word().into(),
            provider: None,
            model: None,
            seconds: None,
            input_tokens: None,
            cache_creation_input_tokens: None,
            cache_read_input_tokens: None,
            output_tokens: None,
            is_helper: None,
            from_you: None,
            severity: None,
            reason: None,
            note_sealed: None,
        }
    }

    /// Short human-readable summary for the `"Report a problem"` context preview (never decrypts).
    pub fn summary(&self) -> String {
        let mut parts = vec![self.place.clone(), self.problem.clone()];
        if let Some(p) = &self.provider {
            parts.push(p.clone());
        }
        if let Some(m) = &self.model {
            parts.push(m.clone());
        }
        if let Some(s) = self.seconds {
            parts.push(format!("{s:.2}s"));
        }
        if self.from_you == Some(true) {
            parts.push("from-you".into());
        }
        parts.join(" · ")
    }
}

struct State {
    data_dir: Option<PathBuf>,
    enabled: bool,
}

fn state() -> &'static RwLock<State> {
    static STATE: OnceLock<RwLock<State>> = OnceLock::new();
    STATE.get_or_init(|| RwLock::new(State { data_dir: None, enabled: true }))
}

pub fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Sets the app's data folder and whether recording is enabled.
pub fn configure(data_dir: PathBuf, enabled: bool) {
    if let Ok(mut s) = state().write() {
        s.data_dir = Some(data_dir);
        s.enabled = enabled;
    }
}

/// Turns recording on or off at runtime.
pub fn set_enabled(enabled: bool) {
    if let Ok(mut s) = state().write() {
        s.enabled = enabled;
    }
}

/// Whether recording is currently enabled.
pub fn is_enabled() -> bool {
    state().read().is_ok_and(|s| s.enabled)
}

fn configured_data_dir() -> Option<PathBuf> {
    state().read().ok().filter(|s| s.enabled).and_then(|s| s.data_dir.clone())
}

/// The `<data>/journal` folder.
pub fn folder_of(data_dir: &Path) -> PathBuf {
    data_dir.join(DIR)
}

/// The `<data>/journal/journal.jsonl` file.
pub fn file_of(data_dir: &Path) -> PathBuf {
    folder_of(data_dir).join(FILE)
}

/// Short OS/architecture label such as `"macos-arm64"` or `"windows-x64"`.
pub fn system_label() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "macos-arm64",
        ("macos", "x86_64") => "macos-x64",
        ("windows", "x86_64") => "windows-x64",
        ("windows", "aarch64") => "windows-arm64",
        ("linux", "x86_64") => "linux-x64",
        ("linux", "aarch64") => "linux-arm64",
        _ => std::env::consts::OS,
    }
}

/// Installs a panic hook (once) that records only `("crash", "panic")`, never the panic payload
/// or source file path.
pub fn install_panic_hook() {
    static INSTALLED: OnceLock<()> = OnceLock::new();
    INSTALLED.get_or_init(|| {
        let before = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            record_panic();
            before(info);
        }));
    });
}

/// Records a turn failure using only its fixed problem tag, sanitized provider/model, and duration.
/// Never accepts any raw error text.
pub fn record_turn_failure(provider: &str, model: &str, problem: Problem, seconds: Option<f64>) {
    if let Some(dir) = configured_data_dir() {
        record_in(&dir, Place::Turn, Kind::from_problem(problem), Some(provider), Some(model), seconds, now_secs());
    }
}

/// Records a turn failure by allowlisted word (e.g. `too-long`, `too-many-rounds`).
pub fn record_turn_failure_word(provider: &str, model: &str, word: &str, seconds: Option<f64>) {
    if let Some(dir) = configured_data_dir() {
        record_in(&dir, Place::Turn, Kind::from_word(word), Some(provider), Some(model), seconds, now_secs());
    }
}

/// Records a helper failure without capturing any report or error text.
pub fn record_worker_failure(provider: &str, model: &str, seconds: Option<f64>) {
    if let Some(dir) = configured_data_dir() {
        record_in(&dir, Place::Worker, Kind::HelperFailed, Some(provider), Some(model), seconds, now_secs());
    }
}

/// Records a handover event without capturing any thread or project data.
pub fn record_handover(provider: &str, model: &str) {
    if let Some(dir) = configured_data_dir() {
        record_in(&dir, Place::Handover, Kind::Handover, Some(provider), Some(model), None, now_secs());
    }
}

/// Records a panic with no payload message and no file path.
pub fn record_panic() {
    if let Some(dir) = configured_data_dir() {
        record_in(&dir, Place::Crash, Kind::Panic, None, None, None, now_secs());
    }
}

/// Records a UI stall when `seconds >= FREEZE_SECS`. Returns `true` if recorded.
pub fn record_freeze(seconds: f64) -> bool {
    if !seconds.is_finite() || seconds < FREEZE_SECS {
        return false;
    }
    let Some(dir) = configured_data_dir() else { return false };
    record_freeze_in(&dir, seconds, now_secs())
}

/// Writes a freeze entry into `data_dir` when `seconds >= FREEZE_SECS`.
pub fn record_freeze_in(data_dir: &Path, seconds: f64, now: u64) -> bool {
    if !seconds.is_finite() || seconds < FREEZE_SECS {
        return false;
    }
    record_in(data_dir, Place::Freeze, Kind::Freeze2s, None, None, Some(seconds), now);
    true
}

fn allowlisted_reason(reason: &str) -> &'static str {
    match reason {
        "release" | "Release" => "release",
        "permission" | "Permission" => "permission",
        "question" | "Question" => "question",
        "review" | "Review" => "review",
        _ => "unknown",
    }
}

fn record_attention_in(data_dir: &Path, kind: Kind, reason: Option<&str>, seconds: Option<f64>, now: u64) {
    let mut entry = Entry::base(Place::Attention.word(), kind, now);
    entry.reason = reason.map(|r| allowlisted_reason(r).into());
    entry.seconds = clean_seconds(seconds);
    let _ = write_entry(data_dir, &entry, now);
}

/// Records that a question started waiting (fixed reason word only, zero free text).
pub fn record_waiting_started(reason: &str) {
    if let Some(dir) = configured_data_dir() {
        record_attention_in(&dir, Kind::WaitingStarted, Some(reason), None, now_secs());
    }
}

/// Records that a waiting question was answered and how many seconds it waited.
pub fn record_waiting_answered(reason: &str, waited_secs: f64) {
    if let Some(dir) = configured_data_dir() {
        record_attention_in(&dir, Kind::WaitingAnswered, Some(reason), Some(waited_secs), now_secs());
    }
}

/// Records that an agent stopped waiting while a question remained open.
pub fn record_agent_stopped_waiting(reason: &str) {
    if let Some(dir) = configured_data_dir() {
        record_attention_in(&dir, Kind::AgentStoppedWaiting, Some(reason), None, now_secs());
    }
}

/// Records whether restarting an ended agent after a late answer worked or failed.
pub fn record_late_answer_restart(worked: bool) {
    if let Some(dir) = configured_data_dir() {
        let kind = if worked { Kind::LateAnswerRestarted } else { Kind::LateAnswerFailed };
        record_attention_in(&dir, kind, None, None, now_secs());
    }
}

/// Records a fixed permission mode word (`bypass-on`, `bypass-off`, or `always-allowed`).
/// Never writes commands, paths, or free text (`D102`).
pub fn record_permission_event(word: &str) {
    let allowed = match word {
        "bypass-on" | "bypass-off" | "always-allowed" => word,
        _ => return,
    };
    if let Some(dir) = configured_data_dir() {
        record_attention_in(&dir, Kind::WaitingAnswered, Some(allowed), None, now_secs());
    }
}

/// Records the app's startup duration (numbers only).
pub fn record_app_start(seconds: f64) {
    if let Some(dir) = configured_data_dir() {
        record_in(&dir, Place::Startup, Kind::AppStarted, None, None, Some(seconds), now_secs());
    }
}

/// Records that this version could not make the Keychain entry of the ledger's key its own: the next start may ask.
/// Nothing of the key or its name.
pub fn record_key_not_own() {
    if let Some(dir) = configured_data_dir() {
        record_in(&dir, Place::Startup, Kind::KeyNotOwn, None, None, None, now_secs());
    }
}

/// Records that the key was not handed over to the new version at an update, which will ask once.
pub fn record_key_not_handed_over() {
    if let Some(dir) = configured_data_dir() {
        record_in(&dir, Place::Handover, Kind::KeyNotHandedOver, None, None, None, now_secs());
    }
}

/// Records numbers-only token usage for a completed answer or helper (`Spec 09 §8`).
pub fn record_usage(provider: &str, model: &str, usage: Usage, seconds: Option<f64>, is_helper: bool) {
    if let Some(dir) = configured_data_dir() {
        record_usage_in(&dir, provider, model, usage, seconds, is_helper, now_secs());
    }
}

/// Writes a numbers-only token usage entry into `data_dir`.
pub fn record_usage_in(data_dir: &Path, provider: &str, model: &str, usage: Usage, seconds: Option<f64>, is_helper: bool, now: u64) {
    let place = if is_helper { Place::Worker } else { Place::Turn };
    let mut entry = Entry::base(place.word(), Kind::Usage, now);
    entry.provider = sanitize_id(provider);
    entry.model = sanitize_id(model);
    entry.seconds = clean_seconds(seconds);
    entry.input_tokens = usage.input_tokens;
    entry.cache_creation_input_tokens = usage.cache_creation_input_tokens;
    entry.cache_read_input_tokens = usage.cache_read_input_tokens;
    entry.output_tokens = usage.output_tokens;
    entry.is_helper = Some(is_helper);
    let _ = write_entry(data_dir, &entry, now);
}

/// Saves a `"Report a problem"` entry marked `"from you"` into `data_dir`.
/// Refuses obvious API keys or passwords with [`ReportError::ContainsSecret`], and seals the user's
/// cleaned sentence with the ledger's key so it is never stored in plain JSONL.
pub fn record_report_in(data_dir: &Path, ledger: &Ledger, raw: &str, severity: Severity, ctx: ReportContext<'_>, now: u64) -> Result<(), ReportError> {
    let single = single_line(raw);
    if single.is_empty() {
        return Err(ReportError::Empty);
    }
    if contains_secret_or_password(&single) {
        return Err(ReportError::ContainsSecret);
    }
    let clipped: String = single.chars().take(MAX_NOTE_CHARS).collect();
    let sealed = ledger.close_note(clipped.as_bytes()).map_err(|e| ReportError::Io(io::Error::other(e.to_string())))?;
    let mut entry = Entry::base(sanitize_id(ctx.place).as_deref().unwrap_or(Place::UserReport.word()), Kind::Report, now);
    entry.provider = ctx.provider.and_then(sanitize_id);
    entry.model = ctx.model.and_then(sanitize_id);
    entry.from_you = Some(true);
    entry.severity = Some(severity.word().into());
    entry.note_sealed = Some(hex_encode(&sealed));
    write_entry(data_dir, &entry, now).map_err(ReportError::Io)
}

/// Decrypts a sealed user report note using the ledger's key.
pub fn open_report_note(ledger: &Ledger, entry: &Entry) -> Option<String> {
    let bytes = hex_decode(entry.note_sealed.as_deref()?)?;
    let plain = ledger.open_note(&bytes)?;
    String::from_utf8(plain.to_vec()).ok()
}

/// Returns the last `limit` journal entries from `data_dir` (newest last).
pub fn recent_entries_in(data_dir: &Path, limit: usize) -> Vec<Entry> {
    if limit == 0 {
        return Vec::new();
    }
    let Ok(content) = fs::read_to_string(file_of(data_dir)) else { return Vec::new() };
    let all: Vec<Entry> = content.lines().filter_map(|line| serde_json::from_str(line.trim()).ok()).collect();
    let start = all.len().saturating_sub(limit);
    all.into_iter().skip(start).collect()
}

/// Records an automatic (note-less) problem entry into `data_dir`, ignoring I/O errors so journal
/// problems never break the app.
pub fn record_in(data_dir: &Path, place: Place, kind: Kind, provider: Option<&str>, model: Option<&str>, seconds: Option<f64>, now: u64) {
    let mut entry = Entry::base(place.word(), kind, now);
    entry.provider = provider.and_then(sanitize_id);
    entry.model = model.and_then(sanitize_id);
    entry.seconds = clean_seconds(seconds);
    let _ = write_entry(data_dir, &entry, now);
}

/// A decrypted `"from you"` report ready to show in Settings (kept in memory only, never written to disk).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedReport {
    pub time: u64,
    pub severity: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub note: String,
}

/// Process-wide lock serializing journal append, prune, and delete so concurrent helpers never lose lines.
static WRITE_LOCK: Mutex<()> = Mutex::new(());

fn lock_io() -> std::sync::MutexGuard<'static, ()> {
    WRITE_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Returns up to `limit` most recent `"from you"` reports decrypted in memory using `ledger`.
/// Undecryptable, corrupt, or non-report entries are safely skipped.
pub fn saved_reports_in(data_dir: &Path, ledger: &Ledger, limit: usize) -> Vec<SavedReport> {
    if limit == 0 {
        return Vec::new();
    }
    let mut reports = load_saved_reports(data_dir, ledger, None);
    let start = reports.len().saturating_sub(limit);
    reports.split_off(start)
}

/// Returns ALL `"from you"` reports from the last 30 days (`MAX_AGE_SECS`), newest last.
pub fn saved_reports_last_30_days_in(data_dir: &Path, ledger: &Ledger, now: u64) -> Vec<SavedReport> {
    load_saved_reports(data_dir, ledger, Some(now.saturating_sub(MAX_AGE_SECS)))
}

fn load_saved_reports(data_dir: &Path, ledger: &Ledger, min_time: Option<u64>) -> Vec<SavedReport> {
    let Ok(content) = fs::read_to_string(file_of(data_dir)) else { return Vec::new() };
    content
        .lines()
        .filter_map(|line| serde_json::from_str::<Entry>(line.trim()).ok())
        .filter(|e| e.from_you == Some(true) && min_time.is_none_or(|min| e.time >= min))
        .filter_map(|e| {
            let note = open_report_note(ledger, &e)?;
            Some(SavedReport {
                time: e.time,
                severity: e.severity,
                provider: e.provider,
                model: e.model,
                note,
            })
        })
        .collect()
}

/// Formats a Unix timestamp (seconds) as a UTC calendar date `YYYY-MM-DD`.
pub fn format_date(unix_secs: u64) -> String {
    let z = (unix_secs / 86_400) as i64 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

/// Appends `entry` to `<data_dir>/journal/journal.jsonl` and prunes when over age or size limits.
pub fn write_entry(data_dir: &Path, entry: &Entry, now: u64) -> io::Result<()> {
    let _guard = lock_io();
    let dir = folder_of(data_dir);
    make_private(&dir)?;
    let path = dir.join(FILE);
    let mut line = serde_json::to_string(entry).map_err(io::Error::other)?;
    line.push('\n');
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&path)?;
    #[cfg(unix)]
    fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    file.write_all(line.as_bytes())?;
    drop(file);
    if needs_prune(&dir, &path, now) {
        prune_dir_locked(&dir, now)?;
    }
    Ok(())
}

/// Deletes every file inside `<data_dir>/journal/`.
pub fn delete_all_in(data_dir: &Path) -> io::Result<()> {
    let _guard = lock_io();
    let dir = folder_of(data_dir);
    if !dir.exists() {
        return Ok(());
    }
    for item in fs::read_dir(&dir)? {
        let path = item?.path();
        if path.is_dir() {
            fs::remove_dir_all(path)?;
        } else {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

/// Deletes every file in the configured journal folder.
pub fn delete_all() -> io::Result<()> {
    let dir = state().read().ok().and_then(|s| s.data_dir.clone());
    match dir {
        Some(dir) => delete_all_in(&dir),
        None => Ok(()),
    }
}

/// Drops lines older than [`MAX_AGE_SECS`] and trims oldest lines so total size under `dir` stays
/// at or below [`MAX_BYTES`].
pub fn prune_dir(dir: &Path, now: u64) -> io::Result<()> {
    let _guard = lock_io();
    prune_dir_locked(dir, now)
}

fn prune_dir_locked(dir: &Path, now: u64) -> io::Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    let path = dir.join(FILE);
    let mut other_bytes = 0u64;
    for item in fs::read_dir(dir)?.flatten() {
        let p = item.path();
        if p != path
            && let Ok(meta) = p.metadata()
        {
            other_bytes = other_bytes.saturating_add(meta.len());
        }
    }
    if !path.exists() {
        return Ok(());
    }
    let content = fs::read_to_string(&path)?;
    let mut kept: Vec<String> = Vec::new();
    let mut kept_bytes = 0u64;
    for raw in content.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) else { continue };
        let Some(time) = value.get("time").and_then(serde_json::Value::as_u64) else { continue };
        if now.saturating_sub(time) > MAX_AGE_SECS {
            continue;
        }
        let len = (trimmed.len() + 1) as u64;
        kept_bytes = kept_bytes.saturating_add(len);
        kept.push(trimmed.to_owned());
    }
    let budget = MAX_BYTES.saturating_sub(other_bytes);
    let mut start = 0usize;
    while kept_bytes > budget && start < kept.len() {
        let len = (kept[start].len() + 1) as u64;
        kept_bytes = kept_bytes.saturating_sub(len);
        start += 1;
    }
    let mut out = String::new();
    for line in &kept[start..] {
        out.push_str(line);
        out.push('\n');
    }
    write_atomic(&path, out.as_bytes())?;
    #[cfg(unix)]
    fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    Ok(())
}

fn needs_prune(dir: &Path, path: &Path, now: u64) -> bool {
    let mut total = 0u64;
    if let Ok(entries) = fs::read_dir(dir) {
        for item in entries.flatten() {
            if let Ok(meta) = item.metadata() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    if total > MAX_BYTES {
        return true;
    }
    let Ok(file) = fs::File::open(path) else { return false };
    let mut buf = [0u8; 512];
    let Ok(n) = io::Read::read(&mut io::BufReader::new(file), &mut buf) else { return false };
    let first_line = buf[..n].split(|b| *b == b'\n').next().unwrap_or(&[]);
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(first_line) else { return false };
    value.get("time").and_then(serde_json::Value::as_u64).is_some_and(|t| now.saturating_sub(t) > MAX_AGE_SECS)
}

/// Sanitizes a provider or model identifier. Allows at most one interior `/` for vendor-prefixed
/// model names (e.g. `nvidia/nemotron-3.5-super-vl-120b`), while rejecting paths, URLs, whitespace,
/// and key-like tokens.
pub fn sanitize_id(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() || s.contains("://") || s.contains("..") || s.starts_with('/') || s.ends_with('/') || s.matches('/').count() > 1 {
        return None;
    }
    if s.split('/').any(|part| part.is_empty() || KEY_PREFIXES.iter().any(|p| part.starts_with(p))) {
        return None;
    }
    if !s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/')) {
        return None;
    }
    let clipped: String = s.chars().take(MAX_ID_CHARS).collect();
    (!clipped.is_empty()).then_some(clipped)
}

/// Returns `true` when `text` looks like it contains an API key, private key, bearer token, or
/// inline password assignment.
pub fn contains_secret_or_password(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if lower.contains("-----begin ") || lower.contains("bearer ") {
        return true;
    }
    for marker in ["password=", "password:", "passwd=", "passwd:", "passphrase=", "passphrase:", "api_key=", "api_key:", "secret_key=", "secret_key:", "access_token=", "access_token:"] {
        if lower.contains(marker) {
            return true;
        }
    }
    if lower.contains("my password is") || lower.contains("the password is") {
        return true;
    }
    for token in text.split_whitespace() {
        let stripped = token.trim_matches(|c: char| matches!(c, '\'' | '"' | ',' | '.' | ';' | ':' | '(' | ')'));
        if KEY_PREFIXES.iter().any(|p| stripped.starts_with(p) && stripped.len() >= p.len() + 8) {
            return true;
        }
    }
    false
}

fn single_line(raw: &str) -> String {
    raw.replace(['\r', '\n', '\t'], " ").split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clean_seconds(seconds: Option<f64>) -> Option<f64> {
    seconds.filter(|s| s.is_finite() && *s >= 0.0).map(|s| (s * 100.0).round() / 100.0)
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    for i in (0..s.len()).step_by(2) {
        out.push(u8::from_str_radix(&s[i..i + 2], 16).ok()?);
    }
    Some(out)
}

fn make_private(folder: &Path) -> io::Result<()> {
    let mut make = DirBuilder::new();
    make.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
    make.create(folder)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ks-code-journal-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn read_all_journal_text(data_dir: &Path) -> String {
        let dir = folder_of(data_dir);
        if !dir.exists() {
            return String::new();
        }
        let mut out = String::new();
        for item in fs::read_dir(&dir).unwrap() {
            let path = item.unwrap().path();
            if path.is_file() {
                out.push_str(&fs::read_to_string(path).unwrap());
            }
        }
        out
    }

    #[test]
    fn privacy_plain_problem_and_usage_lines_and_sealed_report() {
        let dir = temp_dir("privacy");
        let ledger = Ledger::in_memory().unwrap();
        let secret_sentence = "My secret prompt about launching the rocket tomorrow";
        let unix_path = "/Users/alice/secret-project/passwords.txt";
        let win_path = r"C:\Users\alice\secret.txt";
        let url = "https://example.com/private";
        let api_key = "sk-ant-api03-TESTSECRET1234567890";

        // (a) Plain problem lines never accept sensitive values.
        for bad in [secret_sentence, unix_path, win_path, url, api_key] {
            record_in(&dir, Place::Turn, Kind::from_word(bad), Some(bad), Some(bad), Some(1.25), 1_000_000);
        }
        record_in(&dir, Place::Turn, Kind::from_problem(Problem::Unreachable), Some("claude"), Some("claude-sonnet-4-5"), Some(3.456), 1_000_001);

        // (b) Token usage lines are strictly numbers + sanitized provider/model.
        record_usage_in(
            &dir,
            "claude",
            "claude-sonnet-4-5",
            Usage {
                input_tokens: Some(120),
                cache_creation_input_tokens: Some(50),
                cache_read_input_tokens: Some(400),
                output_tokens: Some(85),
            },
            Some(2.5),
            false,
            1_000_002,
        );
        // Attempt to sneak sensitive values through usage provider/model.
        record_usage_in(&dir, api_key, unix_path, Usage { input_tokens: Some(1), ..Default::default() }, Some(0.1), true, 1_000_003);

        // (c) User report refuses API keys & passwords.
        assert!(matches!(record_report_in(&dir, &ledger, &format!("using {api_key}"), Severity::CannotWork, ReportContext { place: "settings", provider: Some("claude"), model: Some("claude-sonnet-4-5") }, 1_000_004), Err(ReportError::ContainsSecret)));
        assert!(matches!(record_report_in(&dir, &ledger, "password=hunter2", Severity::Annoying, ReportContext { place: "settings", provider: None, model: None }, 1_000_005), Err(ReportError::ContainsSecret)));
        assert!(matches!(record_report_in(&dir, &ledger, "   \n  ", Severity::Idea, ReportContext { place: "settings", provider: None, model: None }, 1_000_006), Err(ReportError::Empty)));

        // Safe user report is stored SEALED (never plaintext in JSONL) and opens only with the ledger's key.
        let report_text = "The sidebar froze after switching tabs.";
        record_report_in(&dir, &ledger, report_text, Severity::Annoying, ReportContext { place: "settings", provider: Some("claude"), model: Some("claude-sonnet-4-5") }, 1_000_007).unwrap();

        let dump = read_all_journal_text(&dir);
        for forbidden in [secret_sentence, unix_path, win_path, url, api_key, "TESTSECRET", "passwords.txt", "hunter2", report_text] {
            assert!(!dump.contains(forbidden), "leaked forbidden text {forbidden:?} in:\n{dump}");
        }
        assert!(dump.contains("\"problem\":\"unreachable\""));
        assert!(dump.contains("\"problem\":\"usage\""));
        assert!(dump.contains("\"input_tokens\":120"));
        assert!(dump.contains("\"cache_creation_input_tokens\":50"));
        assert!(dump.contains("\"cache_read_input_tokens\":400"));
        assert!(dump.contains("\"output_tokens\":85"));
        assert!(dump.contains("\"is_helper\":false"));
        assert!(dump.contains("\"from_you\":true"));
        assert!(dump.contains("\"severity\":\"annoying\""));
        assert!(dump.contains("\"note_sealed\":\""));

        let last = recent_entries_in(&dir, 1).pop().unwrap();
        assert_eq!(open_report_note(&ledger, &last).as_deref(), Some(report_text));
        let other_ledger = Ledger::in_memory().unwrap();
        assert!(open_report_note(&other_ledger, &last).is_none(), "another ledger must not open a sealed report");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prunes_entries_older_than_30_days() {
        let dir = temp_dir("prune-age");
        let now = 2_000_000_000u64;
        let old = now - MAX_AGE_SECS - 10;
        let recent = now - MAX_AGE_SECS + 10;
        record_in(&dir, Place::Turn, Kind::Broken, Some("claude"), Some("old-model"), None, old);
        record_in(&dir, Place::Turn, Kind::LimitReached, Some("claude"), Some("recent-model"), None, recent);
        // Writing a current entry at `now` triggers age pruning against `now`.
        record_in(&dir, Place::Turn, Kind::Broken, Some("claude"), Some("now-model"), None, now);

        let dump = read_all_journal_text(&dir);
        assert!(!dump.contains("old-model"), "entry older than 30 days should be pruned");
        assert!(dump.contains("recent-model"), "recent entry should be kept");
        assert!(dump.contains("now-model"), "current entry should be kept");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn caps_total_size_at_5mb_keeping_newest() {
        let dir = temp_dir("size-cap");
        let jdir = folder_of(&dir);
        make_private(&jdir).unwrap();
        let path = jdir.join(FILE);
        let now = 2_000_000_000u64;
        let mut big = String::new();
        let pad = "a".repeat(360);
        let mut i = 0u64;
        while (big.len() as u64) < MAX_BYTES + 200_000 {
            let mut entry = Entry::base(Place::Turn.word(), Kind::Usage, now - 1000 + i);
            entry.provider = Some("claude".into());
            entry.note_sealed = Some(format!("{i:04x}{pad}"));
            big.push_str(&serde_json::to_string(&entry).unwrap());
            big.push('\n');
            i += 1;
        }
        fs::write(&path, big).unwrap();
        assert!(fs::metadata(&path).unwrap().len() > MAX_BYTES);

        // One more write triggers pruning.
        record_in(&dir, Place::Turn, Kind::Broken, Some("newest-prov"), Some("newest-model"), None, now);
        let len = fs::metadata(&path).unwrap().len();
        assert!(len <= MAX_BYTES, "journal size {len} exceeded {MAX_BYTES}");
        let dump = read_all_journal_text(&dir);
        assert!(dump.contains("newest-model"), "newest entry must be kept");
        assert!(!dump.contains(&format!("\"0000{pad}\"")), "oldest entry must be dropped");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn off_switch_and_delete_all() {
        let dir = temp_dir("toggle-delete");
        configure(dir.clone(), false);
        assert!(!is_enabled());
        record_turn_failure("claude", "claude-sonnet-4-5", Problem::Broken, Some(1.0));
        record_usage("claude", "claude-sonnet-4-5", Usage { input_tokens: Some(10), ..Default::default() }, Some(0.5), false);
        assert!(read_all_journal_text(&dir).is_empty(), "disabled journal must write nothing");
        assert!(!record_freeze(3.0), "disabled journal must not record freezes");

        set_enabled(true);
        assert!(is_enabled());
        record_in(&dir, Place::Crash, Kind::Panic, None, None, None, 100);
        assert!(!read_all_journal_text(&dir).is_empty());

        delete_all_in(&dir).unwrap();
        assert!(read_all_journal_text(&dir).is_empty(), "delete_all must remove journal contents");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn report_strips_newlines_and_caps_length() {
        let dir = temp_dir("report-cap");
        let ledger = Ledger::in_memory().unwrap();
        let long = format!("first line\nsecond line\r\n{}", "a".repeat(350));
        record_report_in(&dir, &ledger, &long, Severity::Idea, ReportContext { place: "settings", provider: None, model: None }, 1_000).unwrap();
        let last = recent_entries_in(&dir, 1).pop().unwrap();
        let note = open_report_note(&ledger, &last).unwrap();
        assert!(!note.contains('\n') && !note.contains('\r'));
        assert!(note.starts_with("first line second line "));
        assert_eq!(note.chars().count(), MAX_NOTE_CHARS);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitize_id_allows_single_vendor_slash_only() {
        assert_eq!(sanitize_id("nvidia/nemotron-3.5-super-vl-120b").as_deref(), Some("nvidia/nemotron-3.5-super-vl-120b"));
        assert_eq!(sanitize_id("qwen/qwen4-35b-a3b").as_deref(), Some("qwen/qwen4-35b-a3b"));
        assert_eq!(sanitize_id("claude-sonnet-4-5").as_deref(), Some("claude-sonnet-4-5"));
        assert!(sanitize_id("/Users/alice/secret.txt").is_none());
        assert!(sanitize_id("a/b/c").is_none());
        assert!(sanitize_id("nvidia/").is_none());
        assert!(sanitize_id("/nvidia").is_none());
        assert!(sanitize_id("nvidia/sk-ant-api03-TESTSECRET").is_none());
        assert!(sanitize_id("nvidia/..hidden").is_none());
    }

    #[test]
    fn saved_reports_decrypts_own_and_skips_other_ledger_and_corrupt() {
        let dir = temp_dir("saved-reports");
        let ledger = Ledger::in_memory().unwrap();
        let other = Ledger::in_memory().unwrap();
        record_in(&dir, Place::Turn, Kind::Broken, Some("claude"), Some("claude-sonnet-4-5"), Some(1.0), 1_000);
        record_report_in(&dir, &ledger, "First saved note", Severity::Annoying, ReportContext { place: "settings", provider: Some("claude"), model: Some("claude-sonnet-4-5") }, 1_001).unwrap();
        record_report_in(&dir, &other, "Encrypted with another ledger", Severity::CannotWork, ReportContext { place: "settings", provider: None, model: None }, 1_002).unwrap();
        record_report_in(&dir, &ledger, "Second saved note", Severity::Idea, ReportContext { place: "settings", provider: Some("nvidia"), model: Some("nvidia/nemotron-3.5-super-vl-120b") }, 1_003).unwrap();

        let reports = saved_reports_in(&dir, &ledger, 10);
        assert_eq!(reports.len(), 2);
        assert_eq!(reports[0].note, "First saved note");
        assert_eq!(reports[0].severity.as_deref(), Some("annoying"));
        assert_eq!(reports[1].note, "Second saved note");
        assert_eq!(reports[1].model.as_deref(), Some("nvidia/nemotron-3.5-super-vl-120b"));
        assert_eq!(saved_reports_in(&dir, &ledger, 1).len(), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn saved_reports_last_30_days_returns_more_than_five_formats_date_and_maps_severity() {
        let dir = temp_dir("saved-30d");
        let ledger = Ledger::in_memory().unwrap();
        let now = 1_798_070_400u64; // 2026-12-24 UTC
        let old = now - MAX_AGE_SECS - 10;
        record_report_in(&dir, &ledger, "Old note", Severity::Idea, ReportContext { place: "settings", provider: None, model: None }, old).unwrap();
        for i in 0..7u64 {
            record_report_in(
                &dir,
                &ledger,
                &format!("Recent note {i}"),
                Severity::CannotWork,
                ReportContext { place: "settings", provider: Some("claude"), model: None },
                now - 100 + i,
            )
            .unwrap();
        }
        let reports = saved_reports_last_30_days_in(&dir, &ledger, now);
        assert_eq!(reports.len(), 7, "all 7 reports in last 30 days must be returned");
        assert!(reports.iter().all(|r| r.note != "Old note"));
        assert_eq!(format_date(0), "1970-01-01");
        assert_eq!(format_date(now), "2026-12-24");
        assert_eq!(Severity::from_word("cannot-work"), Some(Severity::CannotWork));
        assert_eq!(Severity::from_word("annoying"), Some(Severity::Annoying));
        assert_eq!(Severity::from_word("idea"), Some(Severity::Idea));
        assert_eq!(Severity::from_word("unknown"), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_writes_during_prune_lose_zero_entries() {
        let dir = temp_dir("concurrent");
        let now = 2_000_000_000u64;
        // Seed one expired line so the first writer triggers prune_dir.
        record_in(&dir, Place::Turn, Kind::Broken, Some("seed"), Some("expired"), None, now - MAX_AGE_SECS - 10);
        std::thread::scope(|scope| {
            for t in 0..12 {
                let d = dir.clone();
                scope.spawn(move || {
                    for i in 0..20 {
                        record_in(&d, Place::Worker, Kind::Usage, Some(&format!("p{t}")), Some(&format!("m{i}")), Some(0.1), now + i as u64);
                    }
                });
            }
        });
        let dump = read_all_journal_text(&dir);
        let kept = dump.lines().filter(|l| !l.trim().is_empty()).count();
        assert_eq!(kept, 12 * 20, "expected all 240 concurrent entries after pruning expired seed");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn handover_records_sanitized_entry() {
        let dir = temp_dir("handover");
        record_in(&dir, Place::Handover, Kind::Handover, Some("nvidia"), Some("nvidia/nemotron-3.5-super-vl-120b"), None, 1_500);
        let dump = read_all_journal_text(&dir);
        assert!(dump.contains("\"place\":\"handover\""));
        assert!(dump.contains("\"problem\":\"handover\""));
        assert!(dump.contains("\"model\":\"nvidia/nemotron-3.5-super-vl-120b\""));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn freeze_threshold_is_two_seconds() {
        let dir = temp_dir("freeze");
        assert!(!record_freeze_in(&dir, 1.99, 1_000));
        assert!(!record_freeze_in(&dir, f64::NAN, 1_000));
        assert!(read_all_journal_text(&dir).is_empty());
        assert!(record_freeze_in(&dir, 2.0, 1_000));
        let dump = read_all_journal_text(&dir);
        assert!(dump.contains("\"place\":\"freeze\""));
        assert!(dump.contains("\"problem\":\"freeze-2s\""));
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn journal_file_created_and_pruned_with_0600_mode() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("mode-0600");
        let path = file_of(&dir);
        write_entry(&dir, &Entry::base("turn", Kind::Broken, 1_700_000_000), 1_700_000_000).unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "journal.jsonl must be owner-only 0600 after write");

        prune_dir(&folder_of(&dir), 1_700_000_001).unwrap();
        let mode_after_prune = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode_after_prune, 0o600, "journal.jsonl must stay 0600 after prune");
        let _ = fs::remove_dir_all(&dir);
    }
}
