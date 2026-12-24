//! The test provider: it answers by itself, always the same to the same request, and says what it was
//! given, so a test or a person can see what reached the model.
//!
//! The question may start with `/tool` (call a tool first), `/ask` (ask the person first, as
//! a provider's own program does), `/server` (ask for a tool of a person's own server), `/fail` (stop with an error in the
//! middle), `/write` (change a file), `/helpers`, `/helper-writes` or `/helper-deep` (start helpers),
//! `/lookup` (use the app's reading tools) or
//! `/long` (a long answer, to stop it by hand).

use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::path::PathBuf;
use std::time::Duration;

use super::{Adapter, Answer, Ask, AskKind, Delta, Problem, Provider, ProviderError, Replier, Reply, Said, ServerCall};
use crate::context::{Part, Request};
use crate::text::contains_devanagari;
use crate::tools::Use;

pub struct Fake {
    provider: Provider,
    /// How long each piece takes.
    pace: Duration,
}

impl Fake {
    pub fn new(pace: Duration) -> Fake {
        let provider = Provider::parse(include_str!("../../providers/fake.toml")).expect("the test provider's description is valid");
        Fake { provider, pace }
    }

    /// Says of itself that it is not on this computer.
    pub fn elsewhere() -> Fake {
        let mut fake = Fake::instant();
        fake.provider.on_this_computer = false;
        fake
    }

    pub fn instant() -> Fake {
        Fake::new(Duration::ZERO)
    }
}

impl Adapter for Fake {
    fn provider(&self) -> &Provider {
        &self.provider
    }

    fn takes_tools(&self) -> bool {
        true
    }

    fn ask(&self, request: &Request) -> Result<Box<dyn Answer>, ProviderError> {
        let last = request.messages.last().map(|m| m.parts.as_slice()).unwrap_or_default();
        let question = last.iter().rev().find_map(|p| if let Part::Text(t) = p { Some(t.trim()) } else { None }).unwrap_or("");
        let after_tool = matches!(last.last(), Some(Part::ToolResult { .. }));
        let (count, hindi) = (request.messages.len(), contains_devanagari(question));
        let mut pieces = VecDeque::new();
        let mut fails = false;
        let mut write = None;
        let uses: &[(&str, &str)] = match question {
            q if q.starts_with("/helpers") => &[
                ("spawn_worker", r#"{"title":"first","task":"look at one","tier":"fast"}"#),
                ("spawn_worker", r#"{"title":"second","task":"look at two","tier":"fast"}"#),
                ("wait_workers", "{}"),
            ],
            q if q.starts_with("/helper-writes") => &[
                ("spawn_worker", r#"{"title":"a file","task":"/write","tier":"fast","may_change":true}"#),
                ("wait_workers", r#"{"ids":["w1"]}"#),
                ("apply_worker", r#"{"id":"w1"}"#),
            ],
            q if q.starts_with("/helper-deep") => &[("spawn_worker", r#"{"title":"hard","task":"think hard","tier":"deep"}"#), ("wait_workers", "{}")],
            q if q.starts_with("/lookup") => &[
                ("add_note", r#"{"text":"The test port is 4711."}"#),
                ("read_notes", "{}"),
                ("search_chats", r#"{"words":"port"}"#),
                ("repo_map", "{}"),
            ],
            _ => &[],
        };
        if after_tool {
            words(&mut pieces, "The test tool has answered. This is the end of the test answer.");
        } else if question.starts_with("/tool") {
            words(&mut pieces, "I will call a test tool.");
            pieces.push_back(Delta::ToolCall { name: "test_tool".into(), input: "{\"path\": \"README.md\"}".into() });
        } else if question.starts_with("/ask") {
            words(&mut pieces, "I will run a test command.");
            if request.may_change {
                pieces.push_back(Delta::ToolStarted { id: "t1".into(), name: "Bash".into(), input: "{\"command\": \"cargo test\"}".into() });
                pieces.push_back(Delta::Asks(Ask { id: "a1".into(), call: "t1".into(), kind: AskKind::Command, what: "cargo test".into(), also: Vec::new(), detail: String::new(), files: false, server: None }));
            }
        } else if let Some(command) = question.strip_prefix("/run ") {
            words(&mut pieces, "I will run a command.");
            pieces.push_back(Delta::ToolStarted { id: "t1".into(), name: "Bash".into(), input: "{}".into() });
            pieces.push_back(Delta::Asks(Ask { id: "a1".into(), call: "t1".into(), kind: AskKind::Command, what: command.into(), also: Vec::new(), detail: String::new(), files: false, server: None }));
        } else if question.starts_with("/server") {
            words(&mut pieces, "I will look something up.");
            pieces.push_back(Delta::ToolStarted { id: "t1".into(), name: "x: look".into(), input: "{}".into() });
            pieces.push_back(Delta::Asks(Ask { id: "a1".into(), call: "t1".into(), kind: AskKind::Other, what: "x: look".into(), also: Vec::new(), detail: "{}".into(), files: false, server: Some(ServerCall { server: "shared-x".into(), tool: "look".into(), input: serde_json::json!({}) }) }));
        } else if !uses.is_empty() {
            words(&mut pieces, "I will ask for help.");
            for (n, (name, input)) in uses.iter().filter(|(name, _)| request.tools.iter().any(|t| t.name == *name)).enumerate() {
                let id = format!("t{n}");
                pieces.push_back(Delta::ToolStarted { id: id.clone(), name: (*name).into(), input: (*input).into() });
                pieces.push_back(Delta::Uses(Use { id, name: (*name).into(), input: serde_json::from_str(input).expect("written above") }));
            }
            words(&mut pieces, "The helpers have answered.");
        } else if question.starts_with("/write") {
            words(&mut pieces, "I will write a file.");
            if let (true, Some(folder)) = (request.may_change, &request.folder) {
                let file = folder.join("helper.txt");
                let what = file.to_string_lossy().into_owned();
                pieces.push_back(Delta::ToolStarted { id: "t1".into(), name: "Write".into(), input: "{}".into() });
                pieces.push_back(Delta::Asks(Ask { id: "a1".into(), call: "t1".into(), kind: AskKind::Change, what, also: Vec::new(), detail: "written by a helper\n".into(), files: false, server: None }));
                write = Some(file);
            }
        } else if question.starts_with("/uninvited") {
            // A server may ask for a tool that it was not offered.
            pieces.push_back(Delta::Uses(Use { id: "t0".into(), name: "spawn_worker".into(), input: serde_json::Value::Null }));
            words(&mut pieces, "It went on.");
        } else if question.starts_with("/long") {
            for n in 1..=200 {
                words(&mut pieces, &format!("Line {n} of a long test answer.\n"));
            }
        } else if question.starts_with("/fail") {
            words(&mut pieces, "This test answer stops in");
            fails = true;
        } else if hindi {
            words(&mut pieces, &format!("यह टेस्ट जवाब है। मुझे इस थ्रेड के {count} मैसेज मिले। आपका सवाल था:\n{question}"));
        } else {
            words(&mut pieces, &format!("This is a test answer. I was given {count} messages of this thread. You asked:\n{question}"));
        }
        let (send, replies) = channel();
        Ok(Box::new(FakeAnswer { pieces, fails, pace: self.pace, send: Some(send), replies, waits: None, write }))
    }
}

/// Cuts a text after each space or line end, as a model's answer arrives.
fn words(out: &mut VecDeque<Delta>, text: &str) {
    out.extend(text.split_inclusive([' ', '\n']).map(|w| Delta::Text(w.into())));
}

struct FakeAnswer {
    pieces: VecDeque<Delta>,
    fails: bool,
    pace: Duration,
    send: Option<Sender<(bool, String)>>,
    replies: Receiver<(bool, String)>,
    /// The call that the last piece was a question about.
    waits: Option<(String, bool)>,
    /// What is written when that is allowed.
    write: Option<PathBuf>,
}

impl Answer for FakeAnswer {
    fn next(&mut self) -> Result<Option<Delta>, ProviderError> {
        if !self.pace.is_zero() {
            std::thread::sleep(self.pace);
        }
        if let Some((id, asked)) = self.waits.take() {
            if !self.pieces.iter().any(|p| matches!(p, Delta::Asks(_) | Delta::Uses(_))) {
                self.send = None;
            }
            // Nobody replies any more when the turn was stopped.
            let (good, text) = self.replies.recv().unwrap_or_default();
            let said = match good {
                _ if !asked => text,
                true => "ok".into(),
                false => "not allowed".into(),
            };
            self.pieces.push_front(Delta::ToolEnded { id, good, output: said });
            match self.write.take().filter(|_| asked) {
                Some(file) if good => std::fs::write(file, "written by a helper\n").expect("the test folder can be written"),
                Some(_) => {}
                None if asked => words(&mut self.pieces, if good { "The test command ran." } else { "I went on without the test command." }),
                None => {}
            }
        }
        match self.pieces.pop_front() {
            None if self.fails => Err(ProviderError { problem: Problem::Unreachable, detail: "test failure".into(), reset_at: None, scope: super::LimitScope::Provider }),
            piece => {
                self.waits = match &piece {
                    Some(Delta::Asks(ask)) => Some((ask.call.clone(), true)),
                    Some(Delta::Uses(call)) => Some((call.id.clone(), false)),
                    _ => None,
                };
                Ok(piece)
            }
        }
    }

    fn replier(&self) -> Option<Replier> {
        let send = self.send.clone()?;
        Some(Replier::new(move |said| {
            let msg = match said {
                Said::Reply(_, reply) => (reply != Reply::Deny, String::new()),
                Said::Result { good, text, .. } => (good, text.into()),
                Said::Tell(_) => return,
            };
            let _ = send.send(msg);
        }))
    }
}
