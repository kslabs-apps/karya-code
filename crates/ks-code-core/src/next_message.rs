//! Suggests the person's next message (`Spec 31`, D109).
//!
//! Pure logic only — zero window/UI code, zero disk storage, zero logging of message content.
//! Every rule matches Spec 31 §3:
//! - Off by default (`enabled == false` -> zero request, zero timer, zero copy).
//! - At most 15 seconds, one at a time, cancelled on typing/sending/switching/closing/turning off.
//! - Local models (Ollama, LM Studio, llama.cpp, loopback) are never asked.
//! - Reply validation rejects empty/`NONE`, multi-line, >14 words, >120 chars, markup,
//!   assistant-voice phrases (EN & HI), duplicates of the last user message, and `!`/`/` prefixes.
//! - After 20 consecutive un-taken suggestions, asks only every 10th answer until one is taken.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::context::{self, Message, Part, Request};
use crate::ledger::{ModelRef, Role};
use crate::provider::{Adapter, Delta, Kind, Provider, Tier, Usage};
use crate::text::snap_to_grapheme_boundary;

/// Spec 31 §3 point 2 prompt sentence (our own words).
pub const SUGGESTION_PROMPT: &str = "Write the one message this person will most likely send next, in their language and their way of writing. 2 to 14 words, one line, only the message. If nothing fits, answer NONE.";

/// Maximum tokens of the previous answer for the whole-conversation cached path.
pub const MAX_WHOLE_TOKENS: u32 = 8_000;
/// Maximum estimated tokens for the short-question fallback path.
pub const MAX_SHORT_TOKENS: u32 = 2_000;
/// Maximum output tokens requested when the provider allows setting it.
/// Kept large enough for reasoning models whose thinking tokens share the output cap.
pub const MAX_OUTPUT_TOKENS: u32 = 1_000;
/// Maximum wait for any suggestion call (built-in grace, whole conversation, or short question).
pub const SUGGESTION_TIMEOUT: Duration = Duration::from_secs(15);
/// Maximum characters accepted in a validated suggestion.
pub const MAX_REPLY_CHARS: usize = 120;
/// Maximum words accepted in a validated suggestion.
pub const MAX_REPLY_WORDS: usize = 14;
/// Consecutive un-taken suggestions before backing off to every [`BACKOFF_EVERY_NTH`] answer.
pub const BACKOFF_MISS_THRESHOLD: u32 = 20;
/// Interval used after [`BACKOFF_MISS_THRESHOLD`] consecutive misses.
pub const BACKOFF_EVERY_NTH: u32 = 10;

/// Inputs checked before starting a next-message suggestion request (Spec 31 §3 rules 0–1, 4, 8).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EligibilityInput {
    /// Switch in Settings (`"Suggest my next message"`). OFF by default.
    pub enabled: bool,
    /// Number of completed assistant answers in this conversation (`>= 2` required).
    pub answer_count: usize,
    /// True only when the answer finished normally with non-empty text (never stop/error/cap_hit).
    pub ended_normally_with_text: bool,
    /// True only when the preceding prompt was typed by the person (not helper/chain/CodeSweep/mail/queue).
    pub human_typed: bool,
    /// True when the message box of that pane is currently empty.
    pub composer_empty: bool,
    /// True when any question or permission dialog is open for this conversation.
    pub open_question_or_permission: bool,
    /// True when at least one message waits in the queue for this conversation.
    pub queue_non_empty: bool,
    /// True when a conversation or daily token limit has been reached.
    pub limit_reached: bool,
    /// True only for the open conversation in the window (or shown in `"beside"`).
    pub is_open_or_beside: bool,
    /// True for local/loopback models (Ollama, LM Studio, llama.cpp), which are never asked.
    pub is_local_model: bool,
}

/// Returns `true` iff every Spec 31 rule allows asking for a next-message suggestion.
pub fn is_eligible(input: &EligibilityInput) -> bool {
    input.enabled
        && input.answer_count >= 2
        && input.ended_normally_with_text
        && input.human_typed
        && input.composer_empty
        && !input.open_question_or_permission
        && !input.queue_non_empty
        && !input.limit_reached
        && input.is_open_or_beside
        && !input.is_local_model
}

/// How Karya asks this provider for a next-message suggestion (Spec 31 §3 point 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Strategy {
    /// Do not ask (local model).
    Skip,
    /// Claude CLI `--prompt-suggestions true` (emits `prompt_suggestion` after `result`).
    ClaudeBuiltIn,
    /// Codex app-server `thread/sample` with `expectedTurnId`, `effort: "low"`, `disableMcp: true`.
    CodexBuiltIn,
    /// Direct provider (`web.rs`) with byte-identical prefix, cached tokens, and `<= 8,000` tokens.
    WholeConversation,
    /// Fallback: last 2 user messages + end of last answer, `<= 2,000` tokens, no folder/tools/servers/system.
    ShortQuestion,
}

/// Picks the single best strategy for a provider/turn (never shown to the user).
pub fn choose_strategy(
    provider_id: &str,
    is_local: bool,
    built_in_available: bool,
    is_direct_web: bool,
    last_had_cache: bool,
    last_tokens: u32,
) -> Strategy {
    if is_local {
        return Strategy::Skip;
    }
    if built_in_available {
        if provider_id == "claude" {
            return Strategy::ClaudeBuiltIn;
        }
        if provider_id == "codex" {
            return Strategy::CodexBuiltIn;
        }
    }
    if is_direct_web && last_had_cache && last_tokens <= MAX_WHOLE_TOKENS {
        return Strategy::WholeConversation;
    }
    Strategy::ShortQuestion
}

/// Picks a smaller model within the **same** provider for the [`Strategy::ShortQuestion`] fallback.
/// Never crosses to another provider (Spec 31 §3 point 3).
pub fn smaller_model(provider: &Provider, current: &ModelRef) -> ModelRef {
    if current.provider != provider.id {
        return current.clone();
    }
    if let Some(fast) = provider.models.iter().find(|m| m.tier == Tier::Fast) {
        return ModelRef::new(&provider.id, &fast.id);
    }
    if let Some(pos) = provider.models.iter().position(|m| m.id == current.model)
        && let Some(next) = provider.models.get(pos + 1)
    {
        return ModelRef::new(&provider.id, &next.id);
    }
    current.clone()
}

/// Byte-exact prefix captured from the last `web.rs` request ONLY while suggestions are enabled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WholeSnapshot {
    pub kind: Kind,
    pub host: String,
    pub url: String,
    /// Exact opening bytes of the last request body, ending right after the last prior message
    /// (with the `messages` / `contents` array still open, ready to append `, <assistant>, <prompt>]`).
    pub messages_prefix_json: String,
    /// Whether the last request had `stream_options: { include_usage: true }` (OpenAI only).
    pub include_usage: bool,
    /// Whether the last answer reported cached tokens (read or written).
    pub had_cache: bool,
    /// Output tokens of the last answer checked against [`MAX_WHOLE_TOKENS`].
    pub last_tokens: u32,
}

/// Serializes the shared, cache-sensitive prefix of a direct-provider (`web.rs`) request so the
/// whole-conversation suggestion request starts with the exact same bytes as the last request.
///
/// Field order puts `model`, `tools`, `system`, and `messages` (or Google's `systemInstruction`,
/// `tools`, `contents`) FIRST, leaving `max_tokens`/`stream` at the tail.
pub fn encode_whole_prefix(
    kind: Kind,
    model_id: &str,
    system: &str,
    tools: Option<&Value>,
    messages: &[Value],
) -> String {
    let mut out = String::from("{");
    match kind {
        Kind::OpenAi => {
            push_kv(&mut out, "model", &json!(model_id), true);
            if let Some(t) = tools {
                push_kv(&mut out, "tools", t, false);
            }
            push_kv(&mut out, "messages", &Value::Array(messages.to_vec()), false);
        }
        Kind::Anthropic => {
            push_kv(&mut out, "model", &json!(model_id), true);
            if let Some(t) = tools {
                push_kv(&mut out, "tools", t, false);
            }
            push_kv(&mut out, "system", &json!([{ "type": "text", "text": system }]), false);
            push_kv(&mut out, "messages", &Value::Array(messages.to_vec()), false);
        }
        Kind::Google => {
            if let Some(t) = tools {
                push_kv(&mut out, "tools", t, true);
                push_kv(&mut out, "systemInstruction", &json!({ "parts": [{ "text": system }] }), false);
            } else {
                push_kv(&mut out, "systemInstruction", &json!({ "parts": [{ "text": system }] }), true);
            }
            push_kv(&mut out, "contents", &Value::Array(messages.to_vec()), false);
        }
    }
    // Strip closing `]` so subsequent messages can be appended right after the identical prefix.
    debug_assert!(out.ends_with(']'));
    out.pop();
    out
}

/// Finishes a normal `web.rs` request body from its [`encode_whole_prefix`] opening.
pub fn finish_normal_body(prefix: &str, kind: Kind, host: &str, max_output: u32, include_usage: bool) -> String {
    let mut out = String::from(prefix);
    out.push(']');
    append_tail(&mut out, kind, host, max_output, include_usage);
    out.push('}');
    out
}

/// Builds a whole-conversation suggestion request whose leading bytes are byte-for-byte identical
/// to the last request body (up through the last prior message), adding NO new cache mark and
/// capping output to [`MAX_OUTPUT_TOKENS`].
pub fn build_whole_suggestion_body(snapshot: &WholeSnapshot, last_answer: &str) -> Option<String> {
    if !snapshot.messages_prefix_json.starts_with('{') {
        return None;
    }
    let needs_comma = !snapshot.messages_prefix_json.ends_with('[');
    let (assistant_msg, prompt_msg) = match snapshot.kind {
        Kind::OpenAi => (
            json!({ "role": "assistant", "content": last_answer }),
            json!({ "role": "user", "content": SUGGESTION_PROMPT }),
        ),
        // Intentionally NO `cache_control` mark on either appended block (Spec 31 §3 point 2).
        Kind::Anthropic => (
            json!({ "role": "assistant", "content": [{ "type": "text", "text": last_answer }] }),
            json!({ "role": "user", "content": [{ "type": "text", "text": SUGGESTION_PROMPT }] }),
        ),
        Kind::Google => (
            json!({ "role": "model", "parts": [{ "text": last_answer }] }),
            json!({ "role": "user", "parts": [{ "text": SUGGESTION_PROMPT }] }),
        ),
    };
    let mut out = String::with_capacity(snapshot.messages_prefix_json.len() + last_answer.len() + 320);
    out.push_str(&snapshot.messages_prefix_json);
    if needs_comma {
        out.push(',');
    }
    out.push_str(&serde_json::to_string(&assistant_msg).ok()?);
    out.push(',');
    out.push_str(&serde_json::to_string(&prompt_msg).ok()?);
    out.push(']');
    append_tail(&mut out, snapshot.kind, &snapshot.host, MAX_OUTPUT_TOKENS, snapshot.include_usage);
    out.push('}');
    Some(out)
}

fn push_kv(out: &mut String, key: &str, value: &Value, first: bool) {
    if !first {
        out.push(',');
    }
    out.push_str(&serde_json::to_string(key).expect("string key"));
    out.push(':');
    out.push_str(&serde_json::to_string(value).expect("json value"));
}

fn append_tail(out: &mut String, kind: Kind, host: &str, max_output: u32, include_usage: bool) {
    match kind {
        Kind::OpenAi => {
            let most = if host == "api.openai.com" { "max_completion_tokens" } else { "max_tokens" };
            out.push_str(&format!(",\"stream\":true,\"{most}\":{max_output}"));
            if include_usage {
                out.push_str(",\"stream_options\":{\"include_usage\":true}");
            }
        }
        Kind::Anthropic => {
            out.push_str(&format!(",\"stream\":true,\"max_tokens\":{max_output}"));
        }
        Kind::Google => {
            out.push_str(&format!(",\"generationConfig\":{{\"maxOutputTokens\":{max_output}}}"));
        }
    }
}

/// Builds the short-question fallback request (Spec 31 §3 point 2):
/// - Last two user messages + the **end** of the last answer, together `<= 2,000` estimated tokens.
/// - No project folder, no tools, no servers, no project system text, connectors off.
pub fn build_short_question(user_messages: &[&str], last_answer: &str, model: ModelRef) -> Request {
    let mut users: Vec<String> = user_messages
        .iter()
        .rev()
        .take(2)
        .copied()
        .rev()
        .map(str::to_owned)
        .collect();
    let mut answer_tail = last_answer.to_owned();

    let make = |users: &[String], answer: &str| -> Request {
        let mut body = String::new();
        for (i, u) in users.iter().enumerate() {
            if i == 0 && users.len() > 1 {
                body.push_str("Earlier message:\n");
            } else {
                body.push_str("Last message:\n");
            }
            body.push_str(u);
            body.push_str("\n\n");
        }
        if !answer.is_empty() {
            body.push_str("End of the last answer:\n");
            body.push_str(answer);
            body.push_str("\n\n");
        }
        body.push_str(SUGGESTION_PROMPT);
        Request {
            model: model.clone(),
            max_output: MAX_OUTPUT_TOKENS,
            system: String::new(),
            messages: vec![Message { role: Role::User, parts: vec![Part::Text(body)] }],
            folder: None,
            may_change: false,
            connectors: false,
            tools: Vec::new(),
            write_policy: None,
        }
    };

    let mut req = make(&users, &answer_tail);
    if req.estimate() <= MAX_SHORT_TOKENS {
        return req;
    }

    // First trim from the front of `last_answer` (keeping its END) on valid grapheme boundaries.
    let fixed_est = make(&users, "x").estimate();
    if fixed_est < MAX_SHORT_TOKENS && !answer_tail.is_empty() {
        let avail_tokens = MAX_SHORT_TOKENS.saturating_sub(fixed_est + 2);
        answer_tail = tail_within_tokens(&answer_tail, avail_tokens);
        req = make(&users, &answer_tail);
        if req.estimate() <= MAX_SHORT_TOKENS {
            return req;
        }
    } else if !answer_tail.is_empty() {
        answer_tail.clear();
    }

    // Next drop the older user message if still over budget.
    if users.len() > 1 {
        users.remove(0);
        req = make(&users, &answer_tail);
        if req.estimate() <= MAX_SHORT_TOKENS {
            return req;
        }
    }

    // Last resort: keep the end of the single user message within budget.
    if let Some(last) = users.last_mut() {
        let overhead = make(&[String::new()], "").estimate();
        let avail = MAX_SHORT_TOKENS.saturating_sub(overhead);
        *last = tail_within_tokens(last, avail);
    }
    make(&users, "")
}

fn tail_within_tokens(text: &str, max_tokens: u32) -> String {
    if context::estimate(text) <= max_tokens {
        return text.to_owned();
    }
    if max_tokens == 0 {
        return String::new();
    }
    // Binary search the earliest start byte whose suffix fits `max_tokens`.
    let (mut lo, mut hi) = (0usize, text.len());
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let snapped = snap_to_grapheme_boundary(text, mid);
        let candidate = if snapped < mid {
            next_grapheme_after(text, snapped).unwrap_or(text.len())
        } else {
            snapped
        };
        if context::estimate(&text[candidate..]) <= max_tokens {
            hi = mid;
        } else {
            lo = candidate.max(mid + 1).min(text.len());
        }
    }
    let start = snap_to_grapheme_boundary(text, lo).min(text.len());
    let start = if context::estimate(&text[start..]) > max_tokens {
        next_grapheme_after(text, start).unwrap_or(text.len())
    } else {
        start
    };
    text[start..].to_owned()
}

fn next_grapheme_after(text: &str, offset: usize) -> Option<usize> {
    let mut at = offset.saturating_add(1);
    while at <= text.len() {
        if text.is_char_boundary(at) && snap_to_grapheme_boundary(text, at) == at && at > offset {
            return Some(at);
        }
        at += 1;
    }
    None
}

/// Validates a raw suggestion reply against every Spec 31 §3 point 5 rule.
pub fn validate_reply(raw: &str, last_user_message: &str) -> Option<String> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    let upper = text.trim_end_matches(['.', '!', '।']).trim().to_ascii_uppercase();
    if upper == "NONE" {
        return None;
    }
    if text.contains('\n') || text.contains('\r') {
        return None;
    }
    if text.starts_with('!') || text.starts_with('/') {
        return None;
    }
    if text.chars().count() > MAX_REPLY_CHARS {
        return None;
    }
    if text.split_whitespace().count() > MAX_REPLY_WORDS {
        return None;
    }
    if has_markup(text) {
        return None;
    }
    if speaks_as_assistant(text) {
        return None;
    }
    let norm = |s: &str| {
        s.trim()
            .trim_end_matches(['.', '!', '?', '।'])
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    if !last_user_message.trim().is_empty() && norm(text) == norm(last_user_message) {
        return None;
    }
    Some(text.to_owned())
}

fn has_markup(text: &str) -> bool {
    text.contains('`')
        || text.contains('<')
        || text.contains('>')
        || text.contains("**")
        || text.contains("__")
        || text.contains("~~")
        || text.contains("# ")
        || text.starts_with('#')
        || text.starts_with("- ")
        || text.starts_with("* ")
        || text.starts_with("> ")
        || (text.contains('[') && text.contains("]("))
        || starts_with_numbered_list(text)
}

fn starts_with_numbered_list(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    i > 0 && i + 1 < bytes.len() && bytes[i] == b'.' && bytes[i + 1] == b' '
}

fn speaks_as_assistant(text: &str) -> bool {
    let lower = text.to_lowercase();
    const EN_PREFIXES: &[&str] = &[
        "i'll ",
        "i'll",
        "i’ll ",
        "i will ",
        "i'm ",
        "i’m ",
        "i am ",
        "i can ",
        "i have ",
        "i've ",
        "i’ve ",
        "let me ",
        "let me",
        "sure,",
        "sure!",
        "of course",
        "certainly",
        "here is ",
        "here's ",
        "here’s ",
    ];
    for p in EN_PREFIXES {
        if *p == "i'll" || *p == "let me" {
            if lower == *p {
                return true;
            }
        } else if lower.starts_with(p) {
            return true;
        }
    }
    const HI_PREFIXES: &[&str] = &[
        "मैं कर देता हूं",
        "मैं कर देता हूँ",
        "मैं कर देती हूं",
        "मैं कर देती हूँ",
        "मैं कर दूँगा",
        "मैं कर दूंगा",
        "मैं कर दूँगी",
        "मैं कर दूंगी",
        "मैं आपकी",
        "मैं आपका",
        "मैं यह ",
        "चलिए मैं ",
        "ज़रूर,",
        "जरूर,",
    ];
    HI_PREFIXES.iter().any(|p| text.starts_with(p))
}

/// In-memory backoff tracker (Spec 31 §3 point 7). Never saved to disk.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BackoffTracker {
    consecutive_misses: u32,
    skipped_since_probe: u32,
}

impl BackoffTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn consecutive_misses(&self) -> u32 {
        self.consecutive_misses
    }

    /// Returns `true` when we should ask for a suggestion after this answer.
    /// After 20 consecutive misses, returns `true` only once every 10th answer.
    pub fn should_ask(&mut self) -> bool {
        if self.consecutive_misses < BACKOFF_MISS_THRESHOLD {
            return true;
        }
        self.skipped_since_probe += 1;
        if self.skipped_since_probe >= BACKOFF_EVERY_NTH {
            self.skipped_since_probe = 0;
            true
        } else {
            false
        }
    }

    /// Called when a suggestion was shown and the next message did NOT begin with it.
    pub fn record_missed(&mut self) {
        self.consecutive_misses = self.consecutive_misses.saturating_add(1);
    }

    /// Called when the person sent a message beginning with the shown suggestion.
    pub fn record_taken(&mut self) {
        self.consecutive_misses = 0;
        self.skipped_since_probe = 0;
    }

    /// Spec 31 §3 point 7: `"Taken" = the next message begins with the suggestion.`
    pub fn is_taken(next_message: &str, shown_suggestion: &str) -> bool {
        let s = shown_suggestion.trim();
        !s.is_empty() && next_message.trim_start().starts_with(s)
    }
}

/// Output of one completed suggestion call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuggestionResult {
    pub text: String,
    pub usage: Option<Usage>,
}

/// Handle returned by built-in providers (`claude`, `codex`) so the main answer ends immediately
/// while a background task waits up to [`SUGGESTION_TIMEOUT`] for the suggestion.
pub trait SuggestionWaiter: Send {
    fn wait(self: Box<Self>, timeout: Duration, cancel: Arc<AtomicBool>) -> Option<SuggestionResult>;
}

/// Parses one JSON line emitted by Claude Code 2.1.332 with `--prompt-suggestions true`.
/// Exact schema observed live: `{"type":"prompt_suggestion","suggestion":"...","uuid":"...","session_id":"..."}`.
pub fn parse_claude_suggestion(line: &str) -> Option<String> {
    let val: Value = serde_json::from_str(line).ok()?;
    if val["type"].as_str() != Some("prompt_suggestion") {
        return None;
    }
    let s = val["suggestion"].as_str()?.trim();
    (!s.is_empty()).then(|| s.to_owned())
}

/// Parses a `ThreadSampleResponse` from Codex app-server (`thread/sample`).
/// When `text` is `null`, the model attempted a tool call or produced no text — return `None`.
pub fn parse_codex_sample_response(result: &Value) -> Option<SuggestionResult> {
    let text = result["text"].as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    let usage = Usage {
        input_tokens: result["inputTokens"].as_u64(),
        cache_creation_input_tokens: None,
        cache_read_input_tokens: result["cachedInputTokens"].as_u64(),
        output_tokens: result["outputTokens"].as_u64(),
    };
    Some(SuggestionResult {
        text: text.to_owned(),
        usage: (!usage.is_empty()).then_some(usage),
    })
}

/// Runs a [`Strategy::ShortQuestion`] request in the background, draining ONLY text deltas
/// (never planning or running any tool call), bounded by `timeout` and `cancel`.
pub fn run_short_question(
    adapter: &Arc<dyn Adapter>,
    request: &Request,
    timeout: Duration,
    cancel: &Arc<AtomicBool>,
) -> Option<SuggestionResult> {
    if cancel.load(Ordering::Acquire) {
        return None;
    }
    let mut answer = adapter.ask(request).ok()?;
    let stopper = answer.stopper().map(Arc::new);
    let deadline = Instant::now() + timeout;
    let done = Arc::new(AtomicBool::new(false));
    let done_watch = Arc::clone(&done);
    let cancel_watch = Arc::clone(cancel);
    if let Some(stopper) = stopper.as_ref().map(Arc::clone) {
        std::thread::spawn(move || {
            while !done_watch.load(Ordering::Acquire) {
                if cancel_watch.load(Ordering::Acquire) || Instant::now() >= deadline {
                    stopper.stop();
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        });
    }
    let mut text = String::new();
    let mut usage: Option<Usage> = None;
    let mut aborted = false;
    loop {
        if cancel.load(Ordering::Acquire) || Instant::now() >= deadline {
            aborted = true;
            break;
        }
        match answer.next() {
            Ok(Some(Delta::Text(chunk))) => text.push_str(&chunk),
            // Any tool call or approval request is discarded and never executed.
            Ok(Some(_)) => {}
            Ok(None) => {
                usage = answer.usage();
                break;
            }
            Err(_) => {
                aborted = true;
                break;
            }
        }
    }
    done.store(true, Ordering::Release);
    if let Some(s) = stopper {
        s.stop();
    }
    if aborted || text.trim().is_empty() {
        None
    } else {
        Some(SuggestionResult { text, usage })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Spec 31 Test 1: table of good and bad replies.
    #[test]
    fn reply_validator_table_of_good_and_bad_replies() {
        let last_user = "Fix the login bug";
        let cases: &[(&str, Option<&str>)] = &[
            // Good replies
            ("Run the tests and fix what fails", Some("Run the tests and fix what fails")),
            ("  run cargo test  ", Some("run cargo test")),
            ("Show me the diff for shell.rs", Some("Show me the diff for shell.rs")),
            ("अब टेस्ट चलाकर देखें", Some("अब टेस्ट चलाकर देखें")),
            ("Add a test for empty input", Some("Add a test for empty input")),
            // Bad: empty or NONE
            ("", None),
            ("   ", None),
            ("NONE", None),
            ("none.", None),
            // Bad: multi-line
            ("Run tests\nthen commit", None),
            ("Line one\r\nLine two", None),
            // Bad: >14 words
            ("one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen", None),
            // Good boundary: exactly 14 words and <= 120 chars
            (
                "one two three four five six seven eight nine ten eleven twelve thirteen fourteen",
                Some("one two three four five six seven eight nine ten eleven twelve thirteen fourteen"),
            ),
            // Bad: >120 chars
            (&"a".repeat(121), None),
            // Bad: markup
            ("Run `cargo test`", None),
            ("**Run tests**", None),
            ("<tag>hello</tag>", None),
            ("# Heading", None),
            ("- Run tests", None),
            ("1. Run tests", None),
            ("See [docs](https://example.com)", None),
            // Bad: assistant voice (EN & HI)
            ("I'll run the tests now", None),
            ("I will check that file", None),
            ("Let me inspect the logs", None),
            ("Sure, I can help with that", None),
            ("Here is the next step", None),
            ("मैं कर देता हूं", None),
            ("मैं कर देता हूँ अभी", None),
            ("मैं कर देती हूँ", None),
            // Bad: duplicate of last user message
            ("Fix the login bug", None),
            ("  fix the login bug!  ", None),
            // Bad: starts with ! or /
            ("!cargo test", None),
            ("/compact", None),
            ("/clear", None),
        ];
        for (raw, expected) in cases {
            assert_eq!(
                validate_reply(raw, last_user).as_deref(),
                *expected,
                "validate_reply({raw:?}) mismatch"
            );
        }
    }

    // Spec 31 Test 2: switch off (and ineligible cases) produce no request.
    #[test]
    fn switch_off_and_ineligible_cases_never_ask() {
        let ok = EligibilityInput {
            enabled: true,
            answer_count: 2,
            ended_normally_with_text: true,
            human_typed: true,
            composer_empty: true,
            open_question_or_permission: false,
            queue_non_empty: false,
            limit_reached: false,
            is_open_or_beside: true,
            is_local_model: false,
        };
        assert!(is_eligible(&ok));
        assert!(!is_eligible(&EligibilityInput { enabled: false, ..ok }));
        assert!(!is_eligible(&EligibilityInput { answer_count: 1, ..ok }));
        assert!(!is_eligible(&EligibilityInput { ended_normally_with_text: false, ..ok }));
        assert!(!is_eligible(&EligibilityInput { human_typed: false, ..ok }));
        assert!(!is_eligible(&EligibilityInput { composer_empty: false, ..ok }));
        assert!(!is_eligible(&EligibilityInput { open_question_or_permission: true, ..ok }));
        assert!(!is_eligible(&EligibilityInput { queue_non_empty: true, ..ok }));
        assert!(!is_eligible(&EligibilityInput { limit_reached: true, ..ok }));
        assert!(!is_eligible(&EligibilityInput { is_open_or_beside: false, ..ok }));
        assert!(!is_eligible(&EligibilityInput { is_local_model: true, ..ok }));
        assert_eq!(choose_strategy("own-1", true, false, true, true, 100), Strategy::Skip);
    }

    // Spec 31 Test 3 (core part): whole-conversation starts with identical bytes & short question < 2,000 tokens.
    #[test]
    fn whole_conversation_prefix_is_byte_identical_and_short_question_stays_under_2000_tokens() {
        let tools = json!([{ "name": "look", "input_schema": { "type": "object" } }]);
        let msgs = vec![
            json!({ "role": "user", "content": [{ "type": "text", "text": "hello", "cache_control": { "type": "ephemeral" } }] }),
        ];
        let prefix = encode_whole_prefix(Kind::Anthropic, "claude-test", "Sys.", Some(&tools), &msgs);
        let normal_body = finish_normal_body(&prefix, Kind::Anthropic, "api.anthropic.com", 4096, false);
        let snap = WholeSnapshot {
            kind: Kind::Anthropic,
            host: "api.anthropic.com".into(),
            url: "https://api.anthropic.com/v1/messages".into(),
            messages_prefix_json: prefix.clone(),
            include_usage: false,
            had_cache: true,
            last_tokens: 500,
        };
        let sugg_body = build_whole_suggestion_body(&snap, "Hi! How can I help?").unwrap();
        assert!(
            sugg_body.starts_with(&prefix),
            "suggestion body must begin with identical bytes as last request prefix"
        );
        assert!(
            normal_body.starts_with(&prefix),
            "normal body shares the exact same prefix bytes"
        );
        let parsed: Value = serde_json::from_str(&sugg_body).expect("valid JSON");
        assert_eq!(parsed["max_tokens"], MAX_OUTPUT_TOKENS);
        let out_msgs = parsed["messages"].as_array().unwrap();
        assert_eq!(out_msgs.len(), 3);
        // No new cache_control mark on the appended assistant or prompt messages!
        assert!(out_msgs[1]["content"][0].get("cache_control").is_none());
        assert!(out_msgs[2]["content"][0].get("cache_control").is_none());

        // Short question: large history trimmed to <= 2,000 tokens, keeps END of last answer, no folder/tools/system.
        let long_answer = format!("{}THE_VERY_END_MARKER", "old filler line ".repeat(900));
        let req = build_short_question(
            &["first q", "second q", "third q"],
            &long_answer,
            ModelRef::new("own-1", "model"),
        );
        assert!(req.estimate() <= MAX_SHORT_TOKENS, "estimate={}", req.estimate());
        assert!(req.folder.is_none());
        assert!(req.tools.is_empty());
        assert!(!req.connectors);
        assert!(!req.may_change);
        assert!(req.system.is_empty());
        assert_eq!(req.max_output, MAX_OUTPUT_TOKENS);
        let Part::Text(body) = &req.messages[0].parts[0] else { panic!("expected text") };
        assert!(!body.contains("first q"), "only last 2 user messages kept");
        assert!(body.contains("second q"));
        assert!(body.contains("third q"));
        assert!(body.contains("THE_VERY_END_MARKER"), "must keep end of last answer");
    }

    #[test]
    fn backoff_after_20_misses_asks_every_10th_until_taken() {
        let mut tracker = BackoffTracker::new();
        for _ in 0..20 {
            assert!(tracker.should_ask());
            tracker.record_missed();
        }
        assert_eq!(tracker.consecutive_misses(), 20);
        for _ in 0..9 {
            assert!(!tracker.should_ask());
        }
        assert!(tracker.should_ask());
        assert!(BackoffTracker::is_taken("Run tests please", "Run tests"));
        assert!(!BackoffTracker::is_taken("Actually commit", "Run tests"));
        tracker.record_taken();
        assert_eq!(tracker.consecutive_misses(), 0);
        assert!(tracker.should_ask());
    }

    #[test]
    fn smaller_model_stays_in_same_provider_and_parses_claude_and_codex() {
        let provider = Provider::parse(include_str!("../providers/claude.toml")).unwrap();
        assert_eq!(smaller_model(&provider, &ModelRef::new("claude", "opus")), ModelRef::new("claude", "haiku"));
        assert_eq!(smaller_model(&provider, &ModelRef::new("other", "x")), ModelRef::new("other", "x"));

        // Exact live JSON line from Claude Code 2.1.332 probe.
        assert_eq!(
            parse_claude_suggestion(r#"{"type":"prompt_suggestion","suggestion":"run cargo test","uuid":"u1","session_id":"s1"}"#).as_deref(),
            Some("run cargo test")
        );
        assert_eq!(parse_claude_suggestion(r#"{"type":"assistant","message":{}}"#), None);

        // Codex ThreadSampleResponse: text=null means model attempted a tool -> None.
        assert!(parse_codex_sample_response(&json!({ "responseId": "r1", "sourceTurnId": "t1", "text": null })).is_none());
        let ok = parse_codex_sample_response(&json!({
            "responseId": "r2",
            "sourceTurnId": "t1",
            "text": "Run the tests",
            "inputTokens": 120,
            "cachedInputTokens": 100,
            "outputTokens": 5
        }))
        .unwrap();
        assert_eq!(ok.text, "Run the tests");
        assert_eq!(ok.usage.unwrap().cache_read_input_tokens, Some(100));
    }
}
