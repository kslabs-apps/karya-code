//! Models that a person adds themselves, spoken to over the network or on this computer: three ways of
//! speaking (OpenAI's, which most others took over, Anthropic's and Google's) to an address the person
//! chose, with their own key. See `specs/providers.md`, "Models of one's own".
//!
//! The system's own `curl` does the sending, as in the updates: no network code and no certificate list
//! of ours. Address, key and conversation go through its input; its arguments say nothing about them.

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use zeroize::Zeroizing;

use super::program::{Running, Shared, Stopper, is_stopped, stopper_of};
use super::web_servers::{self, Servers};
use super::web_work::{self, Seen, Step, Work};
use super::{Adapter, Answer, Ask, Delta, Model, Problem, Provider, ProviderError, Replier, Reply, Said, Tier};
use crate::context::Request;
use crate::ledger::Role;
use crate::mcp::Server;
use crate::tools::{Tool, Use};

/// How often one answer may use tools before the app ends it.
const MOST_ROUNDS: usize = 25;
/// And when it may also change files: each step of the work is a round.
const MOST_ROUNDS_OF_WORK: usize = 100;
/// What is kept of an answer that is no stream of events: it says what is wrong.
const MOST_REST: usize = 64 << 10;
/// Everything one answer may send, its signs and names included. The longest real ones stay far below.
const MOST_HEARD: usize = 256 << 20;
/// The tools of one round.
const MOST_CALLS: usize = 100;
/// `curl` takes no line of its settings above 10 MB.
const MOST_ASKED: usize = 9 << 20;
/// The line that `curl` writes last.
pub(super) const STATUS: &str = "karya-status:";
/// What every model of this kind has to know besides the app's own words.
const ONLY_READS: &str = "You cannot change files or run commands here. Show a change as code, with its file.";
/// The same for one that may ask to change something.
const WORKS: &str = "Your tools change files and run commands in the project. Each use has to be allowed first, so do what is needed and no more, and check your work.";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    #[default]
    OpenAi,
    Anthropic,
    Google,
}

/// A connection that the person added: an address, perhaps a key, and one or more models there. Its address is
/// never changed, only added and removed: a key that was given for one address can then never go to another.
/// Before 1.1 each had one model, so the first one stands here itself, and an older app still reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    /// Its name in the settings, the ledger and the file of keys: `own-` and a random number.
    pub id: String,
    pub kind: Kind,
    pub address: String,
    /// Exactly as the provider names it: this is what is sent.
    pub model: String,
    /// What the person calls it, if they do. Only shown, never sent.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// How much it can look at, in tokens.
    pub window: u32,
    /// Whether it has a key, kept encrypted apart from this.
    pub key: bool,
    /// The first model was removed, and others are still there.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub first_gone: bool,
    /// The other models.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub more: Vec<More>,
}

/// Another model of a connection. The fields are those of [`Source`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct More {
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub window: u32,
}

/// The id of a connection's first model, in the ledger of every version.
const FIRST: &str = "model";
/// Before the name of another one: one could be called as the first.
const OTHER: &str = "m:";

/// How much a model may say it can look at, in tokens.
pub(super) const WINDOWS: std::ops::RangeInclusive<u32> = 2_000..=10_000_000;

/// A starting point for the person: they may change the address.
pub struct Preset {
    pub name: &'static str,
    pub kind: Kind,
    pub address: &'static str,
}

const fn preset(name: &'static str, kind: Kind, address: &'static str) -> Preset {
    Preset { name, kind, address }
}

pub const PRESETS: [Preset; 13] = [
    preset("Ollama", Kind::OpenAi, "http://127.0.0.1:11434/v1"),
    preset("LM Studio", Kind::OpenAi, "http://127.0.0.1:1234/v1"),
    preset("MLX", Kind::OpenAi, "http://127.0.0.1:8080/v1"),
    preset("llama-server", Kind::OpenAi, "http://127.0.0.1:8081/v1"),
    preset("llama.cpp", Kind::OpenAi, "http://127.0.0.1:8080/v1"),
    preset("OpenAI", Kind::OpenAi, "https://api.openai.com/v1"),
    preset("Anthropic", Kind::Anthropic, "https://api.anthropic.com/v1"),
    preset("Google", Kind::Google, "https://generativelanguage.googleapis.com/v1beta"),
    preset("NVIDIA Cloud", Kind::OpenAi, "https://integrate.api.nvidia.com/v1"),
    preset("OpenRouter", Kind::OpenAi, "https://openrouter.ai/api/v1"),
    preset("DeepSeek", Kind::OpenAi, "https://api.deepseek.com"),
    preset("GLM", Kind::OpenAi, "https://api.z.ai/api/paas/v4"),
    preset("Qwen", Kind::OpenAi, "https://dashscope-intl.aliyuncs.com/compatible-mode/v1"),
];

/// What is wrong with what the person typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wrong {
    Address,
    /// Plain HTTP to another computer: everything could be read on the way.
    NotSafe,
    Model,
    Window,
    Key,
}

impl Wrong {
    pub fn word(self) -> &'static str {
        match self {
            Wrong::Address => "address",
            Wrong::NotSafe => "not-safe",
            Wrong::Model => "model",
            Wrong::Window => "window",
            Wrong::Key => "key",
        }
    }
}

/// A key. It cannot be printed, and its memory is wiped.
#[derive(Clone)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    /// Far more than any key has.
    const MAX: usize = 2560;

    /// None when it is too long to be kept, or has signs that no key has: they could end the header it is written in.
    pub fn new(typed: &str) -> Option<Secret> {
        let typed = typed.trim();
        (!typed.is_empty() && typed.len() <= Secret::MAX && typed.bytes().all(|b| b.is_ascii_graphic())).then(|| Secret(Zeroizing::new(typed.to_owned())))
    }

    /// To be encrypted and for the header, nothing else.
    pub fn reveal(&self) -> &str {
        &self.0
    }
}

impl Source {
    /// What the person typed, checked and put in order. `id` names it from now on.
    pub fn new(id: &str, kind: Kind, address: &str, model: &str, window: &str, key: bool) -> Result<Source, Wrong> {
        let (address, _) = check(address)?;
        let model = model_name(model).ok_or(Wrong::Model)?;
        let digits: String = window.chars().filter(|c| !matches!(c, ' ' | ',' | '.' | '_')).collect();
        let window = digits.parse().ok().filter(|w| WINDOWS.contains(w)).ok_or(Wrong::Window)?;
        Ok(Source { id: id.into(), kind, address, model: model.into(), name: String::new(), window, key, first_gone: false, more: Vec::new() })
    }

    /// The same with a name for the person to see.
    pub fn named(self, name: &str) -> Source {
        let plain: String = name.chars().filter(|c| !c.is_control() && !matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')).take(60).collect();
        Source { name: plain.trim().into(), ..self }
    }

    /// Where it is and a short name, such as "NVIDIA Cloud: Nemotron 3.5 Super 120B". Where it is comes from the
    /// address alone: the same model can be had at several places.
    pub fn title(&self) -> String {
        let at = |address: &str| address.split("://").nth(1).and_then(|a| a.split('/').next()).unwrap_or_default().to_ascii_lowercase().replace("localhost", "127.0.0.1");
        let place = PRESETS.iter().find(|p| at(p.address) == at(&self.address)).map_or_else(|| self.host(), |p| p.name.into());
        format!("{place}: {}", if self.name.is_empty() { short(&self.model) } else { self.name.clone() })
    }

    /// Each model by itself, with its id in the ledger.
    pub fn models(&self) -> Vec<(String, Source)> {
        let alone = |m: &More| Source { model: m.model.clone(), name: m.name.clone(), window: m.window, first_gone: false, more: Vec::new(), ..self.clone() };
        let first = More { model: self.model.clone(), name: self.name.clone(), window: self.window };
        let first = (!self.first_gone).then(|| (FIRST.to_owned(), alone(&first)));
        first.into_iter().chain(self.more.iter().map(|m| (format!("{OTHER}{}", m.model), alone(m)))).collect()
    }

    /// The same with another model. None when it has that one already, or it is no good one.
    pub fn with(&self, more: More) -> Option<Source> {
        let mut new = self.clone();
        if self.first_gone && self.model == more.model {
            // Threads that were held with it find it again.
            (new.first_gone, new.name, new.window) = (false, more.name, more.window);
        } else {
            new.more.push(more);
        }
        new.is_good().then_some(new)
    }

    /// The same without this model, by its id. None when no other one is left.
    pub fn without(&self, id: &str) -> Option<Source> {
        let mut new = self.clone();
        new.first_gone |= id == FIRST;
        new.more.retain(|m| id.strip_prefix(OTHER) != Some(&m.model));
        (!new.first_gone || !new.more.is_empty()).then_some(new)
    }

    /// Whether it is still as [`new`](Source::new) and [`with`](Source::with) leave it: the settings are a file
    /// that can be changed.
    pub fn is_good(&self) -> bool {
        let is_good = |m: &Source| Source::new(&m.id, m.kind, &m.address, &m.model, &m.window.to_string(), m.key).map(|s| s.named(&m.name)).as_ref() == Ok(m);
        let all = self.models();
        let names: HashSet<&str> = all.iter().map(|(_, m)| m.model.as_str()).collect();
        !all.is_empty() && names.len() == all.len() && all.iter().all(|(_, m)| is_good(m))
    }

    /// The computer it is on, for the person to read.
    pub fn host(&self) -> String {
        check(&self.address).map(|(_, host)| host).unwrap_or_default()
    }

    /// Nothing leaves this computer: its address is here, and no model has a name under which a local program
    /// only passes everything on.
    pub fn is_here(&self) -> bool {
        is_loopback(&self.host()) && !self.models().iter().any(|(_, m)| m.model.to_ascii_lowercase().contains("cloud"))
    }

    /// True when this user-added connection calls a remote (non-loopback) pay-as-you-go API.
    pub fn is_paid_api(&self) -> bool {
        !self.is_here()
    }

    fn url(&self) -> String {
        match self.kind {
            Kind::OpenAi => format!("{}/chat/completions", self.address),
            Kind::Anthropic => format!("{}/messages", self.address),
            Kind::Google => format!("{}/models/{}:streamGenerateContent?alt=sse", self.address, self.model),
        }
    }
}

/// A model's name as it is sent, when it can be one.
pub(super) fn model_name(typed: &str) -> Option<&str> {
    let model = typed.trim().trim_start_matches("models/");
    let is_good = !model.is_empty() && model.len() <= 200 && model.chars().all(|c| c.is_ascii_alphanumeric() || "-._:/@+".contains(c)) && !model.contains("..");
    is_good.then_some(model)
}

/// An address as it is saved.
pub fn address(typed: &str) -> Result<String, Wrong> {
    check(typed).map(|(address, _)| address)
}

/// A model's name without its maker, in words: `nvidia/nemotron-3.5-super-120b-a12b` is "Nemotron 3.5 Super 120B".
fn short(model: &str) -> String {
    let last = model.rsplit('/').find(|p| !p.is_empty()).unwrap_or(model);
    let size = |w: &str| w.strip_suffix(['b', 'B']).is_some_and(|n| n.parse::<f32>().is_ok());
    let words = last.split(['-', '_', ':']).filter(|w| !w.is_empty());
    // How many parts of a model are at work at a time (`a12b`) tells a person little.
    let words = words.filter(|w| !w.strip_prefix('a').is_some_and(size)).map(|w| match w {
        "minimax" => "MiniMax".into(),
        "deepseek" => "DeepSeek".into(),
        "glm" | "gpt" | "vl" => w.to_uppercase(),
        _ if size(w) => w.to_uppercase(),
        _ => w[..1].to_uppercase() + &w[1..],
    });
    let words: Vec<String> = words.collect();
    if words.is_empty() { model.into() } else { words.join(" ") }
}

/// The address without what is too much at its end, and its host.
pub(super) fn check(typed: &str) -> Result<(String, String), Wrong> {
    let mut address = typed.trim().trim_end_matches('/');
    // Until nothing is left to take away: what is saved has to pass here unchanged.
    while let Some(less) = ["/", "/chat/completions", "/messages", "/models"].iter().find_map(|end| address.strip_suffix(end)) {
        address = less;
    }
    if address.len() > 500 || !address.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._~:/[]%".contains(&b)) {
        return Err(Wrong::Address);
    }
    let (scheme, rest) = address.split_once("://").ok_or(Wrong::Address)?;
    let place = rest.split('/').next().unwrap_or_default();
    let (host, port) = match place.strip_prefix('[') {
        Some(six) => six.split_once(']').ok_or(Wrong::Address)?,
        None => place.find(':').map_or((place, ""), |at| place.split_at(at)),
    };
    let port_is_good = port.is_empty() || port.strip_prefix(':').is_some_and(|p| p.parse::<u16>().is_ok_and(|p| p > 0));
    if host.is_empty() || host.contains(['[', ']', '%', '~']) || !port_is_good || rest.split('/').any(|p| p == "..") {
        return Err(Wrong::Address);
    }
    match scheme.to_ascii_lowercase().as_str() {
        "https" => {}
        "http" if is_loopback(host) => {}
        "http" => return Err(Wrong::NotSafe),
        _ => return Err(Wrong::Address),
    }
    Ok((format!("{}://{rest}", scheme.to_ascii_lowercase()), host.to_ascii_lowercase()))
}

/// Only names that always mean this computer.
fn is_loopback(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

pub struct Web {
    provider: Provider,
    source: Source,
    key: Option<Secret>,
    /// Those that the person lets every model use. Only for one turn: see [`Adapter::for_turn`].
    servers: Vec<Server>,
}

impl Web {
    pub fn new(source: Source, key: Option<Secret>) -> Web {
        let host = source.host();
        let model = |(id, source): (String, Source)| Model {
            id,
            name: source.title(),
            context_window: source.window,
            max_output: (source.window / 4).min(16_000),
            // OpenAI-compatible and Anthropic endpoints accept structured tool_calls / tool_use
            // from earlier turns without provider-specific thought signatures. Google Gemini 2.5+/3
            // rejects historical functionCall parts that lack thoughtSignature, so it keeps notes.
            tools: matches!(source.kind, Kind::OpenAi | Kind::Anthropic),
            sees: super::description::model_likely_sees(&source.model),
            tier: Tier::Standard,
        };
        // When one of its models passes everything on, the person is told so for the whole connection.
        let provider = Provider::added(&source.id, &host, source.is_here(), &source.address, source.models().into_iter().map(model).collect());
        Web { provider, source, key, servers: Vec::new() }
    }
}

pub(super) fn error(problem: Problem, detail: impl Into<String>) -> ProviderError {
    ProviderError { problem, detail: detail.into(), reset_at: None, scope: super::LimitScope::Provider }
}

impl Adapter for Web {
    fn provider(&self) -> &Provider {
        &self.provider
    }

    fn takes_tools(&self) -> bool {
        true
    }

    fn reads_with_app(&self) -> bool {
        true
    }

    fn for_turn(&self, servers: Vec<Server>) -> Option<Arc<dyn Adapter>> {
        Some(Arc::new(Web { provider: self.provider.clone(), source: self.source.clone(), key: self.key.clone(), servers }))
    }

    fn ask(&self, request: &Request) -> Result<Box<dyn Answer>, ProviderError> {
        self.ask_inner(request, false)
    }

    fn ask_with_suggestion(&self, request: &Request) -> Result<Box<dyn Answer>, ProviderError> {
        self.ask_inner(request, true)
    }

    fn ask_whole_suggestion(
        &self,
        snapshot: &crate::next_message::WholeSnapshot,
        last_answer: &str,
        cancel: &Arc<AtomicBool>,
    ) -> Option<crate::next_message::SuggestionResult> {
        if cancel.load(Ordering::Acquire) || self.source.is_here() {
            return None;
        }
        let body_json = crate::next_message::build_whole_suggestion_body(snapshot, last_answer)?;
        let body = quoted(&ascii(&body_json));
        if body.len() > MOST_ASKED {
            return None;
        }
        let mut input = settings(&snapshot.url, snapshot.kind, self.key.as_ref());
        header(&mut input, "Content-Type: application/json");
        header(&mut input, "Expect:");
        if snapshot.kind == Kind::OpenAi {
            header(&mut input, "Accept: text/event-stream");
        }
        input.push_str(&format!("data-raw = {body}\n"));
        let mut command = sender(&snapshot.host).ok()?;
        command.args(["--max-time", "15"]);
        let mut running = Running::start(&mut command, input.to_string(), false).ok()?;
        let stopper = Arc::new(running.stopper());
        let done = Arc::new(AtomicBool::new(false));
        let done_watch = Arc::clone(&done);
        let cancel_watch = Arc::clone(cancel);
        let stop_watch = Arc::clone(&stopper);
        std::thread::spawn(move || {
            let started = std::time::Instant::now();
            while !done_watch.load(Ordering::Acquire) {
                if cancel_watch.load(Ordering::Acquire) || started.elapsed() >= Duration::from_secs(15) {
                    stop_watch.stop();
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        });
        let mut heard = Heard::default();
        let mut text = String::new();
        let mut bytes = 0usize;
        let mut ok = false;
        while !cancel.load(Ordering::Acquire) {
            let Ok(Some(line)) = running.line() else { break };
            bytes += line.len();
            if bytes > MOST_HEARD {
                break;
            }
            if let Some(status) = line.strip_prefix(STATUS) {
                let code = status.trim().parse().unwrap_or(0);
                ok = (200..300).contains(&code) && heard.stopped.is_none();
                break;
            }
            let Some(data) = line.strip_prefix("data:") else { continue };
            let data = data.trim();
            if data == "[DONE]" {
                heard.ended = true;
                continue;
            }
            if let Ok(said) = serde_json::from_str::<Value>(data)
                && let Some(chunk) = heard.take(snapshot.kind, &said)
            {
                text.push_str(&chunk);
            }
        }
        done.store(true, Ordering::Release);
        stopper.stop();
        // Tool calls in `heard.pieces` / `heard.blocks` are intentionally DISCARDED (never planned, never run).
        if !ok || cancel.load(Ordering::Acquire) || text.trim().is_empty() {
            return None;
        }
        Some(crate::next_message::SuggestionResult {
            text,
            usage: heard.usage,
        })
    }
}

impl Web {
    fn ask_inner(&self, request: &Request, want_suggestion: bool) -> Result<Box<dyn Answer>, ProviderError> {
        if self.source.key && self.key.is_none() {
            return Err(error(Problem::NotAllowed, "the key of this model is not there any more"));
        }
        let source = self.source.models().into_iter().find(|(id, _)| *id == request.model.model).map(|(_, s)| s);
        let source = source.ok_or_else(|| error(Problem::NoModel, "it was removed"))?;
        let (send, replies) = channel();
        let work = request.folder.clone().filter(|_| request.may_change).map(|f| Work::new(f).with_write_policy(request.write_policy.as_deref().cloned()));
        let mut talk = Talk {
            source,
            key: self.key.clone(),
            system: request.system.clone(),
            max_output: request.max_output,
            messages: messages_of(self.source.kind, &request.messages),
            tools: request.tools.iter().copied().chain(work.iter().flat_map(|_| &web_work::TOOLS)).map(Offer::of).collect(),
            work,
            to_start: self.servers.iter().filter(|s| s.enabled).cloned().collect(),
            servers: Servers::default(),
            all_files: false,
            place: Shared::default(),
            running: None,
            headers: None,
            heard: Heard::default(),
            total_usage: None,
            ready: VecDeque::new(),
            calls: VecDeque::new(),
            results: Vec::new(),
            send: Mutex::new(Some(send)),
            replies,
            waits: None,
            next: None,
            redirects: Vec::new(),
            rounds: 0,
            bytes: 0,
            include_usage: true,
            no_next_round: Arc::new(AtomicBool::new(false)),
            round_done: false,
            want_suggestion: want_suggestion && !self.source.is_here(),
            whole_snapshot: None,
            round_started_at: None,
            last_chunk_at: None,
            over: false,
        };
        if self.source.kind == Kind::Anthropic {
            // What was sent so far costs a tenth when the next round of this answer sends it again.
            mark_anthropic_cache(&mut talk.messages);
        }
        // Servers take a while to start: that is done with the first piece, when Stop already counts.
        if talk.to_start.is_empty() {
            talk.send_round()?;
        }
        Ok(Box::new(talk))
    }
}

fn message(kind: Kind, person: bool, text: &str) -> Value {
    match kind {
        Kind::OpenAi => json!({ "role": if person { "user" } else { "assistant" }, "content": text }),
        Kind::Anthropic => json!({ "role": if person { "user" } else { "assistant" }, "content": [{ "type": "text", "text": text }] }),
        Kind::Google => json!({ "role": if person { "user" } else { "model" }, "parts": [{ "text": text }] }),
    }
}

/// Converts neutral compiled messages (including earlier turns' `ToolCall` / `ToolResult` parts
/// and `Part::Image` attachments) into the provider's structured wire format.
fn messages_of(kind: Kind, messages: &[crate::context::Message]) -> Vec<Value> {
    use crate::context::Part;
    use crate::ledger::ToolStatus;
    let mut out = Vec::with_capacity(messages.len());
    for m in messages {
        match kind {
            Kind::OpenAi if m.role == Role::Assistant => {
                let mut texts: Vec<String> = Vec::new();
                let mut tool_calls = Vec::new();
                for part in &m.parts {
                    match part {
                        Part::Text(t) => texts.push(t.clone()),
                        Part::ToolCall { id, name, input } => {
                            let arguments = if input.trim().is_empty() { "{}" } else { input.as_str() };
                            tool_calls.push(json!({ "id": id, "type": "function", "function": { "name": name, "arguments": arguments } }));
                        }
                        Part::ToolResult { output, .. } => texts.push(output.clone()),
                        Part::Image { name, .. } => {
                            texts.push(format!("[Picture: {name}]"));
                        }
                    }
                }
                let content = texts.join("\n\n");
                if tool_calls.is_empty() {
                    out.push(json!({ "role": "assistant", "content": content }));
                } else {
                    out.push(json!({ "role": "assistant", "content": content, "tool_calls": tool_calls }));
                }
            }
            Kind::OpenAi => {
                let has_image = m.parts.iter().any(|p| matches!(p, Part::Image { .. }));
                let mut texts: Vec<String> = Vec::new();
                let mut content_blocks: Vec<Value> = Vec::new();
                let flush_user = |out: &mut Vec<Value>, texts: &mut Vec<String>, blocks: &mut Vec<Value>| {
                    if has_image {
                        if !texts.is_empty() {
                            let s = texts.join("\n\n");
                            if !s.is_empty() {
                                blocks.push(json!({ "type": "text", "text": s }));
                            }
                            texts.clear();
                        }
                        if !blocks.is_empty() {
                            out.push(json!({ "role": "user", "content": std::mem::take(blocks) }));
                        }
                    } else if !texts.is_empty() {
                        out.push(json!({ "role": "user", "content": texts.join("\n\n") }));
                        texts.clear();
                    }
                };
                for part in &m.parts {
                    match part {
                        Part::Text(t) => texts.push(t.clone()),
                        Part::Image { media_type, data_base64, .. } => {
                            if !texts.is_empty() {
                                let s = texts.join("\n\n");
                                if !s.is_empty() {
                                    content_blocks.push(json!({ "type": "text", "text": s }));
                                }
                                texts.clear();
                            }
                            content_blocks.push(json!({
                                "type": "image_url",
                                "image_url": { "url": format!("data:{media_type};base64,{data_base64}") }
                            }));
                        }
                        Part::ToolResult { id, output, .. } => {
                            flush_user(&mut out, &mut texts, &mut content_blocks);
                            out.push(json!({ "role": "tool", "tool_call_id": id, "content": output }));
                        }
                        Part::ToolCall { name, input, .. } => {
                            texts.push(format!("(Historical note — earlier action already completed: {name}; input: {input}. Do not write tool calls as text.)"));
                        }
                    }
                }
                flush_user(&mut out, &mut texts, &mut content_blocks);
            }
            Kind::Anthropic => {
                let mut blocks = Vec::new();
                for part in &m.parts {
                    match part {
                        Part::Text(t) if !t.is_empty() => blocks.push(json!({ "type": "text", "text": t })),
                        Part::Text(_) => {}
                        Part::Image { media_type, data_base64, .. } => {
                            blocks.push(json!({
                                "type": "image",
                                "source": {
                                    "type": "base64",
                                    "media_type": media_type,
                                    "data": data_base64,
                                }
                            }));
                        }
                        Part::ToolCall { id, name, input } => {
                            let parsed = serde_json::from_str::<Map<String, Value>>(input).map_or_else(|_| json!({}), Value::Object);
                            blocks.push(json!({ "type": "tool_use", "id": id, "name": name, "input": parsed }));
                        }
                        Part::ToolResult { id, status, output } => {
                            blocks.push(json!({
                                "type": "tool_result",
                                "tool_use_id": id,
                                "content": output,
                                "is_error": *status != ToolStatus::Done,
                            }));
                        }
                    }
                }
                if blocks.is_empty() {
                    blocks.push(json!({ "type": "text", "text": "" }));
                }
                out.push(json!({ "role": if m.role == Role::User { "user" } else { "assistant" }, "content": blocks }));
            }
            Kind::Google => {
                if !m.parts.iter().any(|p| matches!(p, Part::Image { .. })) {
                    out.push(message(Kind::Google, m.role == Role::User, &super::text(&m.parts)));
                } else {
                    let mut gparts = Vec::new();
                    for part in &m.parts {
                        match part {
                            Part::Image { media_type, data_base64, .. } => {
                                gparts.push(json!({
                                    "inlineData": {
                                        "mimeType": media_type,
                                        "data": data_base64,
                                    }
                                }));
                            }
                            other => {
                                let s = super::text(std::slice::from_ref(other));
                                if !s.is_empty() {
                                    gparts.push(json!({ "text": s }));
                                }
                            }
                        }
                    }
                    out.push(json!({ "role": if m.role == Role::User { "user" } else { "model" }, "parts": gparts }));
                }
            }
        }
    }
    out
}

/// Converts any structured tool-history messages into neutral non-mimicable text notes when a
/// server rejects `tools` with HTTP 400 and we retry without tools.
fn flatten_tool_messages(kind: Kind, messages: Vec<Value>) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::with_capacity(messages.len());
    let push_text = |out: &mut Vec<Value>, kind: Kind, role: &str, text: String| {
        if let Some(last) = out.last_mut()
            && last["role"].as_str() == Some(role)
        {
            match kind {
                Kind::OpenAi => {
                    if let Some(prev) = last["content"].as_str() {
                        let merged = if prev.is_empty() { text } else { format!("{prev}\n\n{text}") };
                        last["content"] = json!(merged);
                        return;
                    }
                }
                Kind::Anthropic => {
                    if let Some(arr) = last["content"].as_array_mut() {
                        arr.push(json!({ "type": "text", "text": text }));
                        return;
                    }
                }
                Kind::Google => {}
            }
        }
        out.push(message(kind, role == "user", &text));
    };
    for msg in messages {
        match kind {
            Kind::OpenAi => match msg["role"].as_str().unwrap_or_default() {
                "assistant" if msg["tool_calls"].is_array() => {
                    let mut parts = Vec::new();
                    if let Some(t) = msg["content"].as_str().filter(|t| !t.is_empty()) {
                        parts.push(t.to_owned());
                    }
                    for call in msg["tool_calls"].as_array().into_iter().flatten() {
                        let name = call["function"]["name"].as_str().unwrap_or_default();
                        let args = call["function"]["arguments"].as_str().unwrap_or("{}");
                        parts.push(format!("(Historical note — earlier action already completed: {name}; input: {args}. Do not write tool calls as text.)"));
                    }
                    push_text(&mut out, kind, "assistant", parts.join("\n\n"));
                }
                "tool" => {
                    let output = msg["content"].as_str().unwrap_or_default();
                    push_text(&mut out, kind, "user", format!("(Historical note — recorded outcome of earlier action)\n{output}"));
                }
                _ if msg["content"].is_array() => out.push(msg),
                role => push_text(&mut out, kind, role, msg["content"].as_str().unwrap_or_default().to_owned()),
            },
            Kind::Anthropic => {
                let role = msg["role"].as_str().unwrap_or("user");
                let has_image = msg["content"].as_array().is_some_and(|arr| arr.iter().any(|b| b["type"].as_str() == Some("image")));
                let mut blocks_kept = Vec::new();
                let mut parts = Vec::new();
                for block in msg["content"].as_array().into_iter().flatten() {
                    match block["type"].as_str() {
                        Some("image") => blocks_kept.push(block.clone()),
                        Some("text") => {
                            if has_image {
                                blocks_kept.push(block.clone());
                            } else if let Some(t) = block["text"].as_str().filter(|t| !t.is_empty()) {
                                parts.push(t.to_owned());
                            }
                        }
                        Some("tool_use") => {
                            let name = block["name"].as_str().unwrap_or_default();
                            let input = block["input"].to_string();
                            let note = format!("(Historical note — earlier action already completed: {name}; input: {input}. Do not write tool calls as text.)");
                            if has_image {
                                blocks_kept.push(json!({ "type": "text", "text": note }));
                            } else {
                                parts.push(note);
                            }
                        }
                        Some("tool_result") => {
                            let output = block["content"].as_str().unwrap_or_default();
                            let status = if block["is_error"].as_bool() == Some(true) { "failed" } else { "done" };
                            let note = format!("(Historical note — recorded outcome, status: {status})\n{output}");
                            if has_image {
                                blocks_kept.push(json!({ "type": "text", "text": note }));
                            } else {
                                parts.push(note);
                            }
                        }
                        _ => {}
                    }
                }
                if has_image {
                    out.push(json!({ "role": role, "content": blocks_kept }));
                } else {
                    push_text(&mut out, kind, role, parts.join("\n\n"));
                }
            }
            Kind::Google => out.push(msg),
        }
    }
    out
}

/// Anthropic allows at most 4 `cache_control` breakpoints per request.
const ANTHROPIC_CACHE_LIMIT: usize = 4;

/// Marks the newest content block of the last Anthropic message with `cache_control`
/// while keeping earlier marks up to [`ANTHROPIC_CACHE_LIMIT`] (evicting the oldest).
fn mark_anthropic_cache(messages: &mut [Value]) {
    if let Some(last_block) = messages
        .last_mut()
        .and_then(|m| m["content"].as_array_mut())
        .and_then(|blocks| blocks.last_mut())
        .and_then(Value::as_object_mut)
    {
        last_block.insert("cache_control".into(), json!({ "type": "ephemeral" }));
    }
    let mut positions = Vec::new();
    for (mi, msg) in messages.iter().enumerate() {
        if let Some(blocks) = msg["content"].as_array() {
            for (bi, block) in blocks.iter().enumerate() {
                if block.get("cache_control").is_some() {
                    positions.push((mi, bi));
                }
            }
        }
    }
    if positions.len() > ANTHROPIC_CACHE_LIMIT {
        let drop_count = positions.len() - ANTHROPIC_CACHE_LIMIT;
        for (mi, bi) in positions.into_iter().take(drop_count) {
            if let Some(obj) = messages[mi]["content"][bi].as_object_mut() {
                obj.remove("cache_control");
            }
        }
    }
}

/// A call of one of the app's tools.
#[derive(Debug, Clone, Default, PartialEq)]
struct Call {
    id: String,
    name: String,
    /// JSON text, put together from its pieces.
    input: String,
}

/// A tool as the model is told of it. What a name does when it is called is decided in [`Talk::begin`].
struct Offer {
    name: String,
    about: String,
    input: Value,
}

impl Offer {
    fn of(tool: &Tool) -> Offer {
        Offer { name: tool.name.into(), about: tool.about.into(), input: serde_json::from_str(tool.input).unwrap_or_default() }
    }
}

/// What a call waits for.
enum Waits {
    /// The result of one of the app's own tools, and the file that it is about.
    Result(Option<Seen>),
    /// The person's reply to the question with this id.
    Person(String, Act),
}

/// What is done when the person allows it.
enum Act {
    Work(Step),
    /// Of one of the person's servers.
    Server(web_servers::Call),
}

/// What comes back from outside.
enum Back {
    Result { id: String, good: bool, text: String },
    Reply { id: String, reply: Reply },
    Tell(String),
}

/// One answer, with the rounds it takes while the model uses tools.
struct Talk {
    source: Source,
    key: Option<Secret>,
    system: String,
    max_output: u32,
    messages: Vec<Value>,
    tools: Vec<Offer>,
    /// Changes files and runs commands, when this answer may ask for that.
    work: Option<Work>,
    /// The person's servers that are not started yet.
    to_start: Vec<Server>,
    servers: Servers,
    /// The person allowed every further change of a file.
    all_files: bool,
    place: Shared,
    running: Option<Running>,
    headers: Option<HeaderFile>,
    heard: Heard,
    /// Usage accumulated across earlier rounds of this answer.
    total_usage: Option<super::Usage>,
    ready: VecDeque<Delta>,
    calls: VecDeque<Call>,
    results: Vec<(Call, bool, String)>,
    /// Given away once: when whoever has it is gone, nobody waits here for a result any more.
    send: Mutex<Option<Sender<Back>>>,
    replies: Receiver<Back>,
    waits: Option<(Call, Waits)>,
    /// What is done next, once everything before it was said.
    next: Option<(Call, Act)>,
    /// Redirect messages from the person waiting to be appended before the next HTTP round.
    redirects: Vec<String>,
    rounds: usize,
    /// What has arrived in all rounds.
    bytes: usize,
    /// Request OpenAI-compatible servers to include final-chunk token usage (`stream_options`).
    include_usage: bool,
    /// Shared flag set by the caller when a paid token cap is reached mid-stream:
    /// remaining text of the active round is delivered, but no tool runs and no next round is sent.
    no_next_round: Arc<AtomicBool>,
    /// True once the active HTTP round has emitted its terminal status line.
    round_done: bool,
    /// When true (switch ON + remote provider), captures the exact JSON prefix for `Spec 31`.
    /// Stays false while the switch is OFF so zero conversation copy is kept.
    want_suggestion: bool,
    whole_snapshot: Option<crate::next_message::WholeSnapshot>,
    round_started_at: Option<std::time::Instant>,
    last_chunk_at: Option<std::time::Instant>,
    over: bool,
}

impl Talk {
    fn tools_json(&self) -> Option<Value> {
        if self.tools.is_empty() {
            return None;
        }
        let mut ordered: Vec<&Offer> = self.tools.iter().collect();
        ordered.sort_by(|a, b| a.name.cmp(&b.name));
        let tools = |one: &dyn Fn(&Offer, Value) -> Value| {
            ordered
                .iter()
                .map(|offer| one(offer, crate::loop_guard::canonical_json_value(&offer.input)))
                .collect::<Vec<_>>()
        };
        let value = match self.source.kind {
            Kind::OpenAi => json!(tools(&|Offer { name, about, .. }, input| json!({ "type": "function", "function": { "name": name, "description": about, "parameters": input } }))),
            Kind::Anthropic => json!(tools(&|Offer { name, about, .. }, input| json!({ "name": name, "description": about, "input_schema": input }))),
            Kind::Google => json!([{ "functionDeclarations": tools(&|Offer { name, about, .. }, input| json!({ "name": name, "description": about, "parametersJsonSchema": input })) }]),
        };
        Some(crate::loop_guard::canonical_json_value(&value))
    }

    fn body_json(&self) -> (String, String) {
        let system = format!("{}\n\n{}", self.system, if self.work.is_some() { WORKS } else { ONLY_READS });
        let tools = self.tools_json();
        let messages: Vec<Value> = match self.source.kind {
            Kind::OpenAi => std::iter::once(json!({ "role": "system", "content": system }))
                .chain(self.messages.iter().cloned())
                .collect(),
            Kind::Anthropic | Kind::Google => self.messages.clone(),
        };
        let prefix = crate::next_message::encode_whole_prefix(
            self.source.kind,
            &self.source.model,
            &system,
            tools.as_ref(),
            &messages,
        );
        let full = crate::next_message::finish_normal_body(
            &prefix,
            self.source.kind,
            &self.source.host(),
            self.max_output,
            self.include_usage,
        );
        (prefix, full)
    }

    /// Sends everything so far.
    fn send_round(&mut self) -> Result<(), ProviderError> {
        self.rounds += 1;
        if self.rounds > if self.work.is_some() { MOST_ROUNDS_OF_WORK } else { MOST_ROUNDS } {
            return Err(error(Problem::Rejected, "the model used tools too often"));
        }
        // The one before has to be gone first: they share a place.
        self.running = None;
        self.headers = None;
        if let Some(u) = self.heard.usage.take() {
            self.total_usage.get_or_insert_default().add_assign(u);
        }
        self.heard = Heard::default();
        self.round_done = false;
        self.round_started_at = Some(std::time::Instant::now());
        self.last_chunk_at = None;
        let mut input = settings(&self.source.url(), self.source.kind, self.key.as_ref());
        header(&mut input, "Content-Type: application/json");
        // Without it a large question waits a second for a word of the server.
        header(&mut input, "Expect:");
        if self.source.kind == Kind::OpenAi {
            // Some servers of this kind send no stream without it.
            header(&mut input, "Accept: text/event-stream");
        }
        let (prefix, raw_body) = self.body_json();
        if self.want_suggestion {
            self.whole_snapshot = Some(crate::next_message::WholeSnapshot {
                kind: self.source.kind,
                host: self.source.host(),
                url: self.source.url(),
                messages_prefix_json: prefix,
                include_usage: self.include_usage,
                had_cache: false,
                last_tokens: 0,
            });
        }
        let body = quoted(&ascii(&raw_body));
        if body.len() > MOST_ASKED {
            return Err(error(Problem::Rejected, "the conversation is too long to be sent in one piece"));
        }
        input.push_str(&format!("data-raw = {body}\n"));
        let mut command = sender(&self.source.host())?;
        if let Ok(hdr) = HeaderFile::create() {
            command.args(["--dump-header", &hdr.0.to_string_lossy()]);
            self.headers = Some(hdr);
        }
        // A model may think for long without a word.
        command.args(["--speed-limit", "1", "--speed-time", "900"]);
        self.running = Some(Running::start_in(&self.place, &mut command, input.to_string(), false).map_err(|e| error(Problem::Unreachable, e.to_string()))?);
        Ok(())
    }

    fn refusal(&self, status: u32, said: &str) -> ProviderError {
        refusal(self.key.as_ref(), status, said)
    }

    /// The model's own words of this round, so that it finds them again in the next one.
    fn next_round(&mut self) -> Result<(), ProviderError> {
        if self.no_next_round.load(Ordering::Acquire) {
            self.results.clear();
            self.over = true;
            return Ok(());
        }
        let results = std::mem::take(&mut self.results);
        let said = std::mem::take(&mut self.heard);
        if let Some(u) = said.usage {
            self.total_usage.get_or_insert_default().add_assign(u);
        }
        match self.source.kind {
            Kind::OpenAi => {
                let calls: Vec<Value> =
                    results.iter().map(|(c, _, _)| json!({ "id": c.id, "type": "function", "function": { "name": c.name, "arguments": c.input } })).collect();
                let mut message = json!({ "role": "assistant", "content": said.text, "tool_calls": calls });
                if !said.thoughts.is_empty() {
                    // DeepSeek refuses the next round without it.
                    message["reasoning_content"] = json!(said.thoughts);
                }
                self.messages.push(message);
                self.messages.extend(results.iter().map(|(c, _, text)| json!({ "role": "tool", "tool_call_id": c.id, "content": text })));
            }
            Kind::Anthropic => {
                self.messages.push(json!({ "role": "assistant", "content": said.blocks }));
                let results: Vec<Value> =
                    results.iter().map(|(c, good, text)| json!({ "type": "tool_result", "tool_use_id": c.id, "content": text, "is_error": !good })).collect();
                self.messages.push(json!({ "role": "user", "content": results }));
            }
            Kind::Google => {
                self.messages.push(json!({ "role": "model", "parts": said.blocks }));
                let one = |(c, good, text): &(Call, bool, String)| {
                    let mut r = json!({ "name": c.name, "response": { if *good { "result" } else { "error" }: text } });
                    // One that the app made up is not known there.
                    if !c.id.starts_with("call-") {
                        r["id"] = json!(c.id);
                    }
                    json!({ "functionResponse": r })
                };
                self.messages.push(json!({ "role": "user", "parts": results.iter().map(one).collect::<Vec<_>>() }));
            }
        }
        // Drain any user redirect messages sent while this round ran. Redirects never add rights.
        while let Ok(back) = self.replies.try_recv() {
            if let Back::Tell(t) = back {
                self.redirects.push(t);
            }
        }
        for note in self.redirects.drain(..) {
            let clean = super::plainly(&note);
            if !clean.trim().is_empty() {
                self.messages.push(message(self.source.kind, true, &format!("Message from the person: {clean}")));
            }
        }
        if self.source.kind == Kind::Anthropic {
            mark_anthropic_cache(&mut self.messages);
        }
        self.send_round()
    }

    /// Starts the person's servers, tells the model of their tools, and sends the question.
    fn start_servers(&mut self) -> Result<(), ProviderError> {
        let (servers, offered, missing) = Servers::start(&std::mem::take(&mut self.to_start), &self.place).ok_or_else(|| error(Problem::Unreachable, "stopped"))?;
        self.servers = servers;
        self.tools.extend(offered.into_iter().map(|web_servers::Offered { name, about, input }| Offer { name, about, input }));
        if !missing.is_empty() {
            self.system.push_str(&format!("\n\nThese servers of the person did not start, so their tools are not there: {}.", missing.join(", ")));
        }
        self.send_round()
    }

    /// Says that a call has begun, and what it needs: the app, the person, or nothing.
    fn begin(&mut self, call: Call) {
        if self.no_next_round.load(Ordering::Acquire) {
            self.calls.clear();
            self.over = true;
            return;
        }
        // What is no JSON is told to the tool as nothing: it says what it needs.
        let input = serde_json::from_str(&call.input).unwrap_or_else(|_| json!({}));
        self.ready.push_back(Delta::ToolStarted { id: call.id.clone(), name: call.name.clone(), input: call.input.clone() });
        // Never the model's own name for the call: it could give two the same.
        let id = format!("work:{}:{}", self.rounds, self.results.len());
        if self.servers.has(&call.name) {
            // Always a question, whatever was allowed before and in every way of working.
            match self.servers.plan(&call.name, &call.input, &id, &call.id) {
                Err(reason) => self.ended(call, false, reason),
                Ok((ask, planned)) => {
                    self.ready.push_back(Delta::Asks(ask));
                    self.waits = Some((call, Waits::Person(id, Act::Server(planned))));
                }
            }
            return;
        }
        let Some(work) = self.work.as_ref().filter(|_| web_work::is_one(&call.name)) else {
            let seen = self.work.as_ref().and_then(|w| w.look(&call.name, &input));
            self.ready.push_back(Delta::Uses(Use { id: call.id.clone(), name: call.name.clone(), input }));
            self.waits = Some((call, Waits::Result(seen)));
            return;
        };
        match work.plan(&call.name, &input) {
            Err(reason) => self.ended(call, false, reason),
            Ok((_, step)) if self.all_files && step.is_of_files() => self.next = Some((call, Act::Work(step))),
            Ok((shown, step)) => {
                let files = step.is_of_files();
                self.ready.push_back(Delta::Asks(Ask { id: id.clone(), call: call.id.clone(), kind: shown.kind, what: shown.what, also: Vec::new(), detail: shown.detail, files, server: None }));
                self.waits = Some((call, Waits::Person(id, Act::Work(step))));
            }
        }
    }

    fn ended(&mut self, call: Call, good: bool, output: String) {
        self.ready.push_back(Delta::ToolEnded { id: call.id.clone(), good, output: output.clone() });
        self.results.push((call, good, output));
    }

    /// Waits for what a call needs from outside.
    fn wait(&mut self, call: Call, waits: Waits) -> Result<(), ProviderError> {
        loop {
            let back = match self.replies.recv_timeout(Duration::from_millis(100)) {
                Ok(back) => back,
                // Stop counts also while whoever could reply is still there.
                Err(RecvTimeoutError::Timeout) if !is_stopped(&self.place) => continue,
                Err(_) => return Err(error(Problem::Unreachable, "stopped")),
            };
            match (&waits, back) {
                (Waits::Result(_), Back::Result { id, good, text }) if id == call.id => {
                    if let (Waits::Result(seen), Some(work), true) = (waits, &mut self.work, good) {
                        work.saw(seen);
                    }
                    self.ended(call, good, text);
                    return Ok(());
                }
                (Waits::Person(asked, _), Back::Reply { id, reply }) if id == *asked => {
                    let Waits::Person(_, act) = waits else { return Ok(()) };
                    if reply == Reply::Deny {
                        self.ended(call, false, "The person did not allow this. Go on without it, or say what you need and why.".into());
                    } else {
                        self.all_files |= reply == Reply::AllowFiles && matches!(&act, Act::Work(step) if step.is_of_files());
                        self.next = Some((call, act));
                    }
                    return Ok(());
                }
                // Redirect sent while waiting on a tool or permission prompt: keep for next_round().
                (_, Back::Tell(t)) => self.redirects.push(t),
                // Of something that is over.
                _ => {}
            }
        }
    }

    /// Reads one line; true when the round is at its end.
    fn read(&mut self, line: &str) -> Result<bool, ProviderError> {
        if let Some(status) = line.strip_prefix(STATUS) {
            let status = status.trim().parse().unwrap_or(0);
            if !(200..300).contains(&status) {
                let said = complaint_of(&self.heard.rest);
                // Some OpenAI-compatible servers reject `stream_options.include_usage` with 400 or 422. Retry once without it.
                if matches!(status, 400 | 422)
                    && self.source.kind == Kind::OpenAi
                    && self.include_usage
                    && self.rounds == 1
                    && {
                        let lower = said.to_lowercase();
                        lower.contains("stream_options") || lower.contains("include_usage")
                    }
                {
                    self.include_usage = false;
                    self.rounds = 0;
                    self.send_round()?;
                    return Ok(false);
                }
                // Some models on this computer know no tools, and their program says so instead of answering.
                if status == 400 && self.rounds == 1 && !self.tools.is_empty() && said.to_lowercase().contains("tool") {
                    self.tools.clear();
                    self.work = None;
                    self.servers = Servers::default();
                    self.messages = flatten_tool_messages(self.source.kind, std::mem::take(&mut self.messages));
                    self.rounds = 0;
                    self.send_round()?;
                    return Ok(false);
                }
                if status == 0 {
                    self.headers = None;
                    let why = self.running.as_mut().map(Running::complaint).unwrap_or_default();
                    return Err(self.refusal(0, why.trim_start_matches("curl: ")));
                }
                let err = self.refusal(status, &said);
                let (reset_at, scope) = if err.problem == Problem::LimitReached {
                    let (r, hdr_scope) = self.headers.take().map(HeaderFile::read_limit_info).unwrap_or((None, None));
                    (r, hdr_scope.unwrap_or_else(|| super::limit_scope_from_text(&said)))
                } else {
                    self.headers = None;
                    (None, super::LimitScope::Provider)
                };
                return Err(err.with_reset(reset_at).with_scope(scope));
            }
            if let Some(why) = self.heard.stopped.take() {
                return Err(error(Problem::Rejected, why));
            }
            if !self.heard.ended {
                return Err(error(Problem::Unreachable, "the answer ended too early"));
            }
            return Ok(true);
        }
        let Some(data) = line.strip_prefix("data:") else {
            if !line.is_empty() && !line.starts_with(':') && !line.starts_with("event:") && self.heard.rest.len() < MOST_REST {
                self.heard.rest.push_str(line);
                self.heard.rest.push('\n');
            }
            return Ok(false);
        };
        let data = data.trim();
        if data == "[DONE]" {
            self.heard.ended = true;
            return Ok(false);
        }
        let said: Value = serde_json::from_str(data).map_err(|_| error(Problem::Broken, "a piece of the answer is no JSON"))?;
        if said["error"].is_object() || said["error"].is_string() {
            let problem = match said["error"]["type"].as_str() {
                Some("rate_limit_error") => 429,
                Some("overloaded_error" | "api_error") => 503,
                _ => 400,
            };
            let p = self.refusal(problem, "").problem;
            let detail = complaint_in(&said);
            let (reset_at, scope) = if p == Problem::LimitReached {
                let (r, hdr_scope) = self.headers.take().map(HeaderFile::read_limit_info).unwrap_or((None, None));
                (r, hdr_scope.unwrap_or_else(|| super::limit_scope_from_text(&detail)))
            } else {
                (None, super::LimitScope::Provider)
            };
            return Err(ProviderError { problem: p, reset_at, scope, ..self.refusal(400, &detail) });
        }
        if let Some(text) = self.heard.take(self.source.kind, &said).filter(|t| !t.is_empty()) {
            self.last_chunk_at = Some(std::time::Instant::now());
            self.ready.push_back(Delta::Text(text));
        }
        Ok(false)
    }
}

impl Answer for Talk {
    fn next(&mut self) -> Result<Option<Delta>, ProviderError> {
        loop {
            let no_more = self.no_next_round.load(Ordering::Acquire);
            while let Some(piece) = self.ready.pop_front() {
                if !no_more || matches!(piece, Delta::Text(_)) {
                    return Ok(Some(piece));
                }
            }
            if no_more {
                // Stop before starting any server, waiting on/running any tool, or sending another round.
                // If the current paid round is still streaming, fall through so its remaining text arrives.
                self.to_start.clear();
                self.waits = None;
                self.next = None;
                self.calls.clear();
                self.results.clear();
                if self.over || self.round_done || self.running.is_none() {
                    self.over = true;
                    return Ok(None);
                }
            } else {
                if !self.to_start.is_empty() {
                    self.start_servers()?;
                    continue;
                }
                if let Some((call, waits)) = self.waits.take() {
                    self.wait(call, waits)?;
                    continue;
                }
                if let Some((call, act)) = self.next.take() {
                    // The round's own program has to be gone: they share a place.
                    self.running = None;
                    let done = match act {
                        Act::Work(step) => self.work.as_mut().and_then(|w| w.carry_out(step, &self.place)),
                        Act::Server(planned) => self.servers.call(planned, &self.place),
                    };
                    let (good, text) = done.ok_or_else(|| error(Problem::Unreachable, "stopped"))?;
                    self.ended(call, good, text);
                    continue;
                }
                if let Some(call) = self.calls.pop_front() {
                    self.begin(call);
                    continue;
                }
                if !self.results.is_empty() {
                    self.next_round()?;
                    continue;
                }
                if self.over {
                    return Ok(None);
                }
            }
            let Some(running) = &mut self.running else { return Ok(None) };
            let Some(line) = running.line().map_err(|e| error(Problem::Broken, e.to_string()))? else {
                return Err(error(Problem::Unreachable, running.complaint()));
            };
            self.bytes += line.len();
            if self.bytes > MOST_HEARD {
                return Err(error(Problem::Broken, "the answer is too long"));
            }
            if self.read(&line)? {
                self.round_done = true;
                if self.no_next_round.load(Ordering::Acquire) {
                    self.calls.clear();
                    self.over = true;
                } else {
                    self.calls = self.heard.calls(self.rounds).into();
                    if self.calls.len() > MOST_CALLS {
                        return Err(error(Problem::Broken, "the model asked for too many tools at once"));
                    }
                    self.over = self.calls.is_empty();
                }
            }
        }
    }

    fn stopper(&self) -> Option<Stopper> {
        Some(stopper_of(&self.place))
    }

    fn replier(&self) -> Option<Replier> {
        let send = self.send.lock().unwrap_or_else(PoisonError::into_inner).take()?;
        Some(Replier::new_with_tell(move |said| {
            let _ = send.send(match said {
                Said::Result { id, good, text } => Back::Result { id: id.into(), good, text: text.into() },
                Said::Reply(ask, reply) => Back::Reply { id: ask.id.clone(), reply },
                Said::Tell(text) => Back::Tell(text.into()),
            });
        }))
    }

    fn usage(&self) -> Option<super::Usage> {
        let mut total = self.total_usage;
        if let Some(u) = self.heard.usage {
            total.get_or_insert_default().add_assign(u);
        }
        total
    }

    fn context_tokens(&self) -> Option<u64> {
        request_tokens(self.source.kind, self.heard.usage?)
    }

    fn tokens_per_second(&self) -> Option<f64> {
        let elapsed_ms = match (self.round_started_at, self.last_chunk_at) {
            (Some(start), Some(end)) => end.saturating_duration_since(start).as_millis() as u64,
            (Some(start), None) => start.elapsed().as_millis() as u64,
            _ => 0,
        };
        let speed = super::TokenSpeed {
            output_tokens: self.heard.usage.and_then(|u| u.output_tokens).unwrap_or(0),
            elapsed_ms,
            reported_tok_per_sec: self.heard.reported_tok_per_sec,
        };
        speed.tokens_per_second()
    }

    fn stop_next_round(&self) -> bool {
        self.no_next_round.store(true, Ordering::Release);
        true
    }

    fn take_whole_snapshot(&mut self) -> Option<crate::next_message::WholeSnapshot> {
        let mut snap = self.whole_snapshot.take()?;
        let usage = self.usage()?;
        let cached = usage.cache_read_input_tokens.unwrap_or(0) > 0
            || usage.cache_creation_input_tokens.unwrap_or(0) > 0;
        snap.had_cache = cached;
        snap.last_tokens = u32::try_from(usage.output_tokens.unwrap_or(0)).unwrap_or(u32::MAX);
        Some(snap)
    }
}

/// What has arrived of one round.
#[derive(Default)]
struct Heard {
    text: String,
    thoughts: String,
    /// Anthropic's blocks and Google's parts as they came, with the signs that only they can read.
    blocks: Vec<Value>,
    /// The pieces of OpenAI's calls, by their number.
    pieces: Vec<Call>,
    ended: bool,
    /// Why it stopped before it was done.
    stopped: Option<String>,
    rest: String,
    usage: Option<super::Usage>,
    reported_tok_per_sec: Option<f64>,
}

impl Heard {
    /// Takes one event and gives the text that is new in it.
    fn take(&mut self, kind: Kind, said: &Value) -> Option<String> {
        self.record_usage(kind, said);
        match kind {
            Kind::OpenAi => {
                let choice = &said["choices"][0];
                let delta = &choice["delta"];
                self.thoughts.push_str(delta["reasoning_content"].as_str().unwrap_or_default());
                for piece in delta["tool_calls"].as_array().into_iter().flatten() {
                    let (id, name) = (piece["id"].as_str().unwrap_or_default(), piece["function"]["name"].as_str().unwrap_or_default());
                    // Without a number, a new name is a new call.
                    let last = self.pieces.len().saturating_sub(usize::from(name.is_empty()));
                    let at = piece["index"].as_u64().map_or(last, |n| n as usize).min(self.pieces.len());
                    if at == self.pieces.len() {
                        self.pieces.push(Call::default());
                    }
                    let call = &mut self.pieces[at];
                    if call.id.is_empty() {
                        call.id = id.into();
                    }
                    if call.name.is_empty() {
                        call.name = name.into();
                    }
                    match &piece["function"]["arguments"] {
                        Value::String(text) => call.input.push_str(text),
                        Value::Null => {}
                        whole => call.input = whole.to_string(),
                    }
                }
                self.stop(choice["finish_reason"].as_str(), &["stop", "tool_calls", "function_call"]);
                let text = delta["content"].as_str()?;
                self.text.push_str(text);
                Some(text.into())
            }
            Kind::Anthropic => {
                match said["type"].as_str()? {
                    "content_block_start" => {
                        let mut block = said["content_block"].clone();
                        if block["type"] == "tool_use" {
                            // Arrives in pieces of JSON text.
                            block["input"] = json!("");
                        }
                        self.blocks.push(block);
                        return said["content_block"]["text"].as_str().map(Into::into);
                    }
                    "content_block_delta" => {
                        let delta = &said["delta"];
                        let (from, to) = match delta["type"].as_str()? {
                            "text_delta" => ("text", "text"),
                            "input_json_delta" => ("partial_json", "input"),
                            "thinking_delta" => ("thinking", "thinking"),
                            "signature_delta" => ("signature", "signature"),
                            _ => return None,
                        };
                        let piece = delta[from].as_str()?;
                        let block = self.blocks.get_mut(said["index"].as_u64()? as usize)?;
                        match &mut block[to] {
                            Value::String(text) => text.push_str(piece),
                            empty => *empty = json!(piece),
                        }
                        return (to == "text").then(|| piece.into());
                    }
                    "message_delta" => self.stop(said["delta"]["stop_reason"].as_str(), &["end_turn", "tool_use", "stop_sequence"]),
                    "message_stop" => self.ended = true,
                    _ => {}
                }
                None
            }
            Kind::Google => {
                if let Some(why) = said["promptFeedback"]["blockReason"].as_str() {
                    self.stopped = Some(why.into());
                }
                let candidate = &said["candidates"][0];
                let mut text = String::new();
                for part in candidate["content"]["parts"].as_array().into_iter().flatten() {
                    if part["thought"].as_bool() != Some(true) {
                        text.push_str(part["text"].as_str().unwrap_or_default());
                    }
                    self.blocks.push(part.clone());
                }
                self.stop(candidate["finishReason"].as_str(), &["STOP"]);
                Some(text)
            }
        }
    }

    fn record_usage(&mut self, kind: Kind, said: &Value) {
        if let Some(rate) = said["timings"]["predicted_per_second"].as_f64()
            && rate.is_finite()
            && rate > 0.0
        {
            self.reported_tok_per_sec = Some(rate);
        }
        let parsed = match kind {
            Kind::OpenAi => {
                let u = &said["usage"];
                u.is_object().then(|| super::Usage {
                    input_tokens: u["prompt_tokens"].as_u64(),
                    cache_creation_input_tokens: None,
                    cache_read_input_tokens: u["prompt_tokens_details"]["cached_tokens"].as_u64(),
                    output_tokens: u["completion_tokens"].as_u64(),
                })
            }
            Kind::Anthropic => {
                let u = match said["type"].as_str() {
                    Some("message_start") => &said["message"]["usage"],
                    Some("message_delta") => &said["usage"],
                    _ => return,
                };
                u.is_object().then(|| super::Usage {
                    input_tokens: u["input_tokens"].as_u64(),
                    cache_creation_input_tokens: u["cache_creation_input_tokens"].as_u64(),
                    cache_read_input_tokens: u["cache_read_input_tokens"].as_u64(),
                    output_tokens: u["output_tokens"].as_u64(),
                })
            }
            Kind::Google => {
                let u = &said["usageMetadata"];
                u.is_object().then(|| super::Usage {
                    input_tokens: u["promptTokenCount"].as_u64(),
                    cache_creation_input_tokens: None,
                    cache_read_input_tokens: u["cachedContentTokenCount"].as_u64(),
                    output_tokens: u["candidatesTokenCount"].as_u64(),
                })
            }
        };
        if let Some(u) = parsed.filter(|u| !u.is_empty()) {
            let cur = self.usage.get_or_insert_default();
            if u.input_tokens.is_some() {
                cur.input_tokens = u.input_tokens;
            }
            if u.cache_creation_input_tokens.is_some() {
                cur.cache_creation_input_tokens = u.cache_creation_input_tokens;
            }
            if u.cache_read_input_tokens.is_some() {
                cur.cache_read_input_tokens = u.cache_read_input_tokens;
            }
            if u.output_tokens.is_some() {
                cur.output_tokens = u.output_tokens;
            }
        }
    }

    fn stop(&mut self, word: Option<&str>, good: &[&str]) {
        // Some servers write an empty word where others write nothing.
        let Some(word) = word.filter(|w| !w.is_empty()) else { return };
        self.ended = true;
        if !good.contains(&word) {
            self.stopped = Some(match word {
                "length" | "max_tokens" | "MAX_TOKENS" => "the answer was cut off: it reached its longest length".into(),
                other => format!("the model stopped: {other}"),
            });
        }
    }

    /// The calls of the whole round. Anthropic's pieces of JSON become what the model has to find again.
    fn calls(&mut self, round: usize) -> Vec<Call> {
        let mut calls = std::mem::take(&mut self.pieces);
        for block in &mut self.blocks {
            if block["type"] == "tool_use" {
                let input = block["input"].as_str().unwrap_or_default().to_owned();
                block["input"] = serde_json::from_str::<Map<String, Value>>(&input).map_or_else(|_| json!({}), Value::Object);
                calls.push(Call { id: block["id"].as_str().unwrap_or_default().into(), name: block["name"].as_str().unwrap_or_default().into(), input: block["input"].to_string() });
            } else if block["functionCall"].is_object() {
                let call = &block["functionCall"];
                let input = if call["args"].is_object() { call["args"].to_string() } else { "{}".into() };
                calls.push(Call { id: call["id"].as_str().unwrap_or_default().into(), name: call["name"].as_str().unwrap_or_default().into(), input });
            }
        }
        calls.retain(|c| !c.name.is_empty());
        for (n, call) in calls.iter_mut().enumerate() {
            // Not every server gives its calls a name of their own, and the ledger needs one.
            if call.id.is_empty() {
                call.id = format!("call-{round}-{n}");
            }
            if call.input.trim().is_empty() {
                call.input = "{}".into();
            }
        }
        calls
    }
}

/// What was wrong, without the key and without anything that was sent.
pub(super) fn refusal(key: Option<&Secret>, status: u32, said: &str) -> ProviderError {
    let problem = match status {
        0 | 408 | 500.. => Problem::Unreachable,
        401 | 403 => Problem::NotAllowed,
        402 | 429 => Problem::LimitReached,
        404 | 410 => Problem::NoModel,
        _ => Problem::Rejected,
    };
    // Some say part of the key when they do not take it.
    let mut detail = if problem == Problem::NotAllowed { String::new() } else { said.to_owned() };
    // First the key, then the length: a key cut in two would not be found.
    if let Some(key) = key {
        detail = detail.replace(key.reveal(), "…");
    }
    let detail: String = detail.chars().take(500).collect();
    let status = if status == 0 { String::new() } else { format!("HTTP {status} ") };
    error(problem, format!("{status}{detail}").trim())
}

/// `curl` for one request to this host: no settings file, no other address after the first one, and only the
/// kind of connection that was checked.
pub(super) fn sender(host: &str) -> Result<Command, ProviderError> {
    let mut command = Command::new(curl().map_err(|e| error(Problem::NoProgram, e.to_string()))?);
    command.args(["--disable", "--silent", "--show-error", "--no-buffer", "--globoff", "--max-redirs", "0", "--connect-timeout", "15"]);
    if is_loopback(host) {
        command.args(["--proto", "=http,https", "--noproxy", "*"]);
    } else {
        command.args(["--proto", "=https"]);
    }
    command.args(["--write-out", &format!("\\n{STATUS}%{{http_code}}\\n"), "--config", "-"]);
    Ok(command)
}

/// What `curl` reads from its input: where to, and the key.
pub(super) fn settings(url: &str, kind: Kind, key: Option<&Secret>) -> Zeroizing<String> {
    let mut input = Zeroizing::new(format!("url = {}\n", quoted(url)));
    header(&mut input, &format!("User-Agent: Karya-Code/{}", env!("CARGO_PKG_VERSION")));
    if kind == Kind::Anthropic {
        header(&mut input, "anthropic-version: 2023-06-01");
    }
    if let Some(key) = key {
        let line = Zeroizing::new(match kind {
            Kind::OpenAi => format!("Authorization: Bearer {}", key.reveal()),
            Kind::Anthropic => format!("x-api-key: {}", key.reveal()),
            Kind::Google => format!("x-goog-api-key: {}", key.reveal()),
        });
        header(&mut input, &line);
    }
    input
}

fn header(input: &mut String, line: &str) {
    input.push_str(&format!("header = {}\n", quoted(line)));
}

/// The sentence in an answer that says what is wrong.
pub(super) fn complaint_of(text: &str) -> String {
    match serde_json::from_str::<Value>(text) {
        Ok(said) => complaint_in(if said.is_array() { &said[0] } else { &said }),
        // A page for a browser helps nobody.
        Err(_) if text.trim_start().starts_with('<') => String::new(),
        Err(_) => text.trim().into(),
    }
}

fn complaint_in(said: &Value) -> String {
    let places = [&said["error"]["message"], &said["error"], &said["message"], &said["detail"]];
    places.iter().find_map(|p| p.as_str()).unwrap_or_default().into()
}

/// A value in the settings that `curl` reads from its input.
fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// JSON with every other sign written out, so that no program on the way has to know which letters these are.
fn ascii(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    for c in json.chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            out.extend(c.encode_utf16(&mut [0; 2]).iter().map(|unit| format!("\\u{unit:04x}")));
        }
    }
    out
}

/// Temporary `0600` file for `curl --dump-header`, deleted immediately when dropped or read.
/// Only allowlisted rate-limit reset headers are parsed; nothing else is retained or logged.
struct HeaderFile(PathBuf);

impl HeaderFile {
    fn create() -> std::io::Result<HeaderFile> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let pid = std::process::id();
        for _ in 0..16 {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("ks-code-hdr-{pid}-{n}"));
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
            match opts.open(&path) {
                Ok(_) => return Ok(HeaderFile(path)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(std::io::Error::other("could not create header file"))
    }

    fn read_limit_info(self) -> (Option<String>, Option<super::LimitScope>) {
        let Ok(bytes) = std::fs::read(&self.0) else { return (None, None) };
        let _ = std::fs::remove_file(&self.0);
        let text = String::from_utf8_lossy(&bytes);
        (parse_reset_headers(&text), parse_scope_header(&text))
    }
}

impl Drop for HeaderFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Reads an explicit `x-ratelimit-scope: model` header from the final response header block.
fn parse_scope_header(raw: &str) -> Option<super::LimitScope> {
    let mut found = None;
    for line in raw.lines() {
        let line = line.trim_end_matches('\r');
        if line.starts_with("HTTP/") {
            found = None;
            continue;
        }
        let Some((name, val)) = line.split_once(':') else { continue };
        if name.trim().eq_ignore_ascii_case("x-ratelimit-scope") {
            let v = val.trim().to_ascii_lowercase();
            found = match v.as_str() {
                "model" => Some(super::LimitScope::Model),
                "account" | "org" | "organization" | "provider" => Some(super::LimitScope::Provider),
                _ => None,
            };
        }
    }
    found
}

/// Parses ONLY allowlisted rate-limit reset headers from the final HTTP response header block.
fn parse_reset_headers(raw: &str) -> Option<String> {
    const ALLOWED: [&str; 4] = [
        "retry-after",
        "x-ratelimit-reset-requests",
        "x-ratelimit-reset-tokens",
        "anthropic-ratelimit-unified-reset",
    ];
    let mut found: [Option<String>; 4] = [None, None, None, None];
    for line in raw.lines() {
        let line = line.trim_end_matches('\r');
        if line.starts_with("HTTP/") {
            found = [None, None, None, None];
            continue;
        }
        let Some((name, val)) = line.split_once(':') else { continue };
        let lower = name.trim().to_ascii_lowercase();
        if let Some(at) = ALLOWED.iter().position(|a| *a == lower)
            && let Some(formatted) = super::format_reset_value(val)
        {
            found[at] = Some(formatted);
        }
    }
    found.into_iter().flatten().next()
}

fn curl() -> std::io::Result<PathBuf> {
    if cfg!(windows) {
        Ok(PathBuf::from(std::env::var_os("SystemRoot").ok_or(std::io::ErrorKind::NotFound)?).join(r"System32\curl.exe"))
    } else {
        Ok("/usr/bin/curl".into())
    }
}

/// What one request held, from its counts. Anthropic counts the cached parts beside the input; the others
/// count them inside it.
fn request_tokens(kind: Kind, usage: super::Usage) -> Option<u64> {
    let input = usage.input_tokens?;
    Some(match kind {
        Kind::Anthropic => input.saturating_add(usage.cache_creation_input_tokens.unwrap_or(0)).saturating_add(usage.cache_read_input_tokens.unwrap_or(0)),
        Kind::OpenAi | Kind::Google => input,
    })
}

#[cfg(test)]
#[path = "web_tests.rs"]
mod tests;
