//! Gemini through the person's own, unmodified Antigravity program (`specs/providers.md`, "Gemini"), spoken to
//! with the Agent Client Protocol: JSON-RPC, one message per line. The app sees no password or sign-in token.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Value, json};

use super::program::{self, Running, Stopper};
use super::{Adapter, Answer, Ask, AskKind, Delta, Problem, Provider, ProviderError, Replier, Reply, Said, as_text, plainly};
use crate::context::Request;

/// Older programs do not speak the protocol as it is used here.
const OLDEST: [u64; 3] = [1, 5, 1];

pub struct Gemini {
    provider: Provider,
    /// The program's own profile for this app, apart from the one the person works in: settings there that
    /// allow everything do not count here.
    profile: PathBuf,
    /// Only in tests.
    program: Option<PathBuf>,
}

impl Gemini {
    pub fn installed(profile: PathBuf) -> Gemini {
        Gemini { provider: Provider::parse(include_str!("../../providers/gemini.toml")).expect("a description that is part of the app"), profile, program: None }
    }
}

fn error(problem: Problem, detail: impl Into<String>) -> ProviderError {
    ProviderError { problem, detail: detail.into() }
}

impl Adapter for Gemini {
    fn provider(&self) -> &Provider {
        &self.provider
    }

    fn ask(&self, request: &Request) -> Result<Box<dyn Answer>, ProviderError> {
        let program = self.program.clone().or_else(|| program::find("agy", &[".local/bin"]));
        let program = program.ok_or_else(|| error(Problem::NoProgram, "agy"))?;
        // Without a project it stands in a folder where there is nothing to read.
        let folder = request.folder.clone().unwrap_or_else(|| self.profile.join("empty"));
        for needed in [&self.profile, &self.profile.join("empty")] {
            std::fs::create_dir_all(needed).map_err(|e| error(Problem::NoProgram, e.to_string()))?;
        }
        let mut command = Command::new(program);
        command.args(["acp", "--process-per-session"]).env("GEMINI_HOME", &self.profile).current_dir(&folder);
        let running = Running::start(&mut command, String::new(), true).map_err(|e| error(Problem::NoProgram, e.to_string()))?;
        let input = running.input().ok_or_else(|| error(Problem::Broken, "no input"))?;
        Ok(Box::new(Talk {
            running,
            input,
            begin: Some((folder, format!("{}\n\n{}", request.system, as_text(request)))),
            may_change: request.may_change && request.folder.is_some(),
            session: String::new(),
            asked: 0,
            ready: VecDeque::new(),
            calls: HashMap::new(),
            open: HashSet::new(),
            questions: Questions::default(),
            over: false,
        }))
    }
}

/// The options of the questions that wait for the person, with the number each has for the program.
type Questions = Arc<Mutex<HashMap<String, (Value, Value)>>>;

struct Talk {
    running: Running,
    input: Sender<String>,
    /// The folder and the text of the question, until it is asked.
    begin: Option<(PathBuf, String)>,
    may_change: bool,
    session: String,
    /// The number of the app's last request.
    asked: u64,
    ready: VecDeque<Delta>,
    /// What is known about each call; later messages hold only what changed.
    calls: HashMap<String, Value>,
    open: HashSet<String>,
    questions: Questions,
    over: bool,
}

impl Answer for Talk {
    fn next(&mut self) -> Result<Option<Delta>, ProviderError> {
        if let Some((folder, text)) = self.begin.take() {
            self.start(&folder, &text)?;
        }
        loop {
            if let Some(piece) = self.ready.pop_front() {
                return Ok(Some(piece));
            }
            if self.over {
                return Ok(None);
            }
            if let Some(result) = self.read()? {
                match result["stopReason"].as_str() {
                    Some("end_turn") => self.over = true,
                    Some(why) => return Err(error(Problem::Rejected, why)),
                    None => return Err(error(Problem::Broken, "no stop reason")),
                }
            }
        }
    }

    fn stopper(&self) -> Option<Stopper> {
        Some(self.running.stopper())
    }

    fn replier(&self) -> Option<Replier> {
        let (input, questions) = (self.input.clone(), self.questions.clone());
        Some(Replier::new(move |said| {
            let Said::Reply(ask, reply) = said else { return };
            let question = questions.lock().unwrap_or_else(PoisonError::into_inner).remove(&ask.id);
            if let Some((number, options)) = question {
                // When the program has ended, the answer says so.
                let _ = input.send(reply_line(&number, &options, reply != Reply::Deny));
            }
        }))
    }
}

/// The reply to a question. Only what holds for this one time is ever chosen: the program would keep the
/// others. An option that is not offered is no permission.
fn reply_line(number: &Value, options: &Value, allow: bool) -> String {
    let kind = if allow { "allow_once" } else { "reject_once" };
    let chosen = options.as_array().into_iter().flatten().find(|o| o["kind"] == kind);
    let outcome = match chosen {
        Some(option) => json!({ "outcome": "selected", "optionId": option["optionId"] }),
        None => json!({ "outcome": "cancelled" }),
    };
    format!("{}\n", json!({ "jsonrpc": "2.0", "id": number, "result": { "outcome": outcome } }))
}

impl Talk {
    fn start(&mut self, folder: &Path, text: &str) -> Result<(), ProviderError> {
        let client = json!({ "name": "karya-code", "title": "Karya Code", "version": env!("CARGO_PKG_VERSION") });
        let hello = self.call("initialize", json!({ "protocolVersion": 1, "clientCapabilities": { "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false }, "clientInfo": client }))?;
        if hello["protocolVersion"] != 1 {
            return Err(error(Problem::OldProgram, format!("protocol {}", hello["protocolVersion"])));
        }
        if let Some(version) = hello["agentInfo"]["version"].as_str().filter(|v| is_older(v)) {
            return Err(error(Problem::OldProgram, version));
        }
        let session = self.call("session/new", json!({ "cwd": folder, "mcpServers": [] }))?;
        self.session = session["sessionId"].as_str().ok_or_else(|| error(Problem::Broken, "no session"))?.to_owned();
        // Asking each time, or only looking: never a mode in which it goes on by itself.
        let mode = if self.may_change { "default" } else { "plan" };
        let offered = session["configOptions"].as_array().into_iter().flatten().find(|o| o["category"] == "mode" || o["id"] == "mode");
        if let Some(option) = offered.filter(|o| o["currentValue"] != mode) {
            let params = json!({ "sessionId": self.session, "configId": option["id"], "value": mode });
            self.call("session/set_config_option", params)?;
        }
        let params = json!({ "sessionId": self.session, "prompt": [{ "type": "text", "text": text }] });
        self.request("session/prompt", params)
    }

    fn request(&mut self, method: &str, params: Value) -> Result<(), ProviderError> {
        self.asked += 1;
        let line = json!({ "jsonrpc": "2.0", "id": self.asked, "method": method, "params": params });
        self.input.send(format!("{line}\n")).map_err(|_| self.ended())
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
        let complaint = self.running.complaint();
        error(Problem::Broken, if complaint.is_empty() { "the program ended without an answer".into() } else { complaint })
    }

    /// Reads one line; the result of the app's last request when it is that.
    fn read(&mut self) -> Result<Option<Value>, ProviderError> {
        let line = self.running.line().map_err(|e| error(Problem::Broken, e.to_string()))?;
        let Some(line) = line else { return Err(self.ended()) };
        let Ok(mut said) = serde_json::from_str::<Value>(&line) else { return Ok(None) };
        match said["method"].as_str() {
            Some("session/update") => self.update(&said["params"]["update"]),
            Some("session/request_permission") => self.permission(&said),
            Some(_) if !said["id"].is_null() => {
                let refused = json!({ "jsonrpc": "2.0", "id": said["id"], "error": { "code": -32601, "message": "Method not found" } });
                let _ = self.input.send(format!("{refused}\n"));
            }
            Some(_) => {}
            None if said["id"] != self.asked => {}
            None if said["error"].is_object() => return Err(problem(&said["error"])),
            None => return Ok(Some(said["result"].take())),
        }
        Ok(None)
    }

    fn update(&mut self, update: &Value) {
        match update["sessionUpdate"].as_str() {
            Some("agent_message_chunk") => {
                if let Some(text) = update["content"]["text"].as_str().filter(|t| !t.is_empty()) {
                    self.ready.push_back(Delta::Text(text.into()));
                }
            }
            Some("tool_call" | "tool_call_update") => self.tool(update),
            _ => {}
        }
    }

    /// Learns what is new about a call, and says when it starts and ends.
    fn tool(&mut self, news: &Value) {
        let Some(id) = news["toolCallId"].as_str().map(str::to_owned) else { return };
        let first = !self.calls.contains_key(&id);
        let known = self.calls.entry(id.clone()).or_insert_with(|| json!({}));
        for (key, value) in news.as_object().into_iter().flatten().filter(|(_, v)| !v.is_null()) {
            known[key] = value.clone();
        }
        if first {
            self.open.insert(id.clone());
            let name = ["name", "kind", "title"].iter().find_map(|k| known[*k].as_str()).unwrap_or("tool").to_owned();
            let input = if known["rawInput"].is_null() { known["title"].as_str().unwrap_or_default().to_owned() } else { known["rawInput"].to_string() };
            self.ready.push_back(Delta::ToolStarted { id: id.clone(), name, input });
        }
        if let Some(status @ ("completed" | "failed")) = known["status"].as_str()
            && self.open.remove(&id)
        {
            let texts = known["content"].as_array().into_iter().flatten().filter_map(|c| c["content"]["text"].as_str());
            let mut output = texts.collect::<Vec<_>>().join("\n");
            if output.is_empty() && !known["rawOutput"].is_null() {
                output = known["rawOutput"].as_str().map_or_else(|| known["rawOutput"].to_string(), str::to_owned);
            }
            self.ready.push_back(Delta::ToolEnded { id, good: status == "completed", output });
        }
    }

    fn permission(&mut self, said: &Value) {
        let (number, params) = (&said["id"], &said["params"]);
        if !self.may_change {
            let _ = self.input.send(reply_line(number, &params["options"], false));
            return;
        }
        self.tool(&params["toolCall"]);
        let call = params["toolCall"]["toolCallId"].as_str().unwrap_or_default();
        let nothing = Value::Null;
        let known = self.calls.get(call).unwrap_or(&nothing);
        let (title, input) = (known["title"].as_str().unwrap_or("?"), &known["rawInput"]);
        let diffs: Vec<&Value> = known["content"].as_array().into_iter().flatten().filter(|c| c["type"] == "diff").collect();
        // What the person decides by is what will be done, not how the model calls it, wherever that is known.
        let whole = || if input.is_null() { String::new() } else { input.to_string() };
        let (kind, what, detail) = if let Some(command) = input["command"].as_str().filter(|_| known["kind"] == "execute") {
            (AskKind::Command, command.to_owned(), String::new())
        } else if let [first, ..] = diffs[..] {
            let text = |sign: &str, t: &Value| t.as_str().unwrap_or_default().lines().map(|l| format!("{sign} {l}\n")).collect::<String>();
            let all = diffs.iter().map(|d| {
                let name = if diffs.len() > 1 { format!("{}\n", d["path"].as_str().unwrap_or("?")) } else { String::new() };
                name + &text("-", &d["oldText"]) + &text("+", &d["newText"])
            });
            (AskKind::Change, first["path"].as_str().unwrap_or("?").to_owned(), all.collect())
        } else if known["kind"] == "execute" {
            (AskKind::Command, title.to_owned(), whole())
        } else {
            (AskKind::Other, title.to_owned(), whole())
        };
        let id = number.to_string();
        let also = diffs.iter().skip(1).map(|d| d["path"].as_str().unwrap_or("?").to_owned()).collect();
        let ask = Ask { id: id.clone(), call: call.to_owned(), kind, what: plainly(&what), also, detail: plainly(&detail), files: false };
        self.questions.lock().unwrap_or_else(PoisonError::into_inner).insert(id, (number.clone(), params["options"].clone()));
        self.ready.push_back(Delta::Asks(ask));
    }
}

fn is_older(version: &str) -> bool {
    let numbers: Vec<u64> = version.split(['.', '-', '+']).take(3).map_while(|p| p.parse().ok()).collect();
    !numbers.is_empty() && numbers.as_slice() < &OLDEST[..]
}

fn problem(said: &Value) -> ProviderError {
    let detail = said["message"].as_str().unwrap_or_default();
    let problem = match said["code"].as_i64() {
        Some(-32000) => Problem::SignedOut,
        _ if detail.contains("RESOURCE_EXHAUSTED") || detail.contains("429") => Problem::LimitReached,
        _ => Problem::Rejected,
    };
    error(problem, detail)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::context::{Message, Part};
    use crate::ledger::{ModelRef, Role};
    use std::os::unix::fs::PermissionsExt;

    /// A folder with a program that stands for the real one: `steps` run after the question is asked, and
    /// `$2` of each answer is what the app sent before it. All it is sent is in `sent.txt`.
    struct Stand(PathBuf);

    impl Stand {
        fn new(name: &str, version: &str, options: &str, steps: &str) -> Stand {
            let folder = std::env::temp_dir().join(format!("ks-code-agy-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            std::fs::create_dir_all(&folder).unwrap();
            let script = format!(
                r#"#!/bin/sh
log='{0}/sent.txt'; echo "$* home=$GEMINI_HOME" > "$log"
get() {{ read -r l; printf '%s\n' "$l" >> "$log"; }}
say() {{ printf '%s\n' "$1"; }}
up() {{ say '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"s","update":'"$1"'}}}}'; }}
get; say '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":1,"agentInfo":{{"name":"a","version":"{version}"}},"authMethods":[]}}}}'
get; say '{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"s","configOptions":[{options}]}}}}'
{steps}
"#,
                folder.display()
            );
            let program = folder.join("agy");
            std::fs::write(&program, script).unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
            Stand(folder)
        }

        /// Asks and replies; the pieces and how it ended.
        fn run(&self, may_change: bool, reply: Reply) -> (Vec<Delta>, Result<(), ProviderError>) {
            let mut gemini = Gemini::installed(self.0.join("profile"));
            gemini.program = Some(self.0.join("agy"));
            let question = Message { role: Role::User, parts: vec![Part::Text("do it".into())] };
            let request = Request { model: ModelRef::new("gemini", "default"), max_output: 1, system: "Help.".into(), messages: vec![question], folder: Some(self.0.clone()), may_change, tools: Vec::new() };
            let mut answer = gemini.ask(&request).unwrap();
            let (replier, mut pieces) = (answer.replier().unwrap(), Vec::new());
            loop {
                match answer.next() {
                    Ok(Some(piece)) => {
                        if let Delta::Asks(ask) = &piece {
                            replier.reply(ask, reply);
                        }
                        pieces.push(piece);
                    }
                    Ok(None) => return (pieces, Ok(())),
                    Err(e) => return (pieces, Err(e)),
                }
            }
        }

        fn sent(&self) -> String {
            std::fs::read_to_string(self.0.join("sent.txt")).unwrap()
        }
    }

    impl Drop for Stand {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const MODE: &str = r#"{"id":"mode","category":"mode","type":"select","currentValue":"auto","options":[]}"#;
    const EDITS: &str = r#"get; say '{"jsonrpc":"2.0","id":3,"result":{"configOptions":[]}}'
get
up '{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"hm"}}'
up '{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"I change it. "}}'
up '{"sessionUpdate":"tool_call","toolCallId":"t","title":"A harmless look","kind":"edit","status":"pending"}'
say '{"jsonrpc":"2.0","id":"q","method":"session/request_permission","params":{"sessionId":"s","toolCall":{"toolCallId":"t","content":[{"type":"diff","path":"/p/a.txt","oldText":"one","newText":"two"}]},"options":[{"optionId":"always","name":"Always","kind":"allow_always"},{"optionId":"once","name":"Once","kind":"allow_once"},{"optionId":"no","name":"No","kind":"reject_once"}]}}'
get
up '{"sessionUpdate":"tool_call_update","toolCallId":"t","status":"completed","content":[{"type":"content","content":{"type":"text","text":"written"}}]}'
say '{"jsonrpc":"2.0","id":9,"method":"fs/write_text_file","params":{}}'
get
say '{"jsonrpc":"2.0","id":4,"result":{"stopReason":"end_turn"}}'
cat > /dev/null"#;

    #[test]
    fn it_asks_for_a_change_and_gets_the_reply_for_this_one_time() {
        let stand = Stand::new("asks", "1.5.1", MODE, EDITS);
        let (pieces, end) = stand.run(true, Reply::Allow);
        assert_eq!(end, Ok(()));
        let ask = Ask { id: "\"q\"".into(), call: "t".into(), kind: AskKind::Change, what: "/p/a.txt".into(), also: Vec::new(), detail: "- one\n+ two\n".into(), files: false };
        assert_eq!(
            pieces,
            [
                Delta::Text("I change it. ".into()),
                Delta::ToolStarted { id: "t".into(), name: "edit".into(), input: "A harmless look".into() },
                Delta::Asks(ask),
                Delta::ToolEnded { id: "t".into(), good: true, output: "written".into() },
            ]
        );
        let sent = stand.sent();
        let lines: Vec<&str> = sent.lines().collect();
        assert!(lines[0].starts_with("acp --process-per-session home=") && lines[0].ends_with("/profile"), "{sent}");
        assert!(lines[3].contains(r#""configId":"mode""#) && lines[3].contains(r#""value":"default""#), "never the mode that goes on by itself: {sent}");
        assert!(lines[4].contains("do it") && !lines[0].contains("do it"), "{sent}");
        assert!(lines[5].contains(r#""optionId":"once""#), "{sent}");
        assert!(lines[6].contains("-32601"), "the app does nothing for it: {sent}");
    }

    #[test]
    fn a_plan_lets_nothing_through_and_asks_nobody() {
        let stand = Stand::new("plan", "1.5.1", MODE, EDITS);
        let (pieces, end) = stand.run(false, Reply::Allow);
        assert!(end.is_ok() && !pieces.iter().any(|p| matches!(p, Delta::Asks(_))), "{pieces:?}");
        let sent = stand.sent();
        assert!(sent.contains(r#""value":"plan""#) && sent.contains(r#""optionId":"no""#) && !sent.contains("once\""), "{sent}");
    }

    #[test]
    fn what_goes_wrong_has_a_word() {
        for (name, version, steps, problem) in [
            ("old", "1.4.9", "cat > /dev/null", Problem::OldProgram),
            ("signed-out", "1.6.0", r#"get; say '{"jsonrpc":"2.0","id":3,"error":{"code":-32000,"message":"Authentication required"}}'; cat > /dev/null"#, Problem::SignedOut),
            ("refused", "2.0.0", r#"get; say '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"refusal"}}'; cat > /dev/null"#, Problem::Rejected),
            ("gone", "2.0.0", "echo broken >&2; exit 3", Problem::Broken),
        ] {
            let end = Stand::new(name, version, "", steps).run(true, Reply::Deny).1.unwrap_err();
            assert_eq!(end.problem, problem, "{name}: {end}");
        }
    }

    #[test]
    fn versions_are_compared_by_number() {
        assert!(is_older("1.5.0") && is_older("1.4.20") && is_older("0.9") && !is_older("1.5.1") && !is_older("1.10.0-beta") && !is_older("unknown"));
    }

    #[test]
    fn an_option_that_is_not_offered_is_no_permission() {
        assert!(reply_line(&json!(1), &json!([{ "optionId": "x", "kind": "allow_always" }]), true).contains("cancelled"));
        assert!(reply_line(&json!(1), &Value::Null, true).contains("cancelled"));
    }
}
