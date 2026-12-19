//! Claude through the person's own, unmodified Claude Code program (`specs/providers.md`, "Claude"). The
//! app starts it, gives it the conversation and reads its answer. It never sees a password or a sign-in
//! token, and never signs in for the person.

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::process::Command;

use serde_json::{Value, json};

use super::program::{self, Running, Stopper};
use super::{Adapter, Answer, Delta, Problem, Provider, ProviderError};
use crate::context::{Part, Request};
use crate::ledger::Role;

/// What it may use in a project's folder: it reads, and changes and runs nothing.
const READING: &str = "Read,Glob,Grep";

pub struct Claude {
    provider: Provider,
    /// Only in tests; otherwise it is looked for at every question, since it can be installed meanwhile.
    program: Option<PathBuf>,
}

impl Claude {
    pub fn installed() -> Claude {
        Claude { provider: Provider::parse(include_str!("../../providers/claude.toml")).expect("a description that is part of the app"), program: None }
    }
}

fn error(problem: Problem, detail: impl Into<String>) -> ProviderError {
    ProviderError { problem, detail: detail.into() }
}

impl Adapter for Claude {
    fn provider(&self) -> &Provider {
        &self.provider
    }

    fn ask(&self, request: &Request) -> Result<Box<dyn Answer>, ProviderError> {
        let program = self.program.clone().or_else(|| program::find("claude", &[".local/bin", ".claude/local"]));
        let program = program.ok_or_else(|| error(Problem::NoProgram, "claude"))?;
        let mut command = Command::new(program);
        // Only the app's own words are arguments: others can read them. The conversation goes through the input.
        command.args(["--print", "--verbose", "--include-partial-messages", "--input-format", "stream-json", "--output-format", "stream-json"]);
        command.args(["--no-session-persistence", "--restricted", "--strict-mcp-config", "--permission-prompts", "none"]);
        command.args(["--model", &request.model.model, "--system-prompt", &request.system]);
        command.args(["--tools", if request.folder.is_some() { READING } else { "" }]);
        command.current_dir(request.folder.clone().unwrap_or_else(std::env::temp_dir));
        // Set when the app itself was started from Claude Code, which then refuses to start another one.
        command.env_remove("CLAUDECODE");
        let input = format!("{}\n", json!({ "type": "user", "message": { "role": "user", "content": [{ "type": "text", "text": as_text(request) }] } }));
        let running = Running::start(&mut command, input).map_err(|e| error(Problem::NoProgram, e.to_string()))?;
        Ok(Box::new(Reading { running, script: Script::default(), ready: VecDeque::new(), over: false }))
    }
}

/// The conversation as one text. The program takes only what a person says, so who said what is written down.
fn as_text(request: &Request) -> String {
    let text = |parts: &[Part]| {
        let part = |p: &Part| match p {
            Part::Text(t) => t.clone(),
            Part::ToolCall { name, input, .. } => format!("[Tool call: {name} {input}]"),
            Part::ToolResult { output, .. } => format!("[Tool result: {output}]"),
        };
        parts.iter().map(part).collect::<Vec<_>>().join("\n\n")
    };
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

struct Reading {
    running: Running,
    script: Script,
    ready: VecDeque<Delta>,
    over: bool,
}

impl Answer for Reading {
    fn next(&mut self) -> Result<Option<Delta>, ProviderError> {
        loop {
            if let Some(piece) = self.ready.pop_front() {
                return Ok(Some(piece));
            }
            if self.over {
                return Ok(None);
            }
            let line = self.running.line().map_err(|e| error(Problem::Broken, e.to_string()))?;
            let Some(line) = line else {
                let complaint = self.running.complaint();
                return Err(error(Problem::Broken, if complaint.is_empty() { "the program ended without an answer".into() } else { complaint }));
            };
            self.over = self.script.read(&line, &mut self.ready)?;
        }
    }

    fn stopper(&self) -> Option<Stopper> {
        Some(self.running.stopper())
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
                    return Err(problem(word, blocks().find_map(|b| b["text"].as_str()).unwrap_or(word)));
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
            Some("result") => {
                if said["is_error"].as_bool() == Some(true) {
                    let detail = said["result"].as_str().or_else(|| said["subtype"].as_str()).unwrap_or_default();
                    return Err(problem("", detail));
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

/// A tool's result is a text, or a list of blocks of which the texts count.
fn output(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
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
    use crate::context::Message;
    use crate::ledger::ModelRef;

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
    }

    fn request(messages: Vec<Message>) -> Request {
        Request { model: ModelRef::new("claude", "haiku"), max_output: 100, system: "Help.".into(), messages, folder: None }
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
    }
}
