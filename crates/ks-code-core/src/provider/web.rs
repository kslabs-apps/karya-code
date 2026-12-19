//! Models that a person adds themselves, spoken to over the network or on this computer: three ways of
//! speaking (OpenAI's, which most others took over, Anthropic's and Google's) to an address the person
//! chose, with their own key. See `specs/providers.md`, "Models of one's own".
//!
//! The system's own `curl` does the sending, as in the updates: no network code and no certificate list
//! of ours. Address, key and conversation go through its input; its arguments say nothing about them.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use zeroize::Zeroizing;

use super::program::{Running, Shared, Stopper, is_stopped, stopper_of};
use super::{Adapter, Answer, Delta, Model, Problem, Provider, ProviderError, Replier, Said, Tier};
use crate::context::Request;
use crate::ledger::Role;
use crate::tools::Use;

/// How often one answer may use tools before the app ends it.
const MOST_ROUNDS: usize = 25;
/// What is kept of an answer that is no stream of events: it says what is wrong.
const MOST_REST: usize = 64 << 10;
/// Everything one answer may send, its signs and names included. The longest real ones stay far below.
const MOST_HEARD: usize = 256 << 20;
/// The tools of one round.
const MOST_CALLS: usize = 100;
/// `curl` takes no line of its settings above 10 MB.
const MOST_ASKED: usize = 9 << 20;
/// The line that `curl` writes last.
const STATUS: &str = "karya-status:";
/// What every model of this kind has to know besides the app's own words.
const ONLY_READS: &str = "You cannot change files or run commands here. Show a change as code, with its file.";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    #[default]
    OpenAi,
    Anthropic,
    Google,
}

/// A model that the person added. It is never changed, only added and removed: a key that was given for one
/// address can then never go to another.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    /// Its name in the settings, the ledger and the key store: `own-` and a random number.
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
    /// Whether a key of it is in the system's key store.
    pub key: bool,
}

/// A starting point for the person: they may change the address.
pub struct Preset {
    pub name: &'static str,
    pub kind: Kind,
    pub address: &'static str,
}

const fn preset(name: &'static str, kind: Kind, address: &'static str) -> Preset {
    Preset { name, kind, address }
}

pub const PRESETS: [Preset; 11] = [
    preset("Ollama", Kind::OpenAi, "http://127.0.0.1:11434/v1"),
    preset("LM Studio", Kind::OpenAi, "http://127.0.0.1:1234/v1"),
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
    /// The most that Windows keeps in its Credential Manager (`CRED_MAX_CREDENTIAL_BLOB_SIZE`).
    const MAX: usize = 2560;

    /// None when it is too long to be kept, or has signs that no key has: they could end the header it is written in.
    pub fn new(typed: &str) -> Option<Secret> {
        let typed = typed.trim();
        (!typed.is_empty() && typed.len() <= Secret::MAX && typed.bytes().all(|b| b.is_ascii_graphic())).then(|| Secret(Zeroizing::new(typed.to_owned())))
    }

    /// For the key store and for the header, nothing else.
    pub fn reveal(&self) -> &str {
        &self.0
    }
}

impl Source {
    /// What the person typed, checked and put in order. `id` names it from now on.
    pub fn new(id: &str, kind: Kind, address: &str, model: &str, window: &str, key: bool) -> Result<Source, Wrong> {
        let (address, _) = check(address)?;
        let model = model.trim().trim_start_matches("models/");
        if model.is_empty() || model.len() > 200 || !model.chars().all(|c| c.is_ascii_alphanumeric() || "-._:/@+".contains(c)) || model.contains("..") {
            return Err(Wrong::Model);
        }
        let digits: String = window.chars().filter(|c| !matches!(c, ' ' | ',' | '.' | '_')).collect();
        let window = digits.parse().ok().filter(|w| (2_000..=10_000_000).contains(w)).ok_or(Wrong::Window)?;
        Ok(Source { id: id.into(), kind, address, model: model.into(), name: String::new(), window, key })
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

    /// Whether it is still as [`new`](Source::new) leaves it: the settings are a file that can be changed.
    pub fn is_good(&self) -> bool {
        Source::new(&self.id, self.kind, &self.address, &self.model, &self.window.to_string(), self.key).map(|s| s.named(&self.name)).as_ref() == Ok(self)
    }

    /// The computer it is on, for the person to read.
    pub fn host(&self) -> String {
        check(&self.address).map(|(_, host)| host).unwrap_or_default()
    }

    /// Nothing leaves this computer: its address is here, and it is no name under which a local program
    /// only passes everything on.
    pub fn is_here(&self) -> bool {
        is_loopback(&self.host()) && !self.model.to_ascii_lowercase().contains("cloud")
    }

    fn url(&self) -> String {
        match self.kind {
            Kind::OpenAi => format!("{}/chat/completions", self.address),
            Kind::Anthropic => format!("{}/messages", self.address),
            Kind::Google => format!("{}/models/{}:streamGenerateContent?alt=sse", self.address, self.model),
        }
    }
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
fn check(typed: &str) -> Result<(String, String), Wrong> {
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
}

impl Web {
    pub fn new(source: Source, key: Option<Secret>) -> Web {
        let host = source.host();
        let model = Model {
            id: "model".into(),
            name: source.title(),
            context_window: source.window,
            max_output: (source.window / 4).min(16_000),
            // Earlier calls come as text: those of other models would not fit this one's own signs for them.
            tools: false,
            tier: Tier::Standard,
        };
        let provider = Provider::added(&source.id, &host, source.is_here(), &source.address, model);
        Web { provider, source, key }
    }
}

fn error(problem: Problem, detail: impl Into<String>) -> ProviderError {
    ProviderError { problem, detail: detail.into() }
}

impl Adapter for Web {
    fn provider(&self) -> &Provider {
        &self.provider
    }

    fn takes_tools(&self) -> bool {
        true
    }

    fn ask(&self, request: &Request) -> Result<Box<dyn Answer>, ProviderError> {
        if self.source.key && self.key.is_none() {
            return Err(error(Problem::NotAllowed, "the key is not in the key store"));
        }
        let (send, replies) = channel();
        let mut talk = Talk {
            source: self.source.clone(),
            key: self.key.clone(),
            system: format!("{}\n\n{ONLY_READS}", request.system),
            max_output: request.max_output,
            messages: request.messages.iter().map(|m| message(self.source.kind, m.role == Role::User, &super::text(&m.parts))).collect(),
            tools: request.tools.iter().map(|t| (t.name, t.about, serde_json::from_str(t.input).unwrap_or_default())).collect(),
            place: Shared::default(),
            running: None,
            heard: Heard::default(),
            ready: VecDeque::new(),
            calls: VecDeque::new(),
            results: Vec::new(),
            send: Mutex::new(Some(send)),
            replies,
            waits: None,
            rounds: 0,
            bytes: 0,
            over: false,
        };
        if let (Kind::Anthropic, Some(last)) = (self.source.kind, talk.messages.last_mut()) {
            // What was sent so far costs a tenth when the next round of this answer sends it again.
            last["content"][0]["cache_control"] = json!({ "type": "ephemeral" });
        }
        talk.send_round()?;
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

/// A call of one of the app's tools.
#[derive(Debug, Clone, Default, PartialEq)]
struct Call {
    id: String,
    name: String,
    /// JSON text, put together from its pieces.
    input: String,
}

/// One answer, with the rounds it takes while the model uses tools.
struct Talk {
    source: Source,
    key: Option<Secret>,
    system: String,
    max_output: u32,
    messages: Vec<Value>,
    tools: Vec<(&'static str, &'static str, Value)>,
    place: Shared,
    running: Option<Running>,
    heard: Heard,
    ready: VecDeque<Delta>,
    calls: VecDeque<Call>,
    results: Vec<(Call, bool, String)>,
    /// Given away once: when whoever has it is gone, nobody waits here for a result any more.
    send: Mutex<Option<Sender<(bool, String)>>>,
    replies: Receiver<(bool, String)>,
    waits: Option<Call>,
    rounds: usize,
    /// What has arrived in all rounds.
    bytes: usize,
    over: bool,
}

impl Talk {
    fn body(&self) -> Value {
        let tools = |one: &dyn Fn(&(&str, &str, Value)) -> Value| self.tools.iter().map(one).collect::<Vec<_>>();
        let mut body = match self.source.kind {
            Kind::OpenAi => {
                let messages: Vec<Value> = std::iter::once(json!({ "role": "system", "content": self.system })).chain(self.messages.iter().cloned()).collect();
                // OpenAI's own newer models refuse the older name, which is the only one that others know.
                let most = if self.source.host() == "api.openai.com" { "max_completion_tokens" } else { "max_tokens" };
                json!({ "model": self.source.model, "stream": true, "messages": messages, most: self.max_output })
            }
            Kind::Anthropic => json!({
                "model": self.source.model, "stream": true, "max_tokens": self.max_output,
                "system": [{ "type": "text", "text": self.system }], "messages": self.messages,
            }),
            Kind::Google => json!({
                "systemInstruction": { "parts": [{ "text": self.system }] }, "contents": self.messages,
                "generationConfig": { "maxOutputTokens": self.max_output },
            }),
        };
        if !self.tools.is_empty() {
            body["tools"] = match self.source.kind {
                Kind::OpenAi => json!(tools(&|(name, about, input)| json!({ "type": "function", "function": { "name": name, "description": about, "parameters": input } }))),
                Kind::Anthropic => json!(tools(&|(name, about, input)| json!({ "name": name, "description": about, "input_schema": input }))),
                Kind::Google => json!([{ "functionDeclarations": tools(&|(name, about, input)| json!({ "name": name, "description": about, "parametersJsonSchema": input })) }]),
            };
        }
        body
    }

    /// Sends everything so far.
    fn send_round(&mut self) -> Result<(), ProviderError> {
        self.rounds += 1;
        if self.rounds > MOST_ROUNDS {
            return Err(error(Problem::Rejected, "the model used tools too often"));
        }
        // The one before has to be gone first: they share a place.
        self.running = None;
        self.heard = Heard::default();
        let mut input = Zeroizing::new(format!("url = {}\n", quoted(&self.source.url())));
        let mut header = |line: &str| input.push_str(&format!("header = {}\n", quoted(line)));
        header("Content-Type: application/json");
        // Without it a large question waits a second for a word of the server.
        header("Expect:");
        if self.source.kind == Kind::Anthropic {
            header("anthropic-version: 2023-06-01");
        }
        if let Some(key) = &self.key {
            let line = Zeroizing::new(match self.source.kind {
                Kind::OpenAi => format!("Authorization: Bearer {}", key.reveal()),
                Kind::Anthropic => format!("x-api-key: {}", key.reveal()),
                Kind::Google => format!("x-goog-api-key: {}", key.reveal()),
            });
            header(&line);
        }
        let body = quoted(&ascii(&self.body().to_string()));
        if body.len() > MOST_ASKED {
            return Err(error(Problem::Rejected, "the conversation is too long to be sent in one piece"));
        }
        input.push_str(&format!("data-raw = {body}\n"));
        let mut command = Command::new(curl().map_err(|e| error(Problem::NoProgram, e.to_string()))?);
        // No settings file, no other address after the first one, and only the kind of connection that was checked.
        command.args(["--disable", "--silent", "--show-error", "--no-buffer", "--globoff", "--max-redirs", "0", "--connect-timeout", "15"]);
        // A model may think for long without a word.
        command.args(["--speed-limit", "1", "--speed-time", "900"]);
        if is_loopback(&self.source.host()) {
            command.args(["--proto", "=http,https", "--noproxy", "*"]);
        } else {
            command.args(["--proto", "=https"]);
        }
        command.args(["--write-out", &format!("\\n{STATUS}%{{http_code}}\\n"), "--config", "-"]);
        self.running = Some(Running::start_in(&self.place, &mut command, input.to_string(), false).map_err(|e| error(Problem::Unreachable, e.to_string()))?);
        Ok(())
    }

    /// What was wrong, without the key and without anything that was sent.
    fn refusal(&self, status: u32, said: &str) -> ProviderError {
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
        if let Some(key) = &self.key {
            detail = detail.replace(key.reveal(), "…");
        }
        let detail: String = detail.chars().take(500).collect();
        let status = if status == 0 { String::new() } else { format!("HTTP {status} ") };
        error(problem, format!("{status}{detail}").trim())
    }

    /// The model's own words of this round, so that it finds them again in the next one.
    fn next_round(&mut self) -> Result<(), ProviderError> {
        let results = std::mem::take(&mut self.results);
        let said = std::mem::take(&mut self.heard);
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
        self.send_round()
    }

    /// Reads one line; true when the round is at its end.
    fn read(&mut self, line: &str) -> Result<bool, ProviderError> {
        if let Some(status) = line.strip_prefix(STATUS) {
            let status = status.trim().parse().unwrap_or(0);
            if !(200..300).contains(&status) {
                let said = self.heard.complaint();
                // Some models on this computer know no tools, and their program says so instead of answering.
                if status == 400 && self.rounds == 1 && !self.tools.is_empty() && said.to_lowercase().contains("tool") {
                    self.tools.clear();
                    self.rounds = 0;
                    self.send_round()?;
                    return Ok(false);
                }
                if status == 0 {
                    let why = self.running.as_mut().map(Running::complaint).unwrap_or_default();
                    return Err(self.refusal(0, why.trim_start_matches("curl: ")));
                }
                return Err(self.refusal(status, &said));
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
            return Err(ProviderError { problem: self.refusal(problem, "").problem, ..self.refusal(400, &complaint_in(&said)) });
        }
        if let Some(text) = self.heard.take(self.source.kind, &said).filter(|t| !t.is_empty()) {
            self.ready.push_back(Delta::Text(text));
        }
        Ok(false)
    }
}

impl Answer for Talk {
    fn next(&mut self) -> Result<Option<Delta>, ProviderError> {
        loop {
            if let Some(call) = self.waits.take() {
                let (good, text) = loop {
                    match self.replies.recv_timeout(Duration::from_millis(100)) {
                        Ok(said) => break said,
                        // Stop counts also while whoever could reply is still there.
                        Err(RecvTimeoutError::Timeout) if !is_stopped(&self.place) => {}
                        Err(_) => return Err(error(Problem::Unreachable, "stopped")),
                    }
                };
                self.results.push((call.clone(), good, text.clone()));
                return Ok(Some(Delta::ToolEnded { id: call.id, good, output: text }));
            }
            if let Some(piece) = self.ready.pop_front() {
                if matches!(piece, Delta::Uses(_)) {
                    self.waits = self.calls.pop_front();
                }
                return Ok(Some(piece));
            }
            if let Some(call) = self.calls.front() {
                // What is no JSON is told to the tool as nothing: it says what it needs.
                let input = serde_json::from_str(&call.input).unwrap_or_else(|_| json!({}));
                self.ready.push_back(Delta::ToolStarted { id: call.id.clone(), name: call.name.clone(), input: call.input.clone() });
                self.ready.push_back(Delta::Uses(Use { id: call.id.clone(), name: call.name.clone(), input }));
                continue;
            }
            if !self.results.is_empty() {
                self.next_round()?;
                continue;
            }
            if self.over {
                return Ok(None);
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
                self.calls = self.heard.calls(self.rounds).into();
                if self.calls.len() > MOST_CALLS {
                    return Err(error(Problem::Broken, "the model asked for too many tools at once"));
                }
                self.over = self.calls.is_empty();
            }
        }
    }

    fn stopper(&self) -> Option<Stopper> {
        Some(stopper_of(&self.place))
    }

    fn replier(&self) -> Option<Replier> {
        let send = self.send.lock().unwrap_or_else(PoisonError::into_inner).take()?;
        Some(Replier::new(move |said| {
            if let Said::Result { good, text, .. } = said {
                let _ = send.send((good, text.into()));
            }
        }))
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
}

impl Heard {
    /// Takes one event and gives the text that is new in it.
    fn take(&mut self, kind: Kind, said: &Value) -> Option<String> {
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

    /// The sentence in an answer that says what is wrong.
    fn complaint(&self) -> String {
        match serde_json::from_str::<Value>(&self.rest) {
            Ok(said) => complaint_in(if said.is_array() { &said[0] } else { &said }),
            // A page for a browser helps nobody.
            Err(_) if self.rest.trim_start().starts_with('<') => String::new(),
            Err(_) => self.rest.trim().into(),
        }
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

fn curl() -> std::io::Result<PathBuf> {
    if cfg!(windows) {
        Ok(PathBuf::from(std::env::var_os("SystemRoot").ok_or(std::io::ErrorKind::NotFound)?).join(r"System32\curl.exe"))
    } else {
        Ok("/usr/bin/curl".into())
    }
}

#[cfg(test)]
#[path = "web_tests.rs"]
mod tests;
