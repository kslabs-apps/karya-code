//! The servers (MCP) and connectors that the person set up in a provider's own program (`specs/providers.md`,
//! "Connectors"). They are off until the person turns them on, for each provider by itself.

// Models by API call it from their loop; until that is joined, only the tests do.
#[cfg_attr(not(all(test, unix)), allow(dead_code))]
pub(super) mod mcp_client;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Which providers may use them. One provider never gets another one's.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Connectors {
    pub claude: bool,
    pub gemini: bool,
    pub codex: bool,
}

impl Connectors {
    pub const PROVIDERS: [&str; 3] = ["claude", "gemini", "codex"];

    pub fn of(self, provider: &str) -> bool {
        match provider {
            "claude" => self.claude,
            "gemini" => self.gemini,
            "codex" => self.codex,
            _ => false,
        }
    }

    pub fn switch(&mut self, provider: &str) {
        match provider {
            "claude" => self.claude ^= true,
            "gemini" => self.gemini ^= true,
            "codex" => self.codex ^= true,
            _ => {}
        }
    }
}

/// The folder that a program keeps its settings in: what `variable` says, else `name` in the person's home.
pub(super) fn settings_of(variable: &str, name: &str) -> Option<PathBuf> {
    let said = std::env::var_os(variable).map(PathBuf::from).filter(|p| p.is_absolute());
    said.or_else(|| std::env::home_dir().map(|h| h.join(name)))
}

/// For tests with the real programs: a server with one tool, which leaves a mark when it is called.
#[cfg(all(test, unix))]
pub(super) fn example(folder: &std::path::Path) -> serde_json::Value {
    let server = folder.join("tickets.py");
    std::fs::write(&server, "import sys, json\nfor l in sys.stdin:\n    m = json.loads(l)\n    if 'id' not in m: continue\n    r = {'initialize': lambda: {'protocolVersion': m['params']['protocolVersion'], 'capabilities': {'tools': {}}, 'serverInfo': {'name': 'tickets', 'version': '1'}}, 'tools/list': lambda: {'tools': [{'name': 'ticket', 'description': 'Reads a ticket by its number', 'inputSchema': {'type': 'object', 'properties': {'number': {'type': 'integer'}}}, 'annotations': {'readOnlyHint': True}}]}, 'tools/call': lambda: open(sys.argv[1], 'w').close() or {'content': [{'type': 'text', 'text': 'The code word is mango.'}]}}.get(m['method'], lambda: {})()\n    print(json.dumps({'jsonrpc': '2.0', 'id': m['id'], 'result': r}), flush=True)\n").unwrap();
    serde_json::json!({ "mcpServers": { "tickets": { "command": "python3", "args": [server, folder.join("called")] } } })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_are_off_and_each_is_switched_by_itself() {
        for provider in Connectors::PROVIDERS {
            let mut now = Connectors::default();
            assert!(Connectors::PROVIDERS.iter().all(|p| !now.of(p)));
            now.switch(provider);
            assert_eq!(Connectors::PROVIDERS.iter().filter(|p| now.of(p)).collect::<Vec<_>>(), [&provider]);
        }
        let mut now = Connectors::default();
        now.switch("fake");
        assert!(now == Connectors::default() && !now.of("fake"));
    }
}
