//! The app's own tools: what a model is told about them, and the few lines of MCP by which a provider's
//! program calls them over the pipe that the app already has to it (`specs/workers.md`). No port, no key
//! and no further program.

use serde_json::{Value, json};

/// What a model is told of a tool. Every request pays for these words, so there are few.
#[derive(Debug, PartialEq, Eq)]
pub struct Tool {
    pub name: &'static str,
    pub about: &'static str,
    /// The JSON schema of the arguments.
    pub input: &'static str,
}

/// A model calls one of them, and waits for the result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Use {
    /// Of the program's question, for the result.
    pub id: String,
    pub name: String,
    pub input: Value,
}

/// The name under which programs know the tools.
pub const SERVER: &str = "karya";

/// One message of the program to the tools.
pub(crate) enum Heard {
    /// The answer to it.
    Answer(Value),
    /// A tool is called: the answer comes later, from [`result`].
    Call { name: String, input: Value },
}

pub(crate) fn hear(message: &Value, tools: &[&Tool]) -> Heard {
    let answer = |result: Value| Heard::Answer(json!({ "jsonrpc": "2.0", "id": message.get("id").cloned().unwrap_or(json!(0)), "result": result }));
    match message["method"].as_str() {
        Some("initialize") => answer(json!({
            "protocolVersion": message["params"]["protocolVersion"],
            "capabilities": { "tools": {} },
            "serverInfo": { "name": SERVER, "version": env!("CARGO_PKG_VERSION") },
        })),
        Some("tools/list") => {
            let one = |t: &&Tool| json!({ "name": t.name, "description": t.about, "inputSchema": serde_json::from_str::<Value>(t.input).unwrap_or_default() });
            answer(json!({ "tools": tools.iter().map(one).collect::<Vec<_>>() }))
        }
        Some("tools/call") => Heard::Call { name: message["params"]["name"].as_str().unwrap_or_default().into(), input: message["params"]["arguments"].clone() },
        Some(other) if !other.starts_with("notifications/") && other != "ping" => {
            Heard::Answer(json!({ "jsonrpc": "2.0", "id": message["id"], "error": { "code": -32601, "message": "not known" } }))
        }
        _ => answer(json!({})),
    }
}

pub(crate) fn result(message: &Value, good: bool, text: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": message["id"], "result": { "content": [{ "type": "text", "text": text }], "isError": !good } })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tools_are_listed_and_called() {
        const TOOL: Tool = Tool { name: "a", about: "b", input: r#"{"type":"object"}"# };
        let Heard::Answer(a) = hear(&json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": { "protocolVersion": "2025-11-25" } }), &[]) else { panic!() };
        assert_eq!((&a["id"], &a["result"]["protocolVersion"]), (&json!(0), &json!("2025-11-25")));
        let Heard::Answer(a) = hear(&json!({ "id": 1, "method": "tools/list" }), &[&TOOL]) else { panic!() };
        assert_eq!(a["result"]["tools"], json!([{ "name": "a", "description": "b", "inputSchema": { "type": "object" } }]));
        let call = json!({ "id": 2, "method": "tools/call", "params": { "name": "a", "arguments": { "x": 1 } } });
        let Heard::Call { name, input } = hear(&call, &[&TOOL]) else { panic!() };
        assert_eq!((name.as_str(), input), ("a", json!({ "x": 1 })));
        assert_eq!(result(&call, false, "no")["result"], json!({ "content": [{ "type": "text", "text": "no" }], "isError": true }));
        let Heard::Answer(a) = hear(&json!({ "id": 3, "method": "resources/list" }), &[]) else { panic!() };
        assert!(a["error"].is_object());
    }
}
