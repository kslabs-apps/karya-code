//! A provider's description: a TOML file of plain facts. No address and no key is in it yet; a file
//! that has one is refused, like every field this code does not know.

use std::collections::HashSet;

use serde::Deserialize;

/// The format of the files this code reads.
const FORMAT: u32 = 1;
/// A window smaller than this cannot hold a question and an answer.
const SMALLEST_INPUT: u32 = 500;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provider {
    format: u32,
    pub id: String,
    pub name: String,
    /// Nothing that it is given leaves this computer. Without a word about it, it does.
    #[serde(default)]
    pub on_this_computer: bool,
    /// Where it is, when the person said so themselves.
    #[serde(skip)]
    pub address: Option<String>,
    pub models: Vec<Model>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Model {
    pub id: String,
    pub name: String,
    /// Everything the model can look at, its own answer included, in tokens.
    pub context_window: u32,
    /// The longest answer, in tokens.
    pub max_output: u32,
    /// Whether it can call tools. One that cannot gets earlier calls as text.
    pub tools: bool,
    /// What it is taken for when another model looks for a helper.
    #[serde(default)]
    pub tier: Tier,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Tier {
    Fast,
    #[default]
    Standard,
    /// The strongest and dearest of its provider.
    Deep,
}

impl Provider {
    pub fn parse(text: &str) -> Result<Provider, String> {
        let provider: Provider = toml::from_str(text).map_err(|e| e.to_string())?;
        provider.check()?;
        Ok(provider)
    }

    /// The models of an address that the person added.
    pub(super) fn added(id: &str, name: &str, on_this_computer: bool, address: &str, models: Vec<Model>) -> Provider {
        Provider { format: FORMAT, id: id.into(), name: name.into(), on_this_computer, address: Some(address.into()), models }
    }

    /// What the person agrees to when they let a project's work go there. An address belongs to it: the settings
    /// are a file, and a yes for one address is none for another.
    pub fn known_as(&self) -> String {
        self.address.as_ref().map_or_else(|| self.id.clone(), |address| format!("{} {address}", self.id))
    }

    /// True for user-added remote (non-loopback) pay-as-you-go API models (`own-*`).
    /// Built-in plan-backed providers (`claude`, `codex`, `gemini`) and local loopback models return `false`.
    pub fn is_paid_api(&self) -> bool {
        self.id.starts_with("own-") && !self.on_this_computer
    }

    fn check(&self) -> Result<(), String> {
        if self.format != FORMAT {
            return Err(format!("format {} is not known", self.format));
        }
        if !is_id(&self.id) || self.name.trim().is_empty() {
            return Err("a provider needs an id (a-z, 0-9, '-', '.') and a name".into());
        }
        if self.models.is_empty() {
            return Err(format!("{} has no model", self.id));
        }
        let mut seen = HashSet::new();
        for m in &self.models {
            if !is_id(&m.id) || m.name.trim().is_empty() || !seen.insert(&m.id) {
                return Err(format!("{}: the model {:?} needs its own id and a name", self.id, m.id));
            }
            if m.max_output == 0 || m.input_budget() < SMALLEST_INPUT {
                return Err(format!("{}: {} leaves no room for a question", self.id, m.id));
            }
        }
        Ok(())
    }
}

impl Model {
    /// How many tokens a request may have: the window without the answer and without a twentieth,
    /// because the app only estimates tokens.
    pub fn input_budget(&self) -> u32 {
        self.context_window.saturating_sub(self.max_output).saturating_sub(self.context_window / 20)
    }
}

fn is_id(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "-.".contains(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "format = 1\nid = \"a\"\nname = \"A\"\n[[models]]\nid = \"m-1.5\"\nname = \"M\"\ncontext_window = 10000\nmax_output = 1000\ntools = true\n";

    #[test]
    fn a_good_file_is_read() {
        let p = Provider::parse(GOOD).unwrap();
        assert_eq!((p.id.as_str(), p.models[0].input_budget()), ("a", 8500));
    }

    #[test]
    fn a_wrong_file_is_refused_with_a_reason() {
        for (from, to) in [
            ("format = 1", "format = 2"),
            ("id = \"a\"", "id = \"A b\""),
            ("name = \"A\"", "name = \" \""),
            ("id = \"m-1.5\"", "id = \"\""),
            ("context_window = 10000", "context_window = 1500"),
            ("context_window = 10000", "context_window = -1"),
            ("max_output = 1000", "max_output = 0"),
            ("max_output = 1000", "max_output = 4294967295"),
            ("tools = true", ""),
            // Where requests go and keys are not data a file may bring along.
            ("name = \"A\"", "name = \"A\"\nendpoint = \"https://example.invalid\""),
            ("tools = true", "tools = true\napi_key = \"x\""),
        ] {
            let text = GOOD.replacen(from, to, 1);
            assert_ne!(text, GOOD);
            assert!(Provider::parse(&text).is_err(), "{to}");
        }
        let twice = format!("{GOOD}{}", &GOOD[GOOD.find("[[models]]").unwrap()..]);
        assert!(Provider::parse(&twice).is_err());
        assert!(Provider::parse("format = 1\nid = \"a\"\nname = \"A\"\nmodels = []").is_err());
    }
}
