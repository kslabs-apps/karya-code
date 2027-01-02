//! Unified "Waiting for you" list and single answer door (`Spec 24 §§2, 6, 8`).
//!
//! One queue feeds the conversation, the Agents pane, the project list badges, system notices,
//! `karya waiting` in the terminal, and later the phone app (Spec 25). Every answer goes through
//! [`AttentionHub::answer`]; the first answer wins atomically and any later/concurrent caller
//! receives `"already answered on <place>"`.
//!
//! Stored in `<data>/attention.sealed`, sealed with the ledger's key (`AttentionSeal`), so
//! `conversations.db` and `EVENT_VERSION` stay untouched by it.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use ks_utility::atomic::write_atomic;
use ks_utility::sha256::Sha256;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use zeroize::Zeroizing;

use crate::journal;
use crate::ledger::{AttentionSeal, ProjectId, ThreadId};
use crate::provider::{Ask, AskKind};
use crate::tools::Tool;

/// Sealed queue filename inside `<data>/`.
pub const FILE: &str = "attention.sealed";

/// Instruction reminded to every lead so it uses `ask_person` instead of waiting silently in prose.
pub const LEAD_ASK_PERSON_INSTRUCTION: &str =
    "When you need a decision, permission, or confirmation from the person before continuing, always call ask_person(kind, sentence, choices). Do not stop silently with text like \"tell me when you have done it\".";

/// Tool definition exposed to leads (`Spec 24 §2`).
pub const ASK_PERSON: Tool = Tool {
    name: "ask_person",
    about: "Asks the person one clear question that blocks or needs their decision so it appears in Waiting for you, notices, and the terminal. Use instead of waiting silently in prose.",
    input: r#"{"type":"object","properties":{"kind":{"enum":["choice","yes_no","number","text","release"]},"sentence":{"type":"string","description":"one short sentence saying what you need"},"choices":{"type":"array","items":{"type":"string"},"description":"options when kind is choice"},"detail":{"type":"string","description":"optional supporting context or exact command"}},"required":["kind","sentence"]}"#,
};

/// Why a row is waiting for the person (`Spec 24 §2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Reason {
    Release,
    Permission,
    Question,
    Review,
}

impl Reason {
    /// Blocking rows (`Release`, `Permission`, `Question`) always sort above `Review`.
    pub fn is_blocking(self) -> bool {
        matches!(self, Reason::Release | Reason::Permission | Reason::Question)
    }

    /// Plain English one-word label shown in every surface.
    pub fn word(self) -> &'static str {
        match self {
            Reason::Release => "Release",
            Reason::Permission => "Permission",
            Reason::Question => "Question",
            Reason::Review => "Review",
        }
    }
}

/// One selectable answer option for a `Question` or `Release` card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingChoice {
    pub id: String,
    pub label: String,
}

/// One row waiting for the person (`Spec 24 §6`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waiting {
    /// SHA-256 hash-bound id covering exactly what was shown to the person.
    /// If the command, detail, sentence, or choices change, a new id is generated.
    pub id: String,
    pub project: ProjectId,
    pub thread: ThreadId,
    /// Optional helper task id (e.g. `"w3"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    pub reason: Reason,
    pub sentence: String,
    #[serde(default)]
    pub detail: String,
    pub since_ms: u64,
    #[serde(default)]
    pub choices: Vec<WaitingChoice>,
    /// True after restart or provider cancellation (`Delta::AskGone` / EOF) for a `Permission`.
    #[serde(default)]
    pub agent_stopped_waiting: bool,
    /// Original provider `Ask.id` when this row came from a live `Ask`, kept for routing the reply back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask_id: Option<String>,
    /// Optional exact ask kind word (`"command"`, `"change"`, `"helper"`, `"other"`, `"takeover"`)
    /// used to match a one-shot late-answer permit (`07:59` point 3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask_kind: Option<String>,
    /// Optional exact `Ask.what` snapshot for one-shot late-answer permit matching.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask_what: Option<String>,
    /// Optional exact `Ask.detail` snapshot for one-shot late-answer permit matching.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask_detail: Option<String>,
}

/// Where an answer came from (`Spec 24 §6`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AnswerFrom {
    Mac,
    Windows,
    Terminal,
    Phone,
}

impl AnswerFrom {
    pub fn place(self) -> &'static str {
        match self {
            AnswerFrom::Mac => "the Mac",
            AnswerFrom::Windows => "Windows",
            AnswerFrom::Terminal => "the terminal",
            AnswerFrom::Phone => "the phone",
        }
    }
}

/// Typed reply passed through the single [`AttentionHub::answer`] door.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum AnswerReply {
    AllowOnce,
    AllowFiles,
    /// Permanently allows an exact command in this project folder (`D102`). Never from terminal/phone.
    AlwaysAllowCommand,
    Deny,
    Choice(String),
    Text(String),
    Approve,
    NotNow,
    TakeAndSettle,
    SettleWithout,
    SendBack(String),
}

/// Record of the winning answer so a second/concurrent caller is told plainly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnsweredRecord {
    pub by: AnswerFrom,
    pub at_ms: u64,
}

/// Result of calling [`AttentionHub::answer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnswerOutcome {
    Accepted {
        waiting: Box<Waiting>,
        reply: AnswerReply,
        from: AnswerFrom,
    },
    AlreadyAnswered {
        by: AnswerFrom,
        at_ms: u64,
        message: String,
    },
    NotFound,
}

/// Parsed `ask_person` tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskPersonCall {
    pub kind: AskPersonKind,
    pub sentence: String,
    pub choices: Vec<WaitingChoice>,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskPersonKind {
    Choice,
    YesNo,
    Number,
    Text,
    Release,
}

/// Parses and validates the JSON input of `ask_person(kind, sentence, choices, detail)`.
pub fn parse_ask_person(input: &Value) -> Result<AskPersonCall, &'static str> {
    let sentence = input
        .get("sentence")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("ask_person requires a non-empty sentence")?
        .to_owned();
    let kind_str = input
        .get("kind")
        .and_then(Value::as_str)
        .ok_or("ask_person requires kind")?;
    let kind = match kind_str {
        "choice" => AskPersonKind::Choice,
        "yes_no" => AskPersonKind::YesNo,
        "number" => AskPersonKind::Number,
        "text" => AskPersonKind::Text,
        "release" => AskPersonKind::Release,
        _ => return Err("ask_person kind must be choice, yes_no, number, text, or release"),
    };
    let detail = input
        .get("detail")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let raw_choices: Vec<String> = input
        .get("choices")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let choices = match kind {
        AskPersonKind::Choice => {
            if raw_choices.is_empty() {
                return Err("ask_person with kind=choice requires non-empty choices");
            }
            raw_choices
                .into_iter()
                .enumerate()
                .map(|(i, label)| WaitingChoice { id: format!("c{}", i + 1), label })
                .collect()
        }
        AskPersonKind::YesNo => vec![
            WaitingChoice { id: "yes".into(), label: "Yes".into() },
            WaitingChoice { id: "no".into(), label: "No".into() },
        ],
        AskPersonKind::Release => vec![
            WaitingChoice { id: "approve".into(), label: "Approve".into() },
            WaitingChoice { id: "not_now".into(), label: "Not now".into() },
        ],
        AskPersonKind::Number | AskPersonKind::Text => Vec::new(),
    };
    Ok(AskPersonCall { kind, sentence, choices, detail })
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn update_len_prefixed(h: &mut Sha256, tag: &[u8], value: &str) {
    h.update(tag);
    h.update(&(value.len() as u64).to_le_bytes());
    h.update(value.as_bytes());
}

/// Deterministic SHA-256 id binding exactly what was shown to the person.
/// Any change to project, thread, task, reason, sentence, detail, or choices changes the id.
pub fn waiting_id(
    project: &ProjectId,
    thread: &ThreadId,
    task: Option<&str>,
    reason: Reason,
    sentence: &str,
    detail: &str,
    choices: &[WaitingChoice],
) -> String {
    let mut h = Sha256::new();
    h.update(b"ks-code-waiting-v1\0");
    update_len_prefixed(&mut h, b"p", project.as_str());
    update_len_prefixed(&mut h, b"t", thread.as_str());
    update_len_prefixed(&mut h, b"k", task.unwrap_or(""));
    update_len_prefixed(&mut h, b"r", reason.word());
    update_len_prefixed(&mut h, b"s", sentence);
    update_len_prefixed(&mut h, b"d", detail);
    h.update(&(choices.len() as u64).to_le_bytes());
    for c in choices {
        update_len_prefixed(&mut h, b"ci", &c.id);
        update_len_prefixed(&mut h, b"cl", &c.label);
    }
    hex(&h.finish())
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn file_path(data: &Path) -> PathBuf {
    data.join(FILE)
}

const ANSWERED_TTL_MS: u64 = 24 * 60 * 60 * 1_000;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct AttentionFile {
    #[serde(default)]
    pending: Vec<Waiting>,
    #[serde(default)]
    answered: HashMap<String, AnsweredRecord>,
    /// Monotonic counter appended to each new question id so identical repeated commands
    /// and brought-back reviews never collide with an earlier answer (`07:59` point 1).
    #[serde(default)]
    next_seq: u64,
}

fn prune_answered(file: &mut AttentionFile, at_ms: u64) {
    file.answered.retain(|_, rec| at_ms.saturating_sub(rec.at_ms) <= ANSWERED_TTL_MS);
}

fn load_file(seal: &AttentionSeal, data: &Path) -> io::Result<AttentionFile> {
    let path = file_path(data);
    let sealed = match std::fs::read(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(AttentionFile::default()),
        other => other?,
    };
    let text = seal
        .open(&sealed)
        .ok_or_else(|| io::Error::other("the attention list was changed or belongs to another ledger"))?;
    serde_json::from_slice(&text).map_err(io::Error::other)
}

fn save_file(seal: &AttentionSeal, data: &Path, file: &AttentionFile) -> io::Result<()> {
    let path = file_path(data);
    let text = Zeroizing::new(serde_json::to_vec(file).map_err(io::Error::other)?);
    let sealed = seal.close(&text).map_err(io::Error::other)?;
    let mut folder = std::fs::DirBuilder::new();
    folder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
    folder.create(data)?;
    write_atomic(&path, &sealed)?;
    #[cfg(unix)]
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    Ok(())
}

/// Maps a waiting-choice id or typed reply word into an [`AnswerReply`].
/// Shared between the terminal CLI and the side-by-side pane so button labels are never
/// misinterpreted as denials. Note that [`AttentionHub::answer_at`] still refuses
/// [`AnswerReply::AlwaysAllowCommand`] from [`AnswerFrom::Terminal`] and [`AnswerFrom::Phone`].
pub fn parse_waiting_reply(raw: &str, waiting: Option<&Waiting>) -> Option<AnswerReply> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let normalized = trimmed.strip_prefix('/').unwrap_or(trimmed).to_ascii_lowercase();
    match normalized.as_str() {
        "y" | "yes" | "allow" | "allow_once" => Some(AnswerReply::AllowOnce),
        "a" | "files" | "allow_files" => Some(AnswerReply::AllowFiles),
        "always_allow" => Some(AnswerReply::AlwaysAllowCommand),
        "n" | "no" | "deny" => Some(AnswerReply::Deny),
        "approve" => Some(AnswerReply::Approve),
        "not_now" | "notnow" => Some(AnswerReply::NotNow),
        "take" | "take_and_settle" => Some(AnswerReply::TakeAndSettle),
        "settle" | "settle_without" => Some(AnswerReply::SettleWithout),
        other => {
            if let Some(w) = waiting
                && let Ok(num) = other.parse::<usize>()
                && let Some(choice) = num.checked_sub(1).and_then(|i| w.choices.get(i))
            {
                return match choice.id.as_str() {
                    "allow_once" => Some(AnswerReply::AllowOnce),
                    "allow_files" => Some(AnswerReply::AllowFiles),
                    "always_allow" => Some(AnswerReply::AlwaysAllowCommand),
                    "deny" => Some(AnswerReply::Deny),
                    "approve" => Some(AnswerReply::Approve),
                    "not_now" => Some(AnswerReply::NotNow),
                    "take_and_settle" => Some(AnswerReply::TakeAndSettle),
                    "settle_without" => Some(AnswerReply::SettleWithout),
                    id => Some(AnswerReply::Choice(id.to_owned())),
                };
            }
            Some(AnswerReply::Text(trimmed.to_owned()))
        }
    }
}

struct HubInner {
    disk: Option<(PathBuf, AttentionSeal)>,
    file: AttentionFile,
    writable: bool,
    corrupt: bool,
}

impl HubInner {
    fn persist(&self) -> io::Result<()> {
        if !self.writable {
            return Ok(());
        }
        let Some((data, seal)) = &self.disk else { return Ok(()) };
        save_file(seal, data, &self.file)
    }

    fn sort_pending(rows: &mut [Waiting]) {
        rows.sort_by(|a, b| {
            let ka = (!a.reason.is_blocking(), a.since_ms, a.id.as_str());
            let kb = (!b.reason.is_blocking(), b.since_ms, b.id.as_str());
            ka.cmp(&kb)
        });
    }
}

/// Thread-safe unified "Waiting for you" queue and single `answer` door.
/// Never overwrites a corrupt `<data>/attention.sealed` file.
pub struct AttentionHub {
    inner: Mutex<HubInner>,
}

impl AttentionHub {
    /// Opens `<data>/attention.sealed`.
    /// Per Spec 24 §6, on restart every open row returns intact, while any persisted `Permission`
    /// or live-call `Question` / `Release` whose process ended is marked `agent_stopped_waiting = true`.
    /// Nothing is lost and nothing is answered by itself.
    pub fn open(data: PathBuf, seal: AttentionSeal) -> AttentionHub {
        let (mut file, writable, corrupt) = match load_file(&seal, &data) {
            Ok(file) => (file, true, false),
            Err(_) => (AttentionFile::default(), false, true),
        };
        let mut changed = Vec::new();
        for row in &mut file.pending {
            let from_live_call = row.reason == Reason::Permission
                || (matches!(row.reason, Reason::Question | Reason::Release) && row.ask_id.is_some());
            if from_live_call && !row.agent_stopped_waiting {
                row.agent_stopped_waiting = true;
                changed.push(row.reason);
            }
        }
        prune_answered(&mut file, now_ms());
        let inner = HubInner { disk: Some((data, seal)), file, writable, corrupt };
        if !changed.is_empty() && writable {
            let _ = inner.persist();
            for reason in changed {
                journal::record_agent_stopped_waiting(reason.word());
            }
        }
        AttentionHub { inner: Mutex::new(inner) }
    }

    /// Opens `<data>/attention.sealed` strictly read-only: never modifies `agent_stopped_waiting`
    /// and never writes anything to disk (`07:59` point 6).
    pub fn open_readonly(data: PathBuf, seal: AttentionSeal) -> AttentionHub {
        let (file, corrupt) = match load_file(&seal, &data) {
            Ok(file) => (file, false),
            Err(_) => (AttentionFile::default(), true),
        };
        AttentionHub {
            inner: Mutex::new(HubInner { disk: None, file, writable: false, corrupt }),
        }
    }

    pub fn in_memory() -> AttentionHub {
        AttentionHub {
            inner: Mutex::new(HubInner {
                disk: None,
                file: AttentionFile::default(),
                writable: true,
                corrupt: false,
            }),
        }
    }

    pub fn is_corrupt(&self) -> bool {
        self.lock().corrupt
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HubInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn push_row(&self, mut row: Waiting) -> io::Result<Waiting> {
        let mut inner = self.lock();
        prune_answered(&mut inner.file, row.since_ms);
        if row.reason == Reason::Review
            && let Some(task) = row.task.as_deref()
            && let Some(existing) = inner.file.pending.iter().find(|r| r.reason == Reason::Review && r.thread == row.thread && r.task.as_deref() == Some(task))
        {
            return Ok(existing.clone());
        }
        inner.file.next_seq = inner.file.next_seq.saturating_add(1);
        let seq = inner.file.next_seq;
        row.id = format!("{}-{seq}", row.id);
        inner.file.pending.push(row.clone());
        inner.persist()?;
        journal::record_waiting_started(row.reason.word());
        Ok(row)
    }

    /// Adds a live provider `Ask` as a `Permission` row (or `Review` for `TakeOver`).
    pub fn push_ask(
        &self,
        project: ProjectId,
        thread: ThreadId,
        task: Option<String>,
        ask: &Ask,
        since_ms: u64,
    ) -> io::Result<Waiting> {
        self.push_ask_with_options(
            project,
            thread,
            task,
            ask,
            since_ms,
            ask.kind == AskKind::Command
                && ask.server.is_none()
                && !ask.is_guarded()
                && ask.detail.trim().is_empty(),
        )
    }

    /// Adds a live provider `Ask`, controlling whether `"Always allow this command"` is offered (`D102`).
    pub fn push_ask_with_options(
        &self,
        project: ProjectId,
        thread: ThreadId,
        task: Option<String>,
        ask: &Ask,
        since_ms: u64,
        allow_always_command: bool,
    ) -> io::Result<Waiting> {
        let reason = match ask.kind {
            AskKind::TakeOver => Reason::Review,
            AskKind::Command | AskKind::Change | AskKind::Other | AskKind::Helper => Reason::Permission,
        };
        let sentence = match ask.kind {
            AskKind::Command => format!("Run command: {}", ask.what),
            AskKind::Change => format!("Change file: {}", ask.what),
            AskKind::Helper => format!("Start helper model: {}", ask.what),
            AskKind::TakeOver => format!("Review changes: {}", ask.what),
            AskKind::Other => ask.what.clone(),
        };
        let mut choices = match reason {
            Reason::Permission => {
                let mut v = vec![WaitingChoice { id: "allow_once".into(), label: "Allow once".into() }];
                if ask.files {
                    v.push(WaitingChoice { id: "allow_files".into(), label: "Allow all file changes in this answer".into() });
                }
                if allow_always_command
                    && ask.kind == AskKind::Command
                    && ask.server.is_none()
                    && !ask.is_guarded()
                    && ask.detail.trim().is_empty()
                {
                    v.push(WaitingChoice { id: "always_allow".into(), label: "Always allow this command".into() });
                }
                v.push(WaitingChoice { id: "deny".into(), label: "Don't allow".into() });
                v
            }
            Reason::Review => vec![
                WaitingChoice { id: "take_and_settle".into(), label: "Take changes and settle".into() },
                WaitingChoice { id: "settle_without".into(), label: "Settle without them".into() },
            ],
            Reason::Release | Reason::Question => Vec::new(),
        };
        let detail = if ask.also.is_empty() {
            ask.detail.clone()
        } else {
            format!("{}\nAlso: {}", ask.detail, ask.also.join(", "))
        };
        choices.shrink_to_fit();
        let ask_kind_word = match ask.kind {
            AskKind::Command => "command",
            AskKind::Change => "change",
            AskKind::Helper => "helper",
            AskKind::TakeOver => "takeover",
            AskKind::Other => "other",
        };
        let id = waiting_id(&project, &thread, task.as_deref(), reason, &sentence, &detail, &choices);
        self.push_row(Waiting {
            id,
            project,
            thread,
            task,
            reason,
            sentence,
            detail,
            since_ms,
            choices,
            agent_stopped_waiting: false,
            ask_id: Some(ask.id.clone()),
            ask_kind: Some(ask_kind_word.into()),
            ask_what: Some(ask.what.clone()),
            ask_detail: Some(ask.detail.clone()),
        })
    }

    /// Adds a parsed `ask_person` tool call as a `Question` (or `Release`) row.
    pub fn push_ask_person(
        &self,
        project: ProjectId,
        thread: ThreadId,
        task: Option<String>,
        call: &AskPersonCall,
        since_ms: u64,
    ) -> io::Result<Waiting> {
        self.push_ask_person_with_call(project, thread, task, call, None, since_ms)
    }

    /// Adds a parsed `ask_person` tool call linked to a live tool call `ask_id`.
    pub fn push_ask_person_with_call(
        &self,
        project: ProjectId,
        thread: ThreadId,
        task: Option<String>,
        call: &AskPersonCall,
        ask_id: Option<String>,
        since_ms: u64,
    ) -> io::Result<Waiting> {
        let reason = match call.kind {
            AskPersonKind::Release => Reason::Release,
            AskPersonKind::Choice | AskPersonKind::YesNo | AskPersonKind::Number | AskPersonKind::Text => Reason::Question,
        };
        let id = waiting_id(
            &project,
            &thread,
            task.as_deref(),
            reason,
            &call.sentence,
            &call.detail,
            &call.choices,
        );
        self.push_row(Waiting {
            id,
            project,
            thread,
            task,
            reason,
            sentence: call.sentence.clone(),
            detail: call.detail.clone(),
            since_ms,
            choices: call.choices.clone(),
            agent_stopped_waiting: false,
            ask_id,
            ask_kind: None,
            ask_what: None,
            ask_detail: None,
        })
    }

    /// Adds a finished task needing the person's review.
    pub fn push_review(
        &self,
        project: ProjectId,
        thread: ThreadId,
        task: String,
        sentence: String,
        detail: String,
        since_ms: u64,
    ) -> io::Result<Waiting> {
        let choices = vec![
            WaitingChoice { id: "take_and_settle".into(), label: "Take changes and settle".into() },
            WaitingChoice { id: "settle_without".into(), label: "Settle without them".into() },
        ];
        let id = waiting_id(&project, &thread, Some(&task), Reason::Review, &sentence, &detail, &choices);
        self.push_row(Waiting {
            id,
            project,
            thread,
            task: Some(task),
            reason: Reason::Review,
            sentence,
            detail,
            since_ms,
            choices,
            agent_stopped_waiting: false,
            ask_id: None,
            ask_kind: None,
            ask_what: None,
            ask_detail: None,
        })
    }

    /// Adds a release approval row.
    pub fn push_release(
        &self,
        project: ProjectId,
        thread: ThreadId,
        task: Option<String>,
        sentence: String,
        detail: String,
        since_ms: u64,
    ) -> io::Result<Waiting> {
        let choices = vec![
            WaitingChoice { id: "approve".into(), label: "Approve".into() },
            WaitingChoice { id: "not_now".into(), label: "Not now".into() },
        ];
        let id = waiting_id(&project, &thread, task.as_deref(), Reason::Release, &sentence, &detail, &choices);
        self.push_row(Waiting {
            id,
            project,
            thread,
            task,
            reason: Reason::Release,
            sentence,
            detail,
            since_ms,
            choices,
            agent_stopped_waiting: false,
            ask_id: None,
            ask_kind: None,
            ask_what: None,
            ask_detail: None,
        })
    }

    /// Marks one waiting row as `"the agent stopped waiting"` without losing it.
    pub fn mark_agent_stopped_waiting(&self, id: &str) -> io::Result<bool> {
        let mut inner = self.lock();
        let Some(row) = inner.file.pending.iter_mut().find(|r| r.id == id) else {
            return Ok(false);
        };
        if !row.agent_stopped_waiting {
            row.agent_stopped_waiting = true;
            let reason = row.reason.word();
            inner.persist()?;
            journal::record_agent_stopped_waiting(reason);
        }
        Ok(true)
    }

    /// Keeps the waiting row alive when a provider withdraws an ask (`Delta::AskGone`),
    /// marking it `"the agent stopped waiting"` (`Spec 24 §2`, Claude `07:32`).
    /// Always scopes by BOTH `thread` and `ask_id` so two conversations reusing small
    /// provider ask numbers can never cross-match (`07:59` point 2).
    pub fn mark_ask_gone(&self, thread: &ThreadId, ask_id: &str) -> io::Result<bool> {
        let mut inner = self.lock();
        let Some(row) = inner
            .file
            .pending
            .iter_mut()
            .find(|r| &r.thread == thread && r.ask_id.as_deref() == Some(ask_id) && !r.agent_stopped_waiting)
        else {
            return Ok(false);
        };
        row.agent_stopped_waiting = true;
        let reason = row.reason.word();
        inner.persist()?;
        journal::record_agent_stopped_waiting(reason);
        Ok(true)
    }

    /// Removes pending `Permission` / `Question` / `Release` rows belonging to `thread` when the
    /// person explicitly presses Stop (`07:59` small point).
    pub fn remove_for_thread(&self, thread: &ThreadId) -> io::Result<usize> {
        let mut inner = self.lock();
        let before = inner.file.pending.len();
        inner
            .file
            .pending
            .retain(|r| !(&r.thread == thread && matches!(r.reason, Reason::Permission | Reason::Question | Reason::Release)));
        let removed = before.saturating_sub(inner.file.pending.len());
        if removed > 0 {
            inner.persist()?;
        }
        Ok(removed)
    }

    /// Removes every pending row belonging to `thread` (including `Review`) when deleting a chat
    /// or clearing all chats.
    pub fn remove_all_for_thread(&self, thread: &ThreadId) -> io::Result<usize> {
        let mut inner = self.lock();
        let before = inner.file.pending.len();
        inner.file.pending.retain(|r| &r.thread != thread);
        let removed = before.saturating_sub(inner.file.pending.len());
        if removed > 0 {
            inner.persist()?;
        }
        Ok(removed)
    }

    /// Removes a specific pending row without recording an answer (used when an `"Only read"`
    /// policy denies an ask immediately).
    pub fn drop_pending(&self, id: &str) -> io::Result<bool> {
        let mut inner = self.lock();
        let before = inner.file.pending.len();
        inner.file.pending.retain(|r| r.id != id);
        let removed = inner.file.pending.len() != before;
        if removed {
            inner.persist()?;
        }
        Ok(removed)
    }

    /// Returns a clone of a pending waiting row without mutating it.
    pub fn peek_pending(&self, id: &str) -> Option<Waiting> {
        self.lock().file.pending.iter().find(|r| r.id == id).cloned()
    }

    /// Marks all open `Permission` and live-call `Question`/`Release` rows of `thread` as
    /// `"the agent stopped waiting"` when its program ends.
    pub fn mark_thread_process_ended(&self, thread: &ThreadId) -> io::Result<usize> {
        let mut inner = self.lock();
        let mut changed = Vec::new();
        for row in &mut inner.file.pending {
            let from_live_call = row.reason == Reason::Permission
                || (matches!(row.reason, Reason::Question | Reason::Release) && row.ask_id.is_some());
            if &row.thread == thread && from_live_call && !row.agent_stopped_waiting {
                row.agent_stopped_waiting = true;
                changed.push(row.reason.word());
            }
        }
        if !changed.is_empty() {
            inner.persist()?;
            for reason in &changed {
                journal::record_agent_stopped_waiting(reason);
            }
        }
        Ok(changed.len())
    }

    /// The single answer door (`Spec 24 §6`). First answer wins atomically; subsequent or
    /// concurrent answers get `AnswerOutcome::AlreadyAnswered` with `"already answered on <place>"`.
    pub fn answer(&self, id: &str, reply: AnswerReply, from: AnswerFrom) -> io::Result<AnswerOutcome> {
        self.answer_at(id, reply, from, now_ms())
    }

    /// Like [`AttentionHub::answer`], taking an explicit timestamp (ms) so late-answer tests
    /// can advance the clock without sleeping.
    pub fn answer_at(&self, id: &str, reply: AnswerReply, from: AnswerFrom, at_ms: u64) -> io::Result<AnswerOutcome> {
        if matches!(reply, AnswerReply::AlwaysAllowCommand) && matches!(from, AnswerFrom::Terminal | AnswerFrom::Phone) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Always allow this command can only be set in the app.",
            ));
        }
        let mut inner = self.lock();
        prune_answered(&mut inner.file, at_ms);
        if let Some(prev) = inner.file.answered.get(id) {
            return Ok(AnswerOutcome::AlreadyAnswered {
                by: prev.by,
                at_ms: prev.at_ms,
                message: format!("already answered on {}", prev.by.place()),
            });
        }
        let Some(pos) = inner.file.pending.iter().position(|r| r.id == id) else {
            return Ok(AnswerOutcome::NotFound);
        };
        let waiting = inner.file.pending.remove(pos);
        inner.file.answered.insert(id.to_owned(), AnsweredRecord { by: from, at_ms });
        inner.persist()?;
        let waited_secs = at_ms.saturating_sub(waiting.since_ms) as f64 / 1000.0;
        journal::record_waiting_answered(waiting.reason.word(), waited_secs);
        Ok(AnswerOutcome::Accepted { waiting: Box::new(waiting), reply, from })
    }

    pub fn get(&self, id: &str) -> Option<Waiting> {
        self.lock().file.pending.iter().find(|r| r.id == id).cloned()
    }

    /// All waiting rows in Spec 24 §2 order: blocking first (`Release`, `Permission`, `Question`),
    /// longest wait (`since_ms` smallest) on top, then `Review`.
    pub fn pending(&self) -> Vec<Waiting> {
        let mut rows = self.lock().file.pending.clone();
        HubInner::sort_pending(&mut rows);
        rows
    }

    pub fn pending_for_project(&self, project: &ProjectId) -> Vec<Waiting> {
        let mut rows: Vec<Waiting> = self
            .lock()
            .file
            .pending
            .iter()
            .filter(|r| &r.project == project)
            .cloned()
            .collect();
        HubInner::sort_pending(&mut rows);
        rows
    }

    pub fn count_for_project(&self, project: &ProjectId) -> usize {
        self.lock().file.pending.iter().filter(|r| &r.project == project).count()
    }

    pub fn total_count(&self) -> usize {
        self.lock().file.pending.len()
    }
}

#[cfg(test)]
#[path = "attention_test.rs"]
mod tests;
