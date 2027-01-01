//! Providers of models: what they offer is data (TOML), how one is spoken to is an [`Adapter`].
//! See `specs/providers.md`, also for the rules a real one has to keep (keys, network).

mod claude;
#[cfg_attr(not(feature = "codex"), allow(dead_code))]
mod codex;
mod connectors;
mod description;
#[cfg(any(test, feature = "fake-provider"))]
mod fake;
#[cfg_attr(not(feature = "gemini"), allow(dead_code))]
mod gemini;
mod program;
pub mod skill_shield;
mod web;
mod web_list;
mod web_servers;
mod web_work;
#[cfg(test)]
#[path = "folder_test.rs"]
mod folder_test;

use std::fmt;
use std::sync::Arc;

use crate::context::{Part, Request};
use crate::ledger::{Body, Entry, ModelRef, Role};
use crate::mcp::{self, Server};
use crate::memory::Memory;
use crate::tools::Use;
use crate::workers::Helpers;

pub use claude::Claude;
pub use codex::Codex;
pub use connectors::Connectors;
pub use description::{Model, Provider, Tier};
pub use gemini::Gemini;
pub use web::{Kind, More, PRESETS, Secret, Source, Web, Wrong, address};
pub use web_list::{Offered, offered};
pub use web_work::{USER_COMMAND_MAX_BYTES, UserCommandResult, run_user_command};

/// Local/remote token generation speed telemetry measured strictly from the active response stream.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TokenSpeed {
    pub output_tokens: u64,
    pub elapsed_ms: u64,
    /// Server-reported generation rate (e.g. `llama-server` `timings.predicted_per_second`).
    pub reported_tok_per_sec: Option<f64>,
}

impl TokenSpeed {
    /// Returns the measured tokens per second, preferring a finite positive server timing.
    pub fn tokens_per_second(&self) -> Option<f64> {
        if let Some(rate) = self.reported_tok_per_sec
            && rate.is_finite()
            && rate > 0.0
        {
            return Some(rate);
        }
        if self.output_tokens > 0 && self.elapsed_ms >= 50 {
            let rate = self.output_tokens as f64 / (self.elapsed_ms as f64 / 1000.0);
            if rate.is_finite() && rate > 0.0 {
                return Some(rate);
            }
        }
        None
    }
}

/// Formats a finite positive `tok/s` measurement as a compact badge string (e.g. `"62.4 tok/s"`).
pub fn format_tok_per_sec(rate: f64) -> Option<String> {
    (rate.is_finite() && rate > 0.0).then(|| format!("{rate:.1} tok/s"))
}
pub use program::{Stopper, share_terminal};
pub(crate) use program::{find, no_window};
#[cfg(any(test, feature = "fake-provider"))]
pub use fake::Fake;

/// The provider's own program wants to do something that the person has to allow. It waits for the reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    pub id: String,
    /// The call it is about, as in [`Delta::ToolStarted`].
    pub call: String,
    pub kind: AskKind,
    /// The command, the file, or the tool's name.
    pub what: String,
    /// The other files of the same change. Who allows it for a person checks each.
    pub also: Vec<String>,
    /// What is written to the file, or the whole input of another tool.
    pub detail: String,
    /// Whether [`Reply::AllowFiles`] is possible.
    pub files: bool,
    /// The call of a person's server that it is about, as it will be made: the texts above are for reading.
    pub server: Option<ServerCall>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerCall {
    /// As the programs of the providers know it ([`mcp::Server::shared_name`]).
    pub server: String,
    pub tool: String,
    pub input: serde_json::Value,
}

/// Tells a helper of the app that the person said yes to exactly this call of this answer. What comes back, if it
/// was told, is run after the reply: the helper believes it only as long as that takes.
pub type Approver = dyn Fn(&str, &ServerCall) -> Option<Box<Hold>> + Send + Sync;
/// Holds an approval until it was used, or until what it is given says that the turn is over.
pub type Hold = dyn FnOnce(&dyn Fn() -> bool) + Send;

/// The helpers for the browser and the computer, and the app's data folder with their keys and the list of servers.
const OWN: [&str; 4] = [mcp::BROWSER, "karya-computer", "karya computer", "com.ks.code"];

impl Ask {
    /// Returns true if this command or file change names one of Karya's own helpers or its data
    /// folder (`OWN`). Used by `Ask`/`Files` modes (`guarded`) and to refuse `"Always allow this command"`.
    pub fn is_guarded(&self) -> bool {
        let names = |text: &str| {
            let plain: String = text.chars().filter(|c| !matches!(c, '\'' | '"' | '`' | '\\' | '^' | '\r' | '\n')).flat_map(char::to_lowercase).collect();
            OWN.iter().any(|own| plain.contains(own))
        };
        [&self.what, &self.detail].into_iter().chain(&self.also).any(|t| names(t))
    }

    /// A command or a file that names a helper of the app is asked about as the helper's tools are: each time, whatever
    /// the person allowed under `Ask`/`Files`. Under `Bypass` (`D102`, `08:07`), guarded commands are allowed too.
    pub(crate) fn guarded(mut self) -> Ask {
        if matches!(self.kind, AskKind::Command | AskKind::Change) && self.is_guarded() {
            (self.kind, self.files) = (AskKind::Other, false);
        }
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskKind {
    Command,
    Change,
    Other,
    /// The app's own question: one of the strongest models as a helper.
    Helper,
    /// The app's own question: a helper's changes go into the project.
    TakeOver,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    Allow,
    /// This one and every later change of a file in the project's folder, until the turn ends.
    AllowFiles,
    Deny,
}

/// Takes the person's replies to the waiting program. When it is dropped, nobody will reply any more.
#[derive(Clone)]
pub struct Replier {
    say: Arc<SayTo>,
    inline_tell: bool,
}

type SayTo = dyn Fn(Said<'_>) + Send + Sync;

pub(crate) enum Said<'a> {
    Reply(&'a Ask, Reply),
    /// Of the [`Use`] with this id.
    Result { id: &'a str, good: bool, text: &'a str },
    /// A redirect message from the person for the next tool round. Never adds rights.
    Tell(&'a str),
}

impl Replier {
    pub(crate) fn new(send: impl Fn(Said<'_>) + Send + Sync + 'static) -> Replier {
        Replier { say: Arc::new(send), inline_tell: false }
    }

    pub(crate) fn new_with_tell(send: impl Fn(Said<'_>) + Send + Sync + 'static) -> Replier {
        Replier { say: Arc::new(send), inline_tell: true }
    }

    pub fn supports_tell(&self) -> bool {
        self.inline_tell
    }

    pub fn reply(&self, ask: &Ask, reply: Reply) {
        (self.say)(Said::Reply(ask, reply));
    }

    /// What one of the app's own tools says.
    pub fn result(&self, id: &str, good: bool, text: &str) {
        (self.say)(Said::Result { id, good, text });
    }

    /// Delivers a user redirect message for the next round. Never grants extra rights.
    pub fn tell(&self, text: &str) {
        (self.say)(Said::Tell(text));
    }
}

fn text(parts: &[Part]) -> String {
    let part = |p: &Part| match p {
        Part::Text(t) => t.clone(),
        Part::ToolCall { name, input, .. } => format!("[Tool call: {name} {input}]"),
        Part::ToolResult { output, .. } => format!("[Tool result: {output}]"),
        Part::Image { name, .. } => format!("[Picture: {name}]"),
    };
    parts.iter().map(part).collect::<Vec<_>>().join("\n\n")
}

/// The conversation as one text. The program takes only what a person says, so who said what is written down.
fn as_text(request: &Request) -> String {
    let Some((last, before)) = request.messages.split_last() else { return String::new() };
    if before.is_empty() {
        return text(&last.parts);
    }
    let mut out = String::from("The conversation so far, for information:\n\n");
    for message in before {
        let who = if message.role == Role::User { "Person" } else { "You" };
        out.push_str(&format!("{who}:\n{}\n\n", text(&message.parts)));
    }
    out.push_str(&format!("The person's message to answer now:\n\n{}", text(&last.parts)));
    out
}

/// A text of a model for the eyes of a person who decides by it: signs that are invisible or turn the
/// order of the others around are written out.
pub fn plainly(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let hidden = (c.is_control() && !matches!(c, '\n' | '\t'))
            || matches!(c as u32, 0xAD | 0x61C | 0x180E | 0x200B | 0x200E..=0x200F | 0x2028..=0x202E | 0x2060..=0x206F | 0xFEFF | 0xE0000..=0xE007F);
        if hidden { out.extend(c.escape_unicode()) } else { out.push(c) }
    }
    out
}

/// One piece of an answer, in the order the model gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delta {
    Text(String),
    /// A whole call that waits for the app: an adapter puts the pieces of one together first. `input` is JSON text.
    ToolCall { name: String, input: String },
    /// The provider's own program runs a tool itself. `id` is the program's own and names the call in `ToolEnded`.
    ToolStarted { id: String, name: String, input: String },
    ToolEnded { id: String, good: bool, output: String },
    /// A tool waits for the person.
    Asks(Ask),
    /// The program calls one of the app's own tools and waits for [`Replier::result`].
    Uses(Use),
    /// The program does not wait for the reply to this question any more.
    AskGone(String),
}

/// Why a provider gave no answer. The app has a sentence for each in both languages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// Not reachable, or it did not answer in time.
    Unreachable,
    /// It does not accept the key, or there is none.
    NotAllowed,
    /// Too many requests, or the paid amount is used up.
    LimitReached,
    /// It does not have this model (any more).
    NoModel,
    /// It refused this request.
    Rejected,
    /// The answer could not be understood.
    Broken,
    /// The provider's own program is not on this computer.
    NoProgram,
    /// It is there, but too old for this app.
    OldProgram,
    /// The person is not signed in to the provider's own program.
    SignedOut,
    /// The same for the profile that the program has for this app. The detail is the command that signs in.
    SignedOutHere,
    /// The thread's project folder is not there any more. The detail is its path.
    NoFolder,
}

/// Whether a `LimitReached` error applies to the whole provider or only to one model.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LimitScope {
    /// The whole provider (account/plan/key) hit its limit; skip all models of that provider.
    #[default]
    Provider,
    /// Only this specific model hit a limit; other models of the same provider may still be tried.
    Model,
}

/// `detail` is for a person who looks for the cause. It must never hold a key or a header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderError {
    pub problem: Problem,
    pub detail: String,
    /// When the provider said the limit resets (e.g. from `Retry-After`). Never holds keys or raw headers.
    pub reset_at: Option<String>,
    /// Whether this limit applies to the whole provider or only to one model.
    pub scope: LimitScope,
}

impl ProviderError {
    pub fn with_reset(mut self, reset_at: Option<String>) -> Self {
        self.reset_at = reset_at;
        self
    }

    pub fn with_scope(mut self, scope: LimitScope) -> Self {
        self.scope = scope;
        self
    }
}

impl Problem {
    /// The word that is written to the ledger.
    pub fn word(self) -> &'static str {
        match self {
            Problem::Unreachable => "unreachable",
            Problem::NotAllowed => "not-allowed",
            Problem::LimitReached => "limit-reached",
            Problem::NoModel => "no-model",
            Problem::Rejected => "rejected",
            Problem::Broken => "broken",
            Problem::NoProgram => "no-program",
            Problem::OldProgram => "old-program",
            Problem::SignedOut => "signed-out",
            Problem::SignedOutHere => "signed-out-here",
            Problem::NoFolder => "no-folder",
        }
    }
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.problem.word(), self.detail)
    }
}

impl std::error::Error for ProviderError {}

/// The thread's project folder, when it has one, has to be there. A program that is started in a folder that is gone
/// does not start at all, and that would look as if the program were missing.
pub(crate) fn folder_is_there(request: &Request) -> Result<(), ProviderError> {
    match &request.folder {
        Some(folder) if !folder.is_dir() => Err(ProviderError { problem: Problem::NoFolder, detail: folder.display().to_string(), reset_at: None, scope: LimitScope::Provider }),
        _ => Ok(()),
    }
}

/// Determines `LimitScope` from a provider's `LimitReached` detail text.
/// Returns `LimitScope::Model` ONLY when the message explicitly indicates a model- or
/// deployment-specific limit (and not an account/plan/org/billing-wide limit). Safe default: `Provider`.
pub(crate) fn limit_scope_from_text(detail: &str) -> LimitScope {
    let lower = detail.to_ascii_lowercase();
    const PROVIDER_WIDE: [&str; 9] = [
        "account",
        "organization",
        "org ",
        "plan",
        "billing",
        "credit",
        "subscription",
        "five_hour",
        "seven_day",
    ];
    if PROVIDER_WIDE.iter().any(|w| lower.contains(w)) || lower.contains("session limit") || lower.contains("usage limit") {
        return LimitScope::Provider;
    }
    const MODEL_SPECIFIC: [&str; 6] = [
        "model_rate_limit",
        "model rate limit",
        "model quota",
        "for this model",
        "per-model",
        "deployment",
    ];
    if MODEL_SPECIFIC.iter().any(|w| lower.contains(w)) {
        LimitScope::Model
    } else {
        LimitScope::Provider
    }
}

/// Token counts reported by a provider for one answer or helper run (numbers only).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub input_tokens: Option<u64>,
    pub cache_creation_input_tokens: Option<u64>,
    pub cache_read_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}

impl Usage {
    pub fn is_empty(&self) -> bool {
        self.input_tokens.is_none()
            && self.cache_creation_input_tokens.is_none()
            && self.cache_read_input_tokens.is_none()
            && self.output_tokens.is_none()
    }

    /// Billable / new tokens counted toward paid fallback caps:
    /// `input_tokens + cache_creation_input_tokens + output_tokens` (excluding `cache_read_input_tokens`).
    pub fn billable_tokens(&self) -> u64 {
        self.input_tokens
            .unwrap_or(0)
            .saturating_add(self.cache_creation_input_tokens.unwrap_or(0))
            .saturating_add(self.output_tokens.unwrap_or(0))
    }

    pub fn add_assign(&mut self, other: Usage) {
        let sum = |a: &mut Option<u64>, b: Option<u64>| {
            if let Some(n) = b {
                *a = Some(a.unwrap_or(0).saturating_add(n));
            }
        };
        sum(&mut self.input_tokens, other.input_tokens);
        sum(&mut self.cache_creation_input_tokens, other.cache_creation_input_tokens);
        sum(&mut self.cache_read_input_tokens, other.cache_read_input_tokens);
        sum(&mut self.output_tokens, other.output_tokens);
    }
}

/// Converts a raw reset-time value from an allowlisted header or rate-limit field into a short,
/// safe display string. Never returns control characters or arbitrarily long text.
pub(crate) fn format_reset_value(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 80 || trimmed.chars().any(char::is_control) {
        return None;
    }
    if let Ok(secs) = trimmed.parse::<u64>() {
        return Some(format_reset_seconds(secs));
    }
    if let Ok(secs) = trimmed.parse::<f64>()
        && secs.is_finite()
        && secs >= 0.0
    {
        return Some(format_reset_seconds(secs.ceil() as u64));
    }
    let clean = plainly(trimmed);
    if is_duration(&clean) {
        return Some(format!("in {clean}"));
    }
    Some(clean)
}

fn is_duration(s: &str) -> bool {
    !s.is_empty()
        && s.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'h' | b'm' | b's' | b'.'))
        && s.bytes().any(|b| b.is_ascii_digit())
        && s.bytes().any(|b| matches!(b, b'h' | b'm' | b's'))
}

fn format_reset_seconds(secs: u64) -> String {
    if secs >= 1_000_000_000 {
        let days = secs / 86_400;
        let tod = secs % 86_400;
        let hour = tod / 3_600;
        let minute = (tod % 3_600) / 60;
        let (y, m, d) = civil_from_days(days as i64);
        return format!("{y:04}-{m:02}-{d:02} {hour:02}:{minute:02} UTC");
    }
    if secs < 60 {
        return format!("in {secs}s");
    }
    if secs < 3_600 {
        let m = secs / 60;
        let s = secs % 60;
        return if s == 0 { format!("in {m}m") } else { format!("in {m}m {s}s") };
    }
    let h = secs / 3_600;
    let m = (secs % 3_600) / 60;
    if m == 0 { format!("in {h}h") } else { format!("in {h}h {m}m") }
}

/// Howard Hinnant's civil-from-days algorithm (days since 1970-01-01).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

/// An answer that is arriving. [`next`](Answer::next) waits for the next piece, so it is called away
/// from the window's thread; `None` is the end. Dropping it stops the answer.
pub trait Answer: Send {
    fn next(&mut self) -> Result<Option<Delta>, ProviderError>;
    /// What ends the answer from another thread while `next` waits. None: `next` never waits long.
    fn stopper(&self) -> Option<Stopper> {
        None
    }
    /// What takes replies to [`Delta::Asks`] while `next` waits.
    fn replier(&self) -> Option<Replier> {
        None
    }
    /// Token usage reported by the provider, when available.
    fn usage(&self) -> Option<Usage> {
        None
    }
    /// How many tokens the latest request held, when the provider says it for that one request. Never a sum
    /// over several requests, and never an estimate.
    fn context_tokens(&self) -> Option<u64> {
        None
    }
    /// Measured output generation speed (`tok/s`) from the latest response stream, when known.
    fn tokens_per_second(&self) -> Option<f64> {
        None
    }
    /// Tells the answer not to start any tool or send any further round after the current paid
    /// round finishes delivering its remaining text. Returns `true` when the adapter honors it.
    fn stop_next_round(&self) -> bool {
        false
    }
    /// Hands off a background waiter for a built-in suggestion (`claude`, `codex`) after the turn ends.
    fn take_suggestion_waiter(&mut self) -> Option<Box<dyn crate::next_message::SuggestionWaiter>> {
        None
    }
    /// Hands off the exact byte prefix captured from the last `web.rs` request (only when opted in).
    fn take_whole_snapshot(&mut self) -> Option<crate::next_message::WholeSnapshot> {
        None
    }
}

/// How the app speaks to one provider. It gets the neutral request and nothing else of the ledger.
pub trait Adapter: Send + Sync {
    fn provider(&self) -> &Provider;
    /// Whether its program can call the app's own tools.
    fn takes_tools(&self) -> bool {
        false
    }
    /// The same for one turn, whose model may use these servers. None: it cannot give them to its model.
    fn for_turn(&self, _servers: Vec<Server>) -> Option<Arc<dyn Adapter>> {
        None
    }
    /// Whether it has no tools of its own to look at files: a helper is then given the app's reading tools.
    fn reads_with_app(&self) -> bool {
        false
    }
    /// Whether this provider appears ready to use right now (installed and, when known, signed in).
    /// Must never block on network or spawn slow subprocesses.
    fn is_ready(&self) -> bool {
        true
    }
    /// Sends the request. May wait, so it is called away from the window's thread.
    fn ask(&self, request: &Request) -> Result<Box<dyn Answer>, ProviderError>;
    /// Same as [`ask`](Adapter::ask), opting into a next-message suggestion (`Spec 31`).
    /// Never called while the user's `"Suggest my next message"` switch is off.
    fn ask_with_suggestion(&self, request: &Request) -> Result<Box<dyn Answer>, ProviderError> {
        self.ask(request)
    }
    /// Whether this adapter has a built-in suggestion mechanism (`claude`, `codex`).
    fn has_built_in_suggestion(&self) -> bool {
        false
    }
    /// Sends a cached whole-conversation suggestion request (`web.rs` only). Tool calls are discarded.
    fn ask_whole_suggestion(
        &self,
        _snapshot: &crate::next_message::WholeSnapshot,
        _last_answer: &str,
        _cancel: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Option<crate::next_message::SuggestionResult> {
        None
    }
}

/// The providers this app can use.
#[derive(Clone, Default)]
pub struct Providers {
    adapters: Vec<Arc<dyn Adapter>>,
    helpers: Option<Helpers>,
    connectors: Connectors,
    /// The app's data folder, where the person's file with servers for every model is.
    data: Option<std::path::PathBuf>,
    memory: Memory,
    approver: Option<Arc<Approver>>,
}

impl Providers {
    pub fn new(adapters: Vec<Arc<dyn Adapter>>) -> Providers {
        Providers { adapters, ..Providers::default() }
    }

    /// Lets models start helpers, or not.
    pub fn with_helpers(self, helpers: Option<Helpers>) -> Providers {
        Providers { helpers, ..self }
    }

    /// What the person allows of their own servers and connectors.
    pub fn with_connectors(self, connectors: Connectors) -> Providers {
        Providers { connectors, ..self }
    }

    /// The servers for every model in this data folder, and what every model is told at the start of a turn.
    pub fn with_kept(self, data: &std::path::Path, memory: Memory) -> Providers {
        Providers { data: Some(data.into()), memory, ..self }
    }

    /// Who tells the browser helper of a yes. Only the window has one: in the `karya` command it does nothing.
    pub fn with_approver(self, approver: Arc<Approver>) -> Providers {
        Providers { approver: Some(approver), ..self }
    }

    pub(crate) fn approver(&self) -> Option<Arc<Approver>> {
        self.approver.clone()
    }

    pub fn memory(&self) -> &Memory {
        &self.memory
    }

    /// The adapter for the model of a turn. Helpers are asked through the one of [`Providers::find`], which has
    /// no servers. Beside it the name of the browser helper, if it is one of them, which is told its `answer`.
    pub(crate) fn for_turn(&self, adapter: &Arc<dyn Adapter>, answer: &str) -> (Arc<dyn Adapter>, Option<String>) {
        let mut servers = self.data.as_deref().map(mcp::enabled).unwrap_or_default();
        let mut helper = None;
        for server in servers.iter_mut().filter(|s| s.is_browser_helper()) {
            server.args.extend(["--answer".into(), answer.into()]);
            helper = Some(server.shared_name());
        }
        (if servers.is_empty() { adapter.clone() } else { adapter.for_turn(servers).unwrap_or_else(|| adapter.clone()) }, helper)
    }

    pub fn connectors(&self) -> Connectors {
        self.connectors
    }

    /// Whether this build has the provider.
    pub fn has(&self, id: &str) -> bool {
        self.adapters.iter().any(|a| a.provider().id == id)
    }

    /// And the models that the person added, after those of the build.
    pub fn with_own(mut self, own: impl IntoIterator<Item = Web>) -> Providers {
        own.into_iter().for_each(|w| self.add(w));
        self
    }

    pub fn add(&mut self, own: Web) {
        self.adapters.push(Arc::new(own));
    }

    /// The same connection with other models, in its place in the list. An answer that is arriving goes on.
    pub fn replace(&mut self, own: Web) {
        if let Some(at) = self.adapters.iter().position(|a| a.provider().id == own.provider().id) {
            self.adapters[at] = Arc::new(own);
        }
    }

    /// An answer that is arriving goes on.
    pub fn remove(&mut self, id: &str) {
        self.adapters.retain(|a| a.provider().id != id);
    }

    pub fn helpers(&self) -> Option<&Helpers> {
        self.helpers.as_ref()
    }

    /// What this build has. The test provider comes first in the builds that have it. `folder` is the app's
    /// own data folder, for what an engine keeps apart from the person's own use of it.
    pub fn of_this_build(folder: &std::path::Path) -> Providers {
        #[cfg(not(any(feature = "codex", feature = "gemini")))]
        let _ = folder;
        Providers::new(vec![
            #[cfg(feature = "fake-provider")]
            Arc::new(Fake::new(std::time::Duration::from_millis(25))),
            Arc::new(Claude::installed()),
            #[cfg(feature = "codex")]
            Arc::new(Codex::installed(folder.join("codex"))),
            #[cfg(feature = "gemini")]
            Arc::new(Gemini::installed(folder.join("antigravity"))),
        ])
    }

    pub fn is_empty(&self) -> bool {
        self.adapters.is_empty()
    }

    /// Every model of every provider, in the order of the descriptions.
    pub fn models(&self) -> impl Iterator<Item = (ModelRef, &Model)> {
        self.adapters.iter().flat_map(|a| a.provider().models.iter().map(|m| (ModelRef::new(&a.provider().id, &m.id), m)))
    }

    /// Whether the provider of `model` appears ready to use right now.
    pub fn is_ready(&self, model: &ModelRef) -> bool {
        self.adapters.iter().find(|a| a.provider().id == model.provider).is_some_and(|a| a.is_ready())
    }

    /// Every model sorted stably so usable (ready) providers come first and unconnected providers last.
    pub fn models_usable_first(&self) -> Vec<(ModelRef, &Model)> {
        let mut list: Vec<(ModelRef, &Model)> = self.models().collect();
        list.sort_by_key(|(m, _)| !self.is_ready(m));
        list
    }

    /// Who reviews the last answer: a model of another provider, the last one of the conversation when there was
    /// one, else another model of the same.
    pub fn reviewer(&self, entries: &[Entry]) -> Option<ModelRef> {
        let wrote = entries.iter().rev().find_map(|e| if let Body::Message { model: Some(m), .. } = &e.body { Some(m) } else { None })?;
        let others: Vec<ModelRef> = self.models().map(|(m, _)| m).filter(|m| m != wrote).collect();
        let spoke = entries.iter().rev().filter_map(|e| if let Body::Message { model: Some(m), .. } = &e.body { Some(m) } else { None });
        let known = spoke.filter(|m| m.provider != wrote.provider).find(|m| others.contains(m));
        known.or_else(|| others.iter().find(|m| m.provider != wrote.provider)).or(others.first()).cloned()
    }

    /// The provider of a model when what it is given leaves this computer.
    pub fn elsewhere(&self, model: &ModelRef) -> Option<&Provider> {
        self.adapters.iter().map(|a| a.provider()).find(|p| p.id == model.provider && !p.on_this_computer)
    }

    /// The adapter and the description of a model; none when this build does not have it (any more).
    pub fn find(&self, model: &ModelRef) -> Option<(&Arc<dyn Adapter>, &Model)> {
        let adapter = self.adapters.iter().find(|a| a.provider().id == model.provider)?;
        Some((adapter, adapter.provider().models.iter().find(|m| m.id == model.model)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_build_has_the_test_provider_only_with_its_feature() {
        let all = Providers::of_this_build(std::path::Path::new("/nowhere"));
        assert_eq!(all.models().any(|(m, _)| m.provider == "fake"), cfg!(feature = "fake-provider"));
        assert!(all.models().any(|(m, _)| m.provider == "claude"));
        assert_eq!(all.models().any(|(m, _)| m.provider == "codex"), cfg!(feature = "codex"));
        assert_eq!(all.models().any(|(m, _)| m.provider == "gemini"), cfg!(feature = "gemini"));
    }

    #[test]
    fn who_planned_reviews_what_another_one_built() {
        let all = Providers::new(vec![Arc::new(Fake::instant()), Arc::new(Claude::installed()), Arc::new(Gemini::installed("/nowhere".into()))]);
        let said = |provider: &str, model: &str| Entry { seq: 1, at_ms: 0, inherited: false, body: Body::Message { id: crate::ledger::MessageId("m".into()), role: Role::Assistant, text: String::new(), model: Some(ModelRef::new(provider, model)) } };
        assert_eq!(all.reviewer(&[said("gemini", "default"), said("claude", "haiku")]), Some(ModelRef::new("gemini", "default")));
        assert_eq!(all.reviewer(&[said("gone", "x"), said("claude", "haiku")]), Some(ModelRef::new("fake", "wide")), "one that is not there any more does not");
        assert_eq!(all.reviewer(&[]), None);
    }

    #[test]
    fn a_model_is_found_by_both_ids() {
        let all = Providers::new(vec![Arc::new(Fake::instant())]);
        assert_eq!(all.models().map(|(r, _)| r.model).collect::<Vec<_>>(), ["wide", "narrow"]);
        assert_eq!(all.find(&ModelRef::new("fake", "narrow")).unwrap().1.name, "Test Narrow");
        assert!(all.find(&ModelRef::new("fake", "gone")).is_none());
        assert!(all.find(&ModelRef::new("gone", "wide")).is_none());
    }
}
