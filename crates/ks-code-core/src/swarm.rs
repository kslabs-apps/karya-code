//! Headless swarm state and rules (`Spec 07 §§4, 4a, 5, 6, 7`).
//!
//! Tracks a leader and up to 50 monotonic single-task helpers (up to 12 running at once,
//! with additional helpers queued in `Waiting`), honest `set_steps` progress, a
//! new-token-only budget (counting `cache_write_tokens` as new tokens and excluding
//! `cache_read_tokens`), shared per-provider HTTP 429 backoff waves, per-helper redirect
//! delivery, `/swarm` command validation, and live file conflict detection. Contains no
//! window code, opens no sockets, and leaves the ledger format untouched.
//!
//! All user-visible labels are exposed as structured kinds/keys backed by `lang/en.json`
//! and `lang/hi.json`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ledger::ModelRef;
use crate::provider::{Providers, plainly};
use crate::tools::Tool;

/// Choices offered for how many helpers run at the same time.
pub const AT_ONCE_CHOICES: [usize; 4] = [3, 5, 8, 12];
/// Default number of helpers allowed to run at the same time.
pub const DEFAULT_AT_ONCE: usize = 5;
/// Hard ceiling on helpers running at the same time.
pub const MAX_AT_ONCE: usize = 12;
/// Hard ceiling on total helpers started in a single swarm (one helper per task).
pub const MAX_TOTAL_HELPERS: usize = 50;
/// Minimum steps required when a helper first declares its plan with `set_steps`.
pub const MIN_INITIAL_STEPS: usize = 2;
/// Maximum steps allowed when a helper first declares its plan with `set_steps`.
pub const MAX_INITIAL_STEPS: usize = 8;
/// Maximum actions kept in memory per helper.
pub const MAX_ACTIONS_PER_HELPER: usize = 200;
/// Number of rate-limit waves before a helper fails.
pub const MAX_RATE_LIMIT_TRIES: u32 = 5;
/// Default starting wait after a provider returns HTTP 429 (milliseconds).
pub const DEFAULT_BACKOFF_BASE_MS: u64 = 1_000;
/// Default ceiling wait after repeated HTTP 429 responses (milliseconds).
pub const DEFAULT_BACKOFF_MAX_MS: u64 = 30_000;
/// Protocol prefix added to a helper's report sent to the leader model when redirected.
pub const LEADER_REPORT_PREFIX: &str = "The person told this helper: ";
/// Protocol notice sent to the leader model when the person stops a helper.
pub const STOPPED_BY_PERSON_REPORT: &str =
    "The person stopped this helper. Do not start the same task again unless they ask.";
/// Protocol soft-stop message sent to running helper models at the swarm token limit.
pub const BUDGET_SOFT_STOP_MESSAGE: &str =
    "Token limit reached. Finish your current step and report what you have done.";

/// Language key appended to budget summaries when a provider omitted cache-read splits.
pub const BUDGET_INCLUDES_CACHE_READ_KEY: &str = "swarm.budget.includes_cache_read";
/// Language key appended to budget summaries when helpers omitted usage figures.
pub const BUDGET_WITHOUT_KEY: &str = "swarm.budget.without";

/// Tool definition allowing a helper to declare and update its own honest step list.
/// Progress is always `done / total` steps, never a guessed percentage.
pub const SET_STEPS: Tool = Tool {
    name: "set_steps",
    about: "Declares or updates your concrete steps for this task (2 to 8 steps initially; new steps may be added later). Never give a percentage.",
    input: r#"{"type":"object","properties":{"steps":{"type":"array","minItems":2,"items":{"type":"object","properties":{"label":{"type":"string"},"done":{"type":"boolean"}},"required":["label"]}}},"required":["steps"]}"#,
};

/// Reason a leader provider cannot start helpers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaderToolGap {
    AntigravityNoHelperTools,
    ProviderNoHelperTools,
}

impl LeaderToolGap {
    /// Language key in `lang/{en,hi}.json`.
    pub fn key(self) -> &'static str {
        match self {
            LeaderToolGap::AntigravityNoHelperTools => "swarm.err.leader_antigravity",
            LeaderToolGap::ProviderNoHelperTools => "swarm.err.leader_no_helpers",
        }
    }
}

/// Errors returned by swarm parsing, validation, and state transitions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwarmError {
    EmptyTask,
    EmptyTitle,
    EmptyRedirect,
    EmptyStep,
    InvalidConcurrency { requested: usize, max: usize },
    InvalidInitialStepCount { count: usize },
    InvalidStepIndex { index: usize, total: usize },
    MissingLeaderModel(ModelRef),
    LeaderCannotStartHelpers { provider: String, reason: LeaderToolGap },
    MissingHelperModel(ModelRef),
    SwarmStopped,
    BudgetReached,
    TotalHelperCapReached { cap: usize },
    UnknownHelper(String),
    CannotReuseHelper(String),
    BadStepsInput(String),
}

impl SwarmError {
    /// Language key in `lang/{en,hi}.json` for displaying this error.
    pub fn key(&self) -> &'static str {
        match self {
            SwarmError::EmptyTask => "swarm.err.empty_task",
            SwarmError::EmptyTitle => "swarm.err.empty_title",
            SwarmError::EmptyRedirect => "swarm.err.empty_redirect",
            SwarmError::EmptyStep => "swarm.err.empty_step",
            SwarmError::InvalidConcurrency { .. } => "swarm.err.invalid_concurrency",
            SwarmError::InvalidInitialStepCount { .. } => "swarm.err.invalid_initial_steps",
            SwarmError::InvalidStepIndex { .. } => "swarm.err.invalid_step_index",
            SwarmError::MissingLeaderModel(_) => "swarm.err.missing_leader_model",
            SwarmError::LeaderCannotStartHelpers { .. } => "swarm.err.leader_no_helpers",
            SwarmError::MissingHelperModel(_) => "swarm.err.missing_helper_model",
            SwarmError::SwarmStopped => "swarm.err.stopped",
            SwarmError::BudgetReached => "swarm.err.budget_reached",
            SwarmError::TotalHelperCapReached { .. } => "swarm.err.total_cap",
            SwarmError::UnknownHelper(_) => "swarm.err.unknown_helper",
            SwarmError::CannotReuseHelper(_) => "swarm.err.cannot_reuse",
            SwarmError::BadStepsInput(_) => "swarm.err.bad_steps_input",
        }
    }
}

impl fmt::Display for SwarmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SwarmError::InvalidConcurrency { requested, max } => {
                write!(f, "{} (requested={requested}, max={max})", self.key())
            }
            SwarmError::InvalidInitialStepCount { count } => {
                write!(f, "{} (count={count})", self.key())
            }
            SwarmError::InvalidStepIndex { index, total } => {
                write!(f, "{} (index={index}, total={total})", self.key())
            }
            SwarmError::MissingLeaderModel(m) | SwarmError::MissingHelperModel(m) => {
                write!(f, "{} ({}/{})", self.key(), m.provider, m.model)
            }
            SwarmError::LeaderCannotStartHelpers { provider, reason } => {
                write!(f, "{} ({provider}: {})", self.key(), reason.key())
            }
            SwarmError::TotalHelperCapReached { cap } => {
                write!(f, "{} (cap={cap})", self.key())
            }
            SwarmError::UnknownHelper(id) | SwarmError::CannotReuseHelper(id) => {
                write!(f, "{} ({id})", self.key())
            }
            SwarmError::BadStepsInput(reason) => write!(f, "{} ({reason})", self.key()),
            _ => write!(f, "{}", self.key()),
        }
    }
}

impl std::error::Error for SwarmError {}

/// Parsed `/swarm <task>` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwarmCommand {
    pub task: String,
}

/// Parses `/swarm <task>` while leaving normal messages, other slash commands, and
/// Unix file paths such as `/swarm/notes.md` untouched (`Ok(None)`).
pub fn parse_swarm_command(input: &str) -> Result<Option<SwarmCommand>, SwarmError> {
    let trimmed = input.trim();
    if trimmed == "/swarm" {
        return Err(SwarmError::EmptyTask);
    }
    let Some(rest) = trimmed.strip_prefix("/swarm") else {
        return Ok(None);
    };
    // Distinguish `/swarm <task>` from `/swarm/path` or `/swarming`.
    let Some(first) = rest.chars().next() else {
        return Err(SwarmError::EmptyTask);
    };
    if !first.is_whitespace() {
        return Ok(None);
    }
    let task = rest.trim();
    if task.is_empty() {
        return Err(SwarmError::EmptyTask);
    }
    Ok(Some(SwarmCommand { task: plainly(task) }))
}

/// Returns `true` when Antigravity (`provider == "gemini"`) leads `/swarm` using its own native
/// parallel subagents instead of Karya's helper tools (`Spec 40 §4`).
pub fn is_antigravity_native_swarm(config: &SwarmConfig) -> bool {
    config.leader.provider == "gemini"
}

/// Validates a swarm start configuration against available providers.
///
/// Allows Antigravity (`provider == "gemini"`) as leader via its own parallel subagents (skipping
/// `takes_tools()` and `helper_model` checks). Refuses other leaders without tool/helper support
/// and refuses a missing helper model without falling back to another model or provider.
pub fn validate_swarm_start(config: &SwarmConfig, providers: &Providers) -> Result<(), SwarmError> {
    if config.at_once == 0 || config.at_once > MAX_AT_ONCE {
        return Err(SwarmError::InvalidConcurrency {
            requested: config.at_once,
            max: MAX_AT_ONCE,
        });
    }
    let (leader_adapter, _) = providers
        .find(&config.leader)
        .ok_or_else(|| SwarmError::MissingLeaderModel(config.leader.clone()))?;
    if is_antigravity_native_swarm(config) {
        return Ok(());
    }
    if !leader_adapter.takes_tools() {
        let reason = if leader_adapter.provider().id == "gemini" {
            LeaderToolGap::AntigravityNoHelperTools
        } else {
            LeaderToolGap::ProviderNoHelperTools
        };
        return Err(SwarmError::LeaderCannotStartHelpers {
            provider: leader_adapter.provider().id.clone(),
            reason,
        });
    }
    if providers.find(&config.helper_model).is_none() {
        return Err(SwarmError::MissingHelperModel(config.helper_model.clone()));
    }
    Ok(())
}

/// State of the leader or a helper (`Spec 07 §4`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentState {
    /// Queued until an execution slot frees up.
    Waiting,
    Working,
    WaitingForProvider,
    Stopping,
    Done,
    Stopped,
    Failed,
}

impl AgentState {
    /// Language key in `lang/{en,hi}.json`. Always shown as a word, never only a colour.
    pub fn label_key(self) -> &'static str {
        match self {
            AgentState::Waiting => "swarm.state.waiting",
            AgentState::Working => "swarm.state.working",
            AgentState::WaitingForProvider => "swarm.state.waiting_for_provider",
            AgentState::Stopping => "swarm.state.stopping",
            AgentState::Done => "swarm.state.done",
            AgentState::Stopped => "swarm.state.stopped",
            AgentState::Failed => "swarm.state.failed",
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, AgentState::Done | AgentState::Stopped | AgentState::Failed)
    }

    pub fn is_active(self) -> bool {
        !self.is_terminal()
    }

    /// True while occupying one of the swarm's `at_once` execution slots.
    pub fn is_executing(self) -> bool {
        matches!(
            self,
            AgentState::Working | AgentState::WaitingForProvider | AgentState::Stopping
        )
    }
}

/// Grouping bucket in the agents pane (`Spec 07 §4a`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum AgentBucket {
    /// Waiting for a decision from the person (e.g., pending changes).
    NeedsYou,
    /// Currently queued, working, waiting on provider backoff, or stopping.
    Running,
    /// Finished and holding metadata only (no live process or worktree).
    Retired,
}

/// Configuration chosen in the `/swarm` bar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwarmConfig {
    pub leader: ModelRef,
    pub helper_model: ModelRef,
    pub at_once: usize,
    pub max_helpers: usize,
    pub budget_limit: BudgetPreset,
}

impl SwarmConfig {
    pub fn new(leader: ModelRef, helper_model: ModelRef) -> Self {
        SwarmConfig {
            leader,
            helper_model,
            at_once: DEFAULT_AT_ONCE,
            max_helpers: MAX_TOTAL_HELPERS,
            budget_limit: BudgetPreset::default(),
        }
    }

    pub fn with_at_once(mut self, at_once: usize) -> Self {
        self.at_once = at_once;
        self
    }

    pub fn with_budget(mut self, budget_limit: BudgetPreset) -> Self {
        self.budget_limit = budget_limit;
        self
    }
}

/// Token budget presets from `Spec 07 §6.5`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum BudgetPreset {
    K200,
    K500,
    #[default]
    M1,
    M2,
    Off,
}

impl BudgetPreset {
    pub const ALL: [BudgetPreset; 5] = [
        BudgetPreset::K200,
        BudgetPreset::K500,
        BudgetPreset::M1,
        BudgetPreset::M2,
        BudgetPreset::Off,
    ];

    pub fn limit(self) -> Option<u64> {
        match self {
            BudgetPreset::K200 => Some(200_000),
            BudgetPreset::K500 => Some(500_000),
            BudgetPreset::M1 => Some(1_000_000),
            BudgetPreset::M2 => Some(2_000_000),
            BudgetPreset::Off => None,
        }
    }

    /// Language-neutral numeric symbol for limit presets (`None` for [`BudgetPreset::Off`]).
    pub fn symbol(self) -> Option<&'static str> {
        match self {
            BudgetPreset::K200 => Some("200k"),
            BudgetPreset::K500 => Some("500k"),
            BudgetPreset::M1 => Some("1M"),
            BudgetPreset::M2 => Some("2M"),
            BudgetPreset::Off => None,
        }
    }

    /// Language key for [`BudgetPreset::Off`], or `None` when [`Self::symbol`] applies.
    pub fn label_key(self) -> Option<&'static str> {
        matches!(self, BudgetPreset::Off).then_some("swarm.budget.off")
    }

    pub fn parse(word: &str) -> Option<Self> {
        match word.trim().to_ascii_lowercase().as_str() {
            "200k" => Some(BudgetPreset::K200),
            "500k" => Some(BudgetPreset::K500),
            "1m" => Some(BudgetPreset::M1),
            "2m" => Some(BudgetPreset::M2),
            "off" => Some(BudgetPreset::Off),
            _ => None,
        }
    }
}

/// Token usage reported by a provider (`Spec 07 §6.5`).
///
/// New input tokens, `cache_write_tokens` (`cache_creation_input_tokens`), and output
/// tokens count toward the budget. `cache_read_tokens` (`cache_read_input_tokens`) are
/// stored separately for the detail view and never counted toward the budget. If a
/// provider omits the cache-read split, all reported input tokens count and
/// `includes_cache_read` is set to `true`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub cache_write_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: Option<u64>,
    pub includes_cache_read: bool,
    pub has_figures: bool,
}

impl TokenUsage {
    /// Builds usage when the provider did not report any figures (`"–"`).
    pub fn missing() -> Self {
        TokenUsage::default()
    }

    /// Builds usage when `input_new` already excludes `cache_read` and `cache_write`
    /// (Anthropic/Claude-style split).
    ///
    /// **`cache_write` (`cache_creation_input_tokens`) counts as NEW tokens toward the
    /// swarm budget** alongside `input_new` and `output`. `cache_read`
    /// (`cache_read_input_tokens`) is kept separately for the detail view and excluded
    /// from the budget. When `cache_read` is `None`, all reported input tokens count
    /// and `includes_cache_read` is flagged `true`.
    pub fn from_split(
        input_new: u64,
        output: u64,
        cache_write: u64,
        cache_read: Option<u64>,
    ) -> Self {
        TokenUsage {
            input_tokens: input_new,
            cache_write_tokens: cache_write,
            output_tokens: output,
            cache_read_tokens: cache_read,
            includes_cache_read: cache_read.is_none(),
            has_figures: true,
        }
    }

    /// Builds usage when `total_input` includes cached tokens (OpenAI/DeepSeek-style).
    /// Subtracts `cache_read` when present; otherwise counts all reported input tokens
    /// and flags `includes_cache_read = true`.
    pub fn from_total_input(total_input: u64, output: u64, cache_read: Option<u64>) -> Self {
        let (counted_input, includes_cache_read) = match cache_read {
            Some(cached) => (total_input.saturating_sub(cached), false),
            None => (total_input, true),
        };
        TokenUsage {
            input_tokens: counted_input,
            cache_write_tokens: 0,
            output_tokens: output,
            cache_read_tokens: cache_read,
            includes_cache_read,
            has_figures: true,
        }
    }

    /// Tokens counted toward the swarm budget (`input_tokens + cache_write_tokens + output_tokens`),
    /// or `None` when the provider reported no figures.
    pub fn counted_tokens(&self) -> Option<u64> {
        self.has_figures.then(|| {
            self.input_tokens
                .saturating_add(self.cache_write_tokens)
                .saturating_add(self.output_tokens)
        })
    }

    /// Accumulates another usage reading into this total.
    pub fn add(&mut self, other: &TokenUsage) {
        if !other.has_figures {
            return;
        }
        self.has_figures = true;
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.cache_write_tokens = self
            .cache_write_tokens
            .saturating_add(other.cache_write_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
        self.includes_cache_read |= other.includes_cache_read;
        if let Some(cached) = other.cache_read_tokens {
            self.cache_read_tokens =
                Some(self.cache_read_tokens.unwrap_or(0).saturating_add(cached));
        }
    }

    /// Compact display string (`"–"` when figures are missing).
    pub fn display_short(&self) -> String {
        match self.counted_tokens() {
            Some(tokens) => format_token_count(tokens),
            None => "–".into(),
        }
    }
}

/// Formats a token count concisely (`412k`, `1.2M`, `850`).
pub fn format_token_count(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        let tenths = (tokens / 100_000) % 10;
        let whole = tokens / 1_000_000;
        if tenths == 0 {
            format!("{whole}M")
        } else {
            format!("{whole}.{tenths}M")
        }
    } else if tokens >= 1_000 {
        format!("{}k", tokens / 1_000)
    } else {
        tokens.to_string()
    }
}

/// Structured budget summary for UI rendering via `lang/{en,hi}.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetSummary {
    pub spent: String,
    pub limit: Option<&'static str>,
    pub includes_cache_read: bool,
    pub missing_agents: Vec<String>,
}

impl BudgetSummary {
    /// Primary language key (`swarm.budget.of_limit` or `swarm.budget.total`).
    pub fn key(&self) -> &'static str {
        if self.limit.is_some() {
            "swarm.budget.of_limit"
        } else {
            "swarm.budget.total"
        }
    }
}

/// New-token-only budget tracker for a whole swarm (`Spec 07 §6.5`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenBudget {
    pub preset: BudgetPreset,
    pub spent_new_tokens: u64,
    pub cache_write_tokens: u64,
    pub cache_read_tokens: u64,
    pub includes_cache_read: bool,
    pub missing_agents: BTreeSet<String>,
    pub soft_stop_triggered: bool,
}

impl TokenBudget {
    pub fn new(preset: BudgetPreset) -> Self {
        TokenBudget {
            preset,
            spent_new_tokens: 0,
            cache_write_tokens: 0,
            cache_read_tokens: 0,
            includes_cache_read: false,
            missing_agents: BTreeSet::new(),
            soft_stop_triggered: false,
        }
    }

    /// Records a single incremental usage reading for an agent (`"leader"` or `"wN"`).
    /// Counts `input_tokens + cache_write_tokens + output_tokens` only.
    /// Returns `true` if this update newly triggered the soft stop.
    pub fn record_delta(&mut self, agent_id: &str, usage: &TokenUsage) -> bool {
        if !usage.has_figures {
            self.missing_agents.insert(agent_id.into());
            return false;
        }
        self.missing_agents.remove(agent_id);
        self.spent_new_tokens = self
            .spent_new_tokens
            .saturating_add(usage.input_tokens)
            .saturating_add(usage.cache_write_tokens)
            .saturating_add(usage.output_tokens);
        self.cache_write_tokens = self
            .cache_write_tokens
            .saturating_add(usage.cache_write_tokens);
        if let Some(cached) = usage.cache_read_tokens {
            self.cache_read_tokens = self.cache_read_tokens.saturating_add(cached);
        }
        self.includes_cache_read |= usage.includes_cache_read;
        self.check_soft_stop()
    }

    /// Marks an agent as having no reported usage figures.
    pub fn mark_missing(&mut self, agent_id: &str) {
        self.missing_agents.insert(agent_id.into());
    }

    /// Checks whether the budget limit has been reached (soft stop).
    pub fn is_limit_reached(&self) -> bool {
        self.preset
            .limit()
            .is_some_and(|limit| self.spent_new_tokens >= limit)
    }

    fn check_soft_stop(&mut self) -> bool {
        if !self.soft_stop_triggered && self.is_limit_reached() {
            self.soft_stop_triggered = true;
            true
        } else {
            false
        }
    }

    pub fn remaining(&self) -> Option<u64> {
        self.preset
            .limit()
            .map(|limit| limit.saturating_sub(self.spent_new_tokens))
    }

    /// Structured summary for UI localization via `lang/{en,hi}.json`.
    pub fn summary(&self) -> BudgetSummary {
        BudgetSummary {
            spent: format_token_count(self.spent_new_tokens),
            limit: self.preset.symbol(),
            includes_cache_read: self.includes_cache_read,
            missing_agents: self.missing_agents.iter().cloned().collect(),
        }
    }
}

/// Structured honest progress for a helper, rendered via `lang/{en,hi}.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgressSummary {
    Steps { done: usize, total: usize },
    NoSteps { state: AgentState },
}

impl ProgressSummary {
    /// Language key in `lang/{en,hi}.json`.
    pub fn key(self) -> &'static str {
        match self {
            ProgressSummary::Steps { .. } => "swarm.progress.steps",
            ProgressSummary::NoSteps { .. } => "swarm.progress.no_steps",
        }
    }
}

/// Structured swarm-level honest progress (`helpers done / total`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwarmProgress {
    pub done: usize,
    pub total: usize,
}

impl SwarmProgress {
    /// Language key in `lang/{en,hi}.json`.
    pub fn key(self) -> &'static str {
        "swarm.progress.helpers"
    }
}

/// One step in a helper's honest progress checklist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub label: String,
    pub done: bool,
}

/// Honest step tracker declared by a helper via [`SET_STEPS`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Steps {
    items: Vec<Step>,
}

impl Steps {
    /// Creates an initial plan with `2..=8` non-empty steps.
    pub fn new(labels: impl IntoIterator<Item = impl AsRef<str>>) -> Result<Self, SwarmError> {
        let mut items = Vec::new();
        for raw in labels {
            let clean = plainly(raw.as_ref()).trim().to_owned();
            if clean.is_empty() {
                return Err(SwarmError::EmptyStep);
            }
            items.push(Step { label: clean, done: false });
        }
        if !(MIN_INITIAL_STEPS..=MAX_INITIAL_STEPS).contains(&items.len()) {
            return Err(SwarmError::InvalidInitialStepCount { count: items.len() });
        }
        Ok(Steps { items })
    }

    /// Parses a `set_steps` tool call payload.
    ///
    /// When `existing` is `None`, requires `2..=8` steps. When updating an existing plan,
    /// allows dynamic additions beyond 8 steps.
    pub fn from_tool_input(existing: Option<&Steps>, input: &Value) -> Result<Self, SwarmError> {
        let arr = input
            .get("steps")
            .and_then(Value::as_array)
            .ok_or_else(|| SwarmError::BadStepsInput("missing 'steps' array".into()))?;
        let mut items = Vec::with_capacity(arr.len());
        for entry in arr {
            let (raw_label, done) = if let Some(label) = entry.as_str() {
                (label, false)
            } else {
                let label = entry
                    .get("label")
                    .and_then(Value::as_str)
                    .ok_or_else(|| SwarmError::BadStepsInput("step missing 'label'".into()))?;
                let done = entry.get("done").and_then(Value::as_bool).unwrap_or(false);
                (label, done)
            };
            let clean = plainly(raw_label).trim().to_owned();
            if clean.is_empty() {
                return Err(SwarmError::EmptyStep);
            }
            items.push(Step { label: clean, done });
        }
        match existing {
            None if !(MIN_INITIAL_STEPS..=MAX_INITIAL_STEPS).contains(&items.len()) => {
                Err(SwarmError::InvalidInitialStepCount { count: items.len() })
            }
            Some(_) if items.len() < MIN_INITIAL_STEPS => {
                Err(SwarmError::InvalidInitialStepCount { count: items.len() })
            }
            _ => Ok(Steps { items }),
        }
    }

    /// Dynamically appends a step (allowed even past 8 steps).
    pub fn add_step(&mut self, label: &str) -> Result<usize, SwarmError> {
        let clean = plainly(label).trim().to_owned();
        if clean.is_empty() {
            return Err(SwarmError::EmptyStep);
        }
        self.items.push(Step { label: clean, done: false });
        Ok(self.items.len() - 1)
    }

    pub fn set_done(&mut self, index: usize, done: bool) -> Result<(), SwarmError> {
        let total = self.items.len();
        let step = self
            .items
            .get_mut(index)
            .ok_or(SwarmError::InvalidStepIndex { index, total })?;
        step.done = done;
        Ok(())
    }

    pub fn items(&self) -> &[Step] {
        &self.items
    }

    pub fn done_count(&self) -> usize {
        self.items.iter().filter(|s| s.done).count()
    }

    pub fn total_count(&self) -> usize {
        self.items.len()
    }

    pub fn fraction(&self) -> (usize, usize) {
        (self.done_count(), self.total_count())
    }

    pub fn progress(&self) -> ProgressSummary {
        ProgressSummary::Steps {
            done: self.done_count(),
            total: self.total_count(),
        }
    }
}

/// Parameters controlling shared per-provider HTTP 429 backoff (`Spec 07 §6.6`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackoffConfig {
    pub base_delay_ms: u64,
    pub max_delay_ms: u64,
    pub max_tries: u32,
}

impl Default for BackoffConfig {
    fn default() -> Self {
        BackoffConfig {
            base_delay_ms: DEFAULT_BACKOFF_BASE_MS,
            max_delay_ms: DEFAULT_BACKOFF_MAX_MS,
            max_tries: MAX_RATE_LIMIT_TRIES,
        }
    }
}

/// Action to take after a provider responds with HTTP 429.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackoffDecision {
    Wait {
        wait_ms: u64,
        retry_at_ms: u64,
        attempt: u32,
        new_concurrency: usize,
        /// `true` when this 429 fell inside an already-active backoff wave and was ignored.
        same_wave: bool,
    },
    Fail {
        attempts: u32,
        provider: String,
    },
}

/// Per-provider backoff state shared by all helpers calling that provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderBackoffState {
    pub consecutive_429s: u32,
    pub backoff_until_ms: u64,
    pub last_delay_ms: u64,
    pub effective_at_once: usize,
}

/// Shared per-provider exponential backoff and concurrency reducer (`Spec 07 §6.6`).
///
/// Counts at most once per backoff wave: new HTTP 429 responses arriving while
/// `now_ms < backoff_until_ms` are ignored for streak, delay, and concurrency updates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderBackoff {
    pub config: BackoffConfig,
    providers: BTreeMap<String, ProviderBackoffState>,
}

impl Default for ProviderBackoff {
    fn default() -> Self {
        Self::new(BackoffConfig::default())
    }
}

impl ProviderBackoff {
    pub fn new(config: BackoffConfig) -> Self {
        ProviderBackoff {
            config,
            providers: BTreeMap::new(),
        }
    }

    /// Records an HTTP 429 for `provider` on `helper_attempt` (1-indexed).
    ///
    /// While `now_ms < backoff_until_ms`, ignores the duplicate hit from the same wave
    /// so parallel helpers do not multiply the backoff or collapse concurrency early.
    /// Returns `Fail` only once `helper_attempt >= max_tries` (5) on a fresh wave.
    pub fn record_429(
        &mut self,
        provider: &str,
        helper_attempt: u32,
        now_ms: u64,
        retry_after_ms: Option<u64>,
        configured_at_once: usize,
    ) -> BackoffDecision {
        let base_limit = configured_at_once.clamp(1, MAX_AT_ONCE);
        let state = self
            .providers
            .entry(provider.into())
            .or_insert(ProviderBackoffState {
                consecutive_429s: 0,
                backoff_until_ms: 0,
                last_delay_ms: 0,
                effective_at_once: base_limit,
            });
        // Count at most once per backoff wave.
        if now_ms < state.backoff_until_ms {
            return BackoffDecision::Wait {
                wait_ms: state.backoff_until_ms - now_ms,
                retry_at_ms: state.backoff_until_ms,
                attempt: helper_attempt,
                new_concurrency: state.effective_at_once,
                same_wave: true,
            };
        }

        let shift = state.consecutive_429s.min(10);
        let exp_delay = self
            .config
            .base_delay_ms
            .saturating_mul(1u64 << shift)
            .min(self.config.max_delay_ms);
        let wait_ms = retry_after_ms.unwrap_or(0).max(exp_delay);
        state.consecutive_429s = state.consecutive_429s.saturating_add(1);
        state.last_delay_ms = wait_ms;
        state.backoff_until_ms = now_ms.saturating_add(wait_ms);
        // Halve concurrency down to at least 1 once per wave.
        state.effective_at_once = (state.effective_at_once / 2).max(1);
        let new_concurrency = state.effective_at_once;
        let retry_at_ms = state.backoff_until_ms;

        if helper_attempt >= self.config.max_tries {
            BackoffDecision::Fail {
                attempts: helper_attempt,
                provider: provider.into(),
            }
        } else {
            BackoffDecision::Wait {
                wait_ms,
                retry_at_ms,
                attempt: helper_attempt,
                new_concurrency,
                same_wave: false,
            }
        }
    }

    /// Records a successful response from `provider`, clearing the streak and gradually
    /// restoring concurrency up to `configured_at_once`.
    pub fn record_success(&mut self, provider: &str, configured_at_once: usize) {
        let base_limit = configured_at_once.clamp(1, MAX_AT_ONCE);
        if let Some(state) = self.providers.get_mut(provider) {
            state.consecutive_429s = 0;
            state.last_delay_ms = 0;
            state.backoff_until_ms = 0;
            state.effective_at_once = (state.effective_at_once + 1).min(base_limit);
        }
    }

    /// Remaining wait time in milliseconds if `provider` is still backing off at `now_ms`.
    pub fn remaining_wait_ms(&self, provider: &str, now_ms: u64) -> Option<u64> {
        let state = self.providers.get(provider)?;
        (state.backoff_until_ms > now_ms).then(|| state.backoff_until_ms - now_ms)
    }

    /// Effective concurrency limit for `provider`, factoring in backoff reductions.
    pub fn effective_at_once(&self, provider: &str, configured_at_once: usize) -> usize {
        let base_limit = configured_at_once.clamp(1, MAX_AT_ONCE);
        self.providers
            .get(provider)
            .map_or(base_limit, |s| s.effective_at_once.min(base_limit).max(1))
    }

    pub fn state(&self, provider: &str) -> Option<&ProviderBackoffState> {
        self.providers.get(provider)
    }
}

/// How a redirect message reaches a helper (`Spec 07 §5`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RedirectMode {
    /// Injected at the helper's next step.
    NextStep,
    /// Stops/restarts the helper with task, report so far, and the new message.
    RestartWithContext,
}

impl RedirectMode {
    /// Language key in `lang/{en,hi}.json`.
    pub fn hint_key(self) -> &'static str {
        match self {
            RedirectMode::NextStep => "swarm.redirect.next_step",
            RedirectMode::RestartWithContext => "swarm.redirect.restart",
        }
    }
}

/// Chooses the delivery mode for a redirect message.
pub fn choose_redirect_mode(
    provider_id: &str,
    supports_inline: bool,
    state: AgentState,
) -> RedirectMode {
    if state.is_terminal() || !supports_inline || provider_id == "gemini" {
        RedirectMode::RestartWithContext
    } else {
        RedirectMode::NextStep
    }
}

/// Delivery state of a user redirect message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RedirectStatus {
    Sent,
    Read,
}

/// One message the person sent to a helper.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedirectMessage {
    pub id: u64,
    pub text: String,
    pub mode: RedirectMode,
    pub status: RedirectStatus,
    pub sent_at_ms: u64,
    pub read_at_ms: Option<u64>,
}

/// Per-helper redirect queue tracking `Sent -> Read` delivery (`Spec 07 §5`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RedirectQueue {
    next_id: u64,
    messages: Vec<RedirectMessage>,
}

impl RedirectQueue {
    pub fn send(
        &mut self,
        text: &str,
        mode: RedirectMode,
        now_ms: u64,
    ) -> Result<u64, SwarmError> {
        let clean = plainly(text).trim().to_owned();
        if clean.is_empty() {
            return Err(SwarmError::EmptyRedirect);
        }
        self.next_id += 1;
        let id = self.next_id;
        self.messages.push(RedirectMessage {
            id,
            text: clean,
            mode,
            status: RedirectStatus::Sent,
            sent_at_ms: now_ms,
            read_at_ms: None,
        });
        Ok(id)
    }

    /// Delivers the next unread message and marks it `Read`.
    pub fn take_next_unread(&mut self, now_ms: u64) -> Option<RedirectMessage> {
        let msg = self
            .messages
            .iter_mut()
            .find(|m| m.status == RedirectStatus::Sent)?;
        msg.status = RedirectStatus::Read;
        msg.read_at_ms = Some(now_ms);
        Some(msg.clone())
    }

    /// Marks a specific message as `Read`.
    pub fn mark_read(&mut self, id: u64, now_ms: u64) -> bool {
        if let Some(msg) = self.messages.iter_mut().find(|m| m.id == id) {
            if msg.status == RedirectStatus::Sent {
                msg.status = RedirectStatus::Read;
                msg.read_at_ms = Some(now_ms);
            }
            return true;
        }
        false
    }

    pub fn messages(&self) -> &[RedirectMessage] {
        &self.messages
    }

    pub fn unread_count(&self) -> usize {
        self.messages
            .iter()
            .filter(|m| m.status == RedirectStatus::Sent)
            .count()
    }

    pub fn has_unread(&self) -> bool {
        self.unread_count() > 0
    }

    /// Protocol prefix shown to the leader model when reporting a redirected helper's outcome.
    pub fn leader_report_prefix(&self) -> Option<String> {
        if self.messages.is_empty() {
            return None;
        }
        let joined = self
            .messages
            .iter()
            .map(|m| m.text.as_str())
            .collect::<Vec<_>>()
            .join(" | ");
        Some(format!("{LEADER_REPORT_PREFIX}{joined}"))
    }

    /// Builds restart context if the helper ended with unread redirect messages.
    pub fn restart_context(&self, task: &str, report_so_far: &str) -> Option<String> {
        let unread: Vec<&str> = self
            .messages
            .iter()
            .filter(|m| m.status == RedirectStatus::Sent)
            .map(|m| m.text.as_str())
            .collect();
        if unread.is_empty() {
            return None;
        }
        let report_section = if report_so_far.trim().is_empty() {
            "(no report yet)"
        } else {
            report_so_far
        };
        Some(format!(
            "Original task:\n{task}\n\nReport so far:\n{report_section}\n\nNew instructions from the person:\n{}",
            unread.join("\n")
        ))
    }
}

/// One action recorded for a helper (last 200 kept in memory).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentAction {
    pub at_ms: u64,
    pub summary: String,
}

/// Live file-change statistics for a helper.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileStat {
    pub path: String,
    pub added: usize,
    pub removed: usize,
}

/// Two or more helpers modifying the same relative file path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileConflict {
    pub path: String,
    pub helpers: Vec<String>,
}

/// Live process/worktree metadata attached only while a helper is active.
/// Always cleared to `None` when a helper retires.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveRuntime {
    pub pid: Option<u32>,
    pub worktree: Option<PathBuf>,
}

/// Normalizes a relative file path for conflict comparison (`\` -> `/`, strip `./`).
pub fn normalize_rel_path(path: &str) -> String {
    let replaced = path.replace('\\', "/");
    let mut parts = Vec::new();
    for segment in replaced.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        parts.push(segment);
    }
    parts.join("/")
}

/// One helper in a swarm.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwarmAgent {
    pub id: String,
    pub number: usize,
    pub title: String,
    pub task: String,
    pub model: ModelRef,
    pub state: AgentState,
    /// Last sanitized action text from the model (empty before any action; UI shows state key).
    pub current_action: String,
    pub steps: Option<Steps>,
    pub usage: TokenUsage,
    pub actions: VecDeque<AgentAction>,
    pub changed_files: Vec<FileStat>,
    pub conflict_files: BTreeSet<String>,
    pub redirects: RedirectQueue,
    pub has_pending_changes: bool,
    pub branch: Option<String>,
    /// Live runtime handle while active; always `None` once retired.
    pub runtime: Option<LiveRuntime>,
    pub started_at_ms: u64,
    pub ended_at_ms: Option<u64>,
    pub report: Option<String>,
    pub failure_reason: Option<String>,
    pub failure_seen: bool,
    pub rate_limit_attempts: u32,
    pub soft_stop_requested: bool,
    pub needs_restart: bool,
    pub handed_over_to: Option<String>,
}

impl SwarmAgent {
    /// Pane bucket for this helper (`Spec 07 §4a`).
    pub fn bucket(&self) -> AgentBucket {
        if self.has_pending_changes {
            AgentBucket::NeedsYou
        } else if self.state.is_active() {
            AgentBucket::Running
        } else {
            AgentBucket::Retired
        }
    }

    /// True if this helper is retired and therefore holds metadata only.
    pub fn is_retired(&self) -> bool {
        self.bucket() == AgentBucket::Retired
    }

    /// Structured progress summary for UI localization via `lang/{en,hi}.json`.
    pub fn progress(&self) -> ProgressSummary {
        match &self.steps {
            Some(steps) => steps.progress(),
            None => ProgressSummary::NoSteps { state: self.state },
        }
    }

    /// Total elapsed milliseconds (from start to end, or to `now_ms` while running).
    pub fn elapsed_ms(&self, now_ms: u64) -> u64 {
        let end = self.ended_at_ms.unwrap_or(now_ms);
        end.saturating_sub(self.started_at_ms)
    }

    /// Appends a sanitized action, retaining only the last [`MAX_ACTIONS_PER_HELPER`].
    pub fn record_action(&mut self, summary: &str, at_ms: u64) {
        let clean = plainly(summary);
        self.current_action = clean.clone();
        if self.actions.len() >= MAX_ACTIONS_PER_HELPER {
            self.actions.pop_front();
        }
        self.actions.push_back(AgentAction {
            at_ms,
            summary: clean,
        });
    }

    /// Clears live runtime resources when the helper enters `Retired`.
    fn retire_if_ready(&mut self) {
        if self.bucket() == AgentBucket::Retired {
            self.runtime = None;
        }
    }

    /// Returns the report prefixed with user redirect instructions, if any.
    pub fn report_for_leader(&self) -> String {
        let body = self.report.as_deref().unwrap_or("");
        match self.redirects.leader_report_prefix() {
            Some(prefix) if !body.is_empty() => format!("{prefix}\n\n{body}"),
            Some(prefix) => prefix,
            None => body.to_owned(),
        }
    }
}

/// Complete headless state of one `/swarm` run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Swarm {
    pub config: SwarmConfig,
    pub task: String,
    pub leader_state: AgentState,
    /// Last sanitized action text from the leader (empty before any action).
    pub leader_action: String,
    pub leader_usage: TokenUsage,
    pub started_at_ms: u64,
    pub stopped: bool,
    pub retired_expanded: bool,
    next_number: usize,
    agents: Vec<SwarmAgent>,
    pub budget: TokenBudget,
    pub backoff: ProviderBackoff,
    conflicts: Vec<FileConflict>,
}

impl Swarm {
    /// Creates a new swarm after validating `config` against `providers`.
    pub fn start(
        config: SwarmConfig,
        task: &str,
        providers: &Providers,
        now_ms: u64,
    ) -> Result<Self, SwarmError> {
        let clean_task = plainly(task).trim().to_owned();
        if clean_task.is_empty() {
            return Err(SwarmError::EmptyTask);
        }
        validate_swarm_start(&config, providers)?;
        Ok(Self::new_unchecked(config, clean_task, now_ms))
    }

    /// Creates a swarm from an already-validated config (useful for headless tests).
    pub fn new_unchecked(config: SwarmConfig, task: impl Into<String>, now_ms: u64) -> Self {
        let clean_task = plainly(&task.into()).trim().to_owned();
        let budget = TokenBudget::new(config.budget_limit);
        Swarm {
            config,
            task: clean_task,
            leader_state: AgentState::Working,
            leader_action: String::new(),
            leader_usage: TokenUsage::missing(),
            started_at_ms: now_ms,
            stopped: false,
            retired_expanded: false,
            next_number: 1,
            agents: Vec::new(),
            budget,
            backoff: ProviderBackoff::default(),
            conflicts: Vec::new(),
        }
    }

    /// Total cap for this swarm (clamped to [`MAX_TOTAL_HELPERS`]).
    pub fn total_cap(&self) -> usize {
        self.config.max_helpers.min(MAX_TOTAL_HELPERS)
    }

    /// Effective concurrency limit, honoring both user config and provider backoff.
    pub fn effective_at_once(&self) -> usize {
        let configured = self.config.at_once.clamp(1, MAX_AT_ONCE);
        self.backoff
            .effective_at_once(&self.config.helper_model.provider, configured)
    }

    /// Spawns a new helper with a monotonic id (`w1`, `w2`, ...).
    ///
    /// Always uses `config.helper_model` with no silent fallback. When all `at_once`
    /// execution slots are busy, queues the helper in [`AgentState::Waiting`] (up to the
    /// 50-helper cap) and promotes it automatically when a slot frees up.
    pub fn spawn_helper(
        &mut self,
        title: &str,
        task: &str,
        branch: Option<String>,
        runtime: Option<LiveRuntime>,
        now_ms: u64,
    ) -> Result<&SwarmAgent, SwarmError> {
        if self.stopped {
            return Err(SwarmError::SwarmStopped);
        }
        if self.budget.is_limit_reached() {
            return Err(SwarmError::BudgetReached);
        }
        let clean_title = plainly(title).replace('\n', " ").trim().to_owned();
        if clean_title.is_empty() {
            return Err(SwarmError::EmptyTitle);
        }
        let clean_task = plainly(task).trim().to_owned();
        if clean_task.is_empty() {
            return Err(SwarmError::EmptyTask);
        }
        let cap = self.total_cap();
        if self.agents.len() >= cap {
            return Err(SwarmError::TotalHelperCapReached { cap });
        }

        let limit = self.effective_at_once();
        let state = if self.count_executing() >= limit {
            AgentState::Waiting
        } else if self
            .backoff
            .remaining_wait_ms(&self.config.helper_model.provider, now_ms)
            .is_some()
        {
            AgentState::WaitingForProvider
        } else {
            AgentState::Working
        };

        let number = self.next_number;
        self.next_number += 1;
        let id = format!("w{number}");
        let agent = SwarmAgent {
            id,
            number,
            title: clean_title,
            task: clean_task,
            model: self.config.helper_model.clone(),
            state,
            current_action: String::new(),
            steps: None,
            usage: TokenUsage::missing(),
            actions: VecDeque::new(),
            changed_files: Vec::new(),
            conflict_files: BTreeSet::new(),
            redirects: RedirectQueue::default(),
            has_pending_changes: false,
            branch,
            runtime,
            started_at_ms: now_ms,
            ended_at_ms: None,
            report: None,
            failure_reason: None,
            failure_seen: false,
            rate_limit_attempts: 0,
            soft_stop_requested: false,
            needs_restart: false,
            handed_over_to: None,
        };
        self.agents.push(agent);
        Ok(self.agents.last().expect("just pushed"))
    }

    /// Starts queued (`Waiting`) helpers in FIFO order when execution slots open up.
    /// Returns the IDs of helpers promoted during this call.
    pub fn promote_queued_helpers(&mut self, now_ms: u64) -> Vec<String> {
        let mut promoted = Vec::new();
        if self.stopped || self.budget.is_limit_reached() {
            return promoted;
        }
        let limit = self.effective_at_once();
        let mut executing = self.count_executing();
        let provider_waiting = self
            .backoff
            .remaining_wait_ms(&self.config.helper_model.provider, now_ms)
            .is_some();

        for agent in &mut self.agents {
            if executing >= limit {
                break;
            }
            if agent.state == AgentState::Waiting {
                agent.state = if provider_waiting {
                    AgentState::WaitingForProvider
                } else {
                    AgentState::Working
                };
                executing += 1;
                promoted.push(agent.id.clone());
            }
        }
        promoted
    }

    /// Declares or updates a helper's steps from a `set_steps` tool payload.
    pub fn set_helper_steps(
        &mut self,
        id: &str,
        input: &Value,
    ) -> Result<(usize, usize), SwarmError> {
        let agent = self.agent_mut(id)?;
        let updated = Steps::from_tool_input(agent.steps.as_ref(), input)?;
        let frac = updated.fraction();
        agent.steps = Some(updated);
        Ok(frac)
    }

    /// Marks a helper's step done or undone.
    pub fn mark_helper_step(
        &mut self,
        id: &str,
        step_index: usize,
        done: bool,
    ) -> Result<(usize, usize), SwarmError> {
        let agent = self.agent_mut(id)?;
        let steps = agent
            .steps
            .as_mut()
            .ok_or(SwarmError::InvalidStepIndex {
                index: step_index,
                total: 0,
            })?;
        steps.set_done(step_index, done)?;
        Ok(steps.fraction())
    }

    /// Dynamically appends a step to an existing helper checklist.
    pub fn add_helper_step(&mut self, id: &str, label: &str) -> Result<(usize, usize), SwarmError> {
        let agent = self.agent_mut(id)?;
        let steps = agent
            .steps
            .as_mut()
            .ok_or_else(|| SwarmError::BadStepsInput("declare initial steps first".into()))?;
        steps.add_step(label)?;
        Ok(steps.fraction())
    }

    /// Records an incremental usage update for a helper.
    /// Returns `true` if this triggered the swarm's soft stop.
    pub fn record_helper_usage_delta(
        &mut self,
        id: &str,
        usage: TokenUsage,
    ) -> Result<bool, SwarmError> {
        let agent = self.agent_mut(id)?;
        agent.usage.add(&usage);
        let triggered = self.budget.record_delta(id, &usage);
        if triggered {
            self.trigger_soft_stop();
        }
        Ok(triggered)
    }

    /// Records an incremental usage update for the leader.
    /// Returns `true` if this triggered the swarm's soft stop.
    pub fn record_leader_usage_delta(&mut self, usage: TokenUsage) -> bool {
        self.leader_usage.add(&usage);
        let triggered = self.budget.record_delta("leader", &usage);
        if triggered {
            self.trigger_soft_stop();
        }
        triggered
    }

    fn trigger_soft_stop(&mut self) {
        for agent in &mut self.agents {
            if agent.state.is_active() {
                agent.soft_stop_requested = true;
            }
        }
    }

    /// Records a helper action, retaining only the last 200 in memory.
    pub fn record_helper_action(
        &mut self,
        id: &str,
        summary: &str,
        at_ms: u64,
    ) -> Result<(), SwarmError> {
        self.agent_mut(id)?.record_action(summary, at_ms);
        Ok(())
    }

    /// Records a changed file on a helper and updates live conflict detection.
    pub fn record_file_change(
        &mut self,
        id: &str,
        path: &str,
        added: usize,
        removed: usize,
    ) -> Result<Vec<FileConflict>, SwarmError> {
        let norm = normalize_rel_path(&plainly(path));
        {
            let agent = self.agent_mut(id)?;
            if let Some(existing) = agent.changed_files.iter_mut().find(|f| f.path == norm) {
                existing.added = added;
                existing.removed = removed;
            } else {
                agent.changed_files.push(FileStat {
                    path: norm.clone(),
                    added,
                    removed,
                });
            }
        }
        self.recompute_conflicts();
        Ok(self
            .conflicts
            .iter()
            .filter(|c| c.path == norm)
            .cloned()
            .collect())
    }

    fn recompute_conflicts(&mut self) {
        let mut by_path: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for agent in &mut self.agents {
            agent.conflict_files.clear();
            for stat in &agent.changed_files {
                by_path
                    .entry(stat.path.clone())
                    .or_default()
                    .push(agent.id.clone());
            }
        }
        let mut conflicts = Vec::new();
        for (path, mut helpers) in by_path {
            if helpers.len() >= 2 {
                helpers.sort();
                helpers.dedup();
                for agent in &mut self.agents {
                    if helpers.iter().any(|h| h == &agent.id) {
                        agent.conflict_files.insert(path.clone());
                    }
                }
                conflicts.push(FileConflict { path, helpers });
            }
        }
        self.conflicts = conflicts;
    }

    /// Completes a helper. Retires it automatically when no changes await the person;
    /// otherwise keeps it in `NeedsYou` until [`Self::resolve_pending_changes`].
    /// Promotes the next queued helper when a slot frees up.
    pub fn complete_helper(
        &mut self,
        id: &str,
        report: &str,
        has_pending_changes: bool,
        now_ms: u64,
    ) -> Result<AgentBucket, SwarmError> {
        let bucket = {
            let agent = self.agent_mut(id)?;
            if agent.state.is_terminal() {
                return Err(SwarmError::CannotReuseHelper(id.into()));
            }
            agent.state = AgentState::Done;
            agent.ended_at_ms = Some(now_ms);
            agent.report = Some(plainly(report));
            agent.has_pending_changes = has_pending_changes;
            agent.needs_restart = agent.redirects.has_unread();
            agent.retire_if_ready();
            agent.bucket()
        };
        self.promote_queued_helpers(now_ms);
        Ok(bucket)
    }

    /// Fails an active helper with a sanitized reason. Leaves already-ended helpers
    /// (`Done`, `Stopped`, `Failed`) untouched. Promotes the next queued helper.
    pub fn fail_helper(
        &mut self,
        id: &str,
        reason: &str,
        has_pending_changes: bool,
        now_ms: u64,
    ) -> Result<AgentBucket, SwarmError> {
        let bucket = {
            let agent = self.agent_mut(id)?;
            if agent.state.is_terminal() {
                return Err(SwarmError::CannotReuseHelper(id.into()));
            }
            agent.state = AgentState::Failed;
            agent.ended_at_ms = Some(now_ms);
            agent.failure_reason = Some(plainly(reason));
            agent.has_pending_changes = has_pending_changes;
            agent.needs_restart = agent.redirects.has_unread();
            agent.retire_if_ready();
            agent.bucket()
        };
        self.promote_queued_helpers(now_ms);
        Ok(bucket)
    }

    /// Marks a helper's failure notice as seen after the person opens it.
    pub fn mark_failure_seen(&mut self, id: &str) -> Result<(), SwarmError> {
        self.agent_mut(id)?.failure_seen = true;
        Ok(())
    }

    /// Resolves pending changes (taken over or declined). Retires the helper if terminal.
    pub fn resolve_pending_changes(&mut self, id: &str) -> Result<AgentBucket, SwarmError> {
        let agent = self.agent_mut(id)?;
        agent.has_pending_changes = false;
        agent.retire_if_ready();
        Ok(agent.bucket())
    }

    /// Stops one active helper while the others keep running (`Spec 07 §5`).
    /// Leaves already-ended helpers (`Done`, `Stopped`, `Failed`) untouched.
    /// Promotes the next queued helper when a slot frees up.
    pub fn stop_helper(&mut self, id: &str, now_ms: u64) -> Result<String, SwarmError> {
        {
            let agent = self.agent_mut(id)?;
            if agent.state.is_terminal() {
                return Err(SwarmError::CannotReuseHelper(id.into()));
            }
            agent.state = AgentState::Stopped;
            agent.ended_at_ms = Some(now_ms);
            agent.runtime = None;
            agent.report = Some(STOPPED_BY_PERSON_REPORT.into());
            agent.retire_if_ready();
        }
        self.promote_queued_helpers(now_ms);
        Ok(STOPPED_BY_PERSON_REPORT.into())
    }

    /// Stops every active helper and marks the swarm stopped.
    pub fn stop_all(&mut self, now_ms: u64) {
        self.stopped = true;
        self.leader_state = AgentState::Stopped;
        for agent in &mut self.agents {
            if agent.state.is_active() {
                agent.state = AgentState::Stopped;
                agent.ended_at_ms = Some(now_ms);
                agent.runtime = None;
                agent.report = Some(STOPPED_BY_PERSON_REPORT.into());
                agent.retire_if_ready();
            }
        }
    }

    /// Records an HTTP 429 for a helper, pausing all executing helpers on the same
    /// provider together and counting at most once per backoff wave (`Spec 07 §6.6`).
    /// Fails this helper only on its 5th wave attempt.
    pub fn record_helper_429(
        &mut self,
        id: &str,
        now_ms: u64,
        retry_after_ms: Option<u64>,
    ) -> Result<BackoffDecision, SwarmError> {
        let (provider, current_attempts) = {
            let agent = self.agent_mut(id)?;
            if agent.state.is_terminal() {
                return Err(SwarmError::CannotReuseHelper(id.into()));
            }
            (agent.model.provider.clone(), agent.rate_limit_attempts)
        };
        // Ignore additional 429s arriving inside the current backoff wave.
        if let Some(wait_ms) = self.backoff.remaining_wait_ms(&provider, now_ms) {
            let retry_at_ms = now_ms.saturating_add(wait_ms);
            let new_concurrency = self
                .backoff
                .effective_at_once(&provider, self.config.at_once);
            for agent in &mut self.agents {
                if agent.model.provider == provider && agent.state.is_executing() {
                    agent.state = AgentState::WaitingForProvider;
                }
            }
            return Ok(BackoffDecision::Wait {
                wait_ms,
                retry_at_ms,
                attempt: current_attempts,
                new_concurrency,
                same_wave: true,
            });
        }

        let next_attempt = current_attempts.saturating_add(1);
        self.agent_mut(id)?.rate_limit_attempts = next_attempt;
        let decision = self.backoff.record_429(
            &provider,
            next_attempt,
            now_ms,
            retry_after_ms,
            self.config.at_once,
        );
        match &decision {
            BackoffDecision::Wait { .. } => {
                for agent in &mut self.agents {
                    if agent.model.provider == provider && agent.state.is_executing() {
                        agent.state = AgentState::WaitingForProvider;
                    }
                }
            }
            BackoffDecision::Fail { attempts, .. } => {
                {
                    let agent = self.agent_mut(id)?;
                    agent.state = AgentState::Failed;
                    agent.ended_at_ms = Some(now_ms);
                    agent.failure_reason = Some(format!(
                        "HTTP 429 from {} after {attempts} tries",
                        plainly(&provider)
                    ));
                    agent.retire_if_ready();
                }
                self.promote_queued_helpers(now_ms);
            }
        }
        Ok(decision)
    }

    /// Records a successful provider reply for a helper, waking waiting helpers on the
    /// same provider, gradually restoring concurrency, and promoting queued helpers.
    pub fn record_helper_provider_ok(&mut self, id: &str, now_ms: u64) -> Result<(), SwarmError> {
        let provider = {
            let agent = self.agent_mut(id)?;
            agent.rate_limit_attempts = 0;
            agent.model.provider.clone()
        };
        self.backoff.record_success(&provider, self.config.at_once);
        for agent in &mut self.agents {
            if agent.model.provider == provider && agent.state == AgentState::WaitingForProvider {
                agent.state = AgentState::Working;
            }
        }
        self.promote_queued_helpers(now_ms);
        Ok(())
    }

    /// Queues a redirect message for a helper, choosing `NextStep` or `RestartWithContext`.
    pub fn redirect_helper(
        &mut self,
        id: &str,
        message: &str,
        supports_inline: bool,
        now_ms: u64,
    ) -> Result<(u64, RedirectMode), SwarmError> {
        let agent = self.agent_mut(id)?;
        let mode = choose_redirect_mode(&agent.model.provider, supports_inline, agent.state);
        let msg_id = agent.redirects.send(message, mode, now_ms)?;
        if mode == RedirectMode::RestartWithContext {
            agent.needs_restart = true;
        }
        Ok((msg_id, mode))
    }

    /// Marks the next unread redirect on a helper as `Read` and returns it.
    pub fn deliver_next_redirect(
        &mut self,
        id: &str,
        now_ms: u64,
    ) -> Result<Option<RedirectMessage>, SwarmError> {
        Ok(self.agent_mut(id)?.redirects.take_next_unread(now_ms))
    }

    /// Returns restart context for a helper that ended with unread redirect messages.
    ///
    /// Refuses if the swarm has been stopped or the token limit has been reached.
    /// If all `at_once` execution slots are currently full, queues the helper in
    /// [`AgentState::Waiting`] instead of exceeding the concurrency limit.
    pub fn take_restart_context(&mut self, id: &str) -> Result<Option<String>, SwarmError> {
        if self.stopped {
            return Err(SwarmError::SwarmStopped);
        }
        if self.budget.is_limit_reached() {
            return Err(SwarmError::BudgetReached);
        }
        let slot_full = self.count_executing() >= self.effective_at_once();
        let agent = self.agent_mut(id)?;
        let ctx = agent
            .redirects
            .restart_context(&agent.task, agent.report.as_deref().unwrap_or(""));
        if ctx.is_some() {
            agent.needs_restart = false;
            agent.state = if slot_full && !agent.state.is_executing() {
                AgentState::Waiting
            } else {
                AgentState::Working
            };
            agent.ended_at_ms = None;
        }
        Ok(ctx)
    }

    /// Formats a helper's report for the leader, always prefixed with user redirects.
    pub fn format_report_for_leader(&self, id: &str) -> Result<String, SwarmError> {
        Ok(self.agent(id)?.report_for_leader())
    }

    pub fn agent(&self, id: &str) -> Result<&SwarmAgent, SwarmError> {
        self.agents
            .iter()
            .find(|a| a.id == id)
            .ok_or_else(|| SwarmError::UnknownHelper(id.into()))
    }

    fn agent_mut(&mut self, id: &str) -> Result<&mut SwarmAgent, SwarmError> {
        self.agents
            .iter_mut()
            .find(|a| a.id == id)
            .ok_or_else(|| SwarmError::UnknownHelper(id.into()))
    }

    pub fn agents(&self) -> &[SwarmAgent] {
        &self.agents
    }

    /// Returns agents ordered by bucket: `NeedsYou`, then `Running`, then `Retired`.
    pub fn bucketed_agents(&self) -> Vec<&SwarmAgent> {
        let mut sorted: Vec<&SwarmAgent> = self.agents.iter().collect();
        sorted.sort_by_key(|a| (a.bucket(), a.number));
        sorted
    }

    pub fn conflicts(&self) -> &[FileConflict] {
        &self.conflicts
    }

    pub fn count_needs_you(&self) -> usize {
        self.agents
            .iter()
            .filter(|a| a.bucket() == AgentBucket::NeedsYou)
            .count()
    }

    /// Helpers in `AgentBucket::Running` (executing + queued waiting for a slot).
    pub fn count_running(&self) -> usize {
        self.agents
            .iter()
            .filter(|a| a.bucket() == AgentBucket::Running)
            .count()
    }

    /// Helpers currently occupying an `at_once` execution slot.
    pub fn count_executing(&self) -> usize {
        self.agents
            .iter()
            .filter(|a| a.state.is_executing())
            .count()
    }

    /// Helpers queued in `AgentState::Waiting` for a free execution slot.
    pub fn count_queued(&self) -> usize {
        self.agents
            .iter()
            .filter(|a| a.state == AgentState::Waiting)
            .count()
    }

    pub fn count_retired(&self) -> usize {
        self.agents
            .iter()
            .filter(|a| a.bucket() == AgentBucket::Retired)
            .count()
    }

    pub fn count_done(&self) -> usize {
        self.agents
            .iter()
            .filter(|a| a.state == AgentState::Done)
            .count()
    }

    /// Unseen failed helper IDs for the pane's top line (`Spec 07 §4a.2`).
    pub fn unseen_failures(&self) -> Vec<&str> {
        self.agents
            .iter()
            .filter(|a| a.state == AgentState::Failed && !a.failure_seen)
            .map(|a| a.id.as_str())
            .collect()
    }

    /// Structured swarm-level honest progress (`helpers done / started`).
    pub fn progress(&self) -> SwarmProgress {
        SwarmProgress {
            done: self.count_done(),
            total: self.agents.len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use serde_json::json;

    use crate::provider::{Claude, Fake, Gemini};

    fn test_providers() -> Providers {
        Providers::new(vec![
            Arc::new(Fake::instant()),
            Arc::new(Claude::installed()),
            Arc::new(Gemini::installed("/nowhere".into())),
        ])
    }

    fn fake_config() -> SwarmConfig {
        SwarmConfig::new(ModelRef::new("fake", "wide"), ModelRef::new("fake", "narrow"))
    }

    fn live_rt(pid: u32) -> LiveRuntime {
        LiveRuntime {
            pid: Some(pid),
            worktree: Some(PathBuf::from(format!("/tmp/wt-{pid}"))),
        }
    }

    #[test]
    fn twenty_sequential_helpers_track_counts_and_retire_cleanly() {
        let mut swarm = Swarm::new_unchecked(fake_config(), "fix tests", 0);
        for i in 1..=20 {
            let id = swarm
                .spawn_helper(
                    &format!("Task {i}"),
                    &format!("Do work {i}"),
                    Some(format!("karya/w{i}")),
                    Some(live_rt(i as u32)),
                    i as u64 * 100,
                )
                .unwrap()
                .id
                .clone();
            assert_eq!(id, format!("w{i}"));
            assert_eq!(swarm.count_running(), 1);
            assert_eq!(swarm.count_executing(), 1);
            assert_eq!(swarm.count_retired(), i - 1);

            let bucket = swarm
                .complete_helper(&id, "done", false, i as u64 * 100 + 50)
                .unwrap();
            assert_eq!(bucket, AgentBucket::Retired);
            assert_eq!(swarm.count_running(), 0);
            assert_eq!(swarm.count_retired(), i);
            let agent = swarm.agent(&id).unwrap();
            assert!(agent.runtime.is_none(), "retired helper must hold no live runtime");
            assert_eq!(agent.branch.as_deref(), Some(format!("karya/w{i}").as_str()));
        }
        assert_eq!(
            swarm.progress(),
            SwarmProgress {
                done: 20,
                total: 20
            }
        );
        assert_eq!(swarm.progress().key(), "swarm.progress.helpers");
        assert!(matches!(
            swarm.complete_helper("w1", "again", false, 9999),
            Err(SwarmError::CannotReuseHelper(_))
        ));
    }

    #[test]
    fn terminal_helpers_cannot_be_stopped_or_failed_again() {
        let mut swarm = Swarm::new_unchecked(fake_config(), "terminal guard", 0);
        let w1 = swarm.spawn_helper("DoneH", "t", None, None, 0).unwrap().id.clone();
        let w2 = swarm.spawn_helper("StopH", "t", None, None, 0).unwrap().id.clone();
        let w3 = swarm.spawn_helper("FailH", "t", None, None, 0).unwrap().id.clone();

        swarm.complete_helper(&w1, "original report", false, 10).unwrap();
        assert!(matches!(
            swarm.stop_helper(&w1, 20),
            Err(SwarmError::CannotReuseHelper(_))
        ));
        assert!(matches!(
            swarm.fail_helper(&w1, "boom", true, 20),
            Err(SwarmError::CannotReuseHelper(_))
        ));
        let a1 = swarm.agent(&w1).unwrap();
        assert_eq!(a1.state, AgentState::Done);
        assert_eq!(a1.ended_at_ms, Some(10));
        assert_eq!(a1.report.as_deref(), Some("original report"));
        assert!(!a1.has_pending_changes);

        swarm.stop_helper(&w2, 30).unwrap();
        assert!(matches!(
            swarm.fail_helper(&w2, "late err", false, 40),
            Err(SwarmError::CannotReuseHelper(_))
        ));
        assert!(matches!(
            swarm.complete_helper(&w2, "late ok", false, 40),
            Err(SwarmError::CannotReuseHelper(_))
        ));
        assert_eq!(swarm.agent(&w2).unwrap().state, AgentState::Stopped);
        assert_eq!(swarm.agent(&w2).unwrap().ended_at_ms, Some(30));

        swarm.fail_helper(&w3, "first err", false, 50).unwrap();
        assert!(matches!(
            swarm.stop_helper(&w3, 60),
            Err(SwarmError::CannotReuseHelper(_))
        ));
        assert!(matches!(
            swarm.fail_helper(&w3, "second err", true, 60),
            Err(SwarmError::CannotReuseHelper(_))
        ));
        let a3 = swarm.agent(&w3).unwrap();
        assert_eq!(a3.state, AgentState::Failed);
        assert_eq!(a3.ended_at_ms, Some(50));
        assert_eq!(a3.failure_reason.as_deref(), Some("first err"));
    }

    #[test]
    fn spawn_queues_waiting_helpers_promotes_on_completion_and_enforces_50_cap() {
        let mut swarm = Swarm::new_unchecked(fake_config().with_at_once(3), "big run", 0);
        // First 3 execute immediately.
        for i in 1..=3 {
            let state = swarm
                .spawn_helper(&format!("H{i}"), "work", None, None, 10)
                .unwrap()
                .state;
            assert_eq!(state, AgentState::Working);
        }
        // Helpers 4 and 5 queue in Waiting instead of failing.
        assert_eq!(
            swarm.spawn_helper("H4", "work", None, None, 11).unwrap().state,
            AgentState::Waiting
        );
        assert_eq!(
            swarm.spawn_helper("H5", "work", None, None, 12).unwrap().state,
            AgentState::Waiting
        );
        assert_eq!(swarm.count_executing(), 3);
        assert_eq!(swarm.count_queued(), 2);
        assert_eq!(swarm.count_running(), 5);

        // Completing w1 promotes w4 automatically.
        swarm.complete_helper("w1", "ok", false, 20).unwrap();
        assert_eq!(swarm.agent("w4").unwrap().state, AgentState::Working);
        assert_eq!(swarm.agent("w5").unwrap().state, AgentState::Waiting);
        assert_eq!(swarm.count_executing(), 3);
        assert_eq!(swarm.count_queued(), 1);

        // Stopping w2 promotes w5 automatically.
        swarm.stop_helper("w2", 25).unwrap();
        assert_eq!(swarm.agent("w5").unwrap().state, AgentState::Working);
        assert_eq!(swarm.count_queued(), 0);

        // Finish active 3, then run through 50 total.
        for id in ["w3", "w4", "w5"] {
            swarm.complete_helper(id, "ok", false, 30).unwrap();
        }
        for i in 6..=50 {
            let id = swarm
                .spawn_helper(&format!("H{i}"), "work", None, None, i as u64)
                .unwrap()
                .id
                .clone();
            swarm.complete_helper(&id, "ok", false, i as u64 + 1).unwrap();
        }
        assert_eq!(swarm.agents().len(), MAX_TOTAL_HELPERS);
        assert!(matches!(
            swarm.spawn_helper("H51", "work", None, None, 100),
            Err(SwarmError::TotalHelperCapReached { cap: 50 })
        ));
    }

    #[test]
    fn bucket_ordering_and_pending_changes_hold_in_needs_you() {
        let mut swarm = Swarm::new_unchecked(fake_config(), "buckets", 0);
        let a = swarm.spawn_helper("A", "t", None, Some(live_rt(1)), 0).unwrap().id.clone();
        let b = swarm.spawn_helper("B", "t", None, Some(live_rt(2)), 0).unwrap().id.clone();
        let c = swarm.spawn_helper("C", "t", None, Some(live_rt(3)), 0).unwrap().id.clone();

        assert_eq!(swarm.complete_helper(&a, "ok", false, 10).unwrap(), AgentBucket::Retired);
        assert_eq!(swarm.complete_helper(&c, "ok", true, 10).unwrap(), AgentBucket::NeedsYou);

        let ordered: Vec<&str> = swarm.bucketed_agents().iter().map(|x| x.id.as_str()).collect();
        assert_eq!(ordered, vec![c.as_str(), b.as_str(), a.as_str()]);
        assert_eq!(swarm.count_needs_you(), 1);
        assert_eq!(swarm.count_running(), 1);
        assert_eq!(swarm.count_retired(), 1);

        assert_eq!(swarm.resolve_pending_changes(&c).unwrap(), AgentBucket::Retired);
        assert!(swarm.agent(&c).unwrap().runtime.is_none());
    }

    #[test]
    fn new_token_budget_counts_cache_writes_ignores_cache_reads_and_flags_missing_split() {
        let config = fake_config();
        assert_eq!(config.budget_limit, BudgetPreset::M1);

        assert_eq!(BudgetPreset::K200.limit(), Some(200_000));
        assert_eq!(BudgetPreset::K500.limit(), Some(500_000));
        assert_eq!(BudgetPreset::M1.limit(), Some(1_000_000));
        assert_eq!(BudgetPreset::M2.limit(), Some(2_000_000));
        assert_eq!(BudgetPreset::Off.limit(), None);
        assert_eq!(BudgetPreset::Off.label_key(), Some("swarm.budget.off"));
        assert_eq!(BudgetPreset::M1.symbol(), Some("1M"));

        let mut swarm = Swarm::new_unchecked(config, "tokens", 0);
        let w1 = swarm.spawn_helper("W1", "t", None, None, 0).unwrap().id.clone();
        let w2 = swarm.spawn_helper("W2", "t", None, None, 0).unwrap().id.clone();
        let _w3 = swarm.spawn_helper("W3", "t", None, None, 0).unwrap().id.clone();
        let w4 = swarm.spawn_helper("W4", "t", None, None, 0).unwrap().id.clone();
        assert_eq!(w4, "w4");

        // Claude-style figures: input=2, output=85, cache_write=10_127 (counts as NEW),
        // cache_read=9_731 (excluded from budget, stored separately).
        let claude_usage = TokenUsage::from_split(2, 85, 10_127, Some(9_731));
        assert_eq!(claude_usage.counted_tokens(), Some(10_214));
        assert_eq!(claude_usage.cache_read_tokens, Some(9_731));
        assert!(!claude_usage.includes_cache_read);

        let triggered = swarm.record_helper_usage_delta(&w1, claude_usage).unwrap();
        assert!(!triggered);
        assert_eq!(swarm.budget.spent_new_tokens, 10_214);
        assert_eq!(swarm.budget.cache_write_tokens, 10_127);
        assert_eq!(swarm.budget.cache_read_tokens, 9_731);
        assert!(!swarm.budget.includes_cache_read);

        // Large cache read with modest new tokens stays well under 1M.
        swarm
            .record_helper_usage_delta(&w1, TokenUsage::from_split(350_000, 50_000, 0, Some(3_300_000)))
            .unwrap();
        assert_eq!(swarm.budget.spent_new_tokens, 410_214);
        assert_eq!(swarm.budget.cache_read_tokens, 3_309_731);
        assert!(!swarm.budget.includes_cache_read);

        // OpenAI-style total_input including cached tokens.
        swarm
            .record_helper_usage_delta(&w2, TokenUsage::from_total_input(500_000, 20_000, Some(400_000)))
            .unwrap();
        assert_eq!(swarm.budget.spent_new_tokens, 530_214);
        assert_eq!(swarm.budget.cache_read_tokens, 3_709_731);

        // Missing usage figure displays "–" and records missing_agents = ["w4"].
        swarm.record_helper_usage_delta(&w4, TokenUsage::missing()).unwrap();
        assert_eq!(swarm.agent(&w4).unwrap().usage.display_short(), "–");
        assert_eq!(swarm.budget.summary().missing_agents, vec!["w4".to_string()]);

        // Provider omits cache-read split -> counts all input and flags includes_cache_read.
        let triggered = swarm
            .record_helper_usage_delta(&w2, TokenUsage::from_split(500_000, 0, 0, None))
            .unwrap();
        assert!(triggered);
        let summary = swarm.budget.summary();
        assert!(summary.includes_cache_read);
        assert_eq!(summary.key(), "swarm.budget.of_limit");
        assert!(swarm.budget.is_limit_reached());
        assert!(swarm.agent(&w1).unwrap().soft_stop_requested);
        assert!(matches!(
            swarm.spawn_helper("W5", "t", None, None, 10),
            Err(SwarmError::BudgetReached)
        ));
    }

    #[test]
    fn http_429_counts_once_per_wave_is_provider_scoped_and_fails_on_fifth_wave() {
        let mut swarm = Swarm::new_unchecked(fake_config().with_at_once(8), "backoff", 0);
        let w1 = swarm.spawn_helper("W1", "t", None, None, 0).unwrap().id.clone();
        let w2 = swarm.spawn_helper("W2", "t", None, None, 0).unwrap().id.clone();
        // Add a helper on a different provider to verify isolation.
        let other = SwarmAgent {
            id: "w99".into(),
            number: 99,
            title: "Other".into(),
            task: "t".into(),
            model: ModelRef::new("claude", "haiku"),
            state: AgentState::Working,
            current_action: String::new(),
            steps: None,
            usage: TokenUsage::missing(),
            actions: VecDeque::new(),
            changed_files: Vec::new(),
            conflict_files: BTreeSet::new(),
            redirects: RedirectQueue::default(),
            has_pending_changes: false,
            branch: None,
            runtime: None,
            started_at_ms: 0,
            ended_at_ms: None,
            report: None,
            failure_reason: None,
            failure_seen: false,
            rate_limit_attempts: 0,
            soft_stop_requested: false,
            needs_restart: false,
            handed_over_to: None,
        };
        swarm.agents.push(other);

        let mut now = 1_000u64;
        let mut prev_wait = 0u64;
        for attempt in 1..=4 {
            let decision = swarm.record_helper_429(&w1, now, None).unwrap();
            let (wait_ms, retry_at_ms, wave_conc) = match decision {
                BackoffDecision::Wait {
                    wait_ms,
                    retry_at_ms,
                    attempt: got_attempt,
                    new_concurrency,
                    same_wave,
                } => {
                    assert!(!same_wave, "expected fresh wave");
                    assert_eq!(got_attempt, attempt);
                    assert!(wait_ms > prev_wait, "delay should grow exponentially");
                    assert!(new_concurrency < 8);
                    prev_wait = wait_ms;
                    (wait_ms, retry_at_ms, new_concurrency)
                }
                BackoffDecision::Fail { .. } => panic!("must not fail before 5th wave"),
            };

            // Another 429 from w2 inside the SAME wave (now < backoff_until) must be ignored!
            let dup = swarm.record_helper_429(&w2, now + wait_ms / 2, None).unwrap();
            match dup {
                BackoffDecision::Wait {
                    retry_at_ms: dup_retry,
                    new_concurrency: dup_conc,
                    same_wave,
                    attempt: dup_attempt,
                    ..
                } => {
                    assert!(same_wave, "duplicate hit inside wave must be ignored");
                    assert_eq!(dup_retry, retry_at_ms);
                    assert_eq!(dup_conc, wave_conc);
                    assert_eq!(dup_attempt, 0, "w2 attempt count must not advance in same wave");
                }
                BackoffDecision::Fail { .. } => panic!("same-wave hit must not fail"),
            }
            assert_eq!(swarm.agent(&w1).unwrap().state, AgentState::WaitingForProvider);
            assert_eq!(swarm.agent(&w2).unwrap().state, AgentState::WaitingForProvider);
            assert_eq!(
                swarm.agent("w99").unwrap().state,
                AgentState::Working,
                "other provider must not be paused"
            );

            // Advance past backoff_until to start the next wave.
            now = retry_at_ms;
        }

        // 5th wave fails only w1.
        let decision = swarm.record_helper_429(&w1, now, Some(5_000)).unwrap();
        assert!(matches!(decision, BackoffDecision::Fail { attempts: 5, .. }));
        assert_eq!(swarm.agent(&w1).unwrap().state, AgentState::Failed);
        assert_eq!(swarm.unseen_failures(), vec!["w1"]);
        swarm.mark_failure_seen(&w1).unwrap();
        assert!(swarm.unseen_failures().is_empty());

        // Provider recovery wakes w2.
        swarm.record_helper_provider_ok(&w2, now + 100).unwrap();
        assert_eq!(swarm.agent(&w2).unwrap().state, AgentState::Working);
    }

    #[test]
    fn twenty_of_twenty_redirects_delivered_and_prefixed_for_leader() {
        let mut swarm = Swarm::new_unchecked(fake_config(), "redirects", 0);
        let id = swarm.spawn_helper("R", "original task", None, None, 0).unwrap().id.clone();

        for i in 1..=20 {
            let (msg_id, mode) = swarm
                .redirect_helper(&id, &format!("focus on case {i}"), true, i * 10)
                .unwrap();
            assert_eq!(mode, RedirectMode::NextStep);
            assert_eq!(mode.hint_key(), "swarm.redirect.next_step");
            let msg = swarm
                .agent(&id)
                .unwrap()
                .redirects
                .messages()
                .last()
                .unwrap();
            assert_eq!(msg.id, msg_id);
            assert_eq!(msg.status, RedirectStatus::Sent);

            let delivered = swarm.deliver_next_redirect(&id, i * 10 + 5).unwrap().unwrap();
            assert_eq!(delivered.id, msg_id);
            assert_eq!(delivered.status, RedirectStatus::Read);
            assert_eq!(delivered.text, format!("focus on case {i}"));
        }
        assert_eq!(swarm.agent(&id).unwrap().redirects.unread_count(), 0);

        swarm.complete_helper(&id, "all cases fixed", false, 500).unwrap();
        let leader_report = swarm.format_report_for_leader(&id).unwrap();
        assert!(leader_report.starts_with(LEADER_REPORT_PREFIX));
        assert!(leader_report.contains("focus on case 20"));
        assert!(leader_report.contains("all cases fixed"));

        // Redirecting a finished helper (or Antigravity) uses RestartWithContext so nothing is lost.
        let (_, mode) = swarm
            .redirect_helper(&id, "also check edge case", true, 600)
            .unwrap();
        assert_eq!(mode, RedirectMode::RestartWithContext);
        assert_eq!(mode.hint_key(), "swarm.redirect.restart");
        let restart_ctx = swarm.take_restart_context(&id).unwrap().unwrap();
        assert!(restart_ctx.contains("original task"));
        assert!(restart_ctx.contains("all cases fixed"));
        assert!(restart_ctx.contains("also check edge case"));
        assert_eq!(swarm.agent(&id).unwrap().state, AgentState::Working);

        assert_eq!(
            choose_redirect_mode("gemini", true, AgentState::Working),
            RedirectMode::RestartWithContext
        );
    }

    #[test]
    fn live_file_conflict_detector_flags_both_helpers() {
        let mut swarm = Swarm::new_unchecked(fake_config(), "conflicts", 0);
        let w1 = swarm.spawn_helper("W1", "t", None, None, 0).unwrap().id.clone();
        let w2 = swarm.spawn_helper("W2", "t", None, None, 0).unwrap().id.clone();

        assert!(swarm.record_file_change(&w1, "./src/date.rs", 12, 4).unwrap().is_empty());
        assert!(swarm.record_file_change(&w2, "src/upload.rs", 5, 1).unwrap().is_empty());

        let conflicts = swarm.record_file_change(&w2, r"src\date.rs", 3, 2).unwrap();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].path, "src/date.rs");
        assert_eq!(conflicts[0].helpers, vec!["w1", "w2"]);
        assert!(swarm.agent(&w1).unwrap().conflict_files.contains("src/date.rs"));
        assert!(swarm.agent(&w2).unwrap().conflict_files.contains("src/date.rs"));
        assert!(!swarm.agent(&w2).unwrap().conflict_files.contains("src/upload.rs"));
    }

    #[test]
    fn swarm_command_parsing_and_strict_validation() {
        let providers = test_providers();
        assert_eq!(parse_swarm_command("hello world"), Ok(None));
        assert_eq!(parse_swarm_command("/swarm/notes.md"), Ok(None));
        assert_eq!(parse_swarm_command("/swarming task"), Ok(None));
        assert_eq!(parse_swarm_command("/swarm"), Err(SwarmError::EmptyTask));
        assert_eq!(parse_swarm_command("/swarm   "), Err(SwarmError::EmptyTask));
        assert_eq!(
            parse_swarm_command("/swarm fix failing tests"),
            Ok(Some(SwarmCommand {
                task: "fix failing tests".into()
            }))
        );

        // Antigravity (gemini) leads natively with its own parallel subagents (`Spec 40 §4`),
        // skipping Karya's `takes_tools()` and `helper_model` checks.
        let gemini_leader = SwarmConfig::new(
            ModelRef::new("gemini", "default"),
            ModelRef::new("missing", "unused"),
        );
        assert!(is_antigravity_native_swarm(&gemini_leader));
        assert!(validate_swarm_start(&gemini_leader, &providers).is_ok());

        // Missing helper model is refused with no silent fallback.
        let missing_helper = SwarmConfig::new(
            ModelRef::new("claude", "haiku"),
            ModelRef::new("fake", "does-not-exist"),
        );
        assert!(matches!(
            validate_swarm_start(&missing_helper, &providers),
            Err(SwarmError::MissingHelperModel(_))
        ));

        // Invalid concurrency (> 12 or 0) refused.
        let bad_conc = fake_config().with_at_once(13);
        assert!(matches!(
            validate_swarm_start(&bad_conc, &providers),
            Err(SwarmError::InvalidConcurrency { requested: 13, max: 12 })
        ));

        // Valid tool-capable leader + existing helper model succeeds.
        assert!(validate_swarm_start(&fake_config(), &providers).is_ok());
    }

    #[test]
    fn set_steps_enforces_initial_bounds_and_allows_dynamic_additions() {
        let mut swarm = Swarm::new_unchecked(fake_config(), "steps", 0);
        let id = swarm.spawn_helper("S", "do steps", None, None, 0).unwrap().id.clone();
        assert_eq!(
            swarm.agent(&id).unwrap().progress(),
            ProgressSummary::NoSteps {
                state: AgentState::Working
            }
        );
        assert_eq!(swarm.agent(&id).unwrap().progress().key(), "swarm.progress.no_steps");
        assert_eq!(SET_STEPS.name, "set_steps");

        assert!(matches!(
            swarm.set_helper_steps(&id, &json!({ "steps": [{ "label": "only one" }] })),
            Err(SwarmError::InvalidInitialStepCount { count: 1 })
        ));
        let nine: Vec<Value> = (1..=9).map(|n| json!({ "label": format!("step {n}") })).collect();
        assert!(matches!(
            swarm.set_helper_steps(&id, &json!({ "steps": nine })),
            Err(SwarmError::InvalidInitialStepCount { count: 9 })
        ));

        let frac = swarm
            .set_helper_steps(
                &id,
                &json!({ "steps": [{ "label": "read" }, { "label": "edit" }, { "label": "test" }] }),
            )
            .unwrap();
        assert_eq!(frac, (0, 3));
        assert_eq!(swarm.mark_helper_step(&id, 0, true).unwrap(), (1, 3));
        assert_eq!(
            swarm.agent(&id).unwrap().progress(),
            ProgressSummary::Steps { done: 1, total: 3 }
        );
        assert_eq!(swarm.agent(&id).unwrap().progress().key(), "swarm.progress.steps");

        // Dynamic addition works and keeps honest done / total.
        assert_eq!(swarm.add_helper_step(&id, "verify").unwrap(), (1, 4));
        assert_eq!(
            swarm.agent(&id).unwrap().progress(),
            ProgressSummary::Steps { done: 1, total: 4 }
        );
    }

    #[test]
    fn plainly_sanitizes_model_text_and_actions_cap_at_200() {
        let mut swarm = Swarm::new_unchecked(fake_config(), "task\u{202E}evil", 0);
        let id = swarm
            .spawn_helper("title\u{200B}\u{0007}", "do\u{202E}this", None, None, 0)
            .unwrap()
            .id
            .clone();
        let agent = swarm.agent(&id).unwrap();
        assert!(!agent.title.contains('\u{200B}'));
        assert!(agent.title.contains(r"\u{200b}"));
        assert!(agent.task.contains(r"\u{202e}"));
        assert!(swarm.task.contains(r"\u{202e}"));

        for i in 0..250 {
            swarm
                .record_helper_action(&id, &format!("action {i}\u{202E}"), i)
                .unwrap();
        }
        let actions = &swarm.agent(&id).unwrap().actions;
        assert_eq!(actions.len(), MAX_ACTIONS_PER_HELPER);
        assert!(actions.front().unwrap().summary.starts_with("action 50"));
        assert!(actions.back().unwrap().summary.starts_with("action 249"));
        assert!(actions.back().unwrap().summary.contains(r"\u{202e}"));
    }

    #[test]
    fn stop_helper_returns_exact_leader_notice_and_clears_runtime() {
        let mut swarm = Swarm::new_unchecked(fake_config(), "stop test", 0);
        let w1 = swarm.spawn_helper("W1", "t", Some("karya/w1".into()), Some(live_rt(42)), 0).unwrap().id.clone();
        let w2 = swarm.spawn_helper("W2", "t", None, Some(live_rt(43)), 0).unwrap().id.clone();

        let notice = swarm.stop_helper(&w1, 100).unwrap();
        assert_eq!(notice, STOPPED_BY_PERSON_REPORT);
        assert_eq!(swarm.agent(&w1).unwrap().state, AgentState::Stopped);
        assert!(swarm.agent(&w1).unwrap().runtime.is_none());
        assert_eq!(swarm.agent(&w1).unwrap().branch.as_deref(), Some("karya/w1"));
        assert_eq!(swarm.agent(&w2).unwrap().state, AgentState::Working);
    }

    #[test]
    fn take_restart_context_queues_when_all_at_once_slots_are_taken() {
        let mut swarm = Swarm::new_unchecked(fake_config().with_at_once(1), "restart slot", 0);
        let w1 = swarm.spawn_helper("W1", "first task", None, None, 0).unwrap().id.clone();
        let w2 = swarm.spawn_helper("W2", "second task", None, None, 1).unwrap().id.clone();
        assert_eq!(swarm.agent(&w1).unwrap().state, AgentState::Working);
        assert_eq!(swarm.agent(&w2).unwrap().state, AgentState::Waiting);

        // Completing w1 promotes queued w2 into the sole execution slot.
        swarm.complete_helper(&w1, "done first", false, 10).unwrap();
        assert_eq!(swarm.agent(&w2).unwrap().state, AgentState::Working);
        assert_eq!(swarm.count_executing(), 1);

        // Redirecting finished w1 while w2 holds the slot must queue w1 in Waiting.
        let (_, mode) = swarm.redirect_helper(&w1, "try one more thing", true, 15).unwrap();
        assert_eq!(mode, RedirectMode::RestartWithContext);
        let ctx = swarm.take_restart_context(&w1).unwrap().unwrap();
        assert!(ctx.contains("try one more thing"));
        assert_eq!(swarm.agent(&w1).unwrap().state, AgentState::Waiting);
        assert_eq!(swarm.count_executing(), 1);
    }

    #[test]
    fn take_restart_context_refused_after_stop_all() {
        let mut swarm = Swarm::new_unchecked(fake_config(), "restart stopped", 0);
        let w1 = swarm.spawn_helper("W1", "task", None, None, 0).unwrap().id.clone();
        swarm.complete_helper(&w1, "ok", false, 10).unwrap();
        swarm.redirect_helper(&w1, "follow up", true, 15).unwrap();
        swarm.stop_all(20);

        assert!(matches!(
            swarm.take_restart_context(&w1),
            Err(SwarmError::SwarmStopped)
        ));
        assert_eq!(swarm.agent(&w1).unwrap().state, AgentState::Done);
    }

    #[test]
    fn take_restart_context_refused_at_token_limit() {
        let config = fake_config().with_budget(BudgetPreset::K200);
        let mut swarm = Swarm::new_unchecked(config, "restart budget", 0);
        let w1 = swarm.spawn_helper("W1", "task", None, None, 0).unwrap().id.clone();
        swarm.complete_helper(&w1, "ok", false, 10).unwrap();
        swarm.redirect_helper(&w1, "follow up", true, 15).unwrap();
        assert!(swarm
            .record_helper_usage_delta(&w1, TokenUsage::from_split(150_000, 50_000, 0, Some(0)))
            .unwrap());

        assert!(matches!(
            swarm.take_restart_context(&w1),
            Err(SwarmError::BudgetReached)
        ));
        assert_eq!(swarm.agent(&w1).unwrap().state, AgentState::Done);
    }
}
