//! Codex through the person's own, unmodified program (`specs/providers.md`, "Codex"), spoken to with its
//! `app-server`: one JSON message per line. The app sees no password or sign-in token.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Map, Value, json};

use super::connectors::settings_of;
use super::program::{self, Running, Stopper};
use super::{Adapter, Answer, Ask, AskKind, Delta, Problem, Provider, ProviderError, Replier, Reply, Said, ServerCall, as_text, plainly};
use crate::context::Request;
use crate::mcp::{self, Server};
use crate::tools::{Tool, Use};

/// The settings of the app's own profile.
const SETTINGS: &str = include_str!("../../providers/codex-profile.toml");

pub struct Codex {
    provider: Provider,
    /// The program's own profile for this app. In the person's profile, commands that they once allowed for
    /// good would run here without a question, and their tools and hooks would start.
    profile: PathBuf,
    /// The person's own settings of the program, for the servers in them.
    settings: Option<PathBuf>,
    /// Those that the person lets every model use. Only for one turn: see [`Codex::with_servers`].
    servers: Vec<Server>,
    /// Only in tests.
    program: Option<PathBuf>,
}

impl Codex {
    pub fn installed(profile: PathBuf) -> Codex {
        Codex { provider: Provider::parse(include_str!("../../providers/codex.toml")).expect("a description that is part of the app"), profile, settings: settings_of("CODEX_HOME", ".codex").map(|f| f.join("config.toml")), servers: Vec::new(), program: None }
    }

    /// The same for one turn, whose model may use these servers. Each call asks. A helper is asked through the
    /// one without them.
    pub fn with_servers(&self, servers: Vec<Server>) -> Codex {
        Codex { provider: self.provider.clone(), profile: self.profile.clone(), settings: self.settings.clone(), servers, program: self.program.clone() }
    }

    /// The profile as this version of the app wants it, whatever was written there since.
    fn prepare(&self) -> std::io::Result<()> {
        // One at a time: helpers may start together.
        static ONE: Mutex<()> = Mutex::new(());
        let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        std::fs::create_dir_all(self.profile.join("empty"))?;
        // What was allowed for good with this profile in a terminal would run here without a question.
        match std::fs::remove_dir_all(self.profile.join("rules")) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let settings = self.profile.join("config.toml");
        if std::fs::read(&settings).is_ok_and(|there| there == SETTINGS.as_bytes()) {
            return Ok(());
        }
        // Whole or not at all: another process of the app may be starting the program right now.
        let new = self.profile.join(format!("config-{}.new", std::process::id()));
        std::fs::write(&new, SETTINGS)?;
        std::fs::rename(&new, &settings)
    }
}

fn error(problem: Problem, detail: impl Into<String>) -> ProviderError {
    ProviderError { problem, detail: detail.into(), reset_at: None, scope: super::LimitScope::Provider }
}

/// The servers in the person's own settings, and nothing else of them. What they allowed there for good does not
/// count here: by itself the program asks for no tool that calls itself harmless.
fn servers_in(settings: &Path) -> Map<String, Value> {
    let all = std::fs::read_to_string(settings).ok().and_then(|t| toml::from_str::<Value>(&t).ok()).unwrap_or_default();
    let Value::Object(mut servers) = all["mcp_servers"].clone() else { return Map::new() };
    servers.retain(|_, s| s.is_object());
    for server in servers.values_mut() {
        server["default_tools_approval_mode"] = "prompt".into();
        // One that does not start would otherwise stop the whole answer.
        server["required"] = false.into();
        for tool in server["tools"].as_object_mut().into_iter().flat_map(|t| t.values_mut()) {
            if let Some(tool) = tool.as_object_mut() {
                tool.remove("approval_mode");
            }
        }
        if server["tools"].is_null() {
            server.as_object_mut().expect("seen above").remove("tools");
        }
    }
    servers
}

/// Path to Codex CLI bundled inside ChatGPT.app on macOS (`Spec 31`).
const MAC_CHATGPT_CODEX: &str = "/Applications/ChatGPT.app/Contents/Resources/codex-cli/bin/codex";

/// The program itself. npm puts a script in front of it, which needs Node.js and, on Windows, a shell.
fn find() -> Option<PathBuf> {
    let found = program::find("codex", &[".local/bin", "AppData/Local/Programs/OpenAI/Codex/bin"]).map(|p| p.canonicalize().unwrap_or(p));
    match found {
        Some(script) if script.extension().is_some_and(|e| e == "js") => in_package(script.parent()?.parent()?),
        Some(program) => Some(program),
        None if cfg!(windows) => {
            let path = std::env::var_os("PATH").unwrap_or_default();
            std::env::split_paths(&path).filter(|f| f.is_absolute()).find_map(|f| in_package(&f.join("node_modules/@openai/codex")))
        }
        None if cfg!(target_os = "macos") && Path::new(MAC_CHATGPT_CODEX).is_file() => Some(PathBuf::from(MAC_CHATGPT_CODEX)),
        None => None,
    }
}

/// Where the npm package `@openai/codex` has the program: in a package of its own for each system, which npm
/// puts inside or beside it.
fn in_package(package: &Path) -> Option<PathBuf> {
    let (system, kind) = if cfg!(windows) { ("win32", "pc-windows-msvc") } else { ("darwin", "apple-darwin") };
    let file = format!("codex{}", std::env::consts::EXE_SUFFIX);
    [("arm64", "aarch64"), ("x64", "x86_64")].into_iter().find_map(|(name, arch)| {
        let own = format!("codex-{system}-{name}");
        let inside = format!("vendor/{arch}-{kind}/bin");
        [package.join("node_modules/@openai").join(&own), package.with_file_name(&own), package.to_path_buf()]
            .into_iter()
            .map(|p| p.join(&inside).join(&file))
            .find(|p| p.is_file())
    })
}

/// What the person runs once in a terminal, so that the app's profile is signed in.
fn sign_in(profile: &Path) -> String {
    let profile = profile.to_string_lossy();
    let on_path = program::find("codex", &[".local/bin", "AppData/Local/Programs/OpenAI/Codex/bin"]).is_some();
    if cfg!(windows) {
        // For this one command: a later `codex` in the same window is the person's own again.
        format!("& {{ $old = $env:CODEX_HOME; $env:CODEX_HOME = '{}'; try {{ codex login }} finally {{ $env:CODEX_HOME = $old }} }}", profile.replace('\'', "''"))
    } else if !on_path && cfg!(target_os = "macos") && Path::new(MAC_CHATGPT_CODEX).is_file() {
        format!("CODEX_HOME='{}' '{}' login", profile.replace('\'', r"'\''"), MAC_CHATGPT_CODEX)
    } else {
        format!("CODEX_HOME='{}' codex login", profile.replace('\'', r"'\''"))
    }
}

impl Adapter for Codex {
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
        (self.program.is_some() || find().is_some()) && self.profile.join("auth.json").exists()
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

impl Codex {
    fn ask_inner(&self, request: &Request, want_suggestion: bool) -> Result<Box<dyn Answer>, ProviderError> {
        super::folder_is_there(request)?;
        let program = self.program.clone().or_else(find).ok_or_else(|| error(Problem::NoProgram, "codex"))?;
        self.prepare().map_err(|e| error(Problem::NoProgram, e.to_string()))?;
        let folder = request.folder.clone().unwrap_or_else(|| self.profile.join("empty"));
        let mut command = Command::new(program);
        command.arg("app-server").env("CODEX_HOME", &self.profile).current_dir(&folder);
        let running = Running::start(&mut command, String::new(), true).map_err(|e| error(Problem::NoProgram, e.to_string()))?;
        let input = running.input().ok_or_else(|| error(Problem::Broken, "no input"))?;
        let asks = request.may_change && request.folder.is_some();
        // The program hands on no variable whose name it is not given.
        let shared = mcp::given(&self.servers, |s, about| {
            about["env_vars"] = json!(s.pass_env);
            about["default_tools_approval_mode"] = "prompt".into();
            about["required"] = false.into();
        });
        let names: Vec<String> = shared.keys().cloned().collect();
        // In a project that it trusts, the project's own `.codex` could allow commands.
        let real = folder.canonicalize().unwrap_or_else(|_| folder.clone());
        let untrusted: serde_json::Map<String, Value> = [&folder, &real].into_iter().map(|f| (f.to_string_lossy().into_owned(), json!({ "trust_level": "untrusted" }))).collect();
        let mut begin = json!({
            "config": { "projects": untrusted },
            "model": request.model.model,
            "cwd": folder,
            // Reading runs by itself; what changes something is kept from it until the person says yes.
            "approvalPolicy": if asks || request.connectors || !names.is_empty() { "on-request" } else { "never" },
            "approvalsReviewer": "user",
            "sandbox": "read-only",
            "ephemeral": true,
            "baseInstructions": request.system,
            "dynamicTools": request.tools.iter().map(|t| described(t)).collect::<Vec<_>>(),
        });
        if request.connectors || !names.is_empty() {
            // Said, and not written into the profile: they may hold keys.
            let mut all = self.settings.as_deref().filter(|_| request.connectors).map(servers_in).unwrap_or_default();
            all.extend(shared);
            begin["config"]["mcp_servers"] = Value::Object(all);
        }
        if request.folder.is_none() {
            // Nowhere to read, and no commands.
            begin["environments"] = json!([]);
        }
        Ok(Box::new(Talk {
            running: Some(running),
            input,
            begin: Some((begin, as_text(request))),
            asks,
            connectors: request.connectors,
            shared: names,
            calls: HashMap::new(),
            folder,
            sign_in: sign_in(&self.profile),
            thread: String::new(),
            last_turn_id: None,
            asked: 0,
            ready: VecDeque::new(),
            changes: HashMap::new(),
            open: HashSet::new(),
            wrote: None,
            told: HashSet::new(),
            waiting: Waiting::default(),
            want_suggestion,
            over: false,
        }))
    }
}

fn described(tool: &Tool) -> Value {
    json!({ "type": "function", "name": tool.name, "description": tool.about, "inputSchema": serde_json::from_str::<Value>(tool.input).unwrap_or_default() })
}

/// The numbers of the program's requests that wait for the person or for one of the app's tools.
/// The second is whether it waits for the reply about a server's tool.
type Waiting = Arc<Mutex<HashMap<String, (Value, bool)>>>;

struct Talk {
    running: Option<Running>,
    input: Sender<String>,
    /// How the thread starts, and the text of the question, until it is asked.
    begin: Option<(Value, String)>,
    /// Whether the person is asked. Otherwise nothing is allowed.
    asks: bool,
    connectors: bool,
    /// The names of the servers for every model that it was given.
    shared: Vec<String>,
    /// The open calls of servers' tools.
    calls: HashMap<String, Value>,
    folder: PathBuf,
    sign_in: String,
    thread: String,
    /// Latest turn ID reported by Codex (`turn/started` or `turn/completed`) for `thread/sample`.
    last_turn_id: Option<String>,
    /// The number of the app's last request.
    asked: u64,
    ready: VecDeque<Delta>,
    /// What each open change would do.
    changes: HashMap<String, Value>,
    open: HashSet<String>,
    /// The message that wrote last, until a tool starts.
    wrote: Option<String>,
    /// The messages that came in pieces: each comes once more as a whole.
    told: HashSet<String>,
    waiting: Waiting,
    /// When true, keeps `running` open after `turn/completed` for `thread/sample`.
    want_suggestion: bool,
    over: bool,
}

impl Answer for Talk {
    fn next(&mut self) -> Result<Option<Delta>, ProviderError> {
        if let Some((begin, text)) = self.begin.take() {
            self.start(begin, &text)?;
        }
        loop {
            if let Some(piece) = self.ready.pop_front() {
                return Ok(Some(piece));
            }
            if self.over {
                return Ok(None);
            }
            self.read()?;
        }
    }

    fn stopper(&self) -> Option<Stopper> {
        Some(self.running.as_ref()?.stopper())
    }

    fn take_suggestion_waiter(&mut self) -> Option<Box<dyn crate::next_message::SuggestionWaiter>> {
        if !self.want_suggestion || !self.over || self.thread.is_empty() {
            return None;
        }
        let expected_turn_id = self.last_turn_id.clone()?;
        let running = self.running.take()?;
        let input = self.input.clone();
        let thread = self.thread.clone();
        let request_id = self.asked.saturating_add(1);
        Some(Box::new(CodexSuggestionWaiter {
            running,
            input,
            thread,
            expected_turn_id,
            request_id,
        }))
    }

    fn replier(&self) -> Option<Replier> {
        let (input, waiting) = (self.input.clone(), self.waiting.clone());
        Some(Replier::new(move |said| {
            let id = match &said {
                Said::Reply(ask, _) => ask.id.as_str(),
                Said::Result { id, .. } => id,
                Said::Tell(_) => return,
            };
            let waits = waiting.lock().unwrap_or_else(PoisonError::into_inner).remove(id);
            if let Some((number, of_server)) = waits {
                let result = match said {
                    // Only ever this one time: the program would remember the others.
                    Said::Reply(_, reply) if of_server => action(reply != Reply::Deny),
                    Said::Reply(_, reply) => decision(reply != Reply::Deny),
                    Said::Result { good, text, .. } => json!({ "contentItems": [{ "type": "inputText", "text": text }], "success": good }),
                    Said::Tell(_) => return,
                };
                // When the program has ended, the answer says so.
                let _ = input.send(answer(&number, result));
            }
        }))
    }
}

fn decision(allow: bool) -> Value {
    json!({ "decision": if allow { "accept" } else { "decline" } })
}

/// The same for a server's tool.
fn action(allow: bool) -> Value {
    if allow { json!({ "action": "accept", "content": {}, "_meta": null }) } else { json!({ "action": "decline", "content": null, "_meta": null }) }
}

fn answer(number: &Value, result: Value) -> String {
    format!("{}\n", json!({ "id": number, "result": result }))
}

impl Talk {
    fn start(&mut self, begin: Value, text: &str) -> Result<(), ProviderError> {
        let client = json!({ "name": "karya_code", "title": "Karya Code", "version": env!("CARGO_PKG_VERSION") });
        // The app's tools and the thread without a folder are experimental parts of the protocol.
        self.call("initialize", json!({ "clientInfo": client, "capabilities": { "experimentalApi": true, "requestAttestation": false } }))?;
        self.send(&json!({ "method": "initialized" }))?;
        let account = self.call("account/read", json!({ "refreshToken": false }))?;
        if account["account"].is_null() && account["requiresOpenaiAuth"] != false {
            return Err(self.signed_out());
        }
        let wanted = begin["approvalPolicy"].clone();
        let thread = self.call("thread/start", begin)?;
        // An older program does not know who decides and would let a model do it; a computer's administrator
        // may have set other limits. Nothing is asked then.
        if thread["approvalsReviewer"].is_null() {
            return Err(error(Problem::OldProgram, "no approvalsReviewer"));
        }
        let limits = &thread["sandbox"];
        if thread["approvalsReviewer"] != "user" || thread["approvalPolicy"] != wanted || limits["type"] != "readOnly" || limits["networkAccess"] == true {
            return Err(error(Problem::Rejected, "the program does not keep the limits of this app"));
        }
        self.thread = thread["thread"]["id"].as_str().ok_or_else(|| error(Problem::Broken, "no thread"))?.to_owned();
        let params = json!({ "threadId": self.thread, "input": [{ "type": "text", "text": text, "text_elements": [] }] });
        self.request("turn/start", params)
    }

    fn signed_out(&self) -> ProviderError {
        error(Problem::SignedOutHere, &self.sign_in)
    }

    fn send(&mut self, message: &Value) -> Result<(), ProviderError> {
        self.input.send(format!("{message}\n")).map_err(|_| self.ended())
    }

    fn request(&mut self, method: &str, params: Value) -> Result<(), ProviderError> {
        self.asked += 1;
        self.send(&json!({ "id": self.asked, "method": method, "params": params }))
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, ProviderError> {
        self.request(method, params)?;
        loop {
            if let Some(result) = self.read()? {
                return Ok(result);
            }
        }
    }

    fn ended(&mut self) -> ProviderError {
        let complaint = self.running.as_mut().map(Running::complaint).unwrap_or_default();
        error(Problem::Broken, if complaint.is_empty() { "the program ended without an answer".into() } else { complaint })
    }

    /// Reads one line; the result of the app's last request when it is that.
    fn read(&mut self) -> Result<Option<Value>, ProviderError> {
        let Some(running) = self.running.as_mut() else { return Err(self.ended()) };
        let line = running.line().map_err(|e| error(Problem::Broken, e.to_string()))?;
        let Some(line) = line else { return Err(self.ended()) };
        let Ok(mut said) = serde_json::from_str::<Value>(&line) else { return Ok(None) };
        let Some(method) = said["method"].as_str().map(str::to_owned) else {
            return match said["id"] == self.asked {
                false => Ok(None),
                true if said["error"].is_object() => Err(error(Problem::Rejected, said["error"]["message"].as_str().unwrap_or_default())),
                true => Ok(Some(said["result"].take())),
            };
        };
        let (number, params) = (said["id"].take(), said["params"].take());
        // Another thread would be a helper of the program. They are switched off, and nothing is done for one.
        let ours = !self.thread.is_empty() && params["threadId"] == self.thread;
        if !number.is_null() {
            self.asked_by_program(&method, &number, &params, ours);
        } else if ours {
            self.news(&method, &params)?;
        }
        Ok(None)
    }

    fn news(&mut self, method: &str, params: &Value) -> Result<(), ProviderError> {
        let item = &params["item"];
        let id = || item["id"].as_str().or(params["itemId"].as_str()).unwrap_or_default().to_owned();
        match method {
            "item/agentMessage/delta" => self.text(id(), params["delta"].as_str().unwrap_or_default()),
            "item/fileChange/patchUpdated" => {
                self.changes.insert(id(), params["changes"].clone());
            }
            "item/started" => self.started(id(), item),
            "item/completed" if item["type"] == "agentMessage" => {
                if !self.told.contains(&id()) {
                    self.text(id(), item["text"].as_str().unwrap_or_default());
                }
            }
            "item/completed" => {
                self.started(id(), item);
                self.completed(id(), item);
            }
            "serverRequest/resolved" => {
                let id = params["requestId"].to_string();
                if self.waiting.lock().unwrap_or_else(PoisonError::into_inner).remove(&id).is_some() {
                    self.ready.push_back(Delta::AskGone(id));
                }
            }
            "turn/started" => {
                if let Some(tid) = params["turn"]["id"].as_str() {
                    self.last_turn_id = Some(tid.to_owned());
                }
            }
            "turn/completed" => {
                if let Some(tid) = params["turn"]["id"].as_str() {
                    self.last_turn_id = Some(tid.to_owned());
                }
                match params["turn"]["status"].as_str() {
                    Some("completed") => self.over = true,
                    Some("failed") => return Err(self.problem(&params["turn"]["error"])),
                    other => return Err(error(Problem::Rejected, other.unwrap_or("no status"))),
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn text(&mut self, id: String, text: &str) {
        if text.is_empty() {
            return;
        }
        // Another message after the last one, with no tool between them, starts a new paragraph.
        if self.wrote.as_ref().is_some_and(|last| *last != id) {
            self.ready.push_back(Delta::Text("\n\n".into()));
        }
        self.told.insert(id.clone());
        self.wrote = Some(id);
        self.ready.push_back(Delta::Text(text.into()));
    }

    fn started(&mut self, id: String, item: &Value) {
        let (name, input) = match item["type"].as_str() {
            Some("commandExecution") => ("command".to_owned(), json!({ "command": item["command"], "cwd": item["cwd"] })),
            Some("fileChange") => {
                self.changes.insert(id.clone(), item["changes"].clone());
                ("edit".to_owned(), json!({ "changes": item["changes"] }))
            }
            Some("dynamicToolCall") => (item["tool"].as_str().unwrap_or("tool").to_owned(), item["arguments"].clone()),
            Some("mcpToolCall") => {
                self.calls.insert(id.clone(), json!([item["server"], item["tool"], item["arguments"]]));
                (format!("{} {}", item["server"].as_str().unwrap_or("?"), item["tool"].as_str().unwrap_or("?")), item["arguments"].clone())
            }
            Some("webSearch") => ("web_search".to_owned(), json!({ "query": item["query"] })),
            _ => return,
        };
        if self.open.insert(id.clone()) {
            self.wrote = None;
            self.ready.push_back(Delta::ToolStarted { id, name, input: input.to_string() });
        }
    }

    fn completed(&mut self, id: String, item: &Value) {
        if !self.open.remove(&id) {
            return;
        }
        self.changes.remove(&id);
        self.calls.remove(&id);
        let output = match item["type"].as_str() {
            Some("commandExecution") => item["aggregatedOutput"].as_str().unwrap_or_default().to_owned(),
            Some("dynamicToolCall") => item["contentItems"].as_array().into_iter().flatten().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n"),
            Some("mcpToolCall") => if item["error"].is_null() { &item["result"] } else { &item["error"] }.to_string(),
            _ => String::new(),
        };
        let good = !matches!(item["status"].as_str(), Some("failed" | "declined")) && item["success"] != false;
        self.ready.push_back(Delta::ToolEnded { id, good, output });
    }

    /// The program wants something of the app. Whatever is not known here is refused.
    fn asked_by_program(&mut self, method: &str, number: &Value, params: &Value, ours: bool) {
        let id = number.to_string();
        let call = params["itemId"].as_str().unwrap_or_default().to_owned();
        let piece = match method {
            "item/tool/call" if ours => {
                let name = params["tool"].as_str().unwrap_or_default().to_owned();
                Some(Delta::Uses(Use { id: id.clone(), name, input: params["arguments"].clone() }))
            }
            "item/commandExecution/requestApproval" if ours && self.asks => self.command(params).map(|(what, detail)| ask(id.clone(), call, AskKind::Command, &what, Vec::new(), &detail)),
            "item/fileChange/requestApproval" if ours && self.asks && params["grantRoot"].is_null() => {
                self.changes.get(&call).and_then(change).map(|(what, also, detail)| ask(id.clone(), call, AskKind::Change, &what, also, &detail))
            }
            "mcpServer/elicitation/request" if ours && (self.connectors || self.shared.iter().any(|s| params["serverName"] == s.as_str())) && params["_meta"]["codex_approval_kind"] == "mcp_tool_call" => self.of_server(id.clone(), params),
            _ => None,
        };
        if let Some(piece) = piece {
            self.waiting.lock().unwrap_or_else(PoisonError::into_inner).insert(id, (number.clone(), method == "mcpServer/elicitation/request"));
            self.ready.push_back(piece);
            return;
        }
        let refused = match method {
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => answer(number, decision(false)),
            "item/permissions/requestApproval" => answer(number, json!({ "permissions": {}, "scope": "turn" })),
            "mcpServer/elicitation/request" => answer(number, action(false)),
            _ => format!("{}\n", json!({ "id": number, "error": { "code": -32601, "message": "Method not found" } })),
        };
        let _ = self.input.send(refused);
    }

    /// The question about a server's tool. It names no call, so the open one that is the same is taken.
    fn of_server(&self, id: String, params: &Value) -> Option<Delta> {
        let (server, tool, input) = (&params["serverName"], &params["_meta"]["tool_name"], &params["_meta"]["tool_params"]);
        let what = format!("{}: {}", server.as_str()?, tool.as_str()?);
        let same = json!([server, tool, input]);
        let call = self.calls.iter().find(|(_, c)| **c == same).map(|(id, _)| id.clone()).unwrap_or_default();
        let Delta::Asks(asked) = ask(id, call, AskKind::Other, &what, Vec::new(), &input.to_string()) else { return None };
        Some(Delta::Asks(Ask { server: Some(ServerCall { server: server.as_str()?.into(), tool: tool.as_str()?.into(), input: input.clone() }), ..asked }))
    }

    /// A command as it will run, and where, unless that is the project's folder. None when it is something
    /// else that the program wants, such as writing into a program that already runs, or the network alone.
    fn command(&self, params: &Value) -> Option<(String, String)> {
        let command = params["command"].as_str().filter(|c| !c.trim().is_empty())?;
        if !matches!(params["kind"].as_str(), None | Some("command")) || !params["networkApprovalContext"].is_null() {
            return None;
        }
        let place = params["cwd"].as_str().filter(|c| Path::new(c) != self.folder).map(|c| format!("cwd: {c}"));
        Some((command.to_owned(), place.unwrap_or_default()))
    }

    fn problem(&self, said: &Value) -> ProviderError {
        let (why, detail) = (&said["codexErrorInfo"], said["message"].as_str().unwrap_or_default());
        // Some have the number of the provider's answer inside.
        let number = why.as_object().and_then(|o| o.values().next()).and_then(|v| v["httpStatusCode"].as_u64());
        let problem = match (why.as_str(), number) {
            (Some("unauthorized"), _) | (_, Some(401)) => return self.signed_out(),
            (Some("usageLimitExceeded" | "rateLimitExceeded" | "sessionBudgetExceeded"), _) | (_, Some(429)) => Problem::LimitReached,
            (Some(word), _) if word.ends_with("SpendLimitExceeded") => Problem::LimitReached,
            (Some("serverOverloaded" | "internalServerError"), _) => Problem::Unreachable,
            (None, _) if why.is_object() => Problem::Unreachable,
            _ => Problem::Rejected,
        };
        let scope = if problem == Problem::LimitReached { super::limit_scope_from_text(detail) } else { super::LimitScope::Provider };
        error(problem, detail).with_scope(scope)
    }
}

fn ask(id: String, call: String, kind: AskKind, what: &str, also: Vec<String>, detail: &str) -> Delta {
    Delta::Asks(Ask { id, call, kind, what: plainly(what), also: also.iter().map(|f| plainly(f)).collect(), detail: plainly(detail), files: false, server: None })
}

/// The first file, the others, and what happens to each. None when that is not known: nobody can allow it then.
fn change(changes: &Value) -> Option<(String, Vec<String>, String)> {
    let changes = changes.as_array().filter(|c| !c.is_empty())?;
    let (mut files, mut detail) = (Vec::new(), String::new());
    for one in changes {
        let (path, kind, diff) = (one["path"].as_str()?, &one["kind"], one["diff"].as_str()?);
        let moved = kind["move_path"].as_str();
        let (sign, note) = match kind["type"].as_str()? {
            "add" => ("+ ", String::new()),
            "delete" => ("- ", " (deleted)".to_owned()),
            "update" => ("", moved.map(|to| format!(" -> {to}")).unwrap_or_default()),
            _ => return None,
        };
        if changes.len() > 1 || !note.is_empty() {
            detail.push_str(&format!("{path}{note}\n"));
        }
        diff.lines().for_each(|l| detail.push_str(&format!("{sign}{l}\n")));
        files.push(path.to_owned());
        files.extend(moved.map(str::to_owned));
    }
    let what = files.remove(0);
    Some((what, files, detail))
}

struct CodexSuggestionWaiter {
    running: Running,
    input: Sender<String>,
    thread: String,
    expected_turn_id: String,
    request_id: u64,
}

impl crate::next_message::SuggestionWaiter for CodexSuggestionWaiter {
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
        let params = json!({
            "threadId": self.thread,
            "expectedTurnId": self.expected_turn_id,
            "prompt": crate::next_message::SUGGESTION_PROMPT,
            "effort": "low",
            "disableMcp": true,
            "stream": false,
        });
        let req = json!({ "id": self.request_id, "method": "thread/sample", "params": params });
        if self.input.send(format!("{req}\n")).is_err() {
            return None;
        }
        let stopper = Arc::new(self.running.stopper());
        let done = Arc::new(AtomicBool::new(false));
        let done_watch = Arc::clone(&done);
        let cancel_watch = Arc::clone(&cancel);
        let deadline = Instant::now() + timeout;
        let (stop_tx, stop_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let cancel_input = self.input.clone();
        let stop_watch = Arc::clone(&stopper);
        let req_id = self.request_id;
        std::thread::spawn(move || {
            let mut left = timeout;
            loop {
                if done_watch.load(Ordering::Acquire) {
                    return;
                }
                if cancel_watch.load(Ordering::Acquire) {
                    let cancel_msg = json!({ "id": req_id.saturating_add(1), "method": "thread/sample/cancel", "params": { "requestId": req_id } });
                    let _ = cancel_input.send(format!("{cancel_msg}\n"));
                    stop_watch.stop();
                    return;
                }
                match stop_rx.recv_timeout(std::time::Duration::from_millis(25).min(left)) {
                    Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        let now = Instant::now();
                        if now >= deadline || cancel_watch.load(Ordering::Acquire) {
                            let cancel_msg = json!({ "id": req_id.saturating_add(1), "method": "thread/sample/cancel", "params": { "requestId": req_id } });
                            let _ = cancel_input.send(format!("{cancel_msg}\n"));
                            stop_watch.stop();
                            return;
                        }
                        left = deadline.saturating_duration_since(now);
                    }
                }
            }
        });
        let mut out = None;
        while !cancel.load(Ordering::Acquire) && Instant::now() < deadline {
            let Ok(Some(line)) = self.running.line() else { break };
            let Ok(said) = serde_json::from_str::<Value>(&line) else { continue };
            if said["id"] == self.request_id {
                if !said["error"].is_object() {
                    out = crate::next_message::parse_codex_sample_response(&said["result"]);
                }
                break;
            }
        }
        if cancel.load(Ordering::Acquire) {
            let cancel_msg = json!({ "id": self.request_id.saturating_add(1), "method": "thread/sample/cancel", "params": { "requestId": self.request_id } });
            let _ = self.input.send(format!("{cancel_msg}\n"));
            out = None;
        }
        done.store(true, Ordering::Release);
        let _ = stop_tx.try_send(());
        stopper.stop();
        out
    }
}

#[cfg(all(test, unix))]
#[path = "codex_tests.rs"]
mod tests;
