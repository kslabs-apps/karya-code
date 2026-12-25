//! Per-thread helper task list stored outside the ledger in `<data>/helpers/<thread_id>`,
//! sealed with the ledger's key (`Ledger::close_helpers`). Keeping it outside `conversations.db`
//! ensures older Karya Code releases (e.g. 1.3.1) still open the ledger without unknown events.

use std::io;
use std::path::{Path, PathBuf};

use ks_utility::atomic::write_atomic;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::fallback::FallbackEntry;
use crate::ledger::{HelpersSeal, Ledger, ModelRef};

const DIR: &str = "helpers";

/// Full per-thread helper task list persisted in `<data>/helpers/<thread_id>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelperFile {
    pub next_id: usize,
    #[serde(default)]
    pub records: Vec<HelperRecord>,
    /// Optional per-thread automatic-fallback override (never stored in `conversations.db`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_override: Option<Vec<FallbackEntry>>,
    /// Cumulative billable tokens used per model (`"provider/model"` -> tokens) for paid fallback caps.
    /// Kept in this sealed file so restarting Karya does not reset the cap; `conversations.db` is untouched.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub fallback_usage: std::collections::BTreeMap<String, u64>,
}

impl Default for HelperFile {
    fn default() -> Self {
        HelperFile { next_id: 1, records: Vec::new(), fallback_override: None, fallback_usage: std::collections::BTreeMap::new() }
    }
}

/// Stable map key for `HelperFile::fallback_usage` (provider IDs never contain `/`).
pub fn model_usage_key(model: &ModelRef) -> String {
    format!("{}/{}", model.provider, model.model)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelperRecord {
    pub id: String,
    pub title: String,
    pub task: String,
    pub model: ModelRef,
    #[serde(default)]
    pub steps: Vec<String>,
    #[serde(default)]
    pub last_report: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Commit SHA recorded at the last checkpoint/finish so external branch edits are refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
    pub state: HelperRecordState,
    #[serde(default)]
    pub may_change: bool,
    #[serde(default)]
    pub applied: bool,
    /// Optional 1.6.0+ fields (Review / Settle / Second look / Working folder).
    /// Always optional so released 1.5.0 continues to read HelperRecord without error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub second_look: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_took_changes: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs_review: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_folder: Option<String>,
    /// Project subfolder inside the kept worktree copy (used for running check commands).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_folder: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum HelperRecordState {
    Running,
    Done,
    Waiting {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reset_at: Option<String>,
    },
    Stopped,
    Failed,
    HandedOver {
        to: String,
    },
}

/// Validates a thread id before joining it onto `<data>/helpers/`.
pub fn valid_thread_id(thread: &str) -> bool {
    !thread.is_empty()
        && !thread.contains(['/', '\\', '\0'])
        && !thread.contains("..")
        && !thread.chars().any(char::is_control)
}

pub fn file_path(data: &Path, thread: &str) -> io::Result<PathBuf> {
    if !valid_thread_id(thread) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid thread id"));
    }
    Ok(data.join(DIR).join(thread))
}

/// Loads a thread's sealed helper task list. Returns `HelperFile::default()` when missing.
/// Returns `Err` when corrupt, tampered, or belonging to another key/thread/ledger; callers
/// must NOT overwrite the file after an error.
pub fn load(ledger: &Ledger, data: &Path, thread: &str) -> io::Result<HelperFile> {
    load_with_seal(&ledger.helpers_seal(thread), data, thread)
}

pub(crate) fn load_with_seal(seal: &HelpersSeal, data: &Path, thread: &str) -> io::Result<HelperFile> {
    let path = file_path(data, thread)?;
    let sealed = match std::fs::read(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(HelperFile::default()),
        other => other?,
    };
    let text = seal
        .open(&sealed)
        .ok_or_else(|| io::Error::other("the helper list was changed or belongs to another ledger or thread"))?;
    serde_json::from_slice(&text).map_err(io::Error::other)
}

/// Saves a thread's helper task list atomically (`0700` dir, `0600` file on Unix).
pub fn save(ledger: &Ledger, data: &Path, thread: &str, file: &HelperFile) -> io::Result<()> {
    save_with_seal(&ledger.helpers_seal(thread), data, thread, file)
}

pub(crate) fn save_with_seal(seal: &HelpersSeal, data: &Path, thread: &str, file: &HelperFile) -> io::Result<()> {
    let path = file_path(data, thread)?;
    let text = Zeroizing::new(serde_json::to_vec(file).map_err(io::Error::other)?);
    let sealed = seal.close(&text).map_err(io::Error::other)?;
    let mut folder = std::fs::DirBuilder::new();
    folder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
    folder.create(path.parent().expect("helpers file has a parent dir"))?;
    write_atomic(&path, &sealed)?;
    #[cfg(unix)]
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    Ok(())
}

/// Removes `<data>/helpers/<thread_id>` when a thread is permanently deleted.
/// Currently `Ledger` only archives threads and has no permanent delete; callers must invoke
/// this whenever permanent deletion is added.
pub fn remove(data: &Path, thread: &str) -> io::Result<()> {
    let path = file_path(data, thread)?;
    match std::fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Thread-safe handle to a thread's helper task list. Never overwrites a corrupt file.
pub struct HelperStore {
    disk: Option<(PathBuf, String, HelpersSeal)>,
    pub file: HelperFile,
    writable: bool,
    corrupt: bool,
}

impl HelperStore {
    /// Opens `<data>/helpers/<thread_id>`. If the existing file fails to open, `writable` is set
    /// to `false` and `corrupt` to `true` so nothing ever overwrites it.
    pub fn open(data: PathBuf, thread: String, seal: HelpersSeal) -> HelperStore {
        match load_with_seal(&seal, &data, &thread) {
            Ok(file) => HelperStore { disk: Some((data, thread, seal)), file, writable: true, corrupt: false },
            Err(_) => HelperStore { disk: Some((data, thread, seal)), file: HelperFile::default(), writable: false, corrupt: true },
        }
    }

    pub fn in_memory() -> HelperStore {
        HelperStore { disk: None, file: HelperFile::default(), writable: true, corrupt: false }
    }

    pub fn is_corrupt(&self) -> bool {
        self.corrupt
    }

    pub fn allocate_id(&mut self) -> String {
        let mut n = self.file.next_id.max(1);
        while self.file.records.iter().any(|r| r.id == format!("w{n}")) {
            n += 1;
        }
        self.file.next_id = n + 1;
        format!("w{n}")
    }

    pub fn records(&self) -> &[HelperRecord] {
        &self.file.records
    }

    pub fn record(&self, id: &str) -> Option<&HelperRecord> {
        self.file.records.iter().find(|r| r.id == id)
    }

    pub fn upsert(&mut self, record: HelperRecord) -> io::Result<()> {
        if let Some(existing) = self.file.records.iter_mut().find(|r| r.id == record.id) {
            *existing = record;
        } else {
            self.file.records.push(record);
        }
        self.persist()
    }

    pub fn update(&mut self, id: &str, f: impl FnOnce(&mut HelperRecord)) -> io::Result<()> {
        if let Some(existing) = self.file.records.iter_mut().find(|r| r.id == id) {
            f(existing);
            return self.persist();
        }
        Ok(())
    }

    /// Marks any persisted `Running` record whose id is NOT in `live_ids` as `Stopped`
    /// (used after a crash or app restart when no live owner runs it).
    pub fn stop_orphaned_except(&mut self, live_ids: &std::collections::HashSet<String>) -> io::Result<usize> {
        let mut changed = 0;
        for r in &mut self.file.records {
            if matches!(r.state, HelperRecordState::Running) && !live_ids.contains(&r.id) {
                r.state = HelperRecordState::Stopped;
                changed += 1;
            }
        }
        if changed > 0 {
            self.persist()?;
        }
        Ok(changed)
    }

    pub fn persist(&self) -> io::Result<()> {
        if !self.writable {
            return Ok(());
        }
        let Some((data, thread, seal)) = &self.disk else { return Ok(()) };
        save_with_seal(seal, data, thread, &self.file)
    }

    pub fn fallback_override(&self) -> Option<&[FallbackEntry]> {
        self.file.fallback_override.as_deref()
    }

    pub fn set_fallback_override(&mut self, override_list: Option<Vec<FallbackEntry>>) -> io::Result<()> {
        self.file.fallback_override = override_list;
        self.persist()
    }

    pub fn fallback_usage(&self) -> &std::collections::BTreeMap<String, u64> {
        &self.file.fallback_usage
    }

    pub fn fallback_usage_for(&self, model: &ModelRef) -> u64 {
        self.file.fallback_usage.get(&model_usage_key(model)).copied().unwrap_or(0)
    }

    pub fn add_fallback_usage(&mut self, model: &ModelRef, tokens: u64) -> io::Result<u64> {
        let key = model_usage_key(model);
        let entry = self.file.fallback_usage.entry(key).or_insert(0);
        *entry = entry.saturating_add(tokens);
        let total = *entry;
        if tokens > 0 {
            self.persist()?;
        }
        Ok(total)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::Key;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ks-code-helpers-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn validates_thread_id_paths() {
        for bad in ["", "..", "../x", "a/b", "a\\b", "a\0b", "a\nb"] {
            assert!(!valid_thread_id(bad), "expected invalid: {bad:?}");
            assert!(file_path(Path::new("/tmp"), bad).is_err());
        }
        assert!(valid_thread_id("0123456789abcdef"));
    }

    #[test]
    fn round_trips_sealed_and_never_overwrites_corrupt_file() {
        let dir = temp_dir("roundtrip");
        let key = Key::generate().unwrap();
        let ledger = Ledger::open(&dir, &key).unwrap();
        let thread = "t1";

        let mut store = HelperStore::open(dir.clone(), thread.into(), ledger.helpers_seal(thread));
        assert!(!store.is_corrupt());
        let id1 = store.allocate_id();
        let id2 = store.allocate_id();
        assert_eq!((id1.as_str(), id2.as_str()), ("w1", "w2"));
        store
            .upsert(HelperRecord {
                id: id1.clone(),
                title: "first".into(),
                task: "do work".into(),
                model: ModelRef::new("fake", "wide"),
                steps: vec!["step 1".into()],
                last_report: "ok".into(),
                base: Some("abc".into()),
                branch: Some("karya/t-w1".into()),
                head_sha: Some("def".into()),
                state: HelperRecordState::Waiting { reset_at: Some("in 60s".into()) },
                may_change: true,
                applied: false,
                review_state: None,
                second_look: None,
                settled_at_ms: None,
                settled_took_changes: None,
                needs_review: None,
                work_folder: None,
                check_folder: None,
            })
            .unwrap();

        let loaded = load(&ledger, &dir, thread).unwrap();
        assert_eq!(loaded.next_id, 3);
        assert_eq!(loaded.records.len(), 1);
        assert_eq!(loaded.records[0].state, HelperRecordState::Waiting { reset_at: Some("in 60s".into()) });

        // Corrupt the file and verify loading errors and HelperStore does NOT overwrite it.
        let path = file_path(&dir, thread).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
            let dir_mode = std::fs::metadata(path.parent().unwrap()).unwrap().permissions().mode() & 0o777;
            assert_eq!(dir_mode, 0o700);
        }
        let garbage = b"not-valid-sealed-bytes";
        std::fs::write(&path, garbage).unwrap();
        assert!(load(&ledger, &dir, thread).is_err());

        let mut corrupt_store = HelperStore::open(dir.clone(), thread.into(), ledger.helpers_seal(thread));
        assert!(corrupt_store.is_corrupt());
        corrupt_store
            .upsert(HelperRecord {
                id: "w1".into(),
                title: "overwrite".into(),
                task: "must not happen".into(),
                model: ModelRef::new("fake", "wide"),
                steps: Vec::new(),
                last_report: String::new(),
                base: None,
                branch: None,
                head_sha: None,
                state: HelperRecordState::Done,
                may_change: false,
                applied: false,
                review_state: None,
                second_look: None,
                settled_at_ms: None,
                settled_took_changes: None,
                needs_review: None,
                work_folder: None,
                check_folder: None,
            })
            .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), garbage);

        remove(&dir, thread).unwrap();
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
