//! Ordered task chains ("Tasks in order", Spec 29 §2) stored outside the ledger in
//! `<data>/chains/<project_id>`, sealed with the ledger's key (`ChainSeal`). Keeping chains out
//! of `conversations.db` ensures Karya Code 1.5.0 continues to open the ledger without unknown
//! events.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use ks_utility::atomic::write_atomic;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::ledger::{ChainSeal, Ledger, ModelRef, ProjectId};
use crate::projects_store::valid_project_id;

const DIR: &str = "chains";
const MAX_CHECK_TAIL_CHARS: usize = 2000;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn trim_tail(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    let count = trimmed.chars().count();
    if count <= max_chars {
        return trimmed.to_owned();
    }
    trimmed.chars().skip(count - max_chars).collect()
}

fn normalize_opt(value: Option<String>) -> Option<String> {
    value.and_then(|s| {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        }
    })
}

/// Execution state of a single step in a [`TaskChain`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChainStepState {
    Pending,
    Running,
    Checking,
    Done,
    Failed,
    Paused,
}

/// Why a [`TaskChain`] paused and waits for the person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", content = "detail", rename_all = "kebab-case")]
pub enum PauseReason {
    OpenQuestion,
    ModelLimit,
    Stopped,
    Restarted,
    CheckFailed(String),
    NoCheckPause,
}

/// Lifecycle state of a [`TaskChain`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", content = "pause", rename_all = "kebab-case")]
pub enum ChainState {
    Idle,
    Running,
    Paused(PauseReason),
    ReviewReady,
    Done,
}

/// One ordered task inside a [`TaskChain`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChainStep {
    pub id: String,
    pub text: String,
    pub model: ModelRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_command: Option<String>,
    pub state: ChainStepState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
    #[serde(default)]
    pub retried_check: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

/// A list of tasks that run one after another, each in its own helper worktree copy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskChain {
    pub id: String,
    pub project: ProjectId,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_command: Option<String>,
    #[serde(default)]
    pub go_on_without_check: bool,
    #[serde(default)]
    pub steps: Vec<ChainStep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_index: Option<usize>,
    pub state: ChainState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_summary: Option<String>,
    #[serde(default)]
    pub updated_ms: u64,
}

impl TaskChain {
    /// Returns the effective check command for `step`: the step's own command if set, else the
    /// list-wide command.
    pub fn effective_check(&self, step: &ChainStep) -> Option<String> {
        step.check_command
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.check_command
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .map(str::to_owned)
    }

    /// Returns the final branch and commit SHA of the last completed step (used to build the
    /// single Review row at the end of the chain).
    pub fn final_branch(&self) -> (Option<String>, Option<String>) {
        self.steps
            .iter()
            .rev()
            .find(|s| s.branch.is_some())
            .map(|s| (s.branch.clone(), s.head_sha.clone()))
            .unwrap_or((None, None))
    }

    /// Builds a concise summary of all steps for the single Review row.
    pub fn build_review_summary(&self) -> String {
        let mut lines = Vec::with_capacity(self.steps.len() + 1);
        lines.push(format!("{} ({} tasks)", self.title, self.steps.len()));
        for (i, step) in self.steps.iter().enumerate() {
            let short_text: String = step.text.lines().next().unwrap_or("").trim().chars().take(80).collect();
            let branch = step.branch.as_deref().unwrap_or("-");
            let sha = step
                .head_sha
                .as_deref()
                .map(|h| &h[..h.len().min(7)])
                .unwrap_or("-");
            lines.push(format!("{}. {} [{} @ {}]", i + 1, short_text, branch, sha));
        }
        lines.join("\n")
    }
}

/// How the helper copy for a step should be initialized (mirrors `workers::CopyPlan`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepCopyPlan {
    Fresh,
    FromBranch(String),
}

/// Instruction returned to `Shell` for launching or retrying a chain step as a helper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepPlan {
    pub chain_id: String,
    pub step_index: usize,
    pub step_id: String,
    pub text: String,
    pub model: ModelRef,
    pub check_command: Option<String>,
    pub copy: StepCopyPlan,
    pub retry_output: Option<String>,
}

/// Next action after a step's helper finishes its turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepFinishedAction {
    RunCheck {
        chain_id: String,
        step_index: usize,
        command: String,
    },
    StartNext(StepPlan),
    Paused(PauseReason),
    ReviewReady {
        chain_id: String,
        branch: Option<String>,
        head_sha: Option<String>,
        summary: String,
    },
}

/// Next action after running a step's check command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckResultAction {
    StartNext(StepPlan),
    RetryWithOutput(String),
    Paused(PauseReason),
    ReviewReady {
        chain_id: String,
        branch: Option<String>,
        head_sha: Option<String>,
        summary: String,
    },
}

/// Persisted list of chains for one project in `<data>/chains/<project_id>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChainFile {
    #[serde(default = "default_one")]
    pub next_chain_id: usize,
    #[serde(default = "default_one")]
    pub next_step_id: usize,
    #[serde(default)]
    pub chains: Vec<TaskChain>,
}

fn default_one() -> usize {
    1
}

impl Default for ChainFile {
    fn default() -> Self {
        ChainFile {
            next_chain_id: 1,
            next_step_id: 1,
            chains: Vec::new(),
        }
    }
}

pub fn file_path(data: &Path, project: &str) -> io::Result<PathBuf> {
    if !valid_project_id(project) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid project id"));
    }
    Ok(data.join(DIR).join(project))
}

/// Loads all sealed chains for `project`. Missing file returns an empty [`ChainFile`].
/// Corrupt/tampered/wrong-project files return `Err`; callers must NOT overwrite them.
pub fn load(ledger: &Ledger, data: &Path, project: &str) -> io::Result<ChainFile> {
    load_with_seal(&ledger.chain_seal(project), data, project)
}

pub(crate) fn load_with_seal(seal: &ChainSeal, data: &Path, project: &str) -> io::Result<ChainFile> {
    let path = file_path(data, project)?;
    let sealed = match std::fs::read(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(ChainFile::default()),
        other => other?,
    };
    let text = seal
        .open(&sealed)
        .ok_or_else(|| io::Error::other("the chain file was changed or belongs to another ledger or project"))?;
    serde_json::from_slice(&text).map_err(io::Error::other)
}

/// Saves all chains for `project` atomically (`0700` dir, `0600` file on Unix).
pub fn save(ledger: &Ledger, data: &Path, project: &str, file: &ChainFile) -> io::Result<()> {
    save_with_seal(&ledger.chain_seal(project), data, project, file)
}

pub(crate) fn save_with_seal(seal: &ChainSeal, data: &Path, project: &str, file: &ChainFile) -> io::Result<()> {
    let path = file_path(data, project)?;
    let text = Zeroizing::new(serde_json::to_vec(file).map_err(io::Error::other)?);
    let sealed = seal.close(&text).map_err(io::Error::other)?;
    let mut folder = std::fs::DirBuilder::new();
    folder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
    folder.create(path.parent().expect("chain file has a parent dir"))?;
    write_atomic(&path, &sealed)?;
    #[cfg(unix)]
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    Ok(())
}

/// Removes `<data>/chains/<project_id>` when a project is removed.
pub fn remove(data: &Path, project: &str) -> io::Result<()> {
    let path = file_path(data, project)?;
    match std::fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Sealed store and state machine for one project's ordered task chains.
/// Never overwrites a corrupt file.
pub struct ChainStore {
    disk: Option<(PathBuf, String, ChainSeal)>,
    pub file: ChainFile,
    writable: bool,
    corrupt: bool,
}

impl ChainStore {
    /// Opens `<data>/chains/<project_id>`.
    ///
    /// On reopen, any chain left in `Running` (or with a step in `Running`/`Checking`) is marked
    /// `Paused(PauseReason::Restarted)` so it waits for `"Go on"`.
    pub fn open(data: PathBuf, project: String, seal: ChainSeal) -> ChainStore {
        let mut store = match load_with_seal(&seal, &data, &project) {
            Ok(file) => ChainStore {
                disk: Some((data, project, seal)),
                file,
                writable: true,
                corrupt: false,
            },
            Err(_) => ChainStore {
                disk: Some((data, project, seal)),
                file: ChainFile::default(),
                writable: false,
                corrupt: true,
            },
        };
        if store.pause_running_after_restart() {
            let _ = store.persist();
        }
        store
    }

    pub fn in_memory() -> ChainStore {
        ChainStore {
            disk: None,
            file: ChainFile::default(),
            writable: true,
            corrupt: false,
        }
    }

    pub fn is_corrupt(&self) -> bool {
        self.corrupt
    }

    pub fn persist(&self) -> io::Result<()> {
        if !self.writable {
            return Ok(());
        }
        let Some((data, project, seal)) = &self.disk else {
            return Ok(());
        };
        save_with_seal(seal, data, project, &self.file)
    }

    pub fn chains(&self) -> &[TaskChain] {
        &self.file.chains
    }

    pub fn chain(&self, id: &str) -> Option<&TaskChain> {
        self.file.chains.iter().find(|c| c.id == id)
    }

    fn chain_mut(&mut self, id: &str) -> io::Result<&mut TaskChain> {
        self.file
            .chains
            .iter_mut()
            .find(|c| c.id == id)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "chain not found"))
    }

    fn allocate_chain_id(&mut self) -> String {
        let mut n = self.file.next_chain_id.max(1);
        while self.file.chains.iter().any(|c| c.id == format!("chain-{n}")) {
            n += 1;
        }
        self.file.next_chain_id = n + 1;
        format!("chain-{n}")
    }

    fn allocate_step_id(&mut self) -> String {
        let mut n = self.file.next_step_id.max(1);
        while self
            .file
            .chains
            .iter()
            .flat_map(|c| c.steps.iter())
            .any(|s| s.id == format!("step-{n}"))
        {
            n += 1;
        }
        self.file.next_step_id = n + 1;
        format!("step-{n}")
    }

    fn pause_running_after_restart(&mut self) -> bool {
        let now = now_ms();
        let mut changed = false;
        for chain in &mut self.file.chains {
            let step_active = chain
                .steps
                .iter()
                .any(|s| matches!(s.state, ChainStepState::Running | ChainStepState::Checking));
            if matches!(chain.state, ChainState::Running) || step_active {
                chain.state = ChainState::Paused(PauseReason::Restarted);
                for step in &mut chain.steps {
                    if matches!(step.state, ChainStepState::Running | ChainStepState::Checking) {
                        step.state = ChainStepState::Paused;
                    }
                }
                chain.updated_ms = now;
                changed = true;
            }
        }
        changed
    }

    /// Creates a new idle chain for `project`.
    pub fn create_chain(
        &mut self,
        project: ProjectId,
        title: impl Into<String>,
        check_command: Option<String>,
    ) -> io::Result<TaskChain> {
        let id = self.allocate_chain_id();
        let title = title.into();
        let chain = TaskChain {
            id,
            project,
            title: if title.trim().is_empty() {
                "Tasks in order".into()
            } else {
                title.trim().to_owned()
            },
            check_command: normalize_opt(check_command),
            go_on_without_check: false,
            steps: Vec::new(),
            active_index: None,
            state: ChainState::Idle,
            review_summary: None,
            updated_ms: now_ms(),
        };
        self.file.chains.push(chain.clone());
        self.persist()?;
        Ok(chain)
    }

    /// Replaces/saves an edited chain (used when saving from `ChainView`).
    pub fn save_chain(&mut self, mut chain: TaskChain) -> io::Result<()> {
        chain.check_command = normalize_opt(chain.check_command);
        for step in &mut chain.steps {
            step.check_command = normalize_opt(step.check_command.take());
        }
        chain.updated_ms = now_ms();
        if let Some(existing) = self.file.chains.iter_mut().find(|c| c.id == chain.id) {
            *existing = chain;
        } else {
            self.file.chains.push(chain);
        }
        self.persist()
    }

    pub fn add_step(
        &mut self,
        chain_id: &str,
        text: impl Into<String>,
        model: ModelRef,
        check_command: Option<String>,
    ) -> io::Result<ChainStep> {
        let trimmed = text.into();
        if trimmed.trim().is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "task text cannot be empty"));
        }
        let step_id = self.allocate_step_id();
        let step = ChainStep {
            id: step_id,
            text: trimmed.trim().to_owned(),
            model,
            check_command: normalize_opt(check_command),
            state: ChainStepState::Pending,
            helper_id: None,
            branch: None,
            head_sha: None,
            retried_check: false,
            last_error: None,
        };
        let chain = self.chain_mut(chain_id)?;
        chain.steps.push(step.clone());
        chain.updated_ms = now_ms();
        self.persist()?;
        Ok(step)
    }

    pub fn remove_step(&mut self, chain_id: &str, step_id: &str) -> io::Result<bool> {
        let chain = self.chain_mut(chain_id)?;
        let Some(pos) = chain.steps.iter().position(|s| s.id == step_id) else {
            return Ok(false);
        };
        chain.steps.remove(pos);
        chain.active_index = match chain.active_index {
            Some(_) if chain.steps.is_empty() => None,
            Some(idx) if pos < idx => Some(idx - 1),
            Some(idx) if idx >= chain.steps.len() => Some(chain.steps.len() - 1),
            other => other,
        };
        chain.updated_ms = now_ms();
        self.persist()?;
        Ok(true)
    }

    pub fn move_step(&mut self, chain_id: &str, from: usize, to: usize) -> io::Result<bool> {
        let chain = self.chain_mut(chain_id)?;
        if from >= chain.steps.len() || to >= chain.steps.len() || from == to {
            return Ok(false);
        }
        let step = chain.steps.remove(from);
        chain.steps.insert(to, step);
        chain.active_index = chain.active_index.map(|idx| {
            if idx == from {
                to
            } else if from < idx && idx <= to {
                idx - 1
            } else if to <= idx && idx < from {
                idx + 1
            } else {
                idx
            }
        });
        chain.updated_ms = now_ms();
        self.persist()?;
        Ok(true)
    }

    pub fn update_step(
        &mut self,
        chain_id: &str,
        step_id: &str,
        text: impl Into<String>,
        model: ModelRef,
        check_command: Option<String>,
    ) -> io::Result<bool> {
        let text = text.into();
        if text.trim().is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "task text cannot be empty"));
        }
        let chain = self.chain_mut(chain_id)?;
        let Some(step) = chain.steps.iter_mut().find(|s| s.id == step_id) else {
            return Ok(false);
        };
        step.text = text.trim().to_owned();
        step.model = model;
        step.check_command = normalize_opt(check_command);
        chain.updated_ms = now_ms();
        self.persist()?;
        Ok(true)
    }

    pub fn set_check_command(
        &mut self,
        chain_id: &str,
        check_command: Option<String>,
    ) -> io::Result<()> {
        let chain = self.chain_mut(chain_id)?;
        chain.check_command = normalize_opt(check_command);
        chain.updated_ms = now_ms();
        self.persist()
    }

    pub fn set_go_on_without_check(
        &mut self,
        chain_id: &str,
        go_on: bool,
    ) -> io::Result<()> {
        let chain = self.chain_mut(chain_id)?;
        chain.go_on_without_check = go_on;
        chain.updated_ms = now_ms();
        self.persist()
    }

    fn plan_for_index(chain: &TaskChain, idx: usize, retry_output: Option<String>) -> StepPlan {
        let step = &chain.steps[idx];
        let copy = if idx > 0 {
            match chain.steps[idx - 1].branch.clone() {
                Some(branch) => StepCopyPlan::FromBranch(branch),
                None => StepCopyPlan::Fresh,
            }
        } else {
            StepCopyPlan::Fresh
        };
        StepPlan {
            chain_id: chain.id.clone(),
            step_index: idx,
            step_id: step.id.clone(),
            text: step.text.clone(),
            model: step.model.clone(),
            check_command: chain.effective_check(step),
            copy,
            retry_output,
        }
    }

    /// Transitions an `Idle` or `Paused` chain to `Running` and returns the [`StepPlan`] for the
    /// active step (`0` when starting fresh, or the paused step when resuming).
    ///
    /// When `active_index > 0` and the previous step has a branch, `plan.copy` is
    /// [`StepCopyPlan::FromBranch`].
    pub fn start_chain(&mut self, chain_id: &str) -> io::Result<StepPlan> {
        let plan = {
            let chain = self.chain_mut(chain_id)?;
            if chain.steps.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "cannot start a chain with no tasks",
                ));
            }
            let idx = match &chain.state {
                ChainState::Idle => 0,
                ChainState::Paused(_) => chain.active_index.unwrap_or(0).min(chain.steps.len() - 1),
                ChainState::Running => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "chain is already running",
                    ));
                }
                ChainState::ReviewReady | ChainState::Done => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "chain has already finished",
                    ));
                }
            };
            chain.active_index = Some(idx);
            chain.state = ChainState::Running;
            let step = &mut chain.steps[idx];
            step.state = ChainStepState::Running;
            step.last_error = None;
            chain.updated_ms = now_ms();
            Self::plan_for_index(chain, idx, None)
        };
        self.persist()?;
        Ok(plan)
    }

    /// Handles `"Go on"` from the person:
    /// - If paused after a step with no check (`PauseReason::NoCheckPause`), marks that step `Done`
    ///   and advances to the next step (`FromBranch`) or `ReviewReady`.
    /// - For any other pause reason, resumes the paused step via [`Self::start_chain`].
    pub fn go_on(&mut self, chain_id: &str) -> io::Result<StepFinishedAction> {
        let is_no_check = matches!(
            self.chain(chain_id).map(|c| &c.state),
            Some(ChainState::Paused(PauseReason::NoCheckPause))
        );
        if is_no_check {
            let action = {
                let chain = self.chain_mut(chain_id)?;
                let idx = chain.active_index.unwrap_or(0).min(chain.steps.len().saturating_sub(1));
                Self::advance_after_step(chain, idx)
            };
            self.persist()?;
            return Ok(action);
        }
        let plan = self.start_chain(chain_id)?;
        Ok(StepFinishedAction::StartNext(plan))
    }

    fn advance_after_step(chain: &mut TaskChain, idx: usize) -> StepFinishedAction {
        chain.steps[idx].state = ChainStepState::Done;
        chain.steps[idx].last_error = None;
        chain.updated_ms = now_ms();
        let next = idx + 1;
        if next < chain.steps.len() {
            chain.active_index = Some(next);
            chain.state = ChainState::Running;
            chain.steps[next].state = ChainStepState::Running;
            StepFinishedAction::StartNext(Self::plan_for_index(chain, next, None))
        } else {
            let (branch, head_sha) = chain.final_branch();
            let summary = chain.build_review_summary();
            chain.active_index = Some(idx);
            chain.state = ChainState::ReviewReady;
            chain.review_summary = Some(summary.clone());
            StepFinishedAction::ReviewReady {
                chain_id: chain.id.clone(),
                branch,
                head_sha,
                summary,
            }
        }
    }

    /// Records that the active step's helper ended a turn.
    pub fn on_step_finished(
        &mut self,
        chain_id: &str,
        helper_id: Option<String>,
        branch: Option<String>,
        head_sha: Option<String>,
        has_open_question: bool,
    ) -> io::Result<StepFinishedAction> {
        let action = {
            let chain = self.chain_mut(chain_id)?;
            let idx = chain
                .active_index
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no active step"))?;
            let effective_check = chain.effective_check(&chain.steps[idx]);
            {
                let step = &mut chain.steps[idx];
                if let Some(h) = helper_id {
                    step.helper_id = Some(h);
                }
                if let Some(b) = branch {
                    step.branch = Some(b);
                }
                if let Some(sha) = head_sha {
                    step.head_sha = Some(sha);
                }
            }
            chain.updated_ms = now_ms();

            if has_open_question {
                chain.steps[idx].state = ChainStepState::Paused;
                chain.state = ChainState::Paused(PauseReason::OpenQuestion);
                StepFinishedAction::Paused(PauseReason::OpenQuestion)
            } else if let Some(command) = effective_check {
                chain.steps[idx].state = ChainStepState::Checking;
                chain.state = ChainState::Running;
                StepFinishedAction::RunCheck {
                    chain_id: chain.id.clone(),
                    step_index: idx,
                    command,
                }
            } else {
                // B30: when no check command is configured and no question is open,
                // advance automatically to the next task (or combined ReviewReady).
                Self::advance_after_step(chain, idx)
            }
        };
        self.persist()?;
        Ok(action)
    }

    /// Handles the result of running the active step's check command.
    ///
    /// - `exit_code == 0`: advances to next step (`FromBranch`) or `ReviewReady`.
    /// - non-zero and not yet retried: marks `retried_check = true` and returns `RetryWithOutput`.
    /// - non-zero after retrying once: pauses with `PauseReason::CheckFailed(tail)`.
    pub fn on_check_result(
        &mut self,
        chain_id: &str,
        exit_code: i32,
        output_tail: &str,
    ) -> io::Result<CheckResultAction> {
        let action = {
            let chain = self.chain_mut(chain_id)?;
            let idx = chain
                .active_index
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no active step"))?;
            chain.updated_ms = now_ms();

            if exit_code == 0 {
                match Self::advance_after_step(chain, idx) {
                    StepFinishedAction::StartNext(plan) => CheckResultAction::StartNext(plan),
                    StepFinishedAction::ReviewReady {
                        chain_id,
                        branch,
                        head_sha,
                        summary,
                    } => CheckResultAction::ReviewReady {
                        chain_id,
                        branch,
                        head_sha,
                        summary,
                    },
                    StepFinishedAction::Paused(reason) => CheckResultAction::Paused(reason),
                    StepFinishedAction::RunCheck { .. } => unreachable!(),
                }
            } else {
                let tail = trim_tail(output_tail, MAX_CHECK_TAIL_CHARS);
                let step = &mut chain.steps[idx];
                if !step.retried_check {
                    step.retried_check = true;
                    step.state = ChainStepState::Running;
                    step.last_error = Some(tail.clone());
                    chain.state = ChainState::Running;
                    CheckResultAction::RetryWithOutput(tail)
                } else {
                    step.state = ChainStepState::Failed;
                    step.last_error = Some(tail.clone());
                    let reason = PauseReason::CheckFailed(tail);
                    chain.state = ChainState::Paused(reason.clone());
                    CheckResultAction::Paused(reason)
                }
            }
        };
        self.persist()?;
        Ok(action)
    }

    /// Marks the active step paused because the check command timed out (never retries).
    pub fn on_check_timeout(&mut self, chain_id: &str, message: &str) -> io::Result<PauseReason> {
        let reason = PauseReason::CheckFailed(message.to_owned());
        {
            let chain = self.chain_mut(chain_id)?;
            chain.updated_ms = now_ms();
            if let Some(idx) = chain.active_index
                && let Some(step) = chain.steps.get_mut(idx)
            {
                step.state = ChainStepState::Paused;
                step.last_error = Some(message.to_owned());
            }
            chain.state = ChainState::Paused(reason.clone());
        }
        self.persist()?;
        Ok(reason)
    }

    pub fn on_model_limit(&mut self, chain_id: &str) -> io::Result<()> {
        let chain = self.chain_mut(chain_id)?;
        if let Some(idx) = chain.active_index
            && let Some(step) = chain.steps.get_mut(idx)
        {
            step.state = ChainStepState::Paused;
        }
        chain.state = ChainState::Paused(PauseReason::ModelLimit);
        chain.updated_ms = now_ms();
        self.persist()
    }

    pub fn on_stop(&mut self, chain_id: &str) -> io::Result<()> {
        let chain = self.chain_mut(chain_id)?;
        if let Some(idx) = chain.active_index
            && let Some(step) = chain.steps.get_mut(idx)
            && matches!(step.state, ChainStepState::Running | ChainStepState::Checking)
        {
            step.state = ChainStepState::Paused;
        }
        chain.state = ChainState::Paused(PauseReason::Stopped);
        chain.updated_ms = now_ms();
        self.persist()
    }

    pub fn mark_done(&mut self, chain_id: &str) -> io::Result<()> {
        let chain = self.chain_mut(chain_id)?;
        chain.state = ChainState::Done;
        chain.updated_ms = now_ms();
        self.persist()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::Key;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ks-code-chain-store-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn chain_advances_from_branch_and_retries_failed_check_once() {
        let dir = temp_dir("advance-retry");
        let key = Key::generate().unwrap();
        let ledger = Ledger::open(&dir, &key).unwrap();
        let project = ProjectId("proj-chain-1".into());
        let model = ModelRef::new("claude", "sonnet");

        let mut store = ChainStore::open(
            dir.clone(),
            project.as_str().into(),
            ledger.chain_seal(project.as_str()),
        );
        let chain = store
            .create_chain(project, "Feature A", Some("npm test".into()))
            .unwrap();
        store
            .add_step(&chain.id, "Add parser", model.clone(), None)
            .unwrap();
        store
            .add_step(&chain.id, "Add CLI flag", model, Some("cargo test".into()))
            .unwrap();

        // Start step 1: fresh copy.
        let plan1 = store.start_chain(&chain.id).unwrap();
        assert_eq!(plan1.step_index, 0);
        assert_eq!(plan1.copy, StepCopyPlan::Fresh);
        assert_eq!(plan1.check_command.as_deref(), Some("npm test"));

        // Step 1 finishes -> runs list check command without asking.
        let finished1 = store
            .on_step_finished(
                &chain.id,
                Some("w1".into()),
                Some("karya/t-w1".into()),
                Some("1111111aaaa".into()),
                false,
            )
            .unwrap();
        assert_eq!(
            finished1,
            StepFinishedAction::RunCheck {
                chain_id: chain.id.clone(),
                step_index: 0,
                command: "npm test".into(),
            }
        );

        // First check fails -> retries once with output tail.
        let retry = store
            .on_check_result(&chain.id, 1, "Error: parser failed on line 42")
            .unwrap();
        assert_eq!(
            retry,
            CheckResultAction::RetryWithOutput("Error: parser failed on line 42".into())
        );
        assert!(store.chain(&chain.id).unwrap().steps[0].retried_check);

        // Second check passes -> step 2 starts from step 1's branch.
        let next = store.on_check_result(&chain.id, 0, "ok").unwrap();
        match next {
            CheckResultAction::StartNext(plan2) => {
                assert_eq!(plan2.step_index, 1);
                assert_eq!(
                    plan2.copy,
                    StepCopyPlan::FromBranch("karya/t-w1".into())
                );
                assert_eq!(plan2.check_command.as_deref(), Some("cargo test"));
            }
            other => panic!("expected StartNext, got {other:?}"),
        }

        // Step 2 finishes -> runs its override check command -> passes -> ReviewReady.
        let finished2 = store
            .on_step_finished(
                &chain.id,
                Some("w2".into()),
                Some("karya/t-w2".into()),
                Some("2222222bbbb".into()),
                false,
            )
            .unwrap();
        assert_eq!(
            finished2,
            StepFinishedAction::RunCheck {
                chain_id: chain.id.clone(),
                step_index: 1,
                command: "cargo test".into(),
            }
        );
        let done = store.on_check_result(&chain.id, 0, "passed").unwrap();
        match done {
            CheckResultAction::ReviewReady {
                branch,
                head_sha,
                summary,
                ..
            } => {
                assert_eq!(branch.as_deref(), Some("karya/t-w2"));
                assert_eq!(head_sha.as_deref(), Some("2222222bbbb"));
                assert!(summary.contains("Add parser"));
                assert!(summary.contains("Add CLI flag"));
            }
            other => panic!("expected ReviewReady, got {other:?}"),
        }
        assert_eq!(
            store.chain(&chain.id).unwrap().state,
            ChainState::ReviewReady
        );

        // Sealed file exists with strict permissions and zero plaintext leakage.
        let path = file_path(&dir, "proj-chain-1").unwrap();
        let raw = std::fs::read(&path).unwrap();
        assert!(!raw.windows(10).any(|w| w == b"Add parser"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                std::fs::metadata(path.parent().unwrap())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
        }

        // A second check failure after retry pauses with CheckFailed.
        let c2 = store
            .create_chain(ProjectId("proj-chain-1".into()), "Fail twice", Some("pytest".into()))
            .unwrap();
        store
            .add_step(&c2.id, "Broken task", ModelRef::new("claude", "sonnet"), None)
            .unwrap();
        store.start_chain(&c2.id).unwrap();
        store
            .on_step_finished(&c2.id, None, Some("karya/t-w3".into()), None, false)
            .unwrap();
        assert!(matches!(
            store.on_check_result(&c2.id, 2, "fail 1").unwrap(),
            CheckResultAction::RetryWithOutput(_)
        ));
        assert_eq!(
            store.on_check_result(&c2.id, 2, "fail 2").unwrap(),
            CheckResultAction::Paused(PauseReason::CheckFailed("fail 2".into()))
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reopen_pauses_running_and_no_check_waits_for_go_on() {
        let dir = temp_dir("reopen-nocheck");
        let key = Key::generate().unwrap();
        let ledger = Ledger::open(&dir, &key).unwrap();
        let project = ProjectId("proj-chain-2".into());
        let model = ModelRef::new("claude", "sonnet");

        // 1. Running chain reopened becomes Paused(Restarted).
        let mut store = ChainStore::open(
            dir.clone(),
            project.as_str().into(),
            ledger.chain_seal(project.as_str()),
        );
        let c_run = store
            .create_chain(project.clone(), "Restart test", None)
            .unwrap();
        store.add_step(&c_run.id, "Step 1", model.clone(), None).unwrap();
        store.add_step(&c_run.id, "Step 2", model.clone(), None).unwrap();
        store.start_chain(&c_run.id).unwrap();

        let mut reopened = ChainStore::open(
            dir.clone(),
            project.as_str().into(),
            ledger.chain_seal(project.as_str()),
        );
        assert_eq!(
            reopened.chain(&c_run.id).unwrap().state,
            ChainState::Paused(PauseReason::Restarted)
        );
        assert_eq!(
            reopened.chain(&c_run.id).unwrap().steps[0].state,
            ChainStepState::Paused
        );

        // 2. Open question still pauses (resuming same step on Go on); with no check command
        // and no open question, the chain advances automatically to the next step and then ReviewReady (B30).
        reopened.start_chain(&c_run.id).unwrap();
        let paused_q = reopened
            .on_step_finished(&c_run.id, None, Some("karya/b1".into()), None, true)
            .unwrap();
        assert_eq!(paused_q, StepFinishedAction::Paused(PauseReason::OpenQuestion));

        match reopened.go_on(&c_run.id).unwrap() {
            StepFinishedAction::StartNext(plan) => {
                assert_eq!(plan.step_index, 0);
            }
            other => panic!("expected StartNext resume of step 0, got {other:?}"),
        }

        // Finishing step 0 without a check command advances automatically to step 1.
        match reopened
            .on_step_finished(&c_run.id, None, Some("karya/b1".into()), None, false)
            .unwrap()
        {
            StepFinishedAction::StartNext(plan) => {
                assert_eq!(plan.step_index, 1);
                assert_eq!(plan.copy, StepCopyPlan::FromBranch("karya/b1".into()));
            }
            other => panic!("expected automatic StartNext without check command, got {other:?}"),
        }
        let finished = reopened
            .on_step_finished(&c_run.id, None, Some("karya/b2".into()), None, false)
            .unwrap();
        assert!(matches!(finished, StepFinishedAction::ReviewReady { .. }));

        // Corrupt file is never overwritten.
        let path = file_path(&dir, "proj-chain-2").unwrap();
        let garbage = b"corrupt-chain-bytes";
        std::fs::write(&path, garbage).unwrap();
        let mut corrupt = ChainStore::open(
            dir.clone(),
            project.as_str().into(),
            ledger.chain_seal(project.as_str()),
        );
        assert!(corrupt.is_corrupt());
        let _ = corrupt.create_chain(project, "Should not write", None);
        assert_eq!(std::fs::read(&path).unwrap(), garbage);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
