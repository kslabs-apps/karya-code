//! Spec 96 offline issue ledger wrapper around [`ks_utility::journal`].
//!
//! Stores two strict JSONL files under `<app_data_dir>/ledger/`:
//! - `user-notes.jsonl` ([`UserNotesJournal`]): user-submitted `Bug | UX Polish | Idea` notes,
//!   auto-tagged with `app = "karya-code"`, `version`, `platform`, and `screen_id`.
//! - `fault-journal.jsonl` ([`FaultJournal`]): toggleable 15-day rolling diagnostics journal
//!   recording only fixed [`EventCode`] values (zero paths, filenames, prompts, or PII).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError, RwLock};

pub use ks_utility::journal::{
    EventCode, FAULT_JOURNAL_FILE, FaultJournal, MAX_AGE_DAYS, MAX_AGE_SECS, NoteKind, NoteMeta, NoteStatus,
    USER_NOTES_FILE, UserNote, UserNotesJournal, ledger_dir,
};

use crate::journal::contains_secret_or_password;

/// Canonical Spec 96 app identifier for Karya Code.
pub const APP_ID: &str = "karya-code";
/// Default screen id when submitting a note from Settings.
pub const SCREEN_SETTINGS: &str = "settings";

/// All selectable note categories in UI order.
pub const ALL_NOTE_KINDS: [NoteKind; 3] = [NoteKind::Bug, NoteKind::UxPolish, NoteKind::Idea];

/// Errors returned when saving a user note to `user-notes.jsonl`.
#[derive(Debug)]
pub enum NoteSaveError {
    Empty,
    ContainsSecret,
    Io(io::Error),
}

impl From<io::Error> for NoteSaveError {
    fn from(err: io::Error) -> Self {
        NoteSaveError::Io(err)
    }
}

/// Returns the current Unix timestamp in seconds.
pub fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Builds auto-tagged [`NoteMeta`] with `app = "karya-code"`.
pub fn note_meta(version: &str, platform: &str, screen_id: &str) -> NoteMeta {
    NoteMeta {
        app: APP_ID.to_owned(),
        version: version.to_owned(),
        platform: platform.to_owned(),
        screen_id: screen_id.to_owned(),
    }
}

/// Returns `<app_data_dir>/ledger/user-notes.jsonl`.
pub fn user_notes_path(app_data_dir: &Path) -> PathBuf {
    ledger_dir(app_data_dir).join(USER_NOTES_FILE)
}

/// Returns `<app_data_dir>/ledger/fault-journal.jsonl`.
pub fn fault_journal_path(app_data_dir: &Path) -> PathBuf {
    ledger_dir(app_data_dir).join(FAULT_JOURNAL_FILE)
}

/// Appends an offline user note to `<app_data_dir>/ledger/user-notes.jsonl`.
pub fn save_user_note(
    app_data_dir: &Path,
    now_secs: i64,
    kind: NoteKind,
    version: &str,
    platform: &str,
    screen_id: &str,
    text: &str,
) -> Result<UserNote, NoteSaveError> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(NoteSaveError::Empty);
    }
    if contains_secret_or_password(trimmed) {
        return Err(NoteSaveError::ContainsSecret);
    }
    let dir = ledger_dir(app_data_dir);
    let mut journal = UserNotesJournal::load(&dir)?;
    let meta = note_meta(version, platform, screen_id);
    let saved = journal.add(now_secs, kind, &meta, trimmed).clone();
    journal.save(&dir)?;
    Ok(saved)
}

/// Loads all unharvested (`Open`) offline user notes from `<app_data_dir>/ledger/user-notes.jsonl`.
pub fn load_open_notes(app_data_dir: &Path) -> Vec<UserNote> {
    let dir = ledger_dir(app_data_dir);
    UserNotesJournal::load(&dir)
        .map(|j| j.open_notes().into_iter().cloned().collect())
        .unwrap_or_default()
}

/// Loads `<app_data_dir>/ledger/fault-journal.jsonl`, applying the 15-day prune and `enabled` flag.
pub fn load_fault_journal(app_data_dir: &Path, enabled: bool, now_secs: i64) -> FaultJournal {
    let dir = ledger_dir(app_data_dir);
    let mut journal = FaultJournal::load(&dir, now_secs).unwrap_or_default();
    journal.enabled = enabled;
    journal
}

struct Config {
    data_dir: Option<PathBuf>,
    enabled: bool,
}

fn config() -> &'static RwLock<Config> {
    static CONFIG: OnceLock<RwLock<Config>> = OnceLock::new();
    CONFIG.get_or_init(|| RwLock::new(Config { data_dir: None, enabled: true }))
}

fn write_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Sets the app's data folder and whether automatic fault recording is enabled.
pub fn configure(app_data_dir: PathBuf, enabled: bool) {
    if let Ok(mut cfg) = config().write() {
        cfg.data_dir = Some(app_data_dir);
        cfg.enabled = enabled;
    }
}

/// Turns automatic fault recording on or off at runtime.
pub fn set_enabled(enabled: bool) {
    if let Ok(mut cfg) = config().write() {
        cfg.enabled = enabled;
    }
}

/// Whether automatic fault recording is currently enabled.
pub fn is_enabled() -> bool {
    config().read().is_ok_and(|cfg| cfg.enabled)
}

/// Records one anonymized [`EventCode`] into `<app_data_dir>/ledger/fault-journal.jsonl` when `enabled`.
///
/// When `enabled` is `false`, nothing is written and no directory/file is created.
pub fn record_fault(app_data_dir: &Path, enabled: bool, now_secs: i64, code: EventCode) -> io::Result<()> {
    if !enabled {
        return Ok(());
    }
    let _guard = write_lock().lock().unwrap_or_else(PoisonError::into_inner);
    let dir = ledger_dir(app_data_dir);
    let mut journal = FaultJournal::load(&dir, now_secs)?;
    journal.enabled = true;
    journal.record(now_secs, code);
    journal.save(&dir)
}

/// Records `code` into the configured app data directory if recording is enabled.
///
/// Errors are ignored so diagnostics never mask the original fault.
pub fn record_fault_configured(code: EventCode) {
    let target = config()
        .read()
        .ok()
        .filter(|cfg| cfg.enabled)
        .and_then(|cfg| cfg.data_dir.clone());
    if let Some(dir) = target {
        let _ = record_fault(&dir, true, now_secs(), code);
    }
}

/// Records `code` into `app_data_dir` when automatic fault recording is enabled.
///
/// Errors are ignored so diagnostics never mask the original fault.
pub(crate) fn record_fault_in_if_enabled(app_data_dir: &Path, code: EventCode) {
    if !is_enabled() {
        return;
    }
    let _ = record_fault(app_data_dir, true, now_secs(), code);
}

pub(crate) fn is_disk_full_io(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::StorageFull
        || (cfg!(unix) && err.raw_os_error() == Some(28))
        || (cfg!(windows) && err.raw_os_error() == Some(112))
}

pub(crate) fn is_disk_full_sqlite(err: &rusqlite::Error) -> bool {
    err.sqlite_error_code() == Some(rusqlite::ErrorCode::DiskFull)
}

pub(crate) fn record_io_fault_in(app_data_dir: &Path, err: &io::Error) {
    if is_disk_full_io(err) {
        record_fault_in_if_enabled(app_data_dir, EventCode::OpDiskFull);
    }
}

pub(crate) fn record_io_fault_configured(err: &io::Error) {
    if is_disk_full_io(err) {
        record_fault_configured(EventCode::OpDiskFull);
    }
}

pub(crate) fn record_sqlite_fault_in(app_data_dir: &Path, err: &rusqlite::Error) {
    if is_disk_full_sqlite(err) {
        record_fault_in_if_enabled(app_data_dir, EventCode::OpDiskFull);
    }
}

/// Deletes `<app_data_dir>/ledger/fault-journal.jsonl` if present.
pub fn clear_fault_journal(app_data_dir: &Path) -> io::Result<()> {
    let path = fault_journal_path(app_data_dir);
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ks-code-offline-ledger-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn saves_auto_tagged_user_notes_across_all_kinds_and_survives_15_days() {
        let dir = temp_dir("notes");
        let base_ts = 1_700_000_000i64;

        for (i, kind) in ALL_NOTE_KINDS.into_iter().enumerate() {
            let note = save_user_note(
                &dir,
                base_ts + i as i64,
                kind,
                "1.10.0",
                "macos",
                SCREEN_SETTINGS,
                &format!("Sample note {}", kind.as_str()),
            )
            .expect("note should save");
            assert_eq!(note.app, "karya-code");
            assert_eq!(note.version, "1.10.0");
            assert_eq!(note.platform, "macos");
            assert_eq!(note.screen_id, "settings");
            assert_eq!(note.kind, kind);
            assert_eq!(note.status, NoteStatus::Open);
        }

        let path = user_notes_path(&dir);
        assert!(path.is_file(), "expected user-notes.jsonl at {}", path.display());

        let open = load_open_notes(&dir);
        assert_eq!(open.len(), 3);

        // Open notes must never be pruned before harvest_ack even past 15 days.
        let mut loaded = UserNotesJournal::load(&ledger_dir(&dir)).unwrap();
        let removed = loaded.prune_harvested(base_ts + MAX_AGE_SECS * 3, MAX_AGE_SECS);
        assert_eq!(removed, 0);
        assert_eq!(loaded.open_notes().len(), 3);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_empty_and_secret_bearing_user_notes() {
        let dir = temp_dir("reject");
        assert!(matches!(
            save_user_note(&dir, 1_700_000_000, NoteKind::Bug, "1.10.0", "macos", SCREEN_SETTINGS, "   "),
            Err(NoteSaveError::Empty)
        ));
        assert!(matches!(
            save_user_note(
                &dir,
                1_700_000_000,
                NoteKind::Bug,
                "1.10.0",
                "macos",
                SCREEN_SETTINGS,
                "key is sk-ant-api03-abcdefghijklmnopqrstuvwxyz1234567890"
            ),
            Err(NoteSaveError::ContainsSecret)
        ));
        assert!(!user_notes_path(&dir).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fault_journal_respects_toggle_and_15_day_prune_and_clear() {
        let dir = temp_dir("faults");
        let now = 1_700_000_000i64;
        let old = now - MAX_AGE_SECS - 60;

        // Disabled mode records nothing and creates no file.
        record_fault(&dir, false, now, EventCode::SettingsRecovered).unwrap();
        assert!(!fault_journal_path(&dir).exists());

        // Enabled mode persists entries and prunes entries older than 15 days.
        record_fault(&dir, true, old, EventCode::IndexRecovered).unwrap();
        record_fault(&dir, true, now, EventCode::DbLockRetry).unwrap();
        let loaded = load_fault_journal(&dir, true, now);
        assert_eq!(loaded.entries.len(), 1);
        assert_eq!(loaded.entries[0].code, EventCode::DbLockRetry);

        // Clear removes file and is idempotent.
        clear_fault_journal(&dir).unwrap();
        assert!(!fault_journal_path(&dir).exists());
        clear_fault_journal(&dir).unwrap();

        let _ = fs::remove_dir_all(&dir);
    }
}
