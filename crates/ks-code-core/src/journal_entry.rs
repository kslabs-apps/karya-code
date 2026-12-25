//! Spec 34 §8: "Add this to the journal".
//!
//! Lets the owner capture a bug or note for any KS Labs app — either from a chat via the
//! `add_to_journal` tool (in the style of `ask_person`) or from `/journal <sentence>`.
//! Nothing is ever saved until the owner clicks **Save** on the review card.
//!
//! Storage:
//! 1. **Local sealed entry** in `<data>/journal/journal.jsonl`, encrypted with the ledger's key
//!    (same `close_note` / `open_report_note` format as `"Report a problem"`), preserving the full
//!    sentence, metadata, and error/code lines up to [`MAX_LINES`].
//! 2. **Optional private repository mirror** (OFF by default): writes
//!    `<folder>/<app-slug>/<YYYY-MM-DD>-<HHMMSS>.md` with any attached pictures beside it, runs
//!    the computer's own `git` to add and commit **only** those files, checks that `origin` still
//!    matches the confirmed remote and that its GitHub page returns HTTP `404` without sign-in,
//!    and only then runs `git push` (never `--force`, never `pull`/`merge`/`rebase`).
//!
//! No public form or GitHub issue link is ever produced here.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

use crate::journal;
use crate::ledger::Ledger;
use crate::provider::{find, no_window};
use crate::tools::Tool;

/// Maximum combined line count for `error_lines` and `code_snippet`.
pub const MAX_LINES: usize = 200;
/// Maximum number of pictures attached to one journal entry.
pub const MAX_PICTURES: usize = 3;
/// Maximum size of one attached picture (5 MB).
pub const MAX_PICTURE_BYTES: usize = 5 * 1024 * 1024;

/// All KS Labs apps accepted by the journal card (`slug`, `display name`).
pub const KS_LABS_APPS: &[(&str, &str)] = &[
    ("karya-code", "Karya Code"),
    ("kiran-beam", "Kiran Beam"),
    ("agni-forge", "Agni Forge"),
    ("garuda-downloader", "Garuda Downloader"),
    ("griha-hub", "Griha Hub"),
    ("kavach-vault", "Kavach Vault"),
    ("dhan-khata", "Dhan Khata"),
    ("pachisi-ludo", "Pachisi Ludo"),
    ("potli-zip", "Potli Zip"),
    ("jaiplayer", "JaiPlayer"),
    ("sushma-tv", "Sushma TV"),
    ("ks-core", "KS Core"),
    ("goldie-khoj", "Goldie Khoj"),
];

/// Default app slug when a sentence does not name another KS Labs app.
pub const DEFAULT_APP_SLUG: &str = "karya-code";

/// Instruction added to the system prompt when the adapter supports tools.
pub const LEAD_JOURNAL_INSTRUCTION: &str =
    "When the person asks to add a bug, note, or problem to a KS Labs app journal (for example \"add this to the Kiran Beam journal: ...\"), call add_to_journal with the app, sentence, platform, version if known, and any relevant error lines or code snippet. It only opens a review card; never claim the entry is already saved.";

/// Tool definition exposed to leads (`Spec 34 §8`).
pub const ADD_TO_JOURNAL: Tool = Tool {
    name: "add_to_journal",
    about: "Opens a pre-filled journal entry card for the person to review. Saves nothing until the person clicks Save.",
    input: r#"{"type":"object","properties":{"app":{"type":"string","description":"KS Labs app name or slug (e.g. karya-code, kiran-beam)"},"sentence":{"type":"string","description":"Short description of the problem or note"},"platform":{"type":"string","enum":["macos","windows","android","google-tv"]},"version":{"type":"string","description":"App version if known"},"error_lines":{"type":"string","description":"Relevant error lines from the chat (at most 200 lines total with code_snippet)"},"code_file":{"type":"string","description":"Source file path for the snippet"},"code_lines":{"type":"string","description":"Line range for the snippet, e.g. 42-68"},"code_snippet":{"type":"string","description":"Relevant code snippet (at most 200 lines total with error_lines)"}},"required":["sentence"]}"#,
};

/// Returns the display name for a known KS Labs app slug.
pub fn app_name_for_slug(slug: &str) -> Option<&'static str> {
    KS_LABS_APPS.iter().find(|(s, _)| *s == slug).map(|(_, name)| *name)
}

/// Returns `true` when `slug` is in [`KS_LABS_APPS`].
pub fn is_known_app_slug(slug: &str) -> bool {
    app_name_for_slug(slug).is_some()
}

/// Normalizes an app name or slug (e.g. `"Kiran Beam"`, `"kiran-beam"`, `"kiran_beam"`) to its
/// canonical slug in [`KS_LABS_APPS`].
pub fn resolve_app_slug(raw: &str) -> Option<&'static str> {
    let norm = normalize_token(raw);
    if norm.is_empty() {
        return None;
    }
    KS_LABS_APPS
        .iter()
        .find(|(slug, name)| normalize_token(slug) == norm || normalize_token(name) == norm)
        .map(|(slug, _)| *slug)
}

/// Detects a mentioned KS Labs app in free text (case-insensitive, word-boundary aware).
pub fn detect_app_slug(text: &str) -> Option<&'static str> {
    let lower = text.to_ascii_lowercase();
    for (slug, name) in KS_LABS_APPS {
        if contains_phrase(&lower, &name.to_ascii_lowercase()) || contains_phrase(&lower, slug) {
            return Some(*slug);
        }
    }
    // Common short aliases used in natural sentences.
    for (alias, slug) in [
        ("karya", "karya-code"),
        ("kiran", "kiran-beam"),
        ("agni", "agni-forge"),
        ("garuda", "garuda-downloader"),
        ("griha", "griha-hub"),
        ("kavach", "kavach-vault"),
        ("khata", "dhan-khata"),
        ("pachisi", "pachisi-ludo"),
        ("potli", "potli-zip"),
        ("sushma", "sushma-tv"),
        ("goldie", "goldie-khoj"),
    ] {
        if contains_phrase(&lower, alias) {
            return Some(slug);
        }
    }
    None
}

/// Platform shown on the journal card (`Spec 34 §8`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum JournalPlatform {
    MacOs,
    Windows,
    Android,
    GoogleTv,
}

impl JournalPlatform {
    pub const ALL: [JournalPlatform; 4] = [
        JournalPlatform::MacOs,
        JournalPlatform::Windows,
        JournalPlatform::Android,
        JournalPlatform::GoogleTv,
    ];

    /// Platform of the computer running Karya Code.
    pub const fn current() -> JournalPlatform {
        if cfg!(target_os = "windows") {
            JournalPlatform::Windows
        } else if cfg!(target_os = "android") {
            JournalPlatform::Android
        } else {
            JournalPlatform::MacOs
        }
    }

    pub const fn slug(self) -> &'static str {
        match self {
            JournalPlatform::MacOs => "macos",
            JournalPlatform::Windows => "windows",
            JournalPlatform::Android => "android",
            JournalPlatform::GoogleTv => "google-tv",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            JournalPlatform::MacOs => "macOS",
            JournalPlatform::Windows => "Windows",
            JournalPlatform::Android => "Android",
            JournalPlatform::GoogleTv => "Google TV",
        }
    }

    pub fn parse(raw: &str) -> Option<JournalPlatform> {
        match normalize_token(raw).as_str() {
            "macos" | "mac" | "osx" | "darwin" => Some(JournalPlatform::MacOs),
            "windows" | "win" | "win11" | "win10" => Some(JournalPlatform::Windows),
            "android" | "pixel" => Some(JournalPlatform::Android),
            "googletv" | "tv" | "androidtv" => Some(JournalPlatform::GoogleTv),
            _ => None,
        }
    }

    /// Detects a platform name inside a free-form sentence.
    pub fn detect(text: &str) -> Option<JournalPlatform> {
        let lower = text.to_ascii_lowercase();
        if contains_phrase(&lower, "google tv") || contains_phrase(&lower, "android tv") || contains_phrase(&lower, "google-tv") {
            return Some(JournalPlatform::GoogleTv);
        }
        if contains_phrase(&lower, "macos") || contains_phrase(&lower, "mac os") || contains_phrase(&lower, "macbook") || contains_phrase(&lower, "mac") {
            return Some(JournalPlatform::MacOs);
        }
        if contains_phrase(&lower, "windows") || contains_phrase(&lower, "win11") || contains_phrase(&lower, "sumit-pc") {
            return Some(JournalPlatform::Windows);
        }
        if contains_phrase(&lower, "android") || contains_phrase(&lower, "pixel") {
            return Some(JournalPlatform::Android);
        }
        None
    }
}

/// Verified PNG or JPEG image attached to a journal card. The model never sees these bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalPicture {
    pub name: String,
    pub ext: &'static str,
    pub bytes: Vec<u8>,
    pub source_path: Option<PathBuf>,
}

impl JournalPicture {
    /// Reads and strictly validates a PNG or JPEG file from disk (extension + magic bytes + `<= 5 MB`).
    pub fn from_path(path: &Path) -> Result<JournalPicture, JournalEntryError> {
        let meta = fs::metadata(path).map_err(|e| JournalEntryError::Io(e.to_string()))?;
        if meta.len() > MAX_PICTURE_BYTES as u64 {
            return Err(JournalEntryError::PictureTooLarge);
        }
        if meta.len() == 0 {
            return Err(JournalEntryError::UnsupportedPicture);
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("picture")
            .to_owned();
        let bytes = fs::read(path).map_err(|e| JournalEntryError::Io(e.to_string()))?;
        Self::from_bytes(&name, bytes, Some(path.to_path_buf()))
    }

    /// Validates an in-memory picture against its file extension, magic bytes, and size limit.
    pub fn from_bytes(name: &str, bytes: Vec<u8>, source_path: Option<PathBuf>) -> Result<JournalPicture, JournalEntryError> {
        if bytes.is_empty() {
            return Err(JournalEntryError::UnsupportedPicture);
        }
        if bytes.len() > MAX_PICTURE_BYTES {
            return Err(JournalEntryError::PictureTooLarge);
        }
        let lower_ext = Path::new(name)
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .ok_or(JournalEntryError::UnsupportedPicture)?;
        let expected_ext = match lower_ext.as_str() {
            "png" => "png",
            "jpg" | "jpeg" => "jpg",
            _ => return Err(JournalEntryError::UnsupportedPicture),
        };
        let magic_ok = match expected_ext {
            "png" => bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
            "jpg" => bytes.starts_with(&[0xFF, 0xD8, 0xFF]),
            _ => false,
        };
        if !magic_ok {
            return Err(JournalEntryError::PictureMismatch);
        }
        let safe_name = sanitize_picture_name(name);
        Ok(JournalPicture {
            name: safe_name,
            ext: expected_ext,
            bytes,
            source_path,
        })
    }
}

/// Editable draft shown on the journal review card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalDraft {
    pub app_slug: String,
    pub sentence: String,
    pub platform: JournalPlatform,
    pub version: Option<String>,
    pub error_lines: String,
    pub code_file: String,
    pub code_lines: String,
    pub code_snippet: String,
    pub pictures: Vec<JournalPicture>,
}

impl Default for JournalDraft {
    fn default() -> Self {
        JournalDraft {
            app_slug: DEFAULT_APP_SLUG.into(),
            sentence: String::new(),
            platform: JournalPlatform::current(),
            version: None,
            error_lines: String::new(),
            code_file: String::new(),
            code_lines: String::new(),
            code_snippet: String::new(),
            pictures: Vec::new(),
        }
    }
}

impl JournalDraft {
    /// Combined line count of `error_lines` and `code_snippet`.
    pub fn combined_lines(&self) -> usize {
        count_lines(&self.error_lines) + count_lines(&self.code_snippet)
    }

    /// Validates every field before saving. Refuses secrets across ALL text fields.
    pub fn validate(&self) -> Result<(), JournalEntryError> {
        if !is_known_app_slug(&self.app_slug) {
            return Err(JournalEntryError::UnknownApp);
        }
        if self.sentence.trim().is_empty() {
            return Err(JournalEntryError::EmptySentence);
        }
        let all_fields = [
            self.sentence.as_str(),
            self.error_lines.as_str(),
            self.code_snippet.as_str(),
            self.version.as_deref().unwrap_or(""),
            self.code_file.as_str(),
            self.code_lines.as_str(),
        ];
        if all_fields.iter().any(|field| !field.is_empty() && journal::contains_secret_or_password(field)) {
            return Err(JournalEntryError::ContainsSecret);
        }
        let lines = self.combined_lines();
        if lines > MAX_LINES {
            return Err(JournalEntryError::TooManyLines(lines));
        }
        if self.pictures.len() > MAX_PICTURES {
            return Err(JournalEntryError::TooManyPictures);
        }
        for pic in &self.pictures {
            if pic.bytes.len() > MAX_PICTURE_BYTES {
                return Err(JournalEntryError::PictureTooLarge);
            }
            let magic_ok = match pic.ext {
                "png" => pic.bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
                "jpg" => pic.bytes.starts_with(&[0xFF, 0xD8, 0xFF]),
                _ => false,
            };
            if !magic_ok {
                return Err(JournalEntryError::PictureMismatch);
            }
        }
        Ok(())
    }

    /// Attaches a picture if the card still has room under [`MAX_PICTURES`].
    pub fn add_picture(&mut self, pic: JournalPicture) -> Result<(), JournalEntryError> {
        if self.pictures.len() >= MAX_PICTURES {
            return Err(JournalEntryError::TooManyPictures);
        }
        self.pictures.push(pic);
        Ok(())
    }
}

/// Errors returned when validating, recording, or attaching pictures to a journal entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JournalEntryError {
    EmptySentence,
    UnknownApp,
    ContainsSecret,
    TooManyLines(usize),
    TooManyPictures,
    PictureTooLarge,
    UnsupportedPicture,
    PictureMismatch,
    JournalOff,
    Io(String),
}

impl JournalEntryError {
    /// Translation key in `lang/{en,hi}.json`.
    pub const fn i18n_key(&self) -> &'static str {
        match self {
            JournalEntryError::EmptySentence => "journal_card.error.empty",
            JournalEntryError::UnknownApp => "journal_card.error.unknown_app",
            JournalEntryError::ContainsSecret => "journal_card.error.secret",
            JournalEntryError::TooManyLines(_) => "journal_card.error.too_many_lines",
            JournalEntryError::TooManyPictures => "journal_card.error.too_many_pictures",
            JournalEntryError::PictureTooLarge => "journal_card.error.picture_too_large",
            JournalEntryError::UnsupportedPicture => "journal_card.error.unsupported_picture",
            JournalEntryError::PictureMismatch => "journal_card.error.picture_mismatch",
            JournalEntryError::JournalOff => "journal.report.off",
            JournalEntryError::Io(_) => "journal.report.failed",
        }
    }
}

impl fmt::Display for JournalEntryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JournalEntryError::EmptySentence => write!(f, "Write one sentence first."),
            JournalEntryError::UnknownApp => write!(f, "Choose a known KS Labs app."),
            JournalEntryError::ContainsSecret => write!(f, "Not saved: remove any API key or password first."),
            JournalEntryError::TooManyLines(n) => write!(f, "Error lines and code together are {n} lines (at most {MAX_LINES})."),
            JournalEntryError::TooManyPictures => write!(f, "You can attach at most {MAX_PICTURES} pictures."),
            JournalEntryError::PictureTooLarge => write!(f, "Each picture must be 5 MB or smaller."),
            JournalEntryError::UnsupportedPicture => write!(f, "Only PNG and JPEG pictures are supported."),
            JournalEntryError::PictureMismatch => write!(f, "The file contents do not match a PNG or JPEG picture."),
            JournalEntryError::JournalOff => write!(f, "Turn on the problem journal first."),
            JournalEntryError::Io(e) => write!(f, "{e}"),
        }
    }
}

/// Builds a pre-filled [`JournalDraft`] directly from a `/journal <sentence>` command without a model.
pub fn draft_from_sentence(raw: &str) -> JournalDraft {
    let trimmed = raw.trim();
    let app_slug = detect_app_slug(trimmed).unwrap_or(DEFAULT_APP_SLUG).to_owned();
    let platform = JournalPlatform::detect(trimmed).unwrap_or_else(JournalPlatform::current);
    let version = detect_version(trimmed);
    let sentence = strip_journal_lead(trimmed);
    JournalDraft {
        app_slug,
        sentence,
        platform,
        version,
        ..JournalDraft::default()
    }
}

/// Parses and validates the JSON arguments of an `add_to_journal` tool call.
pub fn parse_add_to_journal(input: &Value) -> Result<JournalDraft, &'static str> {
    let sentence = input
        .get("sentence")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("add_to_journal requires a non-empty sentence")?;
    let app_slug = match input.get("app").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => resolve_app_slug(raw)
            .or_else(|| detect_app_slug(raw))
            .ok_or("add_to_journal app is not a known KS Labs app")?,
        None => detect_app_slug(sentence).unwrap_or(DEFAULT_APP_SLUG),
    };
    let platform = match input.get("platform").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => JournalPlatform::parse(raw)
            .ok_or("add_to_journal platform must be macos, windows, android, or google-tv")?,
        None => JournalPlatform::detect(sentence).unwrap_or_else(JournalPlatform::current),
    };
    let version = input
        .get("version")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| detect_version(sentence));
    let error_lines = input.get("error_lines").and_then(Value::as_str).unwrap_or("").to_owned();
    let code_file = input.get("code_file").and_then(Value::as_str).map(str::trim).unwrap_or("").to_owned();
    let code_lines = input.get("code_lines").and_then(Value::as_str).map(str::trim).unwrap_or("").to_owned();
    let code_snippet = input.get("code_snippet").and_then(Value::as_str).unwrap_or("").to_owned();

    let draft = JournalDraft {
        app_slug: app_slug.into(),
        sentence: sentence.into(),
        platform,
        version,
        error_lines,
        code_file,
        code_lines,
        code_snippet,
        pictures: Vec::new(),
    };
    match draft.validate() {
        Ok(()) => Ok(draft),
        Err(JournalEntryError::ContainsSecret) => Err("add_to_journal refused: remove any API key or password"),
        Err(JournalEntryError::TooManyLines(_)) => Err("add_to_journal refused: error lines and code snippet exceed 200 lines"),
        Err(JournalEntryError::EmptySentence) => Err("add_to_journal requires a non-empty sentence"),
        Err(JournalEntryError::UnknownApp) => Err("add_to_journal app is not a known KS Labs app"),
        Err(_) => Err("add_to_journal input is invalid"),
    }
}

/// Saves a validated [`JournalDraft`] sealed with the ledger's key into `<data>/journal/journal.jsonl`.
///
/// Unlike `"Report a problem"`, this preserves the full sentence, metadata, and error/code lines
/// (up to [`MAX_LINES`]) without the 200-character clip. The sealed record remains readable by
/// [`journal::open_report_note`] and [`journal::saved_reports_last_30_days_in`].
pub fn record_journal_card_in(data_dir: &Path, ledger: &Ledger, draft: &JournalDraft, now: u64) -> Result<(), JournalEntryError> {
    draft.validate()?;
    let payload = format_sealed_note(draft);
    let sealed = ledger
        .close_note(payload.as_bytes())
        .map_err(|e| JournalEntryError::Io(e.to_string()))?;
    let entry = journal::Entry {
        time: now,
        version: draft
            .version
            .as_deref()
            .and_then(journal::sanitize_id)
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").into()),
        system: draft.platform.slug().into(),
        place: "journal_card".into(),
        problem: journal::Kind::Report.word().into(),
        provider: None,
        model: journal::sanitize_id(&draft.app_slug),
        seconds: None,
        input_tokens: None,
        cache_creation_input_tokens: None,
        cache_read_input_tokens: None,
        output_tokens: None,
        is_helper: None,
        from_you: Some(true),
        severity: None,
        reason: None,
        note_sealed: Some(hex_encode(&sealed)),
    };
    journal::write_entry(data_dir, &entry, now).map_err(|e| JournalEntryError::Io(e.to_string()))
}

/// Configuration for mirroring saved journal entries into a private git repository folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MirrorConfig {
    pub folder: PathBuf,
    pub confirmed_remote: String,
}

/// Result of writing a journal entry into the mirror folder and attempting to push it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MirrorOutcome {
    SavedAndPushed {
        markdown_path: PathBuf,
        files: Vec<PathBuf>,
    },
    SavedNotPushed {
        markdown_path: PathBuf,
        files: Vec<PathBuf>,
        reason: String,
    },
}

impl MirrorOutcome {
    pub fn markdown_path(&self) -> &Path {
        match self {
            MirrorOutcome::SavedAndPushed { markdown_path, .. }
            | MirrorOutcome::SavedNotPushed { markdown_path, .. } => markdown_path,
        }
    }

    pub fn is_pushed(&self) -> bool {
        matches!(self, MirrorOutcome::SavedAndPushed { .. })
    }
}

/// Writes `<folder>/<app-slug>/<YYYY-MM-DD>-<HHMMSS>.md` (plus pictures beside it), commits ONLY
/// those files using the computer's own `git`, verifies the remote matches `config.confirmed_remote`
/// and answers HTTP `404` without sign-in via `verify_private`, and only then runs `git push`.
pub fn mirror_journal_draft<F>(
    draft: &JournalDraft,
    config: &MirrorConfig,
    now: u64,
    mut verify_private: F,
) -> Result<MirrorOutcome, JournalEntryError>
where
    F: FnMut(&str) -> Result<(), String>,
{
    draft.validate()?;
    let app_dir = config.folder.join(&draft.app_slug);
    fs::create_dir_all(&app_dir).map_err(|e| JournalEntryError::Io(e.to_string()))?;

    let (year, month, day, hour, minute, second) = utc_parts(now);
    let base_stem = format!("{year:04}-{month:02}-{day:02}-{hour:02}{minute:02}{second:02}");
    let stem = choose_unique_stem(&app_dir, &base_stem, draft.pictures.len());

    let mut written_files: Vec<PathBuf> = Vec::new();
    let mut picture_names: Vec<String> = Vec::with_capacity(draft.pictures.len());
    for (idx, pic) in draft.pictures.iter().enumerate() {
        let filename = format!("{stem}-{}.{}", idx + 1, pic.ext);
        let path = app_dir.join(&filename);
        fs::write(&path, &pic.bytes).map_err(|e| JournalEntryError::Io(e.to_string()))?;
        written_files.push(path);
        picture_names.push(filename);
    }

    let md_path = app_dir.join(format!("{stem}.md"));
    let markdown = render_markdown(draft, &picture_names, now);
    fs::write(&md_path, markdown.as_bytes()).map_err(|e| JournalEntryError::Io(e.to_string()))?;
    written_files.insert(0, md_path.clone());

    let repo_root = match detect_repo_root(&config.folder) {
        Ok(root) => root,
        Err(e) => {
            return Ok(MirrorOutcome::SavedNotPushed {
                markdown_path: md_path,
                files: written_files,
                reason: format!("Saved in folder, but not a git repository: {e}"),
            });
        }
    };

    let rel_paths: Vec<String> = match written_files
        .iter()
        .map(|p| relative_git_path(&repo_root, p))
        .collect::<Result<Vec<_>, _>>()
    {
        Ok(paths) => paths,
        Err(e) => {
            return Ok(MirrorOutcome::SavedNotPushed {
                markdown_path: md_path,
                files: written_files,
                reason: format!("Saved in folder, but could not compute repository paths: {e}"),
            });
        }
    };

    // Stage and commit strictly ONLY this entry's files; unrelated dirty or staged files stay untouched.
    // Retry briefly when another git process temporarily holds `index.lock`.
    let mut add_args: Vec<&str> = vec!["add", "--"];
    add_args.extend(rel_paths.iter().map(String::as_str));
    if let Err(e) = git_cmd_retry_lock(&repo_root, &add_args) {
        return Ok(MirrorOutcome::SavedNotPushed {
            markdown_path: md_path,
            files: written_files,
            reason: format!("Saved in folder, but git add failed: {e}"),
        });
    }

    let summary = short_summary(&draft.sentence, 60);
    let commit_msg = format!("journal({}): {summary}", draft.app_slug);
    let mut commit_args: Vec<&str> = vec!["commit", "--only", "-m", &commit_msg, "--"];
    commit_args.extend(rel_paths.iter().map(String::as_str));
    if let Err(e) = git_cmd_retry_lock(&repo_root, &commit_args) {
        return Ok(MirrorOutcome::SavedNotPushed {
            markdown_path: md_path,
            files: written_files,
            reason: format!("Saved in folder, but git commit failed: {e}"),
        });
    }

    match push_after_private_check(&repo_root, &config.confirmed_remote, &mut verify_private) {
        Ok(()) => Ok(MirrorOutcome::SavedAndPushed {
            markdown_path: md_path,
            files: written_files,
        }),
        Err(reason) => Ok(MirrorOutcome::SavedNotPushed {
            markdown_path: md_path,
            files: written_files,
            reason,
        }),
    }
}

/// Convenience wrapper using the real unauthenticated `curl` HTTP `404` privacy check.
pub fn mirror_journal_draft_default(
    draft: &JournalDraft,
    config: &MirrorConfig,
    now: u64,
) -> Result<MirrorOutcome, JournalEntryError> {
    mirror_journal_draft(draft, config, now, verify_repo_private_unauthenticated)
}

/// Retries pushing an already-committed mirror repository after re-running the full remote match
/// and unauthenticated HTTP `404` check. Never uses `--force`, `pull`, `merge`, or `rebase`.
pub fn try_push_pending_mirror<F>(config: &MirrorConfig, mut verify_private: F) -> Result<(), String>
where
    F: FnMut(&str) -> Result<(), String>,
{
    let repo_root = detect_repo_root(&config.folder).map_err(|e| format!("Not a git repository: {e}"))?;
    push_after_private_check(&repo_root, &config.confirmed_remote, &mut verify_private)
}

/// Convenience wrapper using the real unauthenticated `curl` HTTP `404` privacy check.
pub fn try_push_pending_mirror_default(config: &MirrorConfig) -> Result<(), String> {
    try_push_pending_mirror(config, verify_repo_private_unauthenticated)
}

fn push_after_private_check<F>(repo_root: &Path, confirmed_remote: &str, verify_private: &mut F) -> Result<(), String>
where
    F: FnMut(&str) -> Result<(), String>,
{
    push_after_private_check_with(repo_root, confirmed_remote, verify_private, |root| {
        git_cmd(root, &["push", "origin", "HEAD"]).map(|_| ()).map_err(|e| format!("Push failed: {e}"))
    })
}

fn push_after_private_check_with<F, P>(
    repo_root: &Path,
    confirmed_remote: &str,
    verify_private: &mut F,
    push: P,
) -> Result<(), String>
where
    F: FnMut(&str) -> Result<(), String>,
    P: FnOnce(&Path) -> Result<(), String>,
{
    let confirmed = confirmed_remote.trim();
    if confirmed.is_empty() {
        return Err("No confirmed remote is saved; refusing to push.".into());
    }
    let current = detect_origin_remote(repo_root).map_err(|e| format!("Could not read origin remote: {e}"))?;
    if current != confirmed {
        return Err(format!("Remote changed (expected {confirmed}, found {current}); refusing to push."));
    }
    let push_urls = detect_origin_push_remotes(repo_root).map_err(|e| format!("Could not read origin push remote: {e}"))?;
    if push_urls.len() != 1 || push_urls[0] != confirmed {
        return Err(format!(
            "Push remote changed (expected {confirmed}, found {}); refusing to push.",
            push_urls.join(", ")
        ));
    }
    let web_url = github_web_url_from_remote(&current)
        .ok_or_else(|| "Remote is not a recognized GitHub repository URL; refusing to push.".to_owned())?;
    verify_private(&web_url)?;
    push(repo_root)
}

/// Returns the canonical top-level directory of the git repository containing `folder`.
pub fn detect_repo_root(folder: &Path) -> io::Result<PathBuf> {
    let out = git_cmd(folder, &["rev-parse", "--show-toplevel"])?;
    let trimmed = out.trim();
    if trimmed.is_empty() {
        return Err(io::Error::other("could not determine git repository root"));
    }
    Ok(PathBuf::from(trimmed))
}

/// Reads `git remote get-url origin` for `folder`.
pub fn detect_origin_remote(folder: &Path) -> io::Result<String> {
    let out = git_cmd(folder, &["remote", "get-url", "origin"])?;
    let trimmed = out.trim();
    if trimmed.is_empty() {
        return Err(io::Error::other("origin remote is empty"));
    }
    Ok(trimmed.to_owned())
}

/// Reads all effective push URLs via `git remote get-url --all --push origin` for `folder`.
pub fn detect_origin_push_remotes(folder: &Path) -> io::Result<Vec<String>> {
    let out = git_cmd(folder, &["remote", "get-url", "--all", "--push", "origin"])?;
    let urls: Vec<String> = out.lines().map(str::trim).filter(|l| !l.is_empty()).map(ToOwned::to_owned).collect();
    if urls.is_empty() {
        return Err(io::Error::other("origin push remote is empty"));
    }
    Ok(urls)
}

/// Derives the public GitHub HTTPS page URL (`https://github.com/<owner>/<repo>`) from an HTTPS,
/// SSH (`git@github.com:...`), or `ssh://git@github.com/...` remote URL.
/// Rejects embedded credentials, query strings, fragments, non-GitHub hosts, and traversal segments.
pub fn github_web_url_from_remote(remote: &str) -> Option<String> {
    let s = remote.trim().trim_end_matches('/');
    let path = s
        .strip_prefix("https://github.com/")
        .or_else(|| s.strip_prefix("git@github.com:"))
        .or_else(|| s.strip_prefix("ssh://git@github.com/"))?;
    if path.contains('?') || path.contains('#') || path.contains('@') || path.contains('\\') {
        return None;
    }
    let path = path.strip_suffix(".git").unwrap_or(path).trim_end_matches('/');
    let mut parts = path.split('/');
    let owner = parts.next()?;
    let repo = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if !is_safe_github_segment(owner) || !is_safe_github_segment(repo) {
        return None;
    }
    Some(format!("https://github.com/{owner}/{repo}"))
}

/// Sends an unauthenticated HTTPS GET using the system's own `curl` (no auth headers, no cookies,
/// no `.curlrc`, no redirects) and accepts ONLY HTTP `404`.
pub fn verify_repo_private_unauthenticated(web_url: &str) -> Result<(), String> {
    if !web_url.starts_with("https://github.com/") || github_web_url_from_remote(web_url).is_none() {
        return Err("Refusing to check a non-GitHub URL.".into());
    }
    let curl_path = if cfg!(windows) {
        PathBuf::from(std::env::var_os("SystemRoot").ok_or_else(|| "SystemRoot is not set".to_owned())?)
            .join(r"System32\curl.exe")
    } else {
        PathBuf::from("/usr/bin/curl")
    };
    let null_sink = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let mut command = Command::new(curl_path);
    no_window(&mut command);
    command.env_remove("CURL_HOME");
    command
        .args([
            "--disable",
            "--silent",
            "--show-error",
            "--globoff",
            "--proto",
            "=https",
            "--max-redirs",
            "0",
            "--connect-timeout",
            "5",
            "--max-time",
            "10",
            "--request",
            "GET",
            "--user-agent",
            &format!("Karya-Code/{}", env!("CARGO_PKG_VERSION")),
            "--output",
            null_sink,
            "--write-out",
            "%{http_code}",
            web_url,
        ])
        .stdin(Stdio::null());
    let output = command.output().map_err(|e| format!("Could not run curl: {e}"))?;
    let status_str = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if err.is_empty() {
            "Could not reach GitHub to confirm the repository is private.".into()
        } else {
            format!("Could not verify repository is private: {err}")
        });
    }
    match status_str.as_str() {
        "404" => Ok(()),
        "200" => Err("Repository is public (HTTP 200); refusing to push.".into()),
        other => Err(format!("Could not confirm repository is private (HTTP {other}); refusing to push.")),
    }
}

/// Renders a readable Markdown journal entry with relative image links and no public form link.
pub fn render_markdown(draft: &JournalDraft, picture_filenames: &[String], now: u64) -> String {
    let app_name = app_name_for_slug(&draft.app_slug).unwrap_or(&draft.app_slug);
    let (y, mo, d, h, mi, s) = utc_parts(now);
    let title = short_summary(&draft.sentence, 80);
    let mut out = String::new();
    out.push_str(&format!("# {app_name}: {title}\n\n"));
    out.push_str(&format!("- **Date:** {y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} UTC\n"));
    out.push_str(&format!("- **App:** {app_name} (`{}`)\n", draft.app_slug));
    out.push_str(&format!("- **Platform:** {}\n", draft.platform.label()));
    if let Some(version) = draft.version.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
        out.push_str(&format!("- **Version:** {version}\n"));
    }
    out.push_str("\n## Note\n\n");
    out.push_str(draft.sentence.trim());
    out.push('\n');

    if !draft.error_lines.trim().is_empty() {
        out.push_str("\n## Error lines\n\n");
        let fence = code_fence(&draft.error_lines);
        out.push_str(&format!("{fence}\n{}\n{fence}\n", draft.error_lines.trim_end()));
    }

    if !draft.code_snippet.trim().is_empty() {
        out.push_str("\n## Code\n\n");
        let file = draft.code_file.trim();
        let lines = draft.code_lines.trim();
        if !file.is_empty() || !lines.is_empty() {
            match (!file.is_empty(), !lines.is_empty()) {
                (true, true) => out.push_str(&format!("`{file}:{lines}`\n\n")),
                (true, false) => out.push_str(&format!("`{file}`\n\n")),
                (false, true) => out.push_str(&format!("Lines `{lines}`\n\n")),
                _ => {}
            }
        }
        let fence = code_fence(&draft.code_snippet);
        out.push_str(&format!("{fence}\n{}\n{fence}\n", draft.code_snippet.trim_end()));
    }

    if !picture_filenames.is_empty() {
        out.push_str("\n## Pictures\n\n");
        for (i, filename) in picture_filenames.iter().enumerate() {
            let alt = draft
                .pictures
                .get(i)
                .map(|p| p.name.as_str())
                .unwrap_or("picture");
            out.push_str(&format!("![{alt}]({filename})\n"));
        }
    }
    out
}

fn format_sealed_note(draft: &JournalDraft) -> String {
    let app_name = app_name_for_slug(&draft.app_slug).unwrap_or(&draft.app_slug);
    let mut out = format!("[{app_name} · {}", draft.platform.label());
    if let Some(v) = draft.version.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
        out.push_str(&format!(" · v{v}"));
    }
    out.push_str("] ");
    out.push_str(draft.sentence.trim());
    if !draft.error_lines.trim().is_empty() {
        out.push_str("\n\nError:\n");
        out.push_str(draft.error_lines.trim_end());
    }
    if !draft.code_snippet.trim().is_empty() {
        out.push_str("\n\nCode");
        if !draft.code_file.trim().is_empty() {
            out.push_str(&format!(" ({}", draft.code_file.trim()));
            if !draft.code_lines.trim().is_empty() {
                out.push_str(&format!(":{}", draft.code_lines.trim()));
            }
            out.push(')');
        }
        out.push_str(":\n");
        out.push_str(draft.code_snippet.trim_end());
    }
    if !draft.pictures.is_empty() {
        let names: Vec<&str> = draft.pictures.iter().map(|p| p.name.as_str()).collect();
        out.push_str(&format!("\n\nPictures: {}", names.join(", ")));
    }
    out
}

const LOCK_RETRY_DELAYS_MS: [u64; 3] = [150, 300, 500];

fn is_index_lock_error(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("index.lock")
        || (lower.contains("unable to create") && lower.contains(".lock"))
        || lower.contains("another git process seems to be running")
}

fn git_cmd_retry_lock(folder: &Path, args: &[&str]) -> io::Result<String> {
    let mut attempt = 0usize;
    loop {
        match git_cmd(folder, args) {
            Ok(out) => return Ok(out),
            Err(err) if is_index_lock_error(&err.to_string()) && attempt < LOCK_RETRY_DELAYS_MS.len() => {
                std::thread::sleep(std::time::Duration::from_millis(LOCK_RETRY_DELAYS_MS[attempt]));
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    }
}

fn git_cmd(folder: &Path, args: &[&str]) -> io::Result<String> {
    let program = find("git", &[]).ok_or_else(|| io::Error::other("git is not on this computer"))?;
    let mut command = Command::new(program);
    no_window(&mut command);
    for of_another in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_PREFIX",
    ] {
        command.env_remove(of_another);
    }
    for cfg in [
        "core.hooksPath=/nowhere/karya",
        "core.fsmonitor=false",
        "core.longpaths=true",
        "maintenance.auto=false",
        "gc.auto=0",
    ] {
        command.args(["-c", cfg]);
    }
    command
        .arg("-C")
        .arg(folder)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null());
    let done = command.output()?;
    if done.status.success() {
        return Ok(String::from_utf8_lossy(&done.stdout).into_owned());
    }
    Err(io::Error::other(String::from_utf8_lossy(&done.stderr).trim().to_owned()))
}

fn relative_git_path(repo_root: &Path, target: &Path) -> io::Result<String> {
    let canon_root = fs::canonicalize(repo_root)?;
    let canon_target = fs::canonicalize(target)?;
    let rel = canon_target
        .strip_prefix(&canon_root)
        .map_err(|_| io::Error::other("entry file is outside the git repository"))?;
    Ok(rel.to_string_lossy().replace('\\', "/"))
}

fn choose_unique_stem(dir: &Path, base: &str, picture_count: usize) -> String {
    let is_free = |stem: &str| {
        if dir.join(format!("{stem}.md")).exists() {
            return false;
        }
        for i in 1..=picture_count {
            if dir.join(format!("{stem}-{i}.png")).exists() || dir.join(format!("{stem}-{i}.jpg")).exists() {
                return false;
            }
        }
        true
    };
    if is_free(base) {
        return base.to_owned();
    }
    for n in 2..10_000 {
        let candidate = format!("{base}-{n}");
        if is_free(&candidate) {
            return candidate;
        }
    }
    format!("{base}-{}", journal::now_secs())
}

fn count_lines(text: &str) -> usize {
    if text.is_empty() {
        0
    } else {
        text.lines().count()
    }
}

fn code_fence(text: &str) -> String {
    let mut max_ticks = 2usize;
    let mut run = 0usize;
    for ch in text.chars() {
        if ch == '`' {
            run += 1;
            if run > max_ticks {
                max_ticks = run;
            }
        } else {
            run = 0;
        }
    }
    "`".repeat(max_ticks + 1)
}

fn short_summary(text: &str, max_chars: usize) -> String {
    let single: String = text.replace(['\r', '\n', '\t'], " ").split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = single.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn normalize_token(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn contains_phrase(haystack_lower: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return false;
    }
    let bytes = haystack_lower.as_bytes();
    let mut offset = 0usize;
    while let Some(pos) = haystack_lower[offset..].find(needle_lower) {
        let start = offset + pos;
        let end = start + needle_lower.len();
        let before_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
        let after_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        offset = start + needle_lower.len().max(1);
    }
    false
}

fn detect_version(text: &str) -> Option<String> {
    for raw in text.split_whitespace() {
        let clean = raw.trim_matches(|c: char| matches!(c, ',' | '.' | ';' | ':' | '(' | ')' | '[' | ']' | '"' | '\''));
        let stripped = clean.strip_prefix('v').or_else(|| clean.strip_prefix('V')).unwrap_or(clean);
        let parts: Vec<&str> = stripped.split('.').collect();
        if (parts.len() == 2 || parts.len() == 3) && parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())) {
            return Some(stripped.to_owned());
        }
    }
    None
}

fn strip_journal_lead(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    if let Some(colon) = text.find(':') {
        let prefix = &lower[..colon];
        if prefix.contains("journal") && (prefix.contains("add") || prefix.contains("log") || prefix.contains("save")) {
            let rest = text[colon + 1..].trim();
            if !rest.is_empty() {
                return rest.to_owned();
            }
        }
    }
    text.to_owned()
}

fn sanitize_picture_name(raw: &str) -> String {
    let base = Path::new(raw).file_name().and_then(|n| n.to_str()).unwrap_or("picture");
    let cleaned: String = base
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '-' })
        .collect();
    let trimmed = cleaned.trim_matches('.');
    if trimmed.is_empty() { "picture".into() } else { trimmed.to_owned() }
}

fn is_safe_github_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg != "."
        && seg != ".."
        && seg.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Converts Unix seconds (UTC) into `(year, month, day, hour, minute, second)`.
pub fn utc_parts(unix_secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let secs_of_day = unix_secs % 86_400;
    let hour = (secs_of_day / 3_600) as u32;
    let minute = ((secs_of_day % 3_600) / 60) as u32;
    let second = (secs_of_day % 60) as u32;
    let z = (unix_secs / 86_400) as i64 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d, hour, minute, second)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PNG_BYTES: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];
    const JPEG_BYTES: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 0, 16, b'J', b'F', b'I', b'F', 0];

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ks-code-journal-entry-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn init_repo_with_bare_remote(root: &Path) -> (PathBuf, PathBuf, String) {
        let bare = root.join("remote.git");
        let work = root.join("work");
        fs::create_dir_all(&bare).unwrap();
        fs::create_dir_all(&work).unwrap();
        git_cmd(&bare, &["init", "--bare"]).unwrap();
        git_cmd(&work, &["init"]).unwrap();
        git_cmd(&work, &["config", "user.name", "Test Owner"]).unwrap();
        git_cmd(&work, &["config", "user.email", "test@localhost"]).unwrap();
        fs::write(work.join("README.md"), "hello\n").unwrap();
        fs::write(work.join("dirty.txt"), "clean-v1\n").unwrap();
        fs::write(work.join("staged.txt"), "staged-v1\n").unwrap();
        git_cmd(&work, &["add", "README.md", "dirty.txt", "staged.txt"]).unwrap();
        git_cmd(&work, &["commit", "-m", "initial"]).unwrap();
        let branch = git_cmd(&work, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap().trim().to_owned();
        let bare_url = bare.to_string_lossy().into_owned();
        git_cmd(&work, &["remote", "add", "origin", &bare_url]).unwrap();
        git_cmd(&work, &["push", "-u", "origin", &branch]).unwrap();
        (bare, work, bare_url)
    }

    #[test]
    fn test_1_save_writes_sealed_entry_and_commits_only_entry_files_and_pushes_on_404() {
        let root = temp_dir("save-and-push");
        let data_dir = root.join("data");
        let (_bare, work, _bare_url) = init_repo_with_bare_remote(&root);
        let journals_dir = work.join("journals");
        fs::create_dir_all(&journals_dir).unwrap();

        let fake_github = "https://github.com/example-owner/example-private.git";
        let local_bare_url = format!("file://{}", root.join("remote.git").to_string_lossy());
        git_cmd(&work, &["remote", "set-url", "origin", fake_github]).unwrap();

        // Leave both an unrelated dirty file and an unrelated staged file in the repo.
        fs::write(work.join("dirty.txt"), "modified-by-owner\n").unwrap();
        fs::write(work.join("staged.txt"), "staged-by-owner\n").unwrap();
        git_cmd(&work, &["add", "staged.txt"]).unwrap();

        let ledger = Ledger::in_memory().unwrap();
        let pic = JournalPicture::from_bytes("frame.png", PNG_BYTES.to_vec(), None).unwrap();
        let draft = JournalDraft {
            app_slug: "kiran-beam".into(),
            sentence: "The picture stops after a minute on 1.6.1".into(),
            platform: JournalPlatform::MacOs,
            version: Some("1.6.1".into()),
            error_lines: "ERROR frame timeout at 60s".into(),
            code_file: "src/stream.rs".into(),
            code_lines: "40-44".into(),
            code_snippet: "fn read_frame() {\n    // timeout\n}".into(),
            pictures: vec![pic],
        };

        let now = 1_798_156_800u64; // 2026-12-25 00:00:00 UTC
        record_journal_card_in(&data_dir, &ledger, &draft, now).unwrap();

        // Verify sealed Mac entry exists, is NOT plaintext on disk, and opens cleanly with ledger key.
        let raw_jsonl = fs::read_to_string(journal::file_of(&data_dir)).unwrap();
        assert!(!raw_jsonl.contains("The picture stops after a minute"), "must be sealed");
        let last = journal::recent_entries_in(&data_dir, 1).pop().unwrap();
        let opened = journal::open_report_note(&ledger, &last).unwrap();
        assert!(opened.contains("Kiran Beam"));
        assert!(opened.contains("The picture stops after a minute"));
        assert!(opened.contains("ERROR frame timeout at 60s"));
        assert!(opened.contains("fn read_frame()"));
        assert!(opened.contains("frame.png"));

        // Verify mirror writes .md + picture, commits ONLY them, leaves dirty/staged untouched.
        // Because the production push gate rejects pushInsteadOf/pushurl mismatches (tested separately),
        // pass a non-matching pushUrl is NOT set here; we verify the real push gate with push_after_private_check_with
        // targeting the local bare temp repo so zero network calls occur.
        let config = MirrorConfig {
            folder: journals_dir.clone(),
            confirmed_remote: fake_github.into(),
        };
        let mut checked_url = String::new();
        let mut pushed_head = false;
        let outcome = mirror_journal_draft(&draft, &config, now, |url| {
            checked_url = url.to_owned();
            // Reject inside mirror_journal_draft's real push so we don't hit github.com; verify push gate below.
            Err("defer-to-local-push".into())
        })
        .unwrap();
        assert_eq!(checked_url, "https://github.com/example-owner/example-private");
        assert!(!outcome.is_pushed());
        let md_path = outcome.markdown_path();
        assert!(md_path.exists());

        // Exercise the exact remote/push-URL/404 gate pushing HEAD into the local bare temp repo.
        let mut gate_url = String::new();
        push_after_private_check_with(
            &work,
            fake_github,
            &mut |url| {
                gate_url = url.to_owned();
                Ok(()) // simulated HTTP 404
            },
            |repo_root| {
                git_cmd(repo_root, &["push", &local_bare_url, "HEAD"])
                    .map(|_| {
                        pushed_head = true;
                    })
                    .map_err(|e| format!("Push failed: {e}"))
            },
        )
        .unwrap();
        assert_eq!(gate_url, "https://github.com/example-owner/example-private");
        assert!(pushed_head, "expected push to local bare temp repo to succeed on 404");
        let md_text = fs::read_to_string(md_path).unwrap();
        assert!(md_text.contains("# Kiran Beam:"));
        assert!(md_text.contains("ERROR frame timeout at 60s"));
        assert!(md_text.contains("src/stream.rs:40-44"));
        assert!(md_text.contains("![frame.png]("));
        assert!(!md_text.contains("issues/new"), "must never include a public form link");

        let committed = git_cmd(&work, &["show", "--name-only", "--pretty=format:", "HEAD"]).unwrap();
        let committed_files: Vec<&str> = committed.lines().filter(|l| !l.is_empty()).collect();
        assert_eq!(committed_files.len(), 2, "expected only .md and .png committed, got: {committed_files:?}");
        assert!(committed_files.iter().any(|f| f.starts_with("journals/kiran-beam/") && f.ends_with(".md")));
        assert!(committed_files.iter().any(|f| f.starts_with("journals/kiran-beam/") && f.ends_with(".png")));

        // Verify unrelated dirty and staged files were NOT touched or committed.
        let status = git_cmd(&work, &["status", "--porcelain"]).unwrap();
        assert!(status.contains("M  staged.txt"), "staged.txt must remain staged: {status}");
        assert!(status.contains(" M dirty.txt"), "dirty.txt must remain modified unstaged: {status}");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_2_public_repo_or_different_remote_pushes_nothing() {
        let root = temp_dir("refuse-push");
        let (bare, work, _bare_url) = init_repo_with_bare_remote(&root);
        let journals_dir = work.join("journals");
        fs::create_dir_all(&journals_dir).unwrap();

        let fake_github = "https://github.com/example-owner/example-public.git";
        git_cmd(&work, &["remote", "set-url", "origin", fake_github]).unwrap();
        let remote_head_before = git_cmd(&bare, &["rev-parse", "HEAD"]).unwrap().trim().to_owned();

        let draft = JournalDraft {
            app_slug: "karya-code".into(),
            sentence: "Public check must stop push".into(),
            platform: JournalPlatform::Windows,
            ..JournalDraft::default()
        };

        // Case A: repo appears public (verify_private returns Err).
        let config_public = MirrorConfig {
            folder: journals_dir.clone(),
            confirmed_remote: fake_github.into(),
        };
        let mut public_verify_called = false;
        let out_a = mirror_journal_draft(&draft, &config_public, 1_798_156_801, |_| {
            public_verify_called = true;
            Err("Repository is public (HTTP 200); refusing to push.".into())
        })
        .unwrap();
        assert!(public_verify_called, "public case must reach HTTP 404 check");
        assert!(!out_a.is_pushed());
        match &out_a {
            MirrorOutcome::SavedNotPushed { reason, .. } => assert!(reason.contains("public"), "unexpected reason: {reason}"),
            _ => panic!("expected SavedNotPushed"),
        }
        assert_eq!(git_cmd(&bare, &["rev-parse", "HEAD"]).unwrap().trim(), remote_head_before);

        // Case B: origin URL differs from confirmed remote.
        let config_mismatch = MirrorConfig {
            folder: journals_dir,
            confirmed_remote: "https://github.com/example-owner/other-repo.git".into(),
        };
        let mut verify_called = false;
        let out_b = mirror_journal_draft(&draft, &config_mismatch, 1_798_156_802, |_| {
            verify_called = true;
            Ok(())
        })
        .unwrap();
        assert!(!out_b.is_pushed());
        assert!(!verify_called, "must not even hit network when remote URL does not match");
        match &out_b {
            MirrorOutcome::SavedNotPushed { reason, .. } => assert!(reason.contains("Remote changed"), "unexpected reason: {reason}"),
            _ => panic!("expected SavedNotPushed"),
        }
        assert_eq!(git_cmd(&bare, &["rev-parse", "HEAD"]).unwrap().trim(), remote_head_before);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_push_url_mismatch_refuses_push() {
        let root = temp_dir("push-url-mismatch");
        let (bare, work, _bare_url) = init_repo_with_bare_remote(&root);
        let journals_dir = work.join("journals");
        fs::create_dir_all(&journals_dir).unwrap();

        let fake_github = "https://github.com/example-owner/example-private.git";
        let evil_push = "https://github.com/evil-owner/public-repo.git";
        let remote_head_before = git_cmd(&bare, &["rev-parse", "HEAD"]).unwrap().trim().to_owned();

        // Fetch URL matches confirmed_remote, but `remote.origin.pushurl` differs.
        git_cmd(&work, &["remote", "set-url", "origin", fake_github]).unwrap();
        git_cmd(&work, &["remote", "set-url", "--push", "origin", evil_push]).unwrap();

        let draft = JournalDraft {
            app_slug: "karya-code".into(),
            sentence: "Push URL override must be refused".into(),
            platform: JournalPlatform::MacOs,
            ..JournalDraft::default()
        };
        let config = MirrorConfig {
            folder: journals_dir.clone(),
            confirmed_remote: fake_github.into(),
        };
        let mut verify_called = false;
        let out_pushurl = mirror_journal_draft(&draft, &config, 1_798_156_901, |_| {
            verify_called = true;
            Ok(())
        })
        .unwrap();
        assert!(!out_pushurl.is_pushed());
        assert!(!verify_called, "must refuse pushurl mismatch before verifying or pushing");
        match &out_pushurl {
            MirrorOutcome::SavedNotPushed { reason, .. } => assert!(reason.contains("Push remote changed"), "unexpected reason: {reason}"),
            _ => panic!("expected SavedNotPushed"),
        }

        // Also verify `url.*.pushInsteadOf` rewrite is caught by `get-url --all --push origin`.
        let local_bare_url = format!("file://{}", bare.to_string_lossy());
        git_cmd(&work, &["config", "--unset-all", "remote.origin.pushurl"]).unwrap();
        git_cmd(&work, &["config", &format!("url.{local_bare_url}.pushInsteadOf"), fake_github]).unwrap();
        let mut verify_called_rewrite = false;
        let out_rewrite = mirror_journal_draft(&draft, &config, 1_798_156_902, |_| {
            verify_called_rewrite = true;
            Ok(())
        })
        .unwrap();
        assert!(!out_rewrite.is_pushed());
        assert!(!verify_called_rewrite, "must refuse pushInsteadOf rewrite before verifying or pushing");
        match &out_rewrite {
            MirrorOutcome::SavedNotPushed { reason, .. } => assert!(reason.contains("Push remote changed"), "unexpected reason: {reason}"),
            _ => panic!("expected SavedNotPushed"),
        }
        assert_eq!(git_cmd(&bare, &["rev-parse", "HEAD"]).unwrap().trim(), remote_head_before);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_index_lock_retry_recovers() {
        let root = temp_dir("index-lock-retry");
        let (_bare, work, _bare_url) = init_repo_with_bare_remote(&root);
        let journals_dir = work.join("journals");
        fs::create_dir_all(&journals_dir).unwrap();

        let fake_github = "https://github.com/example-owner/example-private.git";
        git_cmd(&work, &["remote", "set-url", "origin", fake_github]).unwrap();

        let lock_path = work.join(".git").join("index.lock");
        fs::write(&lock_path, "locked").unwrap();
        let lock_bg = lock_path.clone();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            let _ = fs::remove_file(lock_bg);
        });

        let draft = JournalDraft {
            app_slug: "karya-code".into(),
            sentence: "Commit succeeds after transient index.lock clears".into(),
            platform: JournalPlatform::MacOs,
            ..JournalDraft::default()
        };
        let config = MirrorConfig {
            folder: journals_dir,
            confirmed_remote: fake_github.into(),
        };
        let out = mirror_journal_draft(&draft, &config, 1_798_156_950, |_| {
            Err("stop-before-network".into())
        })
        .unwrap();
        releaser.join().unwrap();

        // If add/commit retried successfully after index.lock vanished, outcome reaches the verify step.
        match &out {
            MirrorOutcome::SavedNotPushed { reason, .. } => {
                assert_eq!(reason, "stop-before-network", "expected commit to succeed after retry, got: {reason}");
            }
            _ => panic!("expected SavedNotPushed at verify step"),
        }
        let committed = git_cmd(&work, &["show", "--name-only", "--pretty=format:", "HEAD"]).unwrap();
        assert!(committed.contains("journals/karya-code/"), "expected entry commit after lock retry: {committed}");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_3_cancel_and_validation_leave_nothing_on_disk() {
        let root = temp_dir("cancel-nothing");
        let data_dir = root.join("data");
        let journals_dir = root.join("journals");
        let ledger = Ledger::in_memory().unwrap();

        // Building/parsing a draft for the card writes zero files.
        let draft = draft_from_sentence("add this to the Kiran Beam journal: the picture stops after a minute on macOS v1.2.3");
        assert_eq!(draft.app_slug, "kiran-beam");
        assert_eq!(draft.platform, JournalPlatform::MacOs);
        assert_eq!(draft.version.as_deref(), Some("1.2.3"));
        assert_eq!(draft.sentence, "the picture stops after a minute on macOS v1.2.3");
        drop(draft);
        assert!(!journal::file_of(&data_dir).exists());
        assert!(!journals_dir.exists());

        // Refusing secret in ANY field writes nothing.
        let secret_draft = JournalDraft {
            app_slug: "karya-code".into(),
            sentence: "Safe sentence".into(),
            code_snippet: "let key = \"sk-ant-api03-TESTSECRET1234567890\";".into(),
            ..JournalDraft::default()
        };
        assert_eq!(record_journal_card_in(&data_dir, &ledger, &secret_draft, 1_000), Err(JournalEntryError::ContainsSecret));
        assert!(!journal::file_of(&data_dir).exists());

        // Refusing >200 combined lines writes nothing.
        let long_draft = JournalDraft {
            app_slug: "karya-code".into(),
            sentence: "Too many lines".into(),
            error_lines: "err\n".repeat(120),
            code_snippet: "code\n".repeat(81),
            ..JournalDraft::default()
        };
        assert!(matches!(long_draft.validate(), Err(JournalEntryError::TooManyLines(201))));
        assert!(record_journal_card_in(&data_dir, &ledger, &long_draft, 1_000).is_err());
        assert!(!journal::file_of(&data_dir).exists());

        // Picture magic-byte mismatch, bad extension, >5MB, >3 pictures are rejected.
        assert_eq!(JournalPicture::from_bytes("fake.png", JPEG_BYTES.to_vec(), None), Err(JournalEntryError::PictureMismatch));
        assert_eq!(JournalPicture::from_bytes("doc.txt", b"hello".to_vec(), None), Err(JournalEntryError::UnsupportedPicture));
        assert_eq!(JournalPicture::from_bytes("big.png", vec![0u8; MAX_PICTURE_BYTES + 1], None), Err(JournalEntryError::PictureTooLarge));
        let mut pics_draft = JournalDraft {
            sentence: "Three pics max".into(),
            ..JournalDraft::default()
        };
        for i in 0..3 {
            pics_draft.add_picture(JournalPicture::from_bytes(&format!("p{i}.jpg"), JPEG_BYTES.to_vec(), None).unwrap()).unwrap();
        }
        assert_eq!(pics_draft.add_picture(JournalPicture::from_bytes("p4.png", PNG_BYTES.to_vec(), None).unwrap()), Err(JournalEntryError::TooManyPictures));

        // Tool parsing validates cleanly.
        let parsed = parse_add_to_journal(&json!({
            "app": "Sushma TV",
            "sentence": "Subtitles overlap on 1080p",
            "platform": "google-tv"
        }))
        .unwrap();
        assert_eq!(parsed.app_slug, "sushma-tv");
        assert_eq!(parsed.platform, JournalPlatform::GoogleTv);
        assert!(parse_add_to_journal(&json!({"sentence": "password=hunter2"})).is_err());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn github_remote_url_normalization() {
        assert_eq!(
            github_web_url_from_remote("https://github.com/kslabs-apps/ks-labs-private.git").as_deref(),
            Some("https://github.com/kslabs-apps/ks-labs-private")
        );
        assert_eq!(
            github_web_url_from_remote("git@github.com:kslabs-apps/ks-labs-private.git").as_deref(),
            Some("https://github.com/kslabs-apps/ks-labs-private")
        );
        assert_eq!(
            github_web_url_from_remote("ssh://git@github.com/kslabs-apps/ks-labs-private").as_deref(),
            Some("https://github.com/kslabs-apps/ks-labs-private")
        );
        assert!(github_web_url_from_remote("https://user:token@github.com/owner/repo.git").is_none());
        assert!(github_web_url_from_remote("https://evil.example/owner/repo.git").is_none());
        assert!(github_web_url_from_remote("https://github.com/owner/repo/extra").is_none());
        assert!(github_web_url_from_remote("https://github.com/owner/../repo").is_none());
    }
}
