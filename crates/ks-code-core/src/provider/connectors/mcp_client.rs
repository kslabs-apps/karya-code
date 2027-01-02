//! A server (MCP) that the app itself speaks to, for models that have no program of their own
//! (`specs/servers.md`, "For models by API"): JSON-RPC over its input and output, one message per line.
//!
//! What comes back is data for the model. No call may go out before the person said yes to [`Client::question`].

use std::process::Command;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, sync_channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::mcp::{self, Server};
use crate::provider::program::{Running, Shared, Stopper, stopper_of};
use crate::provider::{Ask, AskKind, ServerCall, plainly};

/// The versions of the protocol in which these few messages are the same. The first one is asked for.
const VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
/// The most tools of one server, and the longest that the model is told of one, in bytes.
const MOST_TOOLS: usize = 100;
const LONGEST_ABOUT: usize = 2_000;
const LONGEST_SCHEMA: usize = 20_000;
/// The longest result, in bytes: as with the app's own tools.
const LONGEST_RESULT: usize = 20_000;

/// How long is waited for each. The first start of a server may have to load it.
#[derive(Debug, Clone, Copy)]
struct Limits {
    start: Duration,
    list: Duration,
    call: Duration,
}

const LIMITS: Limits = Limits { start: Duration::from_secs(30), list: Duration::from_secs(15), call: Duration::from_secs(120) };

/// A tool as the server describes it.
#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    pub name: String,
    pub about: String,
    /// The JSON schema of what it is given.
    pub input: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failed {
    /// Its program is not on this computer, or does not start.
    NoProgram,
    /// It ended, or was stopped.
    Ended,
    /// It did not answer in time.
    Slow,
    /// What it says is no MCP that this app knows.
    Broken,
    /// It does not have this tool.
    NoTool,
    /// Its own words about an error. Data, as a result is.
    Said(String),
}

/// One running server. Dropping it ends the program and everything that this started.
pub struct Client {
    name: String,
    input: Sender<String>,
    lines: Receiver<String>,
    /// Ends the program when the client is dropped.
    _stopper: Stopper,
    limits: Limits,
    asked: u64,
    tools: Vec<Offer>,
}

impl Client {
    /// Starts it and says hello. Waits, so it is called away from the window's thread.
    /// A stopper of `place` ends it from elsewhere, also while it starts or is called.
    pub fn start_in(server: &Server, place: &Shared) -> Result<Client, Failed> {
        Client::with(server, place, LIMITS)
    }

    fn with(server: &Server, place: &Shared, limits: Limits) -> Result<Client, Failed> {
        let program = server.program().filter(|_| server.enabled).ok_or(Failed::NoProgram)?;
        let mut command = Command::new(&program);
        // The app's own variables may hold keys of something else.
        command.args(&server.args).current_dir(mcp::place()).env_clear();
        let named = mcp::USUAL.iter().copied().chain(server.pass_env.iter().map(String::as_str));
        command.envs(named.filter_map(|v| Some((v, std::env::var_os(v)?)))).env("PATH", mcp::path_for(&program));
        let mut running = Running::start_in(place, &mut command, String::new(), true).map_err(|_| Failed::NoProgram)?;
        let (input, stopper) = (running.input().ok_or(Failed::Ended)?, stopper_of(place));
        running.close_input();
        // One line waits at most: a server that floods the app waits too.
        let (heard, lines) = sync_channel(1);
        std::thread::spawn(move || {
            while let Ok(Some(line)) = running.line() {
                if heard.send(line).is_err() {
                    break;
                }
            }
        });
        let mut client = Client { name: server.shared_name(), input, lines, _stopper: stopper, limits, asked: 0, tools: Vec::new() };
        let about = json!({ "name": "karya-code", "title": "Karya Code", "version": env!("CARGO_PKG_VERSION") });
        let hello = client.request("initialize", json!({ "protocolVersion": VERSIONS[0], "capabilities": {}, "clientInfo": about }), limits.start)?;
        if !hello["protocolVersion"].as_str().is_some_and(|v| VERSIONS.contains(&v)) {
            return Err(Failed::Broken);
        }
        client.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))?;
        Ok(client)
    }

    /// The server's name as a model and the person see it.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Its tools. Those that a model could not be told of are left out.
    pub fn list(&mut self) -> Result<&[Offer], Failed> {
        let until = Instant::now() + self.limits.list;
        let (mut tools, mut next): (Vec<Offer>, _) = (Vec::new(), Value::Null);
        // A server that always has one more page ends with the number of tools or of pages.
        for _ in 0..MOST_TOOLS {
            let params = if next.is_null() { json!({}) } else { json!({ "cursor": next }) };
            let mut page = self.request("tools/list", params, until.saturating_duration_since(Instant::now()))?;
            let listed = page["tools"].as_array_mut().ok_or(Failed::Broken)?;
            for tool in listed.iter_mut().filter_map(offer) {
                if tools.len() < MOST_TOOLS && !tools.iter().any(|t| t.name == tool.name) {
                    tools.push(tool);
                }
            }
            next = page["nextCursor"].take();
            if !next.is_string() || tools.len() == MOST_TOOLS {
                break;
            }
        }
        self.tools = tools;
        Ok(&self.tools)
    }

    /// What the person is asked before each call, also with Bypass, which never answers for this kind.
    pub fn question(&self, id: &str, call: &str, tool: &str, input: &Value) -> Ask {
        Ask { id: id.into(), call: call.into(), kind: AskKind::Other, what: plainly(&format!("{}: {tool}", self.name)), also: Vec::new(), detail: plainly(&input.to_string()), files: false, server: Some(ServerCall { server: self.name.clone(), tool: tool.into(), input: input.clone() }) }
    }

    /// Calls one of the listed tools, after the person's yes. Whether it went well by the server's word, and its text.
    pub fn call(&mut self, tool: &str, input: &Value) -> Result<(bool, String), Failed> {
        if !self.tools.iter().any(|t| t.name == tool) {
            return Err(Failed::NoTool);
        }
        let input = if input.is_null() { json!({}) } else { input.clone() };
        let result = self.request("tools/call", json!({ "name": tool, "arguments": input }), self.limits.call)?;
        Ok((result["isError"] != true, text_of(&result)))
    }

    fn send(&self, message: &Value) -> Result<(), Failed> {
        self.input.send(format!("{message}\n")).map_err(|_| Failed::Ended)
    }

    fn request(&mut self, method: &str, params: Value, time: Duration) -> Result<Value, Failed> {
        self.asked += 1;
        let until = Instant::now() + time;
        self.send(&json!({ "jsonrpc": "2.0", "id": self.asked, "method": method, "params": params }))?;
        loop {
            let line = match self.lines.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(line) => line,
                Err(RecvTimeoutError::Disconnected) => return Err(Failed::Ended),
                Err(RecvTimeoutError::Timeout) => {
                    crate::offline_ledger::record_fault_configured(crate::offline_ledger::EventCode::ShellHelperTimeout);
                    let _ = self.send(&json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": self.asked, "reason": "too slow" } }));
                    return Err(Failed::Slow);
                }
            };
            // A server that never stops talking does not get more time by that.
            if Instant::now() > until {
                crate::offline_ledger::record_fault_configured(crate::offline_ledger::EventCode::ShellHelperTimeout);
                return Err(Failed::Slow);
            }
            // A line that is no message is a remark.
            let Ok(mut said) = serde_json::from_str::<Value>(&line) else { continue };
            if said["method"].is_string() {
                if !said["id"].is_null() {
                    self.send(&answer_to(&said))?;
                }
            } else if said["id"] == self.asked {
                if said["error"].is_object() {
                    return Err(Failed::Said(cut(said["error"]["message"].as_str().unwrap_or_default())));
                }
                return if said["result"].is_object() { Ok(said["result"].take()) } else { Err(Failed::Broken) };
            }
            // Anything else is the answer to something that took too long.
        }
    }
}

/// The server asks the app for something. It gets none: no files, no model, no question to the person.
fn answer_to(said: &Value) -> Value {
    match said["method"].as_str() {
        Some("ping") => json!({ "jsonrpc": "2.0", "id": said["id"], "result": {} }),
        _ => json!({ "jsonrpc": "2.0", "id": said["id"], "error": { "code": -32601, "message": "Method not found" } }),
    }
}

/// A tool with a name that every provider takes, and a schema that is one.
fn offer(tool: &mut Value) -> Option<Offer> {
    let name = tool["name"].as_str().filter(|n| (1..=64).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b)))?.to_owned();
    let about = shorter(tool["description"].as_str().unwrap_or_default(), LONGEST_ABOUT).to_owned();
    let input = tool["inputSchema"].take();
    (input.is_object() && input.to_string().len() <= LONGEST_SCHEMA).then_some(Offer { name, about, input })
}

/// The texts of a result; of anything else only that it was there.
/// HTML payloads are compacted to Markdown before entering model context (`Spec 81 §2.2`).
fn text_of(result: &Value) -> String {
    let part = |p: &Value| {
        let is_html_mime = p["resource"]["mimeType"]
            .as_str()
            .is_some_and(|m| {
                let lower = m.to_ascii_lowercase();
                lower.starts_with("text/html") || lower == "application/xhtml+xml"
            });
        match (p["type"].as_str(), p["text"].as_str().or(p["resource"]["text"].as_str())) {
            (_, Some(text)) if is_html_mime || crate::html_to_md::looks_like_html(text) => {
                crate::html_to_md::html_to_markdown(text).markdown
            }
            (_, Some(text)) => text.to_owned(),
            (kind, None) => format!("[{} is not shown]", plainly(shorter(kind.unwrap_or("something"), 40))),
        }
    };
    let texts: Vec<String> = result["content"].as_array().into_iter().flatten().map(part).collect();
    if texts.is_empty() && !result["structuredContent"].is_null() { cut(&result["structuredContent"].to_string()) } else { cut(&texts.join("\n")) }
}

fn shorter(text: &str, most: usize) -> &str {
    &text[..text.floor_char_boundary(most)]
}

fn cut(text: &str) -> String {
    let short = shorter(text, LONGEST_RESULT);
    if short.len() == text.len() { text.into() } else { format!("{short}\n[It is longer: {} of {} bytes are shown.]", short.len(), text.len()) }
}

#[cfg(all(test, unix))]
#[path = "mcp_client_tests.rs"]
mod tests;
