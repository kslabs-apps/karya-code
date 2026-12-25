//! What the next model is told about a call that was stopped.

use ks_code_core::context::{Part, compile};
use ks_code_core::ledger::{Body, CallId, Entry, MessageId, ModelRef, Role, ToolStatus};
use ks_code_core::provider::Model;

// issue: CD-007
#[test]
fn a_stopped_call_is_told_as_not_done() {
    let question = |text: &str| Body::Message { id: MessageId(String::new()), role: Role::User, text: text.into(), model: None };
    let call = |output: &str| Body::Tool { id: CallId(String::new()), name: "Edit".into(), input: "{}".into(), result: Some((ToolStatus::Failed, output.into())) };
    for (output, hint) in [("", true), ("no such file", false)] {
        let entries: Vec<Entry> = [question("change it"), call(output), question("again")].into_iter().zip(1..).map(|(body, seq)| Entry { seq, at_ms: 0, inherited: false, body }).collect();
        for tools in [true, false] {
            let model = Model { id: "m".into(), name: "M".into(), context_window: 32_000, max_output: 4_000, tools, sees: false, tier: Default::default() };
            let told = compile(&entries, &model, &ModelRef::new("p", "m"), "", None).unwrap().request;
            let parts = told.messages.iter().flat_map(|m| &m.parts);
            let said: String = parts.map(|p| match p { Part::Text(t) | Part::ToolResult { output: t, .. } => t.clone(), Part::ToolCall { .. } | Part::Image { .. } => String::new() }).collect();
            assert_eq!(said.contains("It is not done"), hint, "{said}");
            assert!(said.contains(output));
        }
    }
}
