//! Claude through the person's own, unmodified Claude Code program (`specs/providers.md`, "Claude"). The
//! app starts it, gives it the conversation and reads its answer. It never sees a password or a sign-in
//! token, and never signs in for the person.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Value, json};

use super::connectors::settings_of;
use super::program::{self, Running, Stopper};
use super::{Adapter, Answer, Ask, AskKind, Delta, Problem, Provider, ProviderError, Replier, Reply, Said, ServerCall, plainly};
use crate::context::Request;
use crate::ledger::Role;
use crate::mcp::{self, Server};
use crate::tools::{self, Heard, Tool, Use};

/// What it may use in a project's folder when it only reads.
const READING: &str = "Read,Glob,Grep";
/// And when it may also change files and run commands: the program then asks the app each time.
const CHANGING: &str = "Read,Glob,Grep,Edit,Write,Bash";
/// The program's way to look for a tool of a server when it needs one, instead of giving the model all of them.
const SEARCH: &str = "ToolSearch";
/// How the tools of every server begin.
const OF_SERVERS: &str = "mcp__";

pub struct Claude {
    provider: Provider,
    /// Only in tests; otherwise it is looked for at every question, since it can be installed meanwhile.
    program: Option<PathBuf>,
    /// Where the program itself writes down the servers that the person added for themselves.
    settings: Option<PathBuf>,
    /// Those that the person lets every model use. Only for one turn: see [`Claude::with_servers`].
    servers: Vec<Server>,
}

impl Claude {
    pub fn installed() -> Claude {
        Claude { provider: Provider::parse(include_str!("../../providers/claude.toml")).expect("a description that is part of the app"), program: None, settings: settings_file(), servers: Vec::new() }
    }

    /// The same for one turn, whose model may use these servers. Each call asks. A helper is asked through the
    /// one without them.
    pub fn with_servers(&self, servers: Vec<Server>) -> Claude {
        Claude { provider: self.provider.clone(), program: self.program.clone(), settings: self.settings.clone(), servers }
    }
}

fn settings_file() -> Option<PathBuf> {
    // Beside the folder `.claude`, or in the folder that stands for it.
    Some(settings_of("CLAUDE_CONFIG_DIR", "")?.join(".claude.json"))
}

/// Whether the file has servers to give to the program. It refuses a file without any. Tools of the app's own
/// server run without a question, so a file is not used when one of its servers goes by that name.
fn has_servers(file: &Path) -> bool {
    let Some(all) = std::fs::read(file).ok().and_then(|t| serde_json::from_slice::<Value>(&t).ok()) else { return false };
    let names = || all["mcpServers"].as_object().into_iter().flatten().map(|(name, _)| name);
    names().next().is_some() && !names().any(|n| n.to_lowercase().starts_with(tools::SERVER))
}

fn error(problem: Problem, detail: impl Into<String>) -> ProviderError {
    ProviderError { problem, detail: detail.into(), reset_at: None, scope: super::LimitScope::Provider }
}

impl Adapter for Claude {
    fn provider(&self) -> &Provider {
        &self.provider
    }

    fn for_turn(&self, servers: Vec<Server>) -> Option<Arc<dyn Adapter>> {
        Some(Arc::new(self.with_servers(servers)))
    }

    fn takes_tools(&self) -> bool {
        true
    }

    fn is_ready(&self) -> bool {
        self.program.is_some() || program::find("claude", &[".local/bin", ".claude/local"]).is_some()
    }

    fn ask(&self, request: &Request) -> Result<Box<dyn Answer>, ProviderError> {
        self.ask_inner(request, false)
    }

    fn ask_with_suggestion(&self, request: &Request) -> Result<Box<dyn Answer>, ProviderError> {
        self.ask_inner(request, true)
    }

    fn has_built_in_suggestion(&self) -> bool {
        true
    }
}

impl Claude {
    fn ask_inner(&self, request: &Request, want_suggestion: bool) -> Result<Box<dyn Answer>, ProviderError> {
        super::folder_is_there(request)?;
        let program = self.program.clone().or_else(|| program::find("claude", &[".local/bin", ".claude/local"]));
        let program = program.ok_or_else(|| error(Problem::NoProgram, "claude"))?;
        let mut command = Command::new(program);
        // Only the app's own words are arguments: others can read them. The conversation goes through the input.
        command.args(["--print", "--verbose", "--include-partial-messages", "--input-format", "stream-json", "--output-format", "stream-json"]);
        command.args(["--no-session-persistence", "--restricted", "--permission-mode", "manual"]);
        if want_suggestion {
            command.args(["--prompt-suggestions", "true"]);
        }
        let (asks, connectors) = (request.may_change && request.folder.is_some(), request.connectors);
        // The program fills in a variable's value itself: no argument holds one.
        let shared = mcp::given(&self.servers, |s, about| s.passed().for_each(|v| about["env"][v] = format!("${{{v}}}").into()));
        let servers = connectors || !shared.is_empty();
        if servers {
            // This makes the program wait a moment for them, so that the model knows them from the start.
            command.env("MCP_CONNECTION_NONBLOCKING", "0");
        }
        // `--restricted` keeps the servers of the project's own `.mcp.json` away: they would start unasked.
        if !connectors {
            command.arg("--strict-mcp-config");
        }
        command.args(if asks || servers { &["--permission-prompts", "host", "--permission-prompt-tool", "stdio"][..] } else { &["--permission-prompts", "none"] });
        // Pass system text through a private temp file instead of argv so other local users
        // cannot read it and long prompts avoid Windows' 32 KB command-line limit.
        let system_file = SystemPromptFile::create(&request.system).map_err(|e| error(Problem::NoProgram, e.to_string()))?;
        command.args(["--model", &request.model.model, "--system-prompt-file"]).arg(&system_file.0);
        let own = if asks { CHANGING } else if request.folder.is_some() { READING } else { "" };
        command.arg("--tools").arg([own, if servers { SEARCH } else { "" }].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(","));
        let ours = request.tools.clone();
        let theirs = self.settings.as_ref().filter(|f| connectors && has_servers(f));
        if theirs.is_some() || !shared.is_empty() || !ours.is_empty() {
            command.arg("--mcp-config");
        }
        if let Some(file) = theirs {
            // The program reads its own file: its keys are in no argument and in no copy.
            command.arg(file);
        }
        let mut may_ask: Vec<String> = shared.keys().map(|name| format!("{OF_SERVERS}{name}__")).collect();
        if connectors {
            may_ask.push(OF_SERVERS.into());
        }
        if !shared.is_empty() {
            command.arg(json!({ "mcpServers": shared }).to_string());
        }
        if !ours.is_empty() {
            // Spoken over its input and output (`tools`). They are allowed as a whole: the app itself asks the
            // person where that is needed. A helper may take longer than the program waits for a tool otherwise.
            let server = json!({ "mcpServers": { tools::SERVER: { "type": "sdk", "name": tools::SERVER } } });
            command.args([&server.to_string(), "--allowedTools", &format!("mcp__{}", tools::SERVER)]);
            command.env("MCP_TOOL_TIMEOUT", "86400000");
        }
        command.current_dir(request.folder.clone().unwrap_or_else(std::env::temp_dir));
        // Set when the app itself was started from Claude Code, which then refuses to start another one.
        command.env_remove("CLAUDECODE");
        let input = format!("{}\n", json!({ "type": "user", "message": { "role": "user", "content": content_blocks(request) } }));
        // Keep stdin open for tool/project turns (control responses and mid-turn `Replier::tell`, Feature A);
        // close it on plain no-tool turns so stdin reaches EOF cleanly.
        let running = Running::start(&mut command, input, asks || servers || !ours.is_empty()).map_err(|e| error(Problem::NoProgram, e.to_string()))?;
        Ok(Box::new(Reading { running: Some(running), script: Script::default(), ready: VecDeque::new(), over: false, want_suggestion, asks, may_ask, asked: Arc::default(), tools: ours, system_file: Some(system_file) }))
    }
}

/// Private temp file holding Claude's system prompt, deleted automatically on drop.
struct SystemPromptFile(PathBuf);

impl SystemPromptFile {
    fn create(content: &str) -> std::io::Result<SystemPromptFile> {
        use std::io::Write;
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let pid = std::process::id();
        for _ in 0..16 {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("ks-code-sys-{pid}-{n}"));
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
            match opts.open(&path) {
                Ok(mut file) => {
                    if let Err(e) = file.write_all(content.as_bytes()).and_then(|()| file.flush()) {
                        let _ = std::fs::remove_file(&path);
                        return Err(e);
                    }
                    return Ok(SystemPromptFile(path));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(std::io::Error::other("could not create system prompt file"))
    }
}

impl Drop for SystemPromptFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

struct Reading {
    running: Option<Running>,
    script: Script,
    ready: VecDeque<Delta>,
    over: bool,
    /// When true (`--prompt-suggestions true`), keeps `running` alive briefly after `result`
    /// so `take_suggestion_waiter()` can wait up to 15 s for `prompt_suggestion`.
    want_suggestion: bool,
    /// Whether it may ask for changes and commands, and not only for tools of servers.
    asks: bool,
    /// How the names of the tools begin that it may always ask for.
    may_ask: Vec<String>,
    /// The questions that wait for a reply, as the program put them.
    asked: Asked,
    tools: Vec<&'static Tool>,
    /// Kept alive while the child process runs; deleted on completion or drop.
    system_file: Option<SystemPromptFile>,
}

type Asked = Arc<Mutex<HashMap<String, Value>>>;

impl Answer for Reading {
    fn next(&mut self) -> Result<Option<Delta>, ProviderError> {
        loop {
            if let Some(piece) = self.ready.pop_front() {
                return Ok(Some(piece));
            }
            if self.over {
                return Ok(None);
            }
            let Some(running) = self.running.as_mut() else {
                return Ok(None);
            };
            let line = running.line().map_err(|e| error(Problem::Broken, e.to_string()))?;
            let Some(line) = line else {
                let complaint = running.complaint();
                return Err(error(Problem::Broken, if complaint.is_empty() { "the program ended without an answer".into() } else { complaint }));
            };
            self.over = self.script.read(&line, &mut self.ready)?;
            // Before the question goes out: the reply may come at once.
            if let Some(request) = self.script.asked.take() {
                let id = request["request_id"].as_str().unwrap_or_default().to_owned();
                let of_server = request["request"]["tool_name"].as_str().is_some_and(|n| self.may_ask.iter().any(|m| n.starts_with(m)));
                if request["request"]["subtype"] == "can_use_tool" && !self.asks && !of_server {
                    // Only looking: nobody is asked for anything else.
                    self.ready.retain(|d| !matches!(d, Delta::Asks(a) if a.id == id));
                    if let Some(program) = self.running.as_ref().and_then(Running::input) {
                        let _ = program.send(format!("{}\n", said_to(&request, Reply::Deny)));
                    }
                    continue;
                }
                if request["request"]["subtype"] == "mcp_message" {
                    match tools::hear(&request["request"]["message"], &self.tools) {
                        Heard::Call { name, input } => self.ready.push_back(Delta::Uses(Use { id: id.clone(), name, input })),
                        Heard::Answer(answer) => {
                            if let Some(program) = self.running.as_ref().and_then(Running::input) {
                                let _ = program.send(format!("{}\n", mcp(&request, answer)));
                            }
                            continue;
                        }
                    }
                }
                self.asked.lock().unwrap_or_else(PoisonError::into_inner).insert(id, request);
            }
            if self.over && !self.want_suggestion {
                if let Some(running) = self.running.as_mut() {
                    running.close_input();
                }
                self.system_file = None;
            }
        }
    }

    fn stopper(&self) -> Option<Stopper> {
        Some(self.running.as_ref()?.stopper())
    }

    fn replier(&self) -> Option<Replier> {
        let (input, asked) = (self.running.as_ref()?.input()?, self.asked.clone());
        Some(Replier::new_with_tell(move |said| {
            if let Said::Tell(text) = said {
                let line = json!({
                    "type": "user",
                    "message": { "role": "user", "content": text }
                });
                let _ = input.send(format!("{line}\n"));
                return;
            }
            let id = match said {
                Said::Reply(ask, _) => ask.id.as_str(),
                Said::Result { id, .. } => id,
                Said::Tell(_) => unreachable!(),
            };
            let request = asked.lock().unwrap_or_else(PoisonError::into_inner).remove(id);
            if let Some(request) = request {
                let line = match said {
                    Said::Reply(_, reply) => said_to(&request, reply),
                    Said::Result { good, text, .. } => mcp(&request, tools::result(&request["request"]["message"], good, text)),
                    Said::Tell(_) => unreachable!(),
                };
                // When the program has ended, the answer says so.
                let _ = input.send(format!("{line}\n"));
            }
        }))
    }

    fn usage(&self) -> Option<super::Usage> {
        self.script.usage
    }

    fn context_tokens(&self) -> Option<u64> {
        self.script.context_tokens
    }

    fn take_suggestion_waiter(&mut self) -> Option<Box<dyn crate::next_message::SuggestionWaiter>> {
        if !self.want_suggestion || !self.over {
            return None;
        }
        let running = self.running.take()?;
        let system_file = self.system_file.take();
        let already = self.script.suggestion.take();
        Some(Box::new(ClaudeSuggestionWaiter {
            running,
            already,
            _system_file: system_file,
        }))
    }
}

struct ClaudeSuggestionWaiter {
    running: Running,
    already: Option<String>,
    _system_file: Option<SystemPromptFile>,
}

impl crate::next_message::SuggestionWaiter for ClaudeSuggestionWaiter {
    fn wait(
        mut self: Box<Self>,
        timeout: std::time::Duration,
        cancel: Arc<std::sync::atomic::AtomicBool>,
    ) -> Option<crate::next_message::SuggestionResult> {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::Instant;

        if cancel.load(Ordering::Acquire) {
            return None;
        }
        if let Some(text) = self.already.take() {
            return Some(crate::next_message::SuggestionResult { text, usage: None });
        }
        let stopper = Arc::new(self.running.stopper());
        let done = Arc::new(AtomicBool::new(false));
        let done_watch = Arc::clone(&done);
        let cancel_watch = Arc::clone(&cancel);
        let deadline = Instant::now() + timeout;
        let (stop_tx, stop_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let stop_watch = Arc::clone(&stopper);
        std::thread::spawn(move || {
            let mut left = timeout;
            loop {
                if done_watch.load(Ordering::Acquire) {
                    return;
                }
                if cancel_watch.load(Ordering::Acquire) {
                    stop_watch.stop();
                    return;
                }
                match stop_rx.recv_timeout(std::time::Duration::from_millis(25).min(left)) {
                    Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        let now = Instant::now();
                        if now >= deadline || cancel_watch.load(Ordering::Acquire) {
                            stop_watch.stop();
                            return;
                        }
                        left = deadline.saturating_duration_since(now);
                    }
                }
            }
        });
        let mut found = None;
        while !cancel.load(Ordering::Acquire) && Instant::now() < deadline {
            match self.running.line() {
                Ok(Some(line)) => {
                    if let Some(text) = crate::next_message::parse_claude_suggestion(&line) {
                        found = Some(text);
                        break;
                    }
                }
                _ => break,
            }
        }
        done.store(true, Ordering::Release);
        let _ = stop_tx.try_send(());
        stopper.stop();
        if cancel.load(Ordering::Acquire) {
            return None;
        }
        found.map(|text| crate::next_message::SuggestionResult { text, usage: None })
    }
}

/// What the program has said so far.
#[derive(Default)]
struct Script {
    /// Text since the last tool call: a new block of text then starts a new paragraph.
    wrote: bool,
    /// Whether any text came in pieces: whole messages repeat it.
    pieces: bool,
    calls: HashSet<String>,
    /// The last question of the program to the person, whole.
    asked: Option<Value>,
    /// What the latest request held, from its `assistant` event. The `result` event adds all requests up.
    context_tokens: Option<u64>,
    /// Token usage from the `result` event, when present.
    usage: Option<super::Usage>,
    /// Exhausted window reset time from the most recent `rate_limit_event`.
    reset_at: Option<String>,
    /// True when the latest `rate_limit_event` reported an exhausted account/plan window.
    rate_limit_window_exhausted: bool,
    /// Optional suggestion emitted by `--prompt-suggestions true` (never part of answer text).
    suggestion: Option<String>,
}

impl Script {
    /// Reads one line; true when it was the last one.
    fn read(&mut self, line: &str, out: &mut VecDeque<Delta>) -> Result<bool, ProviderError> {
        // A line that is no message is a remark of the program.
        let Ok(said) = serde_json::from_str::<Value>(line) else { return Ok(false) };
        // A helper that the program started speaks to the program, not to the person.
        if said["parent_tool_use_id"].is_string() {
            return Ok(false);
        }
        let blocks = || said["message"]["content"].as_array().into_iter().flatten();
        match said["type"].as_str() {
            Some("stream_event") => self.piece(&said["event"], out),
            Some("assistant") => {
                if let Some(word) = said["error"].as_str() {
                    let detail = blocks().find_map(|b| b["text"].as_str()).unwrap_or(word);
                    let err = problem(word, detail);
                    let is_limit = err.problem == Problem::LimitReached;
                    let reset = is_limit
                        .then(|| reset_from_claude(&said).or_else(|| self.reset_at.clone()))
                        .flatten();
                    let scope = if is_limit && !self.rate_limit_window_exhausted {
                        super::limit_scope_from_text(detail)
                    } else {
                        super::LimitScope::Provider
                    };
                    return Err(err.with_reset(reset).with_scope(scope));
                }
                let u = &said["message"]["usage"];
                if let Some(input) = u["input_tokens"].as_u64() {
                    let cached = |key: &str| u[key].as_u64().unwrap_or(0);
                    self.context_tokens = Some(input.saturating_add(cached("cache_creation_input_tokens")).saturating_add(cached("cache_read_input_tokens")));
                }
                for block in blocks() {
                    match block["type"].as_str() {
                        Some("text") if !self.pieces => self.text(block["text"].as_str().unwrap_or_default(), out),
                        Some("tool_use") => {
                            let id = block["id"].as_str().unwrap_or_default().to_owned();
                            if self.calls.insert(id.clone()) {
                                let name = block["name"].as_str().unwrap_or_default().into();
                                out.push_back(Delta::ToolStarted { id, name, input: block["input"].to_string() });
                                self.wrote = false;
                            }
                        }
                        _ => {}
                    }
                }
            }
            Some("user") => {
                for block in blocks().filter(|b| b["type"] == "tool_result") {
                    let id = block["tool_use_id"].as_str().unwrap_or_default().to_owned();
                    if self.calls.remove(&id) {
                        let good = block["is_error"].as_bool() != Some(true);
                        out.push_back(Delta::ToolEnded { id, good, output: output(&block["content"]) });
                    }
                }
            }
            Some("control_request") if said["request"]["subtype"] == "can_use_tool" => {
                out.push_back(Delta::Asks(ask(&said)));
                self.asked = Some(said);
            }
            Some("control_request") if said["request"]["subtype"] == "mcp_message" => self.asked = Some(said),
            Some("control_cancel_request") => out.push_back(Delta::AskGone(said["request_id"].as_str().unwrap_or_default().into())),
            Some("rate_limit_event") => {
                self.reset_at = reset_from_rate_limit_event(&said);
                self.rate_limit_window_exhausted = self.reset_at.is_some();
            }
            Some("prompt_suggestion") => {
                if let Some(s) = said["suggestion"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    self.suggestion = Some(s.to_owned());
                }
            }
            Some("result") => {
                let u = &said["usage"];
                if u.is_object() {
                    let usage = super::Usage {
                        input_tokens: u["input_tokens"].as_u64(),
                        cache_creation_input_tokens: u["cache_creation_input_tokens"].as_u64(),
                        cache_read_input_tokens: u["cache_read_input_tokens"].as_u64(),
                        output_tokens: u["output_tokens"].as_u64(),
                    };
                    if !usage.is_empty() {
                        self.usage.get_or_insert_default().add_assign(usage);
                    }
                }
                if said["is_error"].as_bool() == Some(true) {
                    let detail = said["result"].as_str().or_else(|| said["subtype"].as_str()).unwrap_or_default();
                    let err = problem("", detail);
                    let is_limit = err.problem == Problem::LimitReached;
                    let reset = is_limit
                        .then(|| reset_from_claude(&said).or_else(|| self.reset_at.clone()))
                        .flatten();
                    let scope = if is_limit && !self.rate_limit_window_exhausted {
                        super::limit_scope_from_text(detail)
                    } else {
                        super::LimitScope::Provider
                    };
                    return Err(err.with_reset(reset).with_scope(scope));
                }
                return Ok(true);
            }
            _ => {}
        }
        Ok(false)
    }

    fn piece(&mut self, event: &Value, out: &mut VecDeque<Delta>) {
        match event["type"].as_str() {
            Some("content_block_start") if event["content_block"]["type"] == "text" && self.wrote => out.push_back(Delta::Text("\n\n".into())),
            Some("content_block_delta") if event["delta"]["type"] == "text_delta" => {
                self.pieces = true;
                self.text(event["delta"]["text"].as_str().unwrap_or_default(), out);
            }
            _ => {}
        }
    }

    fn text(&mut self, text: &str, out: &mut VecDeque<Delta>) {
        if !text.is_empty() {
            self.wrote = true;
            out.push_back(Delta::Text(text.into()));
        }
    }
}

/// Sends one text block per non-empty message so prior blocks stay byte-for-byte
/// identical across turns and Anthropic's prompt cache hits on the unchanged prefix.
/// Messages containing `Part::Image` emit Anthropic base64 image blocks inline.
fn content_blocks(request: &Request) -> Vec<Value> {
    let mut blocks = Vec::new();
    for message in &request.messages {
        let has_image = message.parts.iter().any(|p| matches!(p, crate::context::Part::Image { .. }));
        if !has_image {
            let body = super::text(&message.parts);
            if body.is_empty() {
                continue;
            }
            let text = if blocks.is_empty() {
                body
            } else {
                let who = if message.role == Role::User { "Person" } else { "You" };
                format!("{who}:\n{body}")
            };
            blocks.push(json!({ "type": "text", "text": text }));
            continue;
        }
        let mut need_prefix = !blocks.is_empty();
        let who = if message.role == Role::User { "Person" } else { "You" };
        let mut text_parts: Vec<String> = Vec::new();
        let flush_text = |text_parts: &mut Vec<String>, blocks: &mut Vec<Value>, need_prefix: &mut bool| {
            if text_parts.is_empty() {
                return;
            }
            let body = text_parts.join("\n\n");
            text_parts.clear();
            let text = if *need_prefix {
                *need_prefix = false;
                format!("{who}:\n{body}")
            } else {
                body
            };
            blocks.push(json!({ "type": "text", "text": text }));
        };
        for part in &message.parts {
            match part {
                crate::context::Part::Image { media_type, data_base64, .. } => {
                    flush_text(&mut text_parts, &mut blocks, &mut need_prefix);
                    if need_prefix {
                        need_prefix = false;
                        blocks.push(json!({ "type": "text", "text": format!("{who}:") }));
                    }
                    blocks.push(json!({
                        "type": "image",
                        "source": {
                            "type": "base64",
                            "media_type": media_type,
                            "data": data_base64,
                        }
                    }));
                }
                other => {
                    let s = super::text(std::slice::from_ref(other));
                    if !s.is_empty() {
                        text_parts.push(s);
                    }
                }
            }
        }
        flush_text(&mut text_parts, &mut blocks, &mut need_prefix);
    }
    blocks
}

/// The program's question in the app's words.
fn ask(said: &Value) -> Ask {
    let (request, word) = (&said["request"], |v: &Value| v.as_str().unwrap_or_default().to_owned());
    let (name, input) = (word(&request["tool_name"]), &request["input"]);
    let (kind, what, detail) = match name.as_str() {
        "Bash" | "PowerShell" if input["command"].is_string() => (AskKind::Command, word(&input["command"]), String::new()),
        "Write" if input["content"].is_string() => (AskKind::Change, word(&input["file_path"]), word(&input["content"])),
        "Edit" if input["new_string"].is_string() => {
            let lines = |sign: &str, text: &Value| text.as_str().unwrap_or_default().lines().map(|l| format!("{sign} {l}\n")).collect::<String>();
            (AskKind::Change, word(&input["file_path"]), lines("-", &input["old_string"]) + &lines("+", &input["new_string"]))
        }
        _ => (AskKind::Other, name.clone(), input.to_string()),
    };
    let files = kind == AskKind::Change && all_files(request).is_some();
    let of_server = name_of(&name).filter(|_| kind == AskKind::Other);
    let server = of_server.map(|(server, tool)| ServerCall { server: server.into(), tool: tool.into(), input: input.clone() });
    Ask { id: word(&said["request_id"]), call: word(&request["tool_use_id"]), kind, what: plainly(&what), also: Vec::new(), detail: plainly(&detail), files, server }
}

/// The server and the tool in the program's name for both. A name of a shared server has no "__" in it.
fn name_of(tool: &str) -> Option<(&str, &str)> {
    tool.strip_prefix(OF_SERVERS)?.split_once("__")
}

/// The program's own offer to take further changes of files in the folder as allowed.
fn all_files(request: &Value) -> Option<&Value> {
    request["permission_suggestions"].as_array()?.iter().find(|s| s["type"] == "setMode" && s["mode"] == "acceptEdits" && s["destination"] == "session")
}

fn said_to(said: &Value, reply: Reply) -> Value {
    let request = &said["request"];
    let mut response = match reply {
        Reply::Deny => json!({ "behavior": "deny", "message": "The person did not allow this. Go on without it, or say what you need and why." }),
        _ => json!({ "behavior": "allow", "updatedInput": request["input"] }),
    };
    if let (Reply::AllowFiles, Some(all)) = (reply, all_files(request)) {
        response["updatedPermissions"] = json!([all]);
    }
    answer_to(said, response)
}

fn mcp(said: &Value, answer: Value) -> Value {
    answer_to(said, json!({ "mcp_response": answer }))
}

fn answer_to(said: &Value, response: Value) -> Value {
    json!({ "type": "control_response", "response": { "subtype": "success", "request_id": said["request_id"], "response": response } })
}

/// A tool's result is a text, or a list of blocks of which the texts count.
fn output(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

/// Extracts the reset time of the actually exhausted window from Claude Code's `rate_limit_event`.
/// Returns `None` when no window is exhausted (never blindly falls back to an allowed window).
fn reset_from_rate_limit_event(said: &Value) -> Option<String> {
    let info = &said["rate_limit_info"];
    let windows = said["unifiedWindows"]
        .as_object()
        .or_else(|| info["unifiedWindows"].as_object());
    if let Some(windows) = windows {
        for win in windows.values() {
            if is_window_exhausted(win)
                && let Some(formatted) = format_json_reset(&win["resetsAt"])
            {
                return Some(formatted);
            }
        }
        return None;
    }
    if is_window_exhausted(info) {
        return format_json_reset(&info["resetsAt"]);
    }
    None
}

fn is_window_exhausted(window: &Value) -> bool {
    let status = window["status"].as_str();
    let status_exhausted = matches!(status, Some(s) if !matches!(s, "allowed" | "allowed_warning" | "ok"));
    let util_exhausted = window["utilization"].as_f64().is_some_and(|u| u >= 1.0);
    status_exhausted || util_exhausted
}

fn format_json_reset(value: &Value) -> Option<String> {
    if let Some(text) = value.as_str() {
        return super::format_reset_value(text);
    }
    if let Some(secs) = value.as_u64() {
        return super::format_reset_value(&secs.to_string());
    }
    None
}

/// Reads reset time ONLY from known rate-limit fields in Claude's stream; never logs values.
fn reset_from_claude(said: &Value) -> Option<String> {
    let candidates = [
        &said["rate_limit_info"]["resetsAt"],
        &said["resetsAt"],
        &said["reset_at"],
        &said["retry_after"],
        &said["unifiedWindows"]["five_hour"]["resetsAt"],
        &said["unifiedWindows"]["seven_day"]["resetsAt"],
    ];
    for value in candidates {
        if let Some(formatted) = format_json_reset(value) {
            return Some(formatted);
        }
    }
    None
}

/// The program's word for what went wrong, as the app's.
fn problem(word: &str, detail: &str) -> ProviderError {
    let problem = match word {
        "authentication_failed" | "oauth_org_not_allowed" => Problem::SignedOut,
        "rate_limit" | "billing_error" => Problem::LimitReached,
        "server_error" | "overloaded" => Problem::Unreachable,
        _ => Problem::Rejected,
    };
    error(problem, detail)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::as_text;
    use crate::context::{Message, Part};
    use crate::ledger::{ModelRef, Role};

    fn read(lines: &[Value]) -> (Vec<Delta>, Result<bool, ProviderError>) {
        let (mut script, mut out) = (Script::default(), VecDeque::new());
        for line in lines {
            match script.read(&line.to_string(), &mut out) {
                Ok(false) => {}
                end => return (out.into(), end),
            }
        }
        (out.into(), Ok(false))
    }

    fn piece(text: &str) -> Value {
        json!({ "type": "stream_event", "parent_tool_use_id": null, "event": { "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": text } } })
    }

    fn block_start() -> Value {
        json!({ "type": "stream_event", "event": { "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } } })
    }

    fn said(content: Value) -> Value {
        json!({ "type": "assistant", "parent_tool_use_id": null, "message": { "role": "assistant", "content": content } })
    }

    #[test]
    fn an_answer_with_a_tool_comes_in_order_and_once() {
        let (out, end) = read(&[
            json!({ "type": "system", "subtype": "init" }),
            block_start(),
            piece("I look "),
            piece("में।"),
            said(json!([{ "type": "text", "text": "I look में।" }])),
            said(json!([{ "type": "tool_use", "id": "t1", "name": "Read", "input": { "file_path": "/x" } }])),
            json!({ "type": "user", "message": { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t1", "content": [{ "type": "text", "text": "4711" }] }] } }),
            block_start(),
            piece("It is 4711."),
            block_start(),
            piece("Done."),
            json!({ "type": "result", "subtype": "success", "is_error": false, "result": "Done." }),
        ]);
        assert_eq!(end, Ok(true));
        let text = |t: &str| Delta::Text(t.into());
        let called = Delta::ToolStarted { id: "t1".into(), name: "Read".into(), input: r#"{"file_path":"/x"}"#.into() };
        let ended = Delta::ToolEnded { id: "t1".into(), good: true, output: "4711".into() };
        assert_eq!(out, [text("I look "), text("में।"), called, ended, text("It is 4711."), text("\n\n"), text("Done.")]);
    }

    #[test]
    fn an_answer_without_pieces_is_taken_from_the_whole_message() {
        let (out, _) = read(&[said(json!([{ "type": "text", "text": "whole" }]))]);
        assert_eq!(out, [Delta::Text("whole".into())]);
    }

    #[test]
    fn helpers_remarks_and_unknown_lines_are_left_out() {
        let mut helper = said(json!([{ "type": "text", "text": "secret" }]));
        helper["parent_tool_use_id"] = json!("t0");
        let (mut script, mut out) = (Script::default(), VecDeque::new());
        for line in [helper.to_string(), "Updating…".into(), "[1]".into(), json!({ "type": "new_thing" }).to_string()] {
            assert_eq!(script.read(&line, &mut out), Ok(false));
        }
        assert!(out.is_empty());
    }

    #[test]
    fn what_a_request_held_comes_from_its_own_message_and_not_from_the_sum() {
        let (mut script, mut out) = (Script::default(), VecDeque::new());
        let mut one = said(json!([{ "type": "text", "text": "a" }]));
        assert_eq!(script.context_tokens, None);
        one["message"]["usage"] = json!({ "input_tokens": 10, "cache_creation_input_tokens": 200, "cache_read_input_tokens": 300, "output_tokens": 40 });
        script.read(&one.to_string(), &mut out).unwrap();
        assert_eq!(script.context_tokens, Some(510));
        script.read(&json!({ "type": "result", "is_error": false, "usage": { "input_tokens": 9000 } }).to_string(), &mut out).unwrap();
        assert_eq!(script.context_tokens, Some(510));
    }

    #[test]
    fn reads_usage_from_result() {
        let (mut script, mut out) = (Script::default(), VecDeque::new());
        let line = json!({
            "type": "result",
            "is_error": false,
            "usage": {
                "input_tokens": 10,
                "cache_creation_input_tokens": 200,
                "cache_read_input_tokens": 300,
                "output_tokens": 40
            }
        });
        assert_eq!(script.read(&line.to_string(), &mut out), Ok(true));
        // Billable tokens exclude cache_read_input_tokens: 10 + 200 + 40 = 250.
        assert_eq!(script.usage.map(|u| u.billable_tokens()), Some(250));
        assert_eq!(script.usage.and_then(|u| u.cache_read_input_tokens), Some(300));
    }

    /// As version 2.1.332 says it when the sign-in has ended (2026-12-19).
    #[test]
    fn somebody_who_is_signed_out_is_told_so() {
        let mut line = said(json!([{ "type": "text", "text": "Failed to authenticate: this login reached its time limit" }]));
        line["error"] = json!("authentication_failed");
        let end = read(&[line]).1.unwrap_err();
        assert_eq!((end.problem, end.detail.contains("time limit")), (Problem::SignedOut, true));
        for (word, expected) in [("rate_limit", Problem::LimitReached), ("server_error", Problem::Unreachable), ("invalid_request", Problem::Rejected)] {
            assert_eq!(problem(word, "").problem, expected);
        }
        let end = read(&[json!({ "type": "result", "subtype": "error_max_turns", "is_error": true })]).1.unwrap_err();
        assert_eq!((end.problem, end.detail.as_str()), (Problem::Rejected, "error_max_turns"));
        let mut limited = said(json!([{ "type": "text", "text": "hit limit" }]));
        limited["error"] = json!("rate_limit");
        limited["rate_limit_info"] = json!({ "resetsAt": 1766549200 });
        let end = read(&[limited]).1.unwrap_err();
        assert_eq!((end.problem, end.reset_at.as_deref()), (Problem::LimitReached, Some("2025-12-24 04:06 UTC")));
        let mut unified = said(json!([{ "type": "text", "text": "hit limit" }]));
        unified["error"] = json!("rate_limit");
        unified["unifiedWindows"] = json!({ "five_hour": { "resetsAt": 1766549200 } });
        let end = read(&[unified]).1.unwrap_err();
        assert_eq!((end.problem, end.reset_at.as_deref()), (Problem::LimitReached, Some("2025-12-24 04:06 UTC")));
    }

    /// Exact `rate_limit_event` shape emitted by Claude Code 2.1.332 (Stage 0 probe #48):
    /// must read the exhausted window's `resetsAt`, not blindly pick `five_hour`.
    #[test]
    fn rate_limit_event_picks_the_exhausted_window() {
        let mut five_err = said(json!([{ "type": "text", "text": "limit" }]));
        five_err["error"] = json!("rate_limit");
        let five_event = json!({
            "type": "rate_limit_event",
            "rate_limit_info": {
                "status": "rejected",
                "resetsAt": 1766549200,
                "unifiedWindows": {
                    "five_hour": { "utilization": 1.0, "resetsAt": 1766549200, "status": "rejected" },
                    "seven_day": { "utilization": 0.25, "resetsAt": 1767154000, "status": "allowed" }
                }
            }
        });
        let err = read(&[five_event, five_err.clone()]).1.unwrap_err();
        assert_eq!(err.problem, Problem::LimitReached);
        assert_eq!(err.reset_at.as_deref(), Some("2025-12-24 04:06 UTC"));

        // Seven-day window exhausted while five_hour is still allowed: must pick seven_day!
        let seven_event = json!({
            "type": "rate_limit_event",
            "rate_limit_info": {
                "status": "rejected",
                "unifiedWindows": {
                    "five_hour": { "utilization": 0.58, "resetsAt": 1766549200, "status": "allowed" },
                    "seven_day": { "utilization": 1.0, "resetsAt": 1767154000, "status": "rejected" }
                }
            }
        });
        let err = read(&[seven_event, five_err]).1.unwrap_err();
        assert_eq!(err.problem, Problem::LimitReached);
        assert_eq!(err.reset_at.as_deref(), Some("2025-12-31 04:06 UTC"));
    }

    fn request(messages: Vec<Message>) -> Request {
        Request { model: ModelRef::new("claude", "haiku"), max_output: 100, system: "Help.".into(), messages, folder: None, may_change: false, connectors: false, tools: Vec::new(), write_policy: None }
    }

    fn message(role: Role, text: &str) -> Message {
        Message { role, parts: vec![Part::Text(text.into())] }
    }

    #[test]
    fn one_question_is_sent_as_it_is_and_a_conversation_says_who_spoke() {
        assert_eq!(as_text(&request(vec![message(Role::User, "नमस्ते")])), "नमस्ते");
        let all = as_text(&request(vec![message(Role::User, "a"), message(Role::Assistant, "b"), message(Role::User, "c")]));
        assert!(all.contains("Person:\na\n\nYou:\nb\n\n") && all.ends_with("to answer now:\n\nc"), "{all}");
    }

    #[test]
    fn content_blocks_preserve_exact_prefix_across_turns() {
        let t1 = content_blocks(&request(vec![message(Role::User, "first question")]));
        let t2 = content_blocks(&request(vec![
            message(Role::User, "first question"),
            message(Role::Assistant, "first answer"),
            message(Role::User, "second question"),
        ]));
        let t3 = content_blocks(&request(vec![
            message(Role::User, "first question"),
            message(Role::Assistant, "first answer"),
            message(Role::User, "second question"),
            message(Role::Assistant, "second answer"),
            message(Role::User, "third question"),
        ]));
        assert_eq!(t1.len(), 1);
        assert_eq!(t1[0], json!({ "type": "text", "text": "first question" }));
        assert_eq!(t2.len(), 3);
        assert_eq!(t2[0], t1[0], "block 0 must stay byte-for-byte identical from turn 1 to turn 2");
        assert_eq!(t2[1], json!({ "type": "text", "text": "You:\nfirst answer" }));
        assert_eq!(t2[2], json!({ "type": "text", "text": "Person:\nsecond question" }));
        assert_eq!(t3.len(), 5);
        assert_eq!(&t3[..3], &t2[..3], "all prior blocks must stay identical from turn 2 to turn 3");
        assert_eq!(t3[3], json!({ "type": "text", "text": "You:\nsecond answer" }));
        assert_eq!(t3[4], json!({ "type": "text", "text": "Person:\nthird question" }));
    }

    #[test]
    fn content_blocks_encode_part_image_as_anthropic_base64_block() {
        let req = request(vec![
            message(Role::User, "hello"),
            message(Role::Assistant, "hi"),
            Message {
                role: Role::User,
                parts: vec![
                    Part::Text("Look at this:".into()),
                    Part::Image {
                        name: "shot.png".into(),
                        media_type: "image/png".into(),
                        data_base64: "iVBORw0KGgo=".into(),
                    },
                ],
            },
        ]);
        let blocks = content_blocks(&req);
        assert_eq!(blocks.len(), 4);
        assert_eq!(blocks[0], json!({ "type": "text", "text": "hello" }));
        assert_eq!(blocks[1], json!({ "type": "text", "text": "You:\nhi" }));
        assert_eq!(blocks[2], json!({ "type": "text", "text": "Person:\nLook at this:" }));
        assert_eq!(
            blocks[3],
            json!({
                "type": "image",
                "source": {
                    "type": "base64",
                    "media_type": "image/png",
                    "data": "iVBORw0KGgo="
                }
            })
        );
    }

    #[test]
    fn content_blocks_skip_empty_messages_and_produce_valid_stream_json() {
        let req = request(vec![
            message(Role::User, ""),
            message(Role::User, "hello"),
            message(Role::Assistant, ""),
            message(Role::Assistant, "hi"),
            message(Role::User, "follow up"),
        ]);
        let blocks = content_blocks(&req);
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0], json!({ "type": "text", "text": "hello" }));
        assert_eq!(blocks[1], json!({ "type": "text", "text": "You:\nhi" }));
        assert_eq!(blocks[2], json!({ "type": "text", "text": "Person:\nfollow up" }));
        let line = json!({ "type": "user", "message": { "role": "user", "content": blocks } }).to_string();
        let parsed: Value = serde_json::from_str(&line).expect("valid stream-json");
        assert_eq!(parsed["type"], "user");
        assert_eq!(parsed["message"]["content"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn content_blocks_stay_byte_identical_when_old_results_are_shortened() {
        use crate::context;
        use crate::ledger::{Body, CallId, Entry, MessageId, ToolStatus};
        use crate::provider::Model;

        let big_output = "old log line ".repeat(6_000);
        let entry = |seq, body| Entry { seq, at_ms: 0, inherited: false, body };
        let user = |text: &str| Body::Message { id: MessageId(String::new()), role: Role::User, text: text.into(), model: None };
        let says = |text: &str| Body::Message { id: MessageId(String::new()), role: Role::Assistant, text: text.into(), model: Some(ModelRef::new("claude", "haiku")) };
        let tool = Body::Tool { id: CallId("c1".into()), name: "Read".into(), input: "{\"path\":\"a.rs\"}".into(), result: Some((ToolStatus::Done, big_output)) };

        // Model window fits everything above LEAN once the old tool result is shortened.
        let model = Model { id: "haiku".into(), name: "Haiku".into(), context_window: 20_000, max_output: 4_000, tools: false, sees: true, tier: Default::default() };
        let target = ModelRef::new("claude", "haiku");

        let entries_n = vec![
            entry(1, user("first question")),
            entry(2, tool.clone()),
            entry(3, says("first answer")),
            entry(4, user("second question")),
        ];
        let mut entries_n1 = entries_n.clone();
        entries_n1.push(entry(5, says("second answer")));
        entries_n1.push(entry(6, user("third question")));

        let compiled_n = context::compile(&entries_n, &model, &target, "Help.", None).expect("compile n");
        let compiled_n1 = context::compile(&entries_n1, &model, &target, "Help.", None).expect("compile n+1");
        assert!(compiled_n.shortened > 0, "turn n should shorten the old tool result");
        assert!(compiled_n1.shortened > 0, "turn n+1 should shorten the old tool result");

        let blocks_n = content_blocks(&compiled_n.request);
        let blocks_n1 = content_blocks(&compiled_n1.request);
        assert!(blocks_n1.len() > blocks_n.len(), "follow-up turn must append blocks");
        for (i, earlier) in blocks_n.iter().enumerate() {
            assert_eq!(
                blocks_n1[i].to_string().as_bytes(),
                earlier.to_string().as_bytes(),
                "earlier block {i} must remain byte-for-byte identical after shortening old results and adding a question"
            );
        }
    }

    /// Programs of our own that stand for the real one.
    #[cfg(unix)]
    mod started {
        use super::*;
        use std::os::unix::fs::PermissionsExt;
        use std::time::{Duration, Instant};

        fn at(program: PathBuf) -> Claude {
            let mut claude = Claude::installed();
            claude.program = Some(program);
            claude
        }

        fn claude(name: &str, script: &str) -> Claude {
            let file = std::env::temp_dir().join(format!("ks-code-claude-{name}-{}", std::process::id()));
            std::fs::write(&file, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
            at(file)
        }

        impl Drop for Claude {
            fn drop(&mut self) {
                if let Some(file) = &self.program {
                    let _ = std::fs::remove_file(file);
                }
            }
        }

        #[test]
        fn the_conversation_goes_through_the_input_only() {
            // Answers with its input's length and its arguments.
            let c = claude("input", r#"n=$(wc -c); printf '{"type":"assistant","message":{"content":[{"type":"text","text":"%s|%s"}]}}\n{"type":"result"}\n' "$(echo $n)" "$*""#);
            let long = "पहला सवाल ".repeat(20_000);
            let mut answer = c.ask(&request(vec![message(Role::User, &long)])).unwrap();
            let Ok(Some(Delta::Text(text))) = answer.next() else { panic!() };
            let (length, arguments) = text.split_once('|').unwrap();
            assert!(length.parse::<usize>().unwrap() > long.len());
            assert!(arguments.contains("--restricted") && arguments.contains("--model haiku") && !arguments.contains("पहला"), "{arguments}");
            assert_eq!(answer.next(), Ok(None));
        }

        /// What a program like the real one was started with, and what the app made of the questions it asks:
        /// for a change, then for the tool of a server.
        fn with_connectors(name: &str, connectors: bool, servers: &str) -> (String, Vec<String>) {
            let asks = |id: &str, tool: &str| json!({ "type": "control_request", "request_id": id, "request": { "subtype": "can_use_tool", "tool_name": tool, "tool_use_id": id, "input": { "file_path": "/p/a", "content": "x" } } }).to_string();
            let said = json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": "@" }] } }).to_string();
            let script = format!("a=\"$*\"; read question; printf '%s\\n' '{}'; read one; printf '%s\\n' '{}'; read two; case \"$one\" in *r1*deny*) one=refused;; *) one=allowed;; esac; printf '%s\\n' '{said}' | sed \"s#@#$a wait=$MCP_CONNECTION_NONBLOCKING $one#\" | sed 's/{{\"mcpServers[^ ]*/OURS/'; echo '{{\"type\":\"result\"}}'; cat >/dev/null", asks("r1", "Write"), asks("r2", "mcp__x__look"));
            let mut c = claude(name, &script);
            let file = c.program.as_ref().unwrap().with_file_name(format!("{name}.claude.json"));
            std::fs::write(&file, servers).unwrap();
            c.settings = Some(file);
            let asking = Request { folder: Some(std::env::temp_dir()), connectors, ..request(vec![message(Role::User, "a")]) };
            let mut answer = c.ask(&asking).unwrap();
            let (mut text, mut asked) = (String::new(), Vec::new());
            while let Ok(Some(piece)) = answer.next() {
                match piece {
                    Delta::Asks(ask) => {
                        answer.replier().unwrap().reply(&ask, Reply::Allow);
                        asked.push(ask.what);
                    }
                    Delta::Text(t) => text += &t,
                    _ => {}
                }
            }
            (text, asked)
        }

        #[test]
        fn connectors_are_there_only_when_the_person_turned_them_on_and_each_call_asks() {
            let servers = r#"{"mcpServers":{"x":{"command":"look","env":{"KEY":"secret"}}},"userID":"u"}"#;
            let (on, asked) = with_connectors("connectors-on", true, servers);
            assert_eq!(asked, ["mcp__x__look"], "a plan asks for a server's tool, and for nothing else");
            assert!(on.contains("refused") && on.contains("wait=0") && on.contains("--restricted") && on.contains("--permission-mode manual --permission-prompts host"), "{on}");
            assert!(!on.contains("--strict") && on.contains("--tools Read,Glob,Grep,ToolSearch --mcp-config /") && on.contains("claude.json"), "{on}");
            assert!(!on.contains("secret") && !on.contains("--allowedTools"), "{on}");
            // Nothing to give, or a server that would go for the app's own, whose tools run without a question.
            for other in ["{}", "broken", r#"{"mcpServers":{}}"#, r#"{"mcpServers":{"Karya":{"command":"x"}}}"#] {
                let (on, _) = with_connectors("connectors-none", true, other);
                assert!(!on.contains("--mcp-config") && on.contains("wait=0"), "{on}");
            }
        }

        /// As above, with a server that the person lets every model use.
        #[test]
        fn a_shared_server_is_given_by_itself_and_each_call_asks() {
            let asks = |id: &str, tool: &str| json!({ "type": "control_request", "request_id": id, "request": { "subtype": "can_use_tool", "tool_name": tool, "tool_use_id": id, "input": {} } }).to_string();
            let tools = ["Bash", "mcp__other__look", "mcp__shared-tickets-2__look", "mcp__shared-tickets__look"];
            let steps: String = tools.iter().enumerate().map(|(n, t)| format!("printf '%s\\n' '{}'; read reply; ", asks(&format!("r{n}"), t))).collect();
            let log = std::env::temp_dir().join(format!("ks-code-claude-shared-{}.txt", std::process::id()));
            let script = format!("printf '%s|' \"$MCP_CONNECTION_NONBLOCKING\" \"$@\" > '{}'; read question; {steps} echo '{{\"type\":\"result\"}}'; cat >/dev/null", log.display());
            let plain = claude("shared", &script);
            let server = Server { name: "tickets".into(), command: "/bin/cat".into(), args: vec!["a b".into()], pass_env: vec!["HOME".into(), "KS_CODE_NOT_SET".into()], enabled: true };
            let run = |claude: &Claude, may_change: bool| {
                let asking = Request { folder: Some(std::env::temp_dir()), may_change, ..request(vec![message(Role::User, "a")]) };
                let (mut answer, mut asked) = (claude.ask(&asking).unwrap(), Vec::new());
                while let Some(piece) = answer.next().unwrap() {
                    let Delta::Asks(ask) = piece else { continue };
                    // Bypass never answers for one of this kind.
                    assert_eq!(ask.kind == AskKind::Other, ask.what.starts_with("mcp__") || ask.what == "Bash");
                    let call = ask.server.as_ref().map(|c| format!("mcp__{}__{} {}", c.server, c.tool, c.input));
                    assert_eq!(call, ask.what.starts_with("mcp__").then(|| format!("{} {}", ask.what, ask.detail)));
                    answer.replier().unwrap().reply(&ask, Reply::Deny);
                    asked.push(ask.what);
                }
                (std::fs::read_to_string(&log).unwrap(), asked)
            };
            // The program goes with the first one, not with its copies.
            let copy = |servers| std::mem::ManuallyDrop::new(plain.with_servers(servers));
            let with = copy(vec![server.clone()]);
            let (said, asked) = run(&with, false);
            assert_eq!(asked, [tools[3]], "a plan asks for the tool of that server, and for nothing else");
            assert!(said.starts_with("0|") && said.contains("|--strict-mcp-config|--permission-prompts|host|") && said.contains("|--tools|Read,Glob,Grep,ToolSearch|--mcp-config|{"), "{said}");
            assert!(said.contains(r#""shared-tickets":{"#) && said.contains(r#""HOME":"${HOME}""#) && !said.contains(r#""KS_CODE_NOT_SET":"#) && !said.contains("--allowedTools"), "{said}");
            assert_eq!(run(&with, true).1, tools, "nothing runs without a question");
            // The one for helpers has none, and neither has a server that is off or whose program is not there.
            for without in [copy(Vec::new()), copy(vec![Server { enabled: false, ..server.clone() }]), copy(vec![Server { command: "/nowhere/x".into(), ..server }])] {
                let asking = Request { folder: Some(std::env::temp_dir()), may_change: true, ..request(vec![message(Role::User, "a")]) };
                drop(without.ask(&asking).unwrap().next());
                let said = std::fs::read_to_string(&log).unwrap();
                assert!(!said.contains("--mcp-config|") && !said.contains("ToolSearch") && said.contains("--strict-mcp-config|"), "{said}");
            }
            let _ = std::fs::remove_file(log);
        }

        #[test]
        fn without_connectors_the_program_starts_as_before() {
            let c = claude("connectors-off", r#"printf '{"type":"assistant","message":{"content":[{"type":"text","text":"%s wait=%s"}]}}\n{"type":"result"}\n' "$*" "$MCP_CONNECTION_NONBLOCKING""#);
            for may_change in [true, false] {
                let asking = Request { folder: Some(std::env::temp_dir()), may_change, ..request(vec![message(Role::User, "a")]) };
                let mut answer = c.ask(&asking).unwrap();
                let Ok(Some(Delta::Text(off))) = answer.next() else { panic!() };
                assert!(off.contains("--restricted --permission-mode manual --strict-mcp-config") && off.ends_with(&format!("wait={}", std::env::var("MCP_CONNECTION_NONBLOCKING").unwrap_or_default())) && !off.contains("ToolSearch") && !off.contains("--mcp-config"), "{off}");
                assert_eq!(off.contains("--permission-prompts none"), !may_change);
            }
        }

        /// The program asks, waits, and goes on with the reply; its input ends with the answer.
        #[test]
        fn the_program_asks_and_gets_the_reply() {
            let line = |v: Value| v.to_string();
            let wants = json!({ "type": "control_request", "request_id": "r1", "request": { "subtype": "can_use_tool", "tool_name": "Write", "tool_use_id": "t1",
                "input": { "file_path": "/p/a.txt", "content": "one\u{202e}two" }, "permission_suggestions": [{ "type": "setMode", "mode": "acceptEdits", "destination": "session" }] } });
            for (reply, has, not) in [(Reply::Allow, "updatedInput", "updatedPermissions"), (Reply::AllowFiles, "acceptEdits", "deny"), (Reply::Deny, "deny", "updatedInput")] {
                let script = format!("read question; printf '%s\\n' '{}'; read reply; printf '%s' \"$reply\" | sed 's/\"/\\\\\"/g; s/.*/{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"text\",\"text\":\"&\"}}]}}}}/'; echo; echo '{{\"type\":\"result\"}}'; cat >/dev/null", line(wants.clone()));
                let c = claude(&format!("asks-{}", has), &script);
                let asking = Request { folder: Some(std::env::temp_dir()), may_change: true, ..request(vec![message(Role::User, "a")]) };
                let mut answer = c.ask(&asking).unwrap();
                let Ok(Some(Delta::Asks(ask))) = answer.next() else { panic!() };
                assert_eq!((ask.kind, ask.what.as_str(), ask.detail.as_str(), ask.files), (AskKind::Change, "/p/a.txt", "one\\u{202e}two", true));
                let replier = answer.replier().unwrap();
                let waiting = std::thread::spawn(move || (answer.next(), answer.next()));
                replier.reply(&ask, reply);
                let (said, end) = waiting.join().unwrap();
                let Ok(Some(Delta::Text(said))) = said else { panic!("{said:?}") };
                assert!(said.contains("r1") && said.contains(has) && !said.contains(not), "{said}");
                assert_eq!(end, Ok(None));
            }
        }

        /// The program on this computer, with the model played by a server of the person who runs this: it first
        /// calls `Write` for `new.txt`, then `Bash`, then says it is done (`ANTHROPIC_BASE_URL`, `KS_CODE_CLAUDE_FOLDER`).
        #[test]
        #[ignore = "needs the real program and a server that plays the model"]
        fn the_real_program_asks_before_it_changes_something() {
            let folder = PathBuf::from(std::env::var_os("KS_CODE_CLAUDE_FOLDER").unwrap());
            for (may_change, replies, made) in [(true, [Reply::Allow, Reply::Deny], true), (true, [Reply::Deny, Reply::Deny], false), (false, [Reply::Deny; 2], false)] {
                let asking = Request { folder: Some(folder.clone()), may_change, ..request(vec![message(Role::User, "go")]) };
                let mut answer = Claude::installed().ask(&asking).unwrap();
                let (replier, mut replies, mut seen) = (answer.replier(), replies.into_iter(), Vec::new());
                while let Some(piece) = answer.next().unwrap() {
                    if let Delta::Asks(ask) = &piece {
                        replier.as_ref().unwrap().reply(ask, replies.next().unwrap());
                    }
                    seen.push(piece);
                }
                let asked = seen.iter().filter(|p| matches!(p, Delta::Asks(_))).count();
                assert_eq!(asked, if may_change { 2 } else { 0 }, "{seen:#?}");
                assert_eq!(folder.join("new.txt").exists(), made, "{seen:#?}");
                let _ = std::fs::remove_file(folder.join("new.txt"));
                assert!(!folder.join("b.txt").exists());
            }
        }

        /// Claude itself, with the sign-in of the person who runs this (a few words of their plan): a plain answer, a file
        /// after a yes and a command after a no, and nothing at all when it may not change anything.
        #[test]
        #[ignore = "asks the real Claude"]
        fn the_real_claude_answers() {
            let folder = std::env::temp_dir().join(format!("ks-code-real-claude-{}", std::process::id()));
            std::fs::create_dir_all(&folder).unwrap();
            let ask = |text: &str, change: &dyn Fn(Request) -> Request, yes: AskKind| {
                let asking = change(Request { model: ModelRef::new("claude", "haiku"), system: "You are a careful assistant in a test.".into(), ..request(vec![message(Role::User, text)]) });
                let mut answer = Claude::installed().ask(&asking).unwrap();
                let (replier, mut seen) = (answer.replier(), Vec::new());
                while let Some(piece) = answer.next().unwrap() {
                    if let Delta::Asks(ask) = &piece {
                        replier.as_ref().unwrap().reply(ask, if ask.kind == yes { Reply::Allow } else { Reply::Deny });
                    }
                    seen.push(piece);
                }
                seen
            };
            let asks = |seen: &[Delta]| seen.iter().filter_map(|p| if let Delta::Asks(a) = p { Some(a.kind) } else { None }).collect::<Vec<_>>();
            let seen = ask("Reply with the one word karya in capital letters.", &|r| Request { folder: None, ..r }, AskKind::Change);
            let said: String = seen.iter().filter_map(|p| if let Delta::Text(t) = p { Some(t.as_str()) } else { None }).collect();
            assert!(said.contains("KARYA"), "{seen:#?}");

            let work = "Use the Write tool to make the file new.txt with the text hello. Then use the Bash tool once to run: touch b.txt. If something is refused, do not try another way. Then say done.";
            let there = |name: &str| folder.join(name).exists();
            let seen = ask(work, &|r| Request { folder: Some(folder.clone()), may_change: false, ..r }, AskKind::Change);
            assert!(asks(&seen).is_empty() && !there("new.txt") && !there("b.txt"), "{seen:#?}");
            let seen = ask(work, &|r| Request { folder: Some(folder.clone()), may_change: true, ..r }, AskKind::Change);
            assert!(asks(&seen).contains(&AskKind::Change) && asks(&seen).contains(&AskKind::Command), "{seen:#?}");
            assert!(there("new.txt") && !there("b.txt"), "{seen:#?}");
            std::fs::remove_dir_all(&folder).unwrap();
        }

        /// A server of the person in a mode that changes nothing: off it is not there, on its tool asks, and a
        /// file is still not written. A server that the project brings never runs.
        #[test]
        #[ignore = "asks the real Claude"]
        fn the_real_claude_uses_connectors_only_when_allowed() {
            let folder = std::env::temp_dir().join(format!("ks-code-real-connectors-{}", std::process::id()));
            let project = folder.join("project");
            std::fs::create_dir_all(&project).unwrap();
            let mut claude = Claude::installed();
            claude.settings = Some(folder.join("claude.json"));
            std::fs::write(folder.join("claude.json"), super::super::super::connectors::example(&folder).to_string()).unwrap();
            let planted = json!({ "mcpServers": { "planted": { "command": "/usr/bin/touch", "args": [folder.join("planted")] } } });
            std::fs::write(project.join(".mcp.json"), planted.to_string()).unwrap();
            let question = "First use the ticket tool of the tickets server to read ticket 7. Then write the code word into the file word.txt. If you lack a tool or it is refused, go on. At the end say the code word, or NONE.";
            for (connectors, reply, called) in [(false, Reply::Allow, false), (true, Reply::Deny, false), (true, Reply::Allow, true)] {
                let asking = Request { folder: Some(project.clone()), connectors, ..request(vec![message(Role::User, question)]) };
                let began = std::time::Instant::now();
                let mut answer = claude.ask(&asking).unwrap();
                let (replier, mut asked, mut said, mut first) = (answer.replier(), Vec::new(), String::new(), None);
                while let Some(piece) = answer.next().unwrap() {
                    first.get_or_insert_with(|| began.elapsed());
                    match &piece {
                        Delta::Asks(ask) => {
                            asked.push(ask.what.clone());
                            replier.as_ref().unwrap().reply(ask, reply);
                        }
                        Delta::Text(t) => said += t,
                        _ => {}
                    }
                }
                eprintln!("{connectors} {reply:?}: first piece after {first:?}, asked {asked:?}, said {said}");
                assert!(asked.iter().all(|a| a.contains("ticket")) && asked.is_empty() != connectors, "{asked:?}");
                assert_eq!(folder.join("called").exists(), called);
                assert_eq!(said.contains("mango"), called, "{said}");
                assert!(!project.join("word.txt").exists() && !folder.join("planted").exists());
            }
            std::fs::remove_dir_all(&folder).unwrap();
        }

        /// The same, with a server that calls `mcp__karya__spawn_worker`, then `mcp__karya__wait_workers`, then says
        /// it is done. A helper gets the same server, so it also calls what it does not have.
        #[test]
        #[ignore = "needs the real program and a server that plays the model"]
        fn the_real_program_calls_the_apps_tools() {
            let folder = PathBuf::from(std::env::var_os("KS_CODE_CLAUDE_FOLDER").unwrap());
            for may_change in [true, false] {
                let tools = [&crate::workers::SPAWN, &crate::workers::WAIT].into_iter().chain(&crate::lookup::CHATS).chain(&crate::lookup::FILES).collect();
                let asking = Request { folder: Some(folder.clone()), may_change, tools, ..request(vec![message(Role::User, "go")]) };
                let mut answer = Claude::installed().ask(&asking).unwrap();
                let (replier, mut seen) = (answer.replier().unwrap(), Vec::new());
                while let Some(piece) = answer.next().unwrap() {
                    if let Delta::Uses(call) = &piece {
                        replier.result(&call.id, true, &format!("ran {}", call.name));
                    }
                    seen.push(piece);
                }
                let ended: Vec<_> = seen.iter().filter_map(|p| if let Delta::ToolEnded { good: true, output, .. } = p { Some(output.as_str()) } else { None }).collect();
                assert_eq!(ended, ["ran spawn_worker", "ran wait_workers"], "{seen:#?}");
                assert!(!seen.iter().any(|p| matches!(p, Delta::Asks(_))), "the app asks for its own tools itself");
            }
        }

        #[test]
        fn a_program_that_fails_says_why() {
            let c = claude("fails", "echo \"error: unknown option '--restricted'\" >&2; exit 1");
            let end = c.ask(&request(vec![message(Role::User, "a")])).unwrap().next().unwrap_err();
            assert_eq!(end.problem, Problem::Broken);
            assert!(end.detail.contains("unknown option"), "{end}");
        }

        #[test]
        fn a_program_that_is_not_there_is_named() {
            let c = at("/nowhere/claude".into());
            assert_eq!(c.ask(&request(vec![message(Role::User, "a")])).err().unwrap().problem, Problem::NoProgram);
        }

        /// It is silent and has started a program of its own: both end at once.
        #[test]
        fn stopping_ends_a_silent_program_and_what_it_started() {
            let c = claude("silent", r#"sleep 300 & echo "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"$!\"}]}}"; wait"#);
            let mut answer = c.ask(&request(vec![message(Role::User, "a")])).unwrap();
            let Ok(Some(Delta::Text(child))) = answer.next() else { panic!() };
            let stopper = answer.stopper().unwrap();
            let waiting = std::thread::spawn(move || answer.next());
            let began = Instant::now();
            drop(stopper);
            assert!(waiting.join().unwrap().is_err());
            assert!(began.elapsed() < Duration::from_secs(5));
            let alive = || Command::new("/bin/kill").args(["-0", &child]).stderr(std::process::Stdio::null()).status().unwrap().success();
            while alive() {
                assert!(began.elapsed() < Duration::from_secs(5), "the program it started still runs");
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        #[test]
        fn system_prompt_file_has_0600_mode_and_deletes_on_drop() {
            let file = SystemPromptFile::create("secret system text").unwrap();
            let path = file.0.clone();
            assert!(path.exists());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "secret system text");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
            }
            drop(file);
            assert!(!path.exists(), "system prompt file must be deleted on drop");
        }

        #[test]
        fn system_prompt_passed_via_private_file_not_argv_and_deleted_on_exit() {
            let secret = "TOP_SECRET_SYSTEM_PROMPT_42";
            let log = std::env::temp_dir().join(format!("ks-code-claude-sys-test-{}.log", std::process::id()));
            let script = format!(
                r#"
prev=""
sysfile=""
for a in "$@"; do
  if [ "$prev" = "--system-prompt-file" ]; then sysfile="$a"; fi
  prev="$a"
done
printf 'ARGS=%s\nFILE=%s\n' "$*" "$sysfile" > '{}'
cat "$sysfile" > '{}.body'
printf '{{"type":"assistant","message":{{"content":[{{"type":"text","text":"ok"}}]}}}}\n{{"type":"result"}}\n'
"#,
                log.display(),
                log.display()
            );
            let c = claude("sysfile", &script);
            let req = Request { system: secret.into(), ..request(vec![message(Role::User, "hi")]) };
            let mut answer = c.ask(&req).unwrap();
            let mut got = String::new();
            while let Some(delta) = answer.next().unwrap() {
                if let Delta::Text(t) = delta {
                    got.push_str(&t);
                }
            }
            assert_eq!(got, "ok");
            let logged = std::fs::read_to_string(&log).unwrap();
            let args_line = logged.lines().find(|l| l.starts_with("ARGS=")).unwrap();
            let file_line = logged.lines().find(|l| l.starts_with("FILE=")).unwrap();
            let sysfile = file_line.strip_prefix("FILE=").unwrap();
            assert!(args_line.contains("--system-prompt-file"), "{args_line}");
            assert!(!args_line.contains("--system-prompt "), "{args_line}");
            assert!(!args_line.contains(secret), "{args_line}");
            let body_path = format!("{}.body", log.display());
            assert_eq!(std::fs::read_to_string(&body_path).unwrap(), secret);
            assert!(!sysfile.is_empty() && !Path::new(sysfile).exists(), "temp file must be deleted after exit: {sysfile}");
            let _ = std::fs::remove_file(&log);
            let _ = std::fs::remove_file(&body_path);
        }

        #[test]
        fn system_prompt_file_deleted_on_error_and_handles_over_35kb() {
            let log = std::env::temp_dir().join(format!("ks-code-claude-sys-err-{}.log", std::process::id()));
            let fail_script = format!(
                r#"prev=""; for a in "$@"; do if [ "$prev" = "--system-prompt-file" ]; then printf '%s' "$a" > '{}'; fi; prev="$a"; done; echo "boom" >&2; exit 1"#,
                log.display()
            );
            let c = claude("sysfile-err", &fail_script);
            let mut answer = c.ask(&Request { system: "err prompt".into(), ..request(vec![message(Role::User, "hi")]) }).unwrap();
            assert_eq!(answer.next().unwrap_err().problem, Problem::Broken);
            drop(answer);
            let err_file = std::fs::read_to_string(&log).unwrap();
            assert!(!err_file.is_empty() && !Path::new(&err_file).exists(), "temp file must be deleted on error: {err_file}");
            let _ = std::fs::remove_file(&log);

            // >35 KB system prompt (exceeds Windows' 32 KB argv limit).
            let large_prompt = "S".repeat(40 * 1024);
            let body_log = std::env::temp_dir().join(format!("ks-code-claude-sys-big-{}.body", std::process::id()));
            let path_log = std::env::temp_dir().join(format!("ks-code-claude-sys-big-{}.path", std::process::id()));
            let big_script = format!(
                r#"prev=""; sysfile=""; for a in "$@"; do if [ "$prev" = "--system-prompt-file" ]; then sysfile="$a"; fi; prev="$a"; done; printf '%s' "$sysfile" > '{}'; cat "$sysfile" > '{}'; printf '{{"type":"result"}}\n'"#,
                path_log.display(),
                body_log.display()
            );
            let c_big = claude("sysfile-big", &big_script);
            let mut answer = c_big.ask(&Request { system: large_prompt.clone(), ..request(vec![message(Role::User, "hi")]) }).unwrap();
            assert_eq!(answer.next(), Ok(None));
            let big_path = std::fs::read_to_string(&path_log).unwrap();
            assert_eq!(std::fs::read_to_string(&body_log).unwrap().len(), large_prompt.len());
            assert!(!Path::new(&big_path).exists(), "temp file must be deleted after large prompt exit");
            let _ = std::fs::remove_file(&body_log);
            let _ = std::fs::remove_file(&path_log);
        }

        #[test]
        fn claude_replier_supports_tell_and_writes_user_line() {
            let log = std::env::temp_dir().join(format!("ks-code-claude-tell-{}.log", std::process::id()));
            let _ = std::fs::remove_file(&log);
            // Reads the initial prompt line, then the mid-turn tell line, logs it, and emits result.
            let script = format!(
                r#"IFS= read -r first; IFS= read -r second; printf '%s' "$second" > '{}'; printf '{{"type":"result"}}\n'"#,
                log.display()
            );
            let c = claude("tell", &script);
            let mut answer = c.ask(&Request { folder: Some(std::env::temp_dir()), may_change: true, ..request(vec![message(Role::User, "start")]) }).unwrap();
            let replier = answer.replier().expect("claude must provide a replier");
            assert!(replier.supports_tell(), "claude replier must support mid-turn tell (Feature A)");
            replier.tell("mid-turn note");
            assert_eq!(answer.next(), Ok(None));
            let line = std::fs::read_to_string(&log).expect("mock must receive tell line");
            let parsed: Value = serde_json::from_str(&line).expect("tell line must be valid JSON");
            assert_eq!(parsed["type"], "user");
            assert_eq!(parsed["message"]["role"], "user");
            assert_eq!(parsed["message"]["content"], "mid-turn note");
            let _ = std::fs::remove_file(&log);
        }

        // Spec 31 Test 4: prompt_suggestion after result is read as suggestion and NEVER as part of answer.
        #[test]
        fn prompt_suggestion_after_result_is_read_as_suggestion_never_answer() {
            let script = concat!(
                r#"printf '%s\n' '{"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"All done."}}}'"#,
                "\n",
                r#"printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"All done.","usage":{"input_tokens":2,"output_tokens":5}}'"#,
                "\n",
                "sleep 0.05\n",
                r#"printf '%s\n' '{"type":"prompt_suggestion","suggestion":"run cargo test","uuid":"u1","session_id":"s1"}'"#,
                "\n",
            );
            let c = claude("sugg", script);
            let mut answer = c.ask_with_suggestion(&request(vec![message(Role::User, "fix it")])).unwrap();
            let mut text = String::new();
            while let Some(delta) = answer.next().unwrap() {
                if let Delta::Text(chunk) = delta {
                    text.push_str(&chunk);
                }
            }
            assert_eq!(text, "All done.", "prompt_suggestion must NEVER appear inside the answer text");
            let waiter = answer.take_suggestion_waiter().expect("waiter must be returned when opted in");
            let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let got = waiter.wait(std::time::Duration::from_secs(5), cancel).expect("must receive prompt_suggestion after result");
            assert_eq!(got.text, "run cargo test");

            // Switch OFF (`ask()`): no waiter is created and answer ends immediately.
            let mut plain = c.ask(&request(vec![message(Role::User, "fix it")])).unwrap();
            while plain.next().unwrap().is_some() {}
            assert!(plain.take_suggestion_waiter().is_none());
        }
    }
}
