//! Opt-in automatic model switching along the owner's own ordered list (Spec 07 §§4d & 4d.8).
//!
//! Rules enforced here:
//! - Off by default: an empty fallback list produces [`FallbackDecision::Disabled`].
//! - Triggered ONLY by [`Problem::LimitReached`]. Any other error returns [`FallbackDecision::NotLimit`].
//! - Paid pay-as-you-go API models (non-loopback `own-*` connections) require a positive `token_limit`.
//! - Provider-scoped limits skip all models of that provider until reset; model-scoped limits skip
//!   only that specific model so another model of the same provider may still be tried next.
//! - No-circles guard (4d.8): without a known reset time, a limited provider/model stays skipped until
//!   the person manually selects it again. Within a single answer, never loop back to an already-tried
//!   model or the original model.
//! - Never auto-switch to a provider that has not been agreed to for this project: stop and ask.
//! - Enforce `token_limit` for pay-as-you-go entries (using reported usage when available, or a
//!   conservative character-based estimate when a provider omits usage); stop and ask when reached.

use std::collections::HashMap;
use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::ledger::ModelRef;
use crate::provider::{LimitScope, Problem, ProviderError, Providers};

/// One entry in the owner's ordered automatic-fallback list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FallbackEntry {
    pub model: ModelRef,
    /// Optional token budget for this entry. Required (and must be > 0) for paid pay-as-you-go
    /// remote API models (`own-*`, non-loopback).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_limit: Option<u64>,
}

impl FallbackEntry {
    pub fn new(model: ModelRef, token_limit: Option<u64>) -> FallbackEntry {
        FallbackEntry { model, token_limit }
    }
}

/// Why a fallback list configuration was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FallbackConfigError {
    /// A paid pay-as-you-go API model was configured without a token limit.
    MissingTokenLimit(ModelRef),
    /// A token limit was explicitly set to zero.
    ZeroTokenLimit(ModelRef),
}

impl fmt::Display for FallbackConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FallbackConfigError::MissingTokenLimit(m) => {
                write!(f, "paid-by-use model {}/{} requires a token limit", m.provider, m.model)
            }
            FallbackConfigError::ZeroTokenLimit(m) => {
                write!(f, "token limit for {}/{} must be greater than zero", m.provider, m.model)
            }
        }
    }
}

impl std::error::Error for FallbackConfigError {}

/// Validates a single fallback entry given whether its provider is a paid pay-as-you-go API.
pub fn validate_entry_paid(entry: &FallbackEntry, is_paid_api: bool) -> Result<(), FallbackConfigError> {
    match (is_paid_api, entry.token_limit) {
        (_, Some(0)) => Err(FallbackConfigError::ZeroTokenLimit(entry.model.clone())),
        (true, None) => Err(FallbackConfigError::MissingTokenLimit(entry.model.clone())),
        _ => Ok(()),
    }
}

/// Validates an ordered fallback list against a paid-API predicate.
pub fn validate_list(entries: &[FallbackEntry], is_paid: impl Fn(&ModelRef) -> bool) -> Result<(), FallbackConfigError> {
    for entry in entries {
        validate_entry_paid(entry, is_paid(&entry.model))?;
    }
    Ok(())
}

/// Selects the effective fallback list for a thread (per-thread override wins when present,
/// including `Some(&[])` to disable fallback for a single thread).
pub fn effective_list<'a>(global: &'a [FallbackEntry], thread_override: Option<&'a [FallbackEntry]>) -> &'a [FallbackEntry] {
    thread_override.unwrap_or(global)
}

/// Current wall-clock time as UTC Unix seconds.
pub fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Conservative token estimate when a provider omits usage, delegating to [`crate::context::estimate`].
pub fn estimate_text_tokens(text: &str) -> u64 {
    crate::context::estimate(text) as u64
}

/// A provider or specific model currently skipped due to a limit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkipEntry {
    pub provider: String,
    /// `None` means the entire provider is skipped; `Some(model_id)` skips only that model.
    pub model: Option<String>,
    /// Human-readable reset time reported by the provider, if any.
    pub reset_at: Option<String>,
    /// Parsed UTC Unix deadline when available. When `None` (no reset time given or unparseable),
    /// the entry stays skipped until the person manually selects it again (no-circles guard).
    pub reset_after_unix: Option<u64>,
}

impl SkipEntry {
    fn matches(&self, model: &ModelRef) -> bool {
        self.provider == model.provider && (self.model.is_none() || self.model.as_deref() == Some(model.model.as_str()))
    }

    fn is_active(&self, now: u64) -> bool {
        match self.reset_after_unix {
            Some(deadline) => now < deadline,
            // No reset time -> stay skipped until manually re-selected.
            None => true,
        }
    }
}

/// Outcome of evaluating automatic fallback after a provider error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FallbackDecision {
    /// The error was not `Problem::LimitReached`; never trigger fallback.
    NotLimit,
    /// The effective fallback list is empty (feature off); keep Stage 0b behavior unchanged.
    Disabled,
    /// Automatically continue with `next` (available, agreed, un-skipped, and within token cap).
    Switch {
        next: ModelRef,
        index: usize,
        original: ModelRef,
    },
    /// The next eligible fallback model belongs to an external provider not yet agreed for this
    /// project. Caller MUST stop and ask the person (never auto-send).
    NeedsConsent {
        next: ModelRef,
        index: usize,
        provider_name: String,
        provider_known_as: String,
    },
    /// The next eligible fallback model is capped by `token_limit` and has reached it.
    /// Caller MUST stop and ask the person.
    TokenLimitReached {
        next: ModelRef,
        used: u64,
        limit: u64,
    },
    /// No eligible fallback entry remains (all skipped, unavailable, or already tried in this answer).
    Exhausted {
        reason: String,
    },
}

/// Identifies who is invoking fallback within a conversation so that the leader and each
/// helper group keep independent `tried_in_answer` / `active_from` / `active_to` tracking while
/// still sharing `skips` and cumulative `usage` across the thread.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FallbackCaller {
    Leader,
    HelperGroup(String),
}

#[derive(Debug, Clone, Default)]
struct CallerState {
    active_from: Option<ModelRef>,
    active_to: Option<ModelRef>,
    tried_in_answer: Vec<ModelRef>,
}

/// Per-thread runtime state for automatic fallback (kept in memory; never written to `conversations.db`).
#[derive(Debug, Clone, Default)]
pub struct FallbackState {
    skips: Vec<SkipEntry>,
    usage: HashMap<ModelRef, u64>,
    callers: HashMap<FallbackCaller, CallerState>,
}

impl FallbackState {
    pub fn new() -> FallbackState {
        FallbackState::default()
    }

    /// Starts tracking a fresh user answer. Keeps active skip entries and cumulative token usage.
    pub fn begin_answer(&mut self) {
        self.callers.clear();
    }

    /// Marks the active answer finished (clears per-caller tried models, preserves skips & usage).
    pub fn finish_answer(&mut self) {
        for c in self.callers.values_mut() {
            c.tried_in_answer.clear();
        }
    }

    /// Manually selecting a model clears any skip covering that model/provider and resets chains.
    pub fn clear_manual(&mut self, model: &ModelRef) {
        self.skips.retain(|s| !s.matches(model));
        self.callers.clear();
    }

    pub fn active_from(&self, caller: &FallbackCaller) -> Option<&ModelRef> {
        self.callers.get(caller).and_then(|c| c.active_from.as_ref())
    }

    pub fn active_to(&self, caller: &FallbackCaller) -> Option<&ModelRef> {
        self.callers.get(caller).and_then(|c| c.active_to.as_ref())
    }

    /// Records a `LimitReached` error against `model` with its provider/model scope and optional reset time.
    /// Non-limit errors are ignored.
    pub fn record_limit(&mut self, model: &ModelRef, error: &ProviderError, now: u64) {
        self.record_limit_for(&FallbackCaller::Leader, model, error, now);
    }

    /// Records a `LimitReached` error for a specific caller (`Leader` or `HelperGroup`).
    pub fn record_limit_for(&mut self, caller: &FallbackCaller, model: &ModelRef, error: &ProviderError, now: u64) {
        if error.problem != Problem::LimitReached {
            return;
        }
        let target_model = match error.scope {
            LimitScope::Provider => None,
            LimitScope::Model => Some(model.model.clone()),
        };
        let reset_after_unix = error.reset_at.as_deref().and_then(|s| parse_reset_deadline(s, now));
        // Replace any identical skip scope so we keep the latest reset deadline.
        self.skips.retain(|s| !(s.provider == model.provider && s.model == target_model));
        self.skips.push(SkipEntry {
            provider: model.provider.clone(),
            model: target_model,
            reset_at: error.reset_at.clone(),
            reset_after_unix,
        });
        let cs = self.callers.entry(caller.clone()).or_default();
        if !cs.tried_in_answer.contains(model) {
            cs.tried_in_answer.push(model.clone());
        }
    }

    /// Removes skip entries whose reset deadline has passed.
    pub fn prune_expired(&mut self, now: u64) {
        self.skips.retain(|s| s.is_active(now));
    }

    /// True if `model` is currently skipped by an active provider-level or model-level limit.
    pub fn is_skipped(&self, model: &ModelRef, now: u64) -> bool {
        self.skips.iter().any(|s| s.matches(model) && s.is_active(now))
    }

    /// Active skip entries (excluding expired ones).
    pub fn active_skips(&self, now: u64) -> Vec<SkipEntry> {
        self.skips.iter().filter(|s| s.is_active(now)).cloned().collect()
    }

    /// Records consumed tokens for `model` (reported usage or conservative estimate).
    pub fn record_usage(&mut self, model: &ModelRef, tokens: u64) {
        if tokens > 0 {
            *self.usage.entry(model.clone()).or_insert(0) += tokens;
        }
    }

    /// Total recorded tokens for `model`.
    pub fn used_tokens(&self, model: &ModelRef) -> u64 {
        self.usage.get(model).copied().unwrap_or(0)
    }

    /// Hydrates cumulative usage from a thread's sealed `HelperFile::fallback_usage` map.
    /// Uses `max` so in-memory progress is never overwritten with a smaller persisted value.
    pub fn load_usage(&mut self, map: &std::collections::BTreeMap<String, u64>) {
        for (key, &tokens) in map {
            if let Some((provider, model)) = key.split_once('/') {
                let m = ModelRef::new(provider, model);
                let slot = self.usage.entry(m).or_insert(0);
                *slot = (*slot).max(tokens);
            }
        }
    }

    /// Exports cumulative usage for persistence in sealed `HelperFile::fallback_usage`.
    pub fn export_usage(&self) -> std::collections::BTreeMap<String, u64> {
        self.usage
            .iter()
            .filter(|(_, n)| **n > 0)
            .map(|(m, &n)| (crate::helpers_store::model_usage_key(m), n))
            .collect()
    }

    /// Checks whether `model` has reached its configured `token_limit` in `list`.
    pub fn token_limit_reached(&self, model: &ModelRef, list: &[FallbackEntry]) -> Option<(u64, u64)> {
        let limit = list.iter().find(|e| e.model == *model).and_then(|e| e.token_limit)?;
        let used = self.used_tokens(model);
        (used >= limit).then_some((used, limit))
    }

    /// Decides what to do after `failed_model` failed with `error` (defaults to [`FallbackCaller::Leader`]).
    pub fn decide_after_error(
        &mut self,
        failed_model: &ModelRef,
        error: &ProviderError,
        list: &[FallbackEntry],
        providers: &Providers,
        agreed: &[String],
        now: u64,
    ) -> FallbackDecision {
        self.decide_for_caller(FallbackCaller::Leader, failed_model, error, list, providers, agreed, now)
    }

    /// Decides what to do for a specific caller (`Leader` vs a `HelperGroup`).
    /// Skips and cumulative token usage are shared across the conversation, while `tried_in_answer`
    /// and `active_from`/`active_to` are isolated per caller.
    #[allow(clippy::too_many_arguments)]
    pub fn decide_for_caller(
        &mut self,
        caller: FallbackCaller,
        failed_model: &ModelRef,
        error: &ProviderError,
        list: &[FallbackEntry],
        providers: &Providers,
        agreed: &[String],
        now: u64,
    ) -> FallbackDecision {
        if error.problem != Problem::LimitReached {
            return FallbackDecision::NotLimit;
        }
        if list.is_empty() {
            return FallbackDecision::Disabled;
        }
        self.prune_expired(now);
        self.record_limit_for(&caller, failed_model, error, now);
        let original = self
            .callers
            .get(&caller)
            .and_then(|c| c.active_from.clone())
            .unwrap_or_else(|| failed_model.clone());

        for (index, entry) in list.iter().enumerate() {
            // 4d.8 no-circles guard (per caller): never bounce back to the failed model, any
            // model already tried by THIS caller in this answer, or its original model mid-answer.
            let already_tried = self
                .callers
                .get(&caller)
                .is_some_and(|c| c.tried_in_answer.contains(&entry.model));
            if entry.model == *failed_model || already_tried || entry.model == original {
                continue;
            }
            if self.is_skipped(&entry.model, now) {
                continue;
            }
            let Some((adapter, _)) = providers.find(&entry.model) else {
                continue;
            };
            let provider = adapter.provider();
            // Refuse uncapped paid pay-as-you-go entries even if hand-edited in settings.toml.
            if provider.is_paid_api() && entry.token_limit.is_none_or(|n| n == 0) {
                continue;
            }
            // Project consent check MUST come before switching (never auto-send to an unagreed provider).
            if let Some(ext) = providers.elsewhere(&entry.model)
                && !agreed.contains(&ext.known_as())
            {
                return FallbackDecision::NeedsConsent {
                    next: entry.model.clone(),
                    index,
                    provider_name: ext.name.clone(),
                    provider_known_as: ext.known_as(),
                };
            }
            // Enforce token cap for entries that define one.
            if let Some(limit) = entry.token_limit {
                let used = self.used_tokens(&entry.model);
                if used >= limit {
                    return FallbackDecision::TokenLimitReached {
                        next: entry.model.clone(),
                        used,
                        limit,
                    };
                }
            }
            let cs = self.callers.entry(caller).or_default();
            cs.active_from = Some(original.clone());
            cs.active_to = Some(entry.model.clone());
            cs.tried_in_answer.push(entry.model.clone());
            return FallbackDecision::Switch {
                next: entry.model.clone(),
                index,
                original,
            };
        }

        FallbackDecision::Exhausted {
            reason: "All models in the fallback list have reached their limit or are unavailable.".into(),
        }
    }
}

/// Parses reset time strings emitted by `provider::format_reset_value`:
///
/// - relative durations: `"in 90s"`, `"in 1m 30s"`, `"in 2h"`, `"in 2h 15m"`, `"in 1.5s"`
/// - UTC timestamps: `"YYYY-MM-DD HH:MM UTC"`
///
/// Returns `None` for any unknown format so the caller conservatively keeps skipping until manual re-selection.
pub fn parse_reset_deadline(reset_at: &str, now: u64) -> Option<u64> {
    let s = reset_at.trim();
    if let Some(rest) = s.strip_prefix("in ") {
        let secs = parse_relative_seconds(rest)?;
        return Some(now.saturating_add(secs));
    }
    if let Some(rest) = s.strip_suffix(" UTC") {
        return parse_utc_minute(rest);
    }
    None
}

fn parse_relative_seconds(text: &str) -> Option<u64> {
    let mut total: f64 = 0.0;
    let mut saw_any = false;
    for part in text.split_whitespace() {
        let (num, mult) = if let Some(n) = part.strip_suffix('h') {
            (n, 3600.0)
        } else if let Some(n) = part.strip_suffix('m') {
            (n, 60.0)
        } else {
            (part.strip_suffix('s')?, 1.0)
        };
        let value = num.parse::<f64>().ok()?;
        if !value.is_finite() || value < 0.0 {
            return None;
        }
        total += value * mult;
        saw_any = true;
    }
    saw_any.then_some(total.ceil() as u64)
}

fn parse_utc_minute(text: &str) -> Option<u64> {
    // Expected exact format: YYYY-MM-DD HH:MM
    let (date, time) = text.split_once(' ')?;
    let mut d = date.split('-');
    let y: i64 = d.next()?.parse().ok()?;
    let m: u32 = d.next()?.parse().ok()?;
    let day: u32 = d.next()?.parse().ok()?;
    if d.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&day) {
        return None;
    }
    let mut t = time.split(':');
    let hour: u64 = t.next()?.parse().ok()?;
    let min: u64 = t.next()?.parse().ok()?;
    if t.next().is_some() || hour >= 24 || min >= 60 {
        return None;
    }
    let days = days_from_civil(y, m, day);
    if days < 0 {
        return None;
    }
    Some((days as u64) * 86_400 + hour * 3_600 + min * 60)
}

/// Howard Hinnant's inverse civil-from-days algorithm.
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = m as u64;
    let d = d as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{Fake, Kind, Source, Web};
    use std::sync::Arc;

    fn limit_err(scope: LimitScope, reset_at: Option<&str>) -> ProviderError {
        ProviderError {
            problem: Problem::LimitReached,
            detail: "limit hit".into(),
            reset_at: reset_at.map(str::to_owned),
            scope,
        }
    }

    fn err(problem: Problem) -> ProviderError {
        ProviderError { problem, detail: "boom".into(), reset_at: None, scope: LimitScope::Provider }
    }

    fn two_local_own() -> Providers {
        let a = Web::new(Source::new("own-a", Kind::OpenAi, "http://127.0.0.1:9001/v1", "m1", "32000", false).unwrap(), None);
        let b = Web::new(Source::new("own-b", Kind::OpenAi, "http://127.0.0.1:9002/v1", "m2", "32000", false).unwrap(), None);
        Providers::new(vec![Arc::new(Fake::instant()), Arc::new(a), Arc::new(b)])
    }

    #[test]
    fn empty_list_and_non_limit_errors_never_trigger_fallback() {
        let providers = two_local_own();
        let m1 = ModelRef::new("fake", "wide");
        let list = [FallbackEntry::new(ModelRef::new("own-a", "model"), None)];
        let mut state = FallbackState::new();

        // Empty list -> Disabled (100% Stage 0b behavior).
        assert_eq!(state.decide_after_error(&m1, &limit_err(LimitScope::Provider, None), &[], &providers, &[], 100), FallbackDecision::Disabled);

        // Non-limit errors -> NotLimit.
        for p in [Problem::NotAllowed, Problem::Rejected, Problem::Broken, Problem::NoModel, Problem::Unreachable, Problem::SignedOut] {
            assert_eq!(state.decide_after_error(&m1, &err(p), &list, &providers, &[], 100), FallbackDecision::NotLimit, "{p:?}");
            assert!(state.active_skips(100).is_empty(), "{p:?} must not skip");
        }
    }

    #[test]
    fn pay_as_you_go_entry_without_token_limit_is_rejected() {
        let paid_src = Source::new("own-paid", Kind::OpenAi, "https://api.example.org/v1", "gpt-x", "32000", true).unwrap();
        let local_src = Source::new("own-local", Kind::OpenAi, "http://127.0.0.1:11434/v1", "llama", "32000", false).unwrap();
        let cloud_on_local = Source::new("own-cloud", Kind::OpenAi, "http://127.0.0.1:11434/v1", "big:120b-cloud", "32000", false).unwrap();
        assert!(paid_src.is_paid_api());
        assert!(!local_src.is_paid_api());
        assert!(cloud_on_local.is_paid_api());

        let m_paid = ModelRef::new("own-paid", "model");
        let m_local = ModelRef::new("own-local", "model");
        assert_eq!(validate_entry_paid(&FallbackEntry::new(m_paid.clone(), None), true), Err(FallbackConfigError::MissingTokenLimit(m_paid.clone())));
        assert_eq!(validate_entry_paid(&FallbackEntry::new(m_paid.clone(), Some(0)), true), Err(FallbackConfigError::ZeroTokenLimit(m_paid.clone())));
        assert!(validate_entry_paid(&FallbackEntry::new(m_paid, Some(50_000)), true).is_ok());
        assert!(validate_entry_paid(&FallbackEntry::new(m_local, None), false).is_ok());
    }

    #[test]
    fn walks_list_twice_without_looping_and_exhausts_cleanly() {
        let providers = two_local_own();
        let m0 = ModelRef::new("fake", "wide");
        let m1 = ModelRef::new("own-a", "model");
        let m2 = ModelRef::new("own-b", "model");
        let list = [FallbackEntry::new(m1.clone(), None), FallbackEntry::new(m2.clone(), None)];
        let mut state = FallbackState::new();
        state.begin_answer();

        // First limit walks m0 -> #1 (m1).
        assert_eq!(
            state.decide_after_error(&m0, &limit_err(LimitScope::Provider, None), &list, &providers, &[], 1_000),
            FallbackDecision::Switch { next: m1.clone(), index: 0, original: m0.clone() }
        );
        // Second limit walks #1 (m1) -> #2 (m2) without looping back to m0 or m1.
        assert_eq!(
            state.decide_after_error(&m1, &limit_err(LimitScope::Provider, None), &list, &providers, &[], 1_001),
            FallbackDecision::Switch { next: m2.clone(), index: 1, original: m0.clone() }
        );
        // Third limit exhausts cleanly.
        assert!(matches!(
            state.decide_after_error(&m2, &limit_err(LimitScope::Provider, None), &list, &providers, &[], 1_002),
            FallbackDecision::Exhausted { .. }
        ));
    }

    #[test]
    fn no_circles_guard_skips_until_manual_reselect_or_reset_deadline() {
        let providers = two_local_own();
        let m0 = ModelRef::new("fake", "wide");
        let m1 = ModelRef::new("own-a", "model");
        let m2 = ModelRef::new("own-b", "model");
        let list = [FallbackEntry::new(m1.clone(), None), FallbackEntry::new(m2.clone(), None)];
        let mut state = FallbackState::new();

        // m1 limited with NO reset time -> skipped forever until manual re-selection.
        state.record_limit(&m1, &limit_err(LimitScope::Provider, None), 1_000);
        assert!(state.is_skipped(&m1, 1_000));
        assert!(state.is_skipped(&m1, 9_999_999));
        // New answer skips m1 and jumps straight to m2.
        state.begin_answer();
        assert_eq!(
            state.decide_after_error(&m0, &limit_err(LimitScope::Provider, Some("in 1m")), &list, &providers, &[], 2_000),
            FallbackDecision::Switch { next: m2.clone(), index: 1, original: m0.clone() }
        );
        // m0 had reset "in 1m" -> still skipped at 2059, cleared at 2060.
        assert!(state.is_skipped(&m0, 2_059));
        assert!(!state.is_skipped(&m0, 2_060));
        // Manual re-select clears m1 even without a reset time.
        state.clear_manual(&m1);
        assert!(!state.is_skipped(&m1, 2_000));
    }

    #[test]
    fn provider_vs_model_scope_skipping() {
        let providers = Providers::new(vec![Arc::new(Fake::instant())]);
        let wide = ModelRef::new("fake", "wide");
        let narrow = ModelRef::new("fake", "narrow");
        let list = [FallbackEntry::new(wide.clone(), None), FallbackEntry::new(narrow.clone(), None)];

        // Model-only limit allows another model of the same provider.
        let mut model_state = FallbackState::new();
        assert_eq!(
            model_state.decide_after_error(&wide, &limit_err(LimitScope::Model, None), &list, &providers, &[], 100),
            FallbackDecision::Switch { next: narrow.clone(), index: 1, original: wide.clone() }
        );

        // Provider-wide limit skips ALL models of that provider.
        let mut prov_state = FallbackState::new();
        assert!(matches!(
            prov_state.decide_after_error(&wide, &limit_err(LimitScope::Provider, None), &list, &providers, &[], 100),
            FallbackDecision::Exhausted { .. }
        ));
        assert!(prov_state.is_skipped(&narrow, 100));
    }

    #[test]
    fn unagreed_external_provider_stops_and_asks() {
        let ext = Web::new(Source::new("own-ext", Kind::OpenAi, "https://api.example.org/v1", "ext-model", "32000", true).unwrap(), None);
        let known_as = crate::provider::Adapter::provider(&ext).known_as();
        let providers = Providers::new(vec![Arc::new(Fake::instant()), Arc::new(ext)]);
        let m0 = ModelRef::new("fake", "wide");
        let m_ext = ModelRef::new("own-ext", "model");
        let list = [FallbackEntry::new(m_ext.clone(), Some(10_000))];
        let mut state = FallbackState::new();

        // Not agreed -> NeedsConsent (never Switch!).
        let decision = state.decide_after_error(&m0, &limit_err(LimitScope::Provider, None), &list, &providers, &[], 100);
        assert!(matches!(decision, FallbackDecision::NeedsConsent { next, .. } if next == m_ext));

        // Agreed -> Switch cleanly.
        let mut state2 = FallbackState::new();
        let decision2 = state2.decide_after_error(&m0, &limit_err(LimitScope::Provider, None), &list, &providers, &[known_as], 100);
        assert_eq!(decision2, FallbackDecision::Switch { next: m_ext, index: 0, original: m0 });
    }

    #[test]
    fn token_limit_stops_paid_entry_when_reached() {
        let ext = Web::new(Source::new("own-ext", Kind::OpenAi, "https://api.example.org/v1", "ext-model", "32000", true).unwrap(), None);
        let known_as = crate::provider::Adapter::provider(&ext).known_as();
        let providers = Providers::new(vec![Arc::new(Fake::instant()), Arc::new(ext)]);
        let m0 = ModelRef::new("fake", "wide");
        let m_ext = ModelRef::new("own-ext", "model");
        let list = [FallbackEntry::new(m_ext.clone(), Some(100))];
        let mut state = FallbackState::new();
        state.record_usage(&m_ext, 100);

        assert_eq!(
            state.decide_after_error(&m0, &limit_err(LimitScope::Provider, None), &list, &providers, &[known_as], 100),
            FallbackDecision::TokenLimitReached { next: m_ext.clone(), used: 100, limit: 100 }
        );
        assert_eq!(state.token_limit_reached(&m_ext, &list), Some((100, 100)));
        assert_eq!(estimate_text_tokens(""), 0);
        assert!(estimate_text_tokens("hello world!") > 0);
    }

    #[test]
    fn single_entry_fallback_works_independently_for_leader_and_helpers_in_both_orders() {
        let providers = two_local_own();
        let primary = ModelRef::new("fake", "wide");
        let x = ModelRef::new("own-a", "model");
        let list = [FallbackEntry::new(x.clone(), None)];

        // (a) Leader hits limit -> X, then helpers hit limit -> X.
        let mut s1 = FallbackState::new();
        s1.begin_answer();
        assert_eq!(
            s1.decide_for_caller(FallbackCaller::Leader, &primary, &limit_err(LimitScope::Provider, None), &list, &providers, &[], 1_000),
            FallbackDecision::Switch { next: x.clone(), index: 0, original: primary.clone() }
        );
        assert_eq!(
            s1.decide_for_caller(FallbackCaller::HelperGroup("fake".into()), &primary, &limit_err(LimitScope::Provider, None), &list, &providers, &[], 1_001),
            FallbackDecision::Switch { next: x.clone(), index: 0, original: primary.clone() }
        );
        // Leader hitting limit again on X still exhausts (no circles inside same caller).
        assert!(matches!(
            s1.decide_for_caller(FallbackCaller::Leader, &x, &limit_err(LimitScope::Provider, None), &list, &providers, &[], 1_002),
            FallbackDecision::Exhausted { .. }
        ));

        // (b) Helpers hit limit -> X, then leader hits limit -> X.
        let mut s2 = FallbackState::new();
        s2.begin_answer();
        assert_eq!(
            s2.decide_for_caller(FallbackCaller::HelperGroup("fake".into()), &primary, &limit_err(LimitScope::Provider, None), &list, &providers, &[], 2_000),
            FallbackDecision::Switch { next: x.clone(), index: 0, original: primary.clone() }
        );
        assert_eq!(
            s2.decide_for_caller(FallbackCaller::Leader, &primary, &limit_err(LimitScope::Provider, None), &list, &providers, &[], 2_001),
            FallbackDecision::Switch { next: x, index: 0, original: primary }
        );
    }

    #[test]
    fn limit_scope_from_text_defaults_to_provider_and_only_models_explicit_model_limits() {
        use crate::provider::limit_scope_from_text;
        assert_eq!(limit_scope_from_text("rate_limit_exceeded: model rate limit reached"), LimitScope::Model);
        assert_eq!(limit_scope_from_text("Quota exceeded for this model"), LimitScope::Model);
        assert_eq!(limit_scope_from_text("model_rate_limit"), LimitScope::Model);
        assert_eq!(limit_scope_from_text("deployment quota exceeded"), LimitScope::Model);
        // Account / plan / ambiguous errors MUST stay provider-wide.
        assert_eq!(limit_scope_from_text("429 Too Many Requests"), LimitScope::Provider);
        assert_eq!(limit_scope_from_text("account quota exceeded for this model"), LimitScope::Provider);
        assert_eq!(limit_scope_from_text("five_hour plan limit reached"), LimitScope::Provider);
        assert_eq!(limit_scope_from_text("organization billing limit"), LimitScope::Provider);
    }

    #[test]
    fn parses_reset_deadlines_safely() {
        assert_eq!(parse_reset_deadline("in 90s", 1_000), Some(1_090));
        assert_eq!(parse_reset_deadline("in 1m 30s", 1_000), Some(1_090));
        assert_eq!(parse_reset_deadline("in 2h 15m", 1_000), Some(9_100));
        assert_eq!(parse_reset_deadline("2025-12-24 04:06 UTC", 0), Some(1_766_549_160));
        assert_eq!(parse_reset_deadline("later maybe", 1_000), None);
    }

    #[test]
    fn effective_list_respects_per_thread_override() {
        let global = [FallbackEntry::new(ModelRef::new("fake", "narrow"), None)];
        let override_empty: [FallbackEntry; 0] = [];
        assert_eq!(effective_list(&global, None), &global);
        assert_eq!(effective_list(&global, Some(&override_empty)), &[]);
    }

    #[test]
    fn billable_tokens_exclude_cache_read_and_usage_round_trips() {
        let u = crate::provider::Usage {
            input_tokens: Some(12),
            cache_creation_input_tokens: Some(200),
            cache_read_input_tokens: Some(50_000),
            output_tokens: Some(38),
        };
        assert_eq!(u.billable_tokens(), 250);

        let m = ModelRef::new("own-1", "nvidia/nemotron-3.5-super-vl-120b");
        let mut s1 = FallbackState::new();
        s1.record_usage(&m, u.billable_tokens());
        let exported = s1.export_usage();
        assert_eq!(exported.get("own-1/nvidia/nemotron-3.5-super-vl-120b"), Some(&250));

        let mut s2 = FallbackState::new();
        s2.load_usage(&exported);
        assert_eq!(s2.used_tokens(&m), 250);
    }
}
