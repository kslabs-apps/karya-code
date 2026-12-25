//! What the app remembers besides the ledger: language, theme, the last model and thread, and where
//! the window was. One TOML file, written whole; and the folder it and the ledger are in.

use std::io;
use std::path::{Path, PathBuf};

use ks_code_core::fallback::{self, FallbackConfigError, FallbackEntry};
use ks_code_core::ledger::ModelRef;
use ks_code_core::memory;
use ks_code_core::provider::{Connectors, Source};
use ks_code_core::workers::{AT_ONCE, Helpers, USUAL};
use ks_utility::atomic::write_atomic;
use ks_utility::theme::ThemeMode;
use serde::{Deserialize, Serialize};

use crate::logs::Extension;
use crate::place::Place;
use crate::strings::LanguageChoice;
use crate::updates::Memory;
use crate::voice::Voice;

/// The DEV variant has its own name and folder, so it never touches the threads of the released app.
pub const APP_ID: &str = if cfg!(feature = "dev") { "com.ks.code.dev" } else { "com.ks.code" };
pub const APP_NAME: &str = if cfg!(feature = "dev") { "Karya Code DEV" } else { "Karya Code" };

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct File {
    language: String,
    theme: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    thread: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<ModelRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    window: Option<Place>,
    updates: Memory,
    no_helpers: bool,
    max_helpers: usize,
    helpers_unasked: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    helper_model: Option<ModelRef>,
    logs: Extension,
    voice: Voice,
    #[serde(skip_serializing_if = "ConnectedSwitch::is_off")]
    connected: ConnectedSwitch,
    #[serde(default, skip_serializing_if = "CodeSweepSettings::is_default")]
    codesweep: CodeSweepSettings,
    connectors: Connectors,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    own: Vec<Source>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pinned: Vec<String>,
    /// Ordered opt-in list of fallback models tried automatically on `LimitReached` (empty = off).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    fallback: Vec<FallbackEntry>,
    journal_off: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    journal_mirror_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    journal_mirror_folder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    journal_mirror_remote: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    journal_mirror_pending_push: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    notices_off: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    suggest_next_message: bool,
    #[serde(default, skip_serializing_if = "AgniTerminalChoice::is_unset")]
    agni_terminal_choice: AgniTerminalChoice,
}

/// Remembered answer to the Agni Forge terminal prompt (`Spec 30 §6`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgniTerminalChoice {
    #[default]
    Unset,
    UseDefault,
    InstallRequested,
}

impl AgniTerminalChoice {
    fn is_unset(&self) -> bool {
        matches!(self, AgniTerminalChoice::Unset)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Settings {
    pub language: LanguageChoice,
    pub theme: ThemeMode,
    pub thread: Option<String>,
    pub model: Option<ModelRef>,
    pub window: Option<Place>,
    pub updates: Memory,
    /// Models may not give tasks to other models.
    pub no_helpers: bool,
    /// What the person chose; see [`Settings::at_once`].
    pub max_helpers: usize,
    /// The strongest models start as helpers without asking the person.
    pub helpers_unasked: bool,
    /// Optional fixed model for every helper, overriding tier/provider selection.
    pub helper_model: Option<ModelRef>,
    /// The log helper.
    pub logs: Extension,
    /// Dictation.
    pub voice: Voice,
    /// Connected Computers (`specs/connected-computers.md`): off until the person turns it on.
    pub connected: ConnectedSwitch,
    /// Karya CodeSweep (`specs/karya-codesweep.md`): on at once after install, with both check and format on.
    pub codesweep: CodeSweepSettings,
    /// The person's own servers and connectors, for each provider.
    pub connectors: Connectors,
    /// Models that the person added.
    pub own: Vec<Source>,
    /// The ids of the notes that every model is told at the start (`specs/context.md`, "Memory").
    pub pinned: Vec<String>,
    /// Ordered opt-in list of fallback models tried automatically on `LimitReached` (empty = off).
    pub fallback: Vec<FallbackEntry>,
    /// When true, the local problem journal does not record new entries.
    pub journal_off: bool,
    /// When true, saved journal entries are also written to `journal_mirror_folder` and pushed
    /// only after checking `journal_mirror_remote` and HTTP 404 without sign-in (`Spec 34 §8`).
    pub journal_mirror_enabled: bool,
    /// Private repository folder chosen by the owner (e.g. `<ks-labs-private>/journals`).
    pub journal_mirror_folder: Option<String>,
    /// Origin remote URL explicitly confirmed by the owner before pushing.
    pub journal_mirror_remote: Option<String>,
    /// True when the last mirrored entry was committed locally but could not be pushed.
    pub journal_mirror_pending_push: bool,
    /// When true, unfocused-window system notices ("Karya Code needs you") are disabled.
    pub notices_off: bool,
    /// When true, Karya suggests the next message in grey after an answer (`Spec 31`, D109). OFF by default.
    pub suggest_next_message: bool,
    /// Remembered choice for the Agni Forge pop-up (`Spec 30 §6`).
    pub agni_terminal_choice: AgniTerminalChoice,
}

/// The one word of Connected Computers in `settings.toml`, which the app reads anyway. Whether its program is
/// installed is decided by the program on the disk.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnectedSwitch {
    pub on: bool,
}

impl ConnectedSwitch {
    fn is_off(&self) -> bool {
        !self.on
    }
}

/// Settings for the optional Karya CodeSweep extension (`specs/karya-codesweep.md`).
/// Installed state is determined by `<data>/extensions/karya-codesweep` on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CodeSweepSettings {
    pub on: bool,
    pub check: bool,
    pub format: bool,
}

impl Default for CodeSweepSettings {
    fn default() -> Self {
        CodeSweepSettings { on: true, check: true, format: true }
    }
}

impl CodeSweepSettings {
    fn is_default(&self) -> bool {
        *self == CodeSweepSettings::default()
    }
}

impl Settings {
    /// Reads the file. Without one, the starting values; one that cannot be read is put aside under
    /// another name, so nothing a person wrote in it is lost.
    pub fn load(path: &Path) -> Settings {
        let Ok(text) = std::fs::read_to_string(path) else { return Settings::default() };
        match toml::from_str::<File>(&text) {
            Ok(f) => Settings {
                language: LanguageChoice::parse(&f.language),
                theme: ThemeMode::parse(Some(&f.theme)),
                thread: f.thread,
                model: f.model,
                window: f.window,
                updates: f.updates,
                no_helpers: f.no_helpers,
                max_helpers: f.max_helpers,
                helpers_unasked: f.helpers_unasked,
                helper_model: f.helper_model,
                logs: f.logs,
                voice: f.voice,
                connected: f.connected,
                codesweep: f.codesweep,
                connectors: f.connectors,
                own: f.own,
                pinned: f.pinned,
                fallback: f.fallback,
                journal_off: f.journal_off,
                journal_mirror_enabled: f.journal_mirror_enabled,
                journal_mirror_folder: f.journal_mirror_folder,
                journal_mirror_remote: f.journal_mirror_remote,
                journal_mirror_pending_push: f.journal_mirror_pending_push,
                notices_off: f.notices_off,
                suggest_next_message: f.suggest_next_message,
                agni_terminal_choice: f.agni_terminal_choice,
            },
            Err(_) => {
                let _ = std::fs::rename(path, path.with_file_name("settings-unreadable.toml"));
                Settings::default()
            }
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        self.validate_fallback().map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
        let file = File {
            language: self.language.word().into(),
            theme: self.theme.stored_value().into(),
            thread: self.thread.clone(),
            model: self.model.clone(),
            window: self.window.clone(),
            updates: self.updates.clone(),
            no_helpers: self.no_helpers,
            max_helpers: self.max_helpers,
            helpers_unasked: self.helpers_unasked,
            helper_model: self.helper_model.clone(),
            logs: self.logs,
            voice: self.voice,
            connected: self.connected,
            codesweep: self.codesweep,
            connectors: self.connectors,
            own: self.own.clone(),
            pinned: self.pinned.clone(),
            fallback: self.fallback.clone(),
            journal_off: self.journal_off,
            journal_mirror_enabled: self.journal_mirror_enabled,
            journal_mirror_folder: self.journal_mirror_folder.clone(),
            journal_mirror_remote: self.journal_mirror_remote.clone(),
            journal_mirror_pending_push: self.journal_mirror_pending_push,
            notices_off: self.notices_off,
            suggest_next_message: self.suggest_next_message,
            agni_terminal_choice: self.agni_terminal_choice,
        };
        let text = toml::to_string(&file).map_err(io::Error::other)?;
        write_atomic(path, text.as_bytes())
    }

    /// True when `model` belongs to a user-added remote (non-loopback) pay-as-you-go API.
    pub fn is_paid_api(&self, model: &ModelRef) -> bool {
        self.own.iter().any(|s| s.id == model.provider && s.is_paid_api())
    }

    /// Checks that every fallback entry is valid (notably, paid-by-use API models require a token limit).
    pub fn validate_fallback(&self) -> Result<(), FallbackConfigError> {
        fallback::validate_list(&self.fallback, |m| self.is_paid_api(m))
    }
}

impl Settings {
    /// What models may do with helpers, for an app with this data folder.
    pub fn helpers(&self, data: &Path) -> Option<Helpers> {
        (!self.no_helpers).then(|| Helpers { folder: data.join("helpers"), ask_first: !self.helpers_unasked, at_once: self.at_once(), helper_model: self.helper_model.clone() })
    }

    /// What models are told at the start of a turn, for an app with this data folder.
    pub fn memory(&self, data: &Path) -> memory::Memory {
        memory::Memory { profile: Some(data.join(memory::PROFILE)), pinned: self.pinned.clone() }
    }

    /// How many helpers may run at the same time. A number that is no choice counts as none.
    pub fn at_once(&self) -> usize {
        if AT_ONCE.contains(&self.max_helpers) { self.max_helpers } else { USUAL }
    }
}

/// The folder of the app's data, made when it is not there. Only this user can open it (macOS).
pub fn data_folder() -> io::Result<PathBuf> {
    if cfg!(feature = "dev")
        && let Some(dir) = std::env::var_os("KS_CODE_DATA_DIR")
    {
        let folder = PathBuf::from(dir);
        if !folder.is_absolute() {
            return Err(io::Error::other("KS_CODE_DATA_DIR must be an absolute path"));
        }
        make_private(&folder)?;
        return Ok(folder);
    }
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|h| Path::new(&h).join("Library/Application Support"))
    } else {
        std::env::var_os("HOME").map(|h| Path::new(&h).join(".local/share"))
    };
    let folder = base.filter(|b| b.is_absolute()).ok_or_else(|| io::Error::other("no home folder"))?.join(APP_ID);
    make_private(&folder)?;
    Ok(folder)
}

fn make_private(folder: &Path) -> io::Result<()> {
    let mut make = std::fs::DirBuilder::new();
    make.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
    make.create(folder)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::place::Shape;
    use crate::strings::Language;

    #[test]
    fn settings_read_back_and_a_broken_file_is_kept_aside() {
        let dir = std::env::temp_dir().join(format!("ks-code-settings-{}", std::process::id()));
        make_private(&dir).unwrap();
        let path = dir.join("settings.toml");
        assert_eq!(Settings::load(&path), Settings::default());
        let s = Settings {
            language: LanguageChoice::Fixed(Language::Hindi),
            theme: ThemeMode::Dark,
            thread: Some("t".into()),
            model: Some(ModelRef::new("a", "b")),
            window: Some(Place { display: Some("d".into()), x: 1.5, y: -20.0, width: 900.0, height: 600.0, shape: Shape::Maximized }),
            updates: toml::from_str("automatic = true\nlast_success = 5").unwrap(),
            no_helpers: true,
            max_helpers: 12,
            helpers_unasked: true,
            helper_model: Some(ModelRef::new("own-1", "model")),
            logs: Extension::Off,
            voice: Voice { installed: true, language: ks_code_voice_wire::protocol::Language::Hinglish, model: ks_code_voice_wire::model::Model::Small, ..Default::default() },
            connected: ConnectedSwitch { on: true },
            codesweep: CodeSweepSettings::default(),
            connectors: Connectors { gemini: true, ..Default::default() },
            own: vec![Source::new("own-1", ks_code_core::provider::Kind::Anthropic, "https://api.example.org/v1", "some-model", "32000", true).unwrap()],
            pinned: vec!["n1".into()],
            fallback: vec![FallbackEntry::new(ModelRef::new("own-1", "model"), Some(25_000))],
            journal_off: true,
            journal_mirror_enabled: true,
            journal_mirror_folder: Some("/tmp/journals".into()),
            journal_mirror_remote: Some("https://github.com/example/private.git".into()),
            journal_mirror_pending_push: true,
            notices_off: true,
            suggest_next_message: true,
            agni_terminal_choice: AgniTerminalChoice::UseDefault,
        };
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path), s);
        assert_eq!(s.memory(&dir), memory::Memory { profile: Some(dir.join("profile.md")), pinned: vec!["n1".into()] });
        std::fs::write(&path, "theme = \"dark\"\nfuture = 1\n").unwrap();
        assert_eq!(Settings::load(&path).theme, ThemeMode::Dark, "a field of a newer app does no harm");
        assert_eq!(Settings::load(&path).connectors, Connectors::default(), "off until the person turns them on");
        assert!(!Settings::load(&path).voice.is_on(), "not there until the person installs it");
        assert!(!Settings::load(&path).connected.on, "Connected Computers is off until the person turns it on");
        Settings::default().save(&path).unwrap();
        assert!(!std::fs::read_to_string(&path).unwrap().contains("connected"), "nothing is written of it while it is off");
        std::fs::write(&path, "[connectors]\nclaude = true\n").unwrap();
        assert_eq!(Settings::load(&path).connectors, Connectors { claude: true, ..Default::default() });
        for (said, counts) in [("", 5), ("max_helpers = 3", 3), ("max_helpers = 12", 12), ("max_helpers = 500", 5)] {
            std::fs::write(&path, said).unwrap();
            assert_eq!(Settings::load(&path).helpers(&dir).unwrap().at_once, counts, "{said}");
        }
        std::fs::write(&path, "theme = ").unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
        assert_eq!(std::fs::read_to_string(dir.join("settings-unreadable.toml")).unwrap(), "theme = ");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_dev_variant_has_its_own_folder() {
        assert_eq!(APP_ID.ends_with(".dev"), cfg!(feature = "dev"));
        assert_eq!(APP_NAME.ends_with(" DEV"), cfg!(feature = "dev"));
    }

    #[test]
    fn saving_uncapped_paid_fallback_entry_is_refused() {
        let dir = std::env::temp_dir().join(format!("ks-code-settings-fb-{}", std::process::id()));
        make_private(&dir).unwrap();
        let path = dir.join("settings.toml");
        let paid = Source::new("own-paid", ks_code_core::provider::Kind::OpenAi, "https://api.example.org/v1", "gpt-x", "32000", true).unwrap();
        let local = Source::new("own-local", ks_code_core::provider::Kind::OpenAi, "http://127.0.0.1:11434/v1", "llama", "32000", false).unwrap();

        // Uncapped paid pay-as-you-go entry MUST be rejected on save.
        let bad = Settings {
            own: vec![paid.clone()],
            fallback: vec![FallbackEntry::new(ModelRef::new("own-paid", "model"), None)],
            ..Settings::default()
        };
        assert!(bad.save(&path).is_err());
        assert!(!path.exists(), "refused save must not write settings.toml");

        // Zero cap is also rejected.
        let zero = Settings {
            own: vec![paid.clone()],
            fallback: vec![FallbackEntry::new(ModelRef::new("own-paid", "model"), Some(0))],
            ..Settings::default()
        };
        assert!(zero.save(&path).is_err());

        // Capped paid + uncapped local saves cleanly and round-trips.
        let good = Settings {
            own: vec![paid, local],
            fallback: vec![
                FallbackEntry::new(ModelRef::new("own-paid", "model"), Some(50_000)),
                FallbackEntry::new(ModelRef::new("own-local", "model"), None),
            ],
            ..Settings::default()
        };
        good.save(&path).unwrap();
        assert_eq!(Settings::load(&path).fallback, good.fallback);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn v1_3_1_opens_settings_saved_with_helper_model() {
        // Exact v1.3.1 File shape (no helper_model field, #[serde(default)], no deny_unknown_fields).
        #[derive(Debug, Clone, Default, PartialEq, Deserialize)]
        #[serde(default)]
        struct V131File {
            language: String,
            theme: String,
            thread: Option<String>,
            model: Option<ModelRef>,
            window: Option<Place>,
            updates: Memory,
            no_helpers: bool,
            max_helpers: usize,
            helpers_unasked: bool,
            logs: Extension,
            voice: Voice,
            connected: ConnectedSwitch,
            connectors: Connectors,
            own: Vec<Source>,
            pinned: Vec<String>,
        }

        let dir = std::env::temp_dir().join(format!("ks-code-settings-v131-{}", std::process::id()));
        make_private(&dir).unwrap();
        let path = dir.join("settings.toml");
        let s = Settings {
            language: LanguageChoice::Fixed(Language::Hindi),
            theme: ThemeMode::Dark,
            thread: Some("t".into()),
            model: Some(ModelRef::new("a", "b")),
            window: Some(Place { display: Some("d".into()), x: 1.5, y: -20.0, width: 900.0, height: 600.0, shape: Shape::Maximized }),
            updates: toml::from_str("automatic = true\nlast_success = 5").unwrap(),
            no_helpers: false,
            max_helpers: 8,
            helpers_unasked: true,
            helper_model: Some(ModelRef::new("own-1", "model")),
            logs: Extension::Off,
            voice: Voice { installed: true, language: ks_code_voice_wire::protocol::Language::Hinglish, model: ks_code_voice_wire::model::Model::Small, ..Default::default() },
            connected: ConnectedSwitch { on: true },
            codesweep: CodeSweepSettings { on: true, check: true, format: false },
            connectors: Connectors { gemini: true, ..Default::default() },
            own: vec![Source::new("own-1", ks_code_core::provider::Kind::Anthropic, "https://api.example.org/v1", "some-model", "32000", true).unwrap()],
            pinned: vec!["n1".into()],
            fallback: Vec::new(),
            journal_off: false,
            journal_mirror_enabled: false,
            journal_mirror_folder: None,
            journal_mirror_remote: None,
            journal_mirror_pending_push: false,
            notices_off: false,
            suggest_next_message: false,
            agni_terminal_choice: AgniTerminalChoice::Unset,
        };
        s.save(&path).unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.contains("[helper_model]"), "expected helper_model in saved TOML:\n{raw}");
        let old: V131File = toml::from_str(&raw).expect("v1.3.1 must ignore helper_model");
        assert_eq!(old.language, s.language.word());
        assert_eq!(old.theme, s.theme.stored_value());
        assert_eq!(old.thread, s.thread);
        assert_eq!(old.model, s.model);
        assert_eq!(old.window, s.window);
        assert_eq!(old.updates, s.updates);
        assert_eq!(old.no_helpers, s.no_helpers);
        assert_eq!(old.max_helpers, s.max_helpers);
        assert_eq!(old.helpers_unasked, s.helpers_unasked);
        assert_eq!(old.logs, s.logs);
        assert_eq!(old.voice, s.voice);
        assert_eq!(old.connected, s.connected);
        assert_eq!(old.connectors, s.connectors);
        assert_eq!(old.own, s.own);
        assert_eq!(old.pinned, s.pinned);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
