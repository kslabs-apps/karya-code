//! Every text of the app, in English and Hindi (`lang/*.json` and ks-utility's shared texts, compiled in), and which of the two a
//! person gets.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::OnceLock;

use ks_code_core::provider::AskKind;
use ks_utility::lang::{COMMON_EN, COMMON_HI};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Language {
    English,
    Hindi,
}

/// What is chosen in Settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LanguageChoice {
    #[default]
    System,
    Fixed(Language),
}

impl LanguageChoice {
    pub const ALL: [LanguageChoice; 3] = [LanguageChoice::System, LanguageChoice::Fixed(Language::English), LanguageChoice::Fixed(Language::Hindi)];

    pub fn word(self) -> &'static str {
        match self {
            LanguageChoice::System => "system",
            LanguageChoice::Fixed(Language::English) => "en",
            LanguageChoice::Fixed(Language::Hindi) => "hi",
        }
    }

    pub fn parse(word: &str) -> LanguageChoice {
        Self::ALL.into_iter().find(|c| c.word() == word).unwrap_or_default()
    }

    pub fn language(self, system: Language) -> Language {
        match self {
            LanguageChoice::System => system,
            LanguageChoice::Fixed(language) => language,
        }
    }
}

type Table = HashMap<String, String>;

fn own(language: Language) -> &'static str {
    match language {
        Language::English => include_str!("../../../lang/en.json"),
        Language::Hindi => include_str!("../../../lang/hi.json"),
    }
}

fn table(language: Language) -> &'static Table {
    static ENGLISH: OnceLock<Table> = OnceLock::new();
    static HINDI: OnceLock<Table> = OnceLock::new();
    let (cell, shared) = match language {
        Language::English => (&ENGLISH, COMMON_EN),
        Language::Hindi => (&HINDI, COMMON_HI),
    };
    cell.get_or_init(|| {
        let mut table = parse(shared).expect("ks-utility checks its texts");
        table.extend(parse(own(language)).expect("the language files are checked by a test"));
        table
    })
}

impl Language {
    /// The text of a key. A key without a text is a mistake a test finds; the key itself is shown then.
    pub fn text(self, key: &str) -> Cow<'static, str> {
        table(self).get(key).map_or_else(|| Cow::Owned(key.to_owned()), |text| Cow::Borrowed(text.as_str()))
    }

    /// The same with one `{name}` filled in.
    pub fn text_with(self, key: &str, name: &str, value: &str) -> Cow<'static, str> {
        Cow::Owned(self.text(key).replace(&format!("{{{name}}}"), value))
    }

    /// Why there is no whole answer. `detail` is what the ledger has: a word, and the reason behind a colon.
    pub fn failure_text(self, detail: &str) -> Cow<'static, str> {
        let (word, why) = detail.split_once(':').unwrap_or((detail, ""));
        let key = format!("problem.{}", word.replace('-', "_"));
        let reason = self.text(&key);
        // A word of a newer version has no text here: what was written down is shown.
        let said = if reason.as_ref() == key { detail.into() } else { reason.replace("{command}", why.trim()).replace("{folder}", why.trim()) };
        Cow::Owned(format!("{} {said}", self.text("turn.failed")))
    }

    /// What the person is asked to decide.
    pub fn question_text(self, kind: AskKind) -> Cow<'static, str> {
        self.text(match kind {
            AskKind::Command => "ask.command",
            AskKind::Change => "ask.change",
            AskKind::Other => "ask.other",
            AskKind::Helper => "ask.helper",
            AskKind::TakeOver => "ask.take_over",
        })
    }

    /// The language of the system's settings; English unless its first language is Hindi.
    pub fn of_system() -> Language {
        from_system_answer(&ask_system().unwrap_or_default())
    }
}

/// The system's own answer about its languages, as text with language codes in order of preference.
fn ask_system() -> Option<String> {
    #[cfg(target_os = "macos")]
    let answers = [std::process::Command::new("/usr/bin/defaults").args(["read", "-g", "AppleLanguages"]).output()];
    #[cfg(windows)]
    let answers = {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let reg = std::path::PathBuf::from(std::env::var_os("SystemRoot")?).join(r"System32\reg.exe");
        // The person's choice first, then what Windows was installed with.
        [(r"HKCU\Control Panel\Desktop", "PreferredUILanguages"), (r"HKCU\Control Panel\Desktop\MuiCached", "MachinePreferredUILanguages")]
            .map(|(key, value)| std::process::Command::new(&reg).args(["query", key, "/v", value]).creation_flags(CREATE_NO_WINDOW).output())
    };
    #[cfg(not(any(target_os = "macos", windows)))]
    let answers: [std::io::Result<std::process::Output>; 0] = [];
    answers.into_iter().flatten().find(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// Reads the first language code (`hi-IN`, `"en-US"`) in the answer of `defaults` or `reg`.
fn from_system_answer(answer: &str) -> Language {
    // `reg` prints the key and the type before the value; the value is the last column.
    let list = answer.split("REG_MULTI_SZ").last().unwrap_or("");
    let code = list.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-')).find(|w| !w.is_empty()).unwrap_or("");
    if code.split('-').next().is_some_and(|l| l.eq_ignore_ascii_case("hi")) { Language::Hindi } else { Language::English }
}

/// Reads a language file: one JSON object. Forms for numbers, which are objects, are not used here.
fn parse(json: &str) -> Result<Table, String> {
    let all: HashMap<String, serde_json::Value> = serde_json::from_str(json).map_err(|e| e.to_string())?;
    Ok(all.into_iter().filter_map(|(key, text)| Some((key, text.as_str()?.to_owned()))).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn both() -> [(&'static Table, Language); 2] {
        [Language::English, Language::Hindi].map(|l| (table(l), l))
    }

    #[test]
    fn a_profile_without_a_sign_in_shows_the_command_whole() {
        for l in [Language::English, Language::Hindi] {
            let said = l.failure_text("signed-out-here: CODEX_HOME='/a: b' codex login");
            assert!(said.ends_with("\nCODEX_HOME='/a: b' codex login") && !said.contains('{'), "{said}");
        }
    }

    #[test]
    fn a_project_folder_that_is_gone_is_named_whole() {
        for l in [Language::English, Language::Hindi] {
            let said = l.failure_text("no-folder: /Users/a/old: project");
            assert!(said.ends_with(" /Users/a/old: project") && !said.contains('{') && !said.contains(l.text("problem.no_program").as_ref()), "{said}");
        }
        assert!(Language::English.failure_text("no-folder: /a").contains("The folder of this project is not there any more: /a"));
    }

    #[test]
    fn both_languages_have_the_same_keys_and_places() {
        let [(en, _), (hi, _)] = both();
        assert_eq!(en.keys().collect::<BTreeSet<_>>(), hi.keys().collect::<BTreeSet<_>>());
        let places = |t: &str| t.split('{').skip(1).map(|p| p.split('}').next().unwrap().to_owned()).collect::<BTreeSet<_>>();
        for (key, text) in en {
            assert!(!text.trim().is_empty() && !hi[key].trim().is_empty(), "{key}");
            assert_eq!(places(text), places(&hi[key]), "{key}");
        }
    }

    /// Every key the code asks for is there, and no text is left over. Keys made of two parts
    /// (`problem.` + a word) are checked by their beginning.
    #[test]
    fn the_code_and_the_files_agree() {
        // The texts are asked for in the window (`src`) and in the command (this crate).
        // Also in folders such as `src/settings_view`.
        let read_rs = |roots: &[&str]| {
            let mut out = String::new();
            let mut folders: Vec<std::path::PathBuf> = roots.iter().map(|f| format!("{}{f}", env!("CARGO_MANIFEST_DIR")).into()).collect();
            while let Some(folder) = folders.pop() {
                for file in std::fs::read_dir(folder).unwrap() {
                    let path = file.unwrap().path();
                    if path.is_dir() {
                        folders.push(path);
                        continue;
                    }
                    if path.extension().is_none_or(|e| e != "rs") {
                        continue;
                    }
                    let text = std::fs::read_to_string(path).unwrap();
                    let head = text.split("\n#[cfg(test)]\nmod ").next().unwrap();
                    let head = head.split("\n#[cfg(test)]\n#[path = ").next().unwrap();
                    out.push_str(head);
                }
            }
            out
        };
        let source = read_rs(&["/src", "/../../src"]);
        // Core modules reference translation keys as quoted strings without calling UI `.t()` / `.text()`.
        let core_source = read_rs(&["/../ks-code-core/src"]);
        let quoted: BTreeSet<&str> = source.split('"').chain(core_source.split('"')).collect();
        let begins = ["connectors.", "mode.", "helpers.", "logs.problem.", "models.field.", "models.wrong.", "problem.", "tool.", "turn.", "settings.language.", "settings.theme.", "trust."];
        for key in parse(own(Language::English)).unwrap().keys() {
            let part = key.strip_suffix(".title").or_else(|| key.strip_suffix(".text")).unwrap_or(key);
            assert!(quoted.contains(key.as_str()) || (part.starts_with("error.") && quoted.contains(part)) || begins.iter().any(|b| key.starts_with(b) && source.contains(&format!("\"{b}{{"))), "{key} is not used");
        }
        for call in [".t(\"", ".with(\"", ".text(\"", ".text_with(\""] {
            for part in source.split(call).skip(1) {
                let key = part.split('"').next().unwrap();
                assert!(table(Language::English).contains_key(key), "{key} has no text");
            }
        }
        // Also check conditional first-argument branches: `.t(if cond { "a" } else { "b" })`, etc.
        for call in [".t(if ", ".with(if ", ".text(if ", ".text_with(if "] {
            for part in source.split(call).skip(1) {
                let bytes = part.as_bytes();
                let mut i = 0usize;
                let mut brace_depth = 0usize;
                while i < bytes.len() {
                    match bytes[i] {
                        b'{' => {
                            brace_depth += 1;
                            i += 1;
                        }
                        b'}' => {
                            brace_depth = brace_depth.saturating_sub(1);
                            i += 1;
                        }
                        b',' | b')' if brace_depth == 0 => break,
                        b'"' if brace_depth > 0 => {
                            let start = i + 1;
                            i = start;
                            while i < bytes.len() {
                                if bytes[i] == b'\\' {
                                    i += 2;
                                    continue;
                                }
                                if bytes[i] == b'"' {
                                    break;
                                }
                                i += 1;
                            }
                            let key = &part[start..i];
                            assert!(table(Language::English).contains_key(key), "{key} has no text");
                            i += 1;
                        }
                        b'"' => {
                            i += 1;
                            while i < bytes.len() {
                                if bytes[i] == b'\\' {
                                    i += 2;
                                    continue;
                                }
                                if bytes[i] == b'"' {
                                    break;
                                }
                                i += 1;
                            }
                            i += 1;
                        }
                        _ => i += 1,
                    }
                }
            }
        }
    }

    #[test]
    fn only_plain_texts_are_taken_and_a_broken_file_is_an_error() {
        let t = parse("{\"a\": \"b\", \"n\": {\"one\": \"x\"}}").unwrap();
        assert_eq!((t["a"].as_ref(), t.len()), ("b", 1));
        assert!(parse("{\"a\": \"b\",}").is_err());
        // Every text of the app's own files is a plain one.
        for l in [Language::English, Language::Hindi] {
            assert!(serde_json::from_str::<HashMap<String, String>>(own(l)).is_ok());
        }
    }

    #[test]
    fn the_systems_language() {
        for (answer, language) in [
            ("(\n    \"hi-IN\",\n    \"en-IN\"\n)\n", Language::Hindi),
            ("(\n    \"en-IN\",\n    \"hi-IN\"\n)\n", Language::English),
            ("\r\nHKEY_CURRENT_USER\\Control Panel\\Desktop\r\n    PreferredUILanguages    REG_MULTI_SZ    hi-IN\\0en-US\r\n", Language::Hindi),
            ("\r\nHKEY_CURRENT_USER\\Control Panel\\Desktop\r\n    PreferredUILanguages    REG_MULTI_SZ    en-US\r\n", Language::English),
            ("(\n    hi\n)", Language::Hindi),
            ("(\n    \"hil-PH\"\n)", Language::English),
            ("", Language::English),
        ] {
            assert_eq!(from_system_answer(answer), language, "{answer}");
        }
    }

    #[test]
    fn choices_are_stored_as_words() {
        for c in LanguageChoice::ALL {
            assert_eq!(LanguageChoice::parse(c.word()), c);
        }
        assert_eq!(LanguageChoice::parse("fr"), LanguageChoice::System);
        assert_eq!(LanguageChoice::Fixed(Language::Hindi).language(Language::English), Language::Hindi);
        assert_eq!(LanguageChoice::System.language(Language::Hindi), Language::Hindi);
    }
}
