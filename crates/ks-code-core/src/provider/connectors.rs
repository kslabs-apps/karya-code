//! The servers (MCP) and connectors that the person set up in a provider's own program (`specs/providers.md`,
//! "Connectors"). They are off until the person turns them on, for each provider by itself.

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
