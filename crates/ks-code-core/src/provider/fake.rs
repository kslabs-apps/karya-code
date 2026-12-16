//! The test provider: it answers by itself, always the same to the same request, and says what it was
//! given, so a test or a person can see what reached the model.
//!
//! The question may start with `/tool` (call a tool first), `/fail` (stop with an error in the
//! middle) or `/long` (a long answer, to stop it by hand).

use std::collections::VecDeque;
use std::time::Duration;

use super::{Adapter, Answer, Delta, Problem, Provider, ProviderError};
use crate::context::{Part, Request};
use crate::text::contains_devanagari;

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

    pub fn instant() -> Fake {
        Fake::new(Duration::ZERO)
    }
}

impl Adapter for Fake {
    fn provider(&self) -> &Provider {
        &self.provider
    }

    fn ask(&self, request: &Request) -> Result<Box<dyn Answer>, ProviderError> {
        let last = request.messages.last().map(|m| m.parts.as_slice()).unwrap_or_default();
        let question = last.iter().rev().find_map(|p| if let Part::Text(t) = p { Some(t.trim()) } else { None }).unwrap_or("");
        let after_tool = matches!(last.last(), Some(Part::ToolResult { .. }));
        let (count, hindi) = (request.messages.len(), contains_devanagari(question));
        let mut pieces = VecDeque::new();
        let mut fails = false;
        if after_tool {
            words(&mut pieces, "The test tool has answered. This is the end of the test answer.");
        } else if question.starts_with("/tool") {
            words(&mut pieces, "I will call a test tool.");
            pieces.push_back(Delta::ToolCall { name: "test_tool".into(), input: "{\"path\": \"README.md\"}".into() });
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
        Ok(Box::new(FakeAnswer { pieces, fails, pace: self.pace }))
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
}

impl Answer for FakeAnswer {
    fn next(&mut self) -> Result<Option<Delta>, ProviderError> {
        if !self.pace.is_zero() {
            std::thread::sleep(self.pace);
        }
        match self.pieces.pop_front() {
            None if self.fails => Err(ProviderError { problem: Problem::Unreachable, detail: "test failure".into() }),
            piece => Ok(piece),
        }
    }
}
