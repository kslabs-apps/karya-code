//! Sealed 5-day "Recently deleted" soft-delete store (`<data>/deleted.sealed`).
//!
//! Soft-deletion pairs an entry here with the existing `Event::ThreadArchived { archived: true }`
//! ledger event so Karya Code 1.3.1 sees soft-deleted threads as archived without changing
//! `EVENT_VERSION` (`1`). Restoring ("Bring back") removes the entry here and unarchives the
//! thread. Threads older than 5 days stay hidden out of sight until 1.6.0 removes them after
//! one notice; permanent deletion ("Delete for good") is intentionally out of scope for 1.5.0.

use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::compact::write_atomic_0600;
use crate::ledger::{Event, Ledger, Thread, ThreadId};

/// File name inside the app's data directory.
pub const FILE: &str = "deleted.sealed";
/// Retention window before a soft-deleted thread expires: 5 days in seconds.
pub const RETENTION_SECS: i64 = 5 * 24 * 60 * 60;
/// Instant-archive Undo window in seconds.
pub const ARCHIVE_UNDO_SECS: i64 = 5;

/// One soft-deleted thread and when it was moved to "Recently deleted".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeletedEntry {
    pub thread_id: ThreadId,
    pub deleted_at_secs: i64,
}

/// Set of soft-deleted threads persisted at `<data>/deleted.sealed`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeletedStore {
    #[serde(default)]
    pub entries: Vec<DeletedEntry>,
}

impl DeletedStore {
    /// Marks `thread_id` as soft-deleted at `deleted_at_secs` (updating its timestamp if present).
    pub fn mark_deleted(&mut self, thread_id: ThreadId, deleted_at_secs: i64) {
        if let Some(existing) = self.entries.iter_mut().find(|e| e.thread_id == thread_id) {
            existing.deleted_at_secs = deleted_at_secs;
        } else {
            self.entries.push(DeletedEntry { thread_id, deleted_at_secs });
        }
    }

    /// Removes `thread_id` from "Recently deleted" ("Bring back"). Returns `true` if found.
    pub fn restore(&mut self, thread_id: &ThreadId) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| &e.thread_id != thread_id);
        self.entries.len() != before
    }

    pub fn is_deleted(&self, thread_id: &ThreadId) -> bool {
        self.entries.iter().any(|e| &e.thread_id == thread_id)
    }

    pub fn entry(&self, thread_id: &ThreadId) -> Option<&DeletedEntry> {
        self.entries.iter().find(|e| &e.thread_id == thread_id)
    }

    /// Ids of threads deleted more than 5 days before `now_secs`.
    pub fn expired_ids(&self, now_secs: i64) -> Vec<ThreadId> {
        self.awaiting_removal_ids(now_secs)
    }

    /// Threads hidden beyond the 5-day bring-back window awaiting 1.6.0 first-start removal.
    /// In 1.5.0 their encrypted text stays out of sight until 1.6.0 removes it after one notice.
    pub fn awaiting_removal_ids(&self, now_secs: i64) -> Vec<ThreadId> {
        self.entries
            .iter()
            .filter(|e| now_secs.saturating_sub(e.deleted_at_secs) > RETENTION_SECS)
            .map(|e| e.thread_id.clone())
            .collect()
    }

    /// Entries still within the 5-day bring-back window, newest deletion first.
    pub fn recently_deleted(&self, now_secs: i64) -> Vec<&DeletedEntry> {
        let mut out: Vec<&DeletedEntry> = self
            .entries
            .iter()
            .filter(|e| now_secs.saturating_sub(e.deleted_at_secs) <= RETENTION_SECS)
            .collect();
        out.sort_by_key(|e| std::cmp::Reverse(e.deleted_at_secs));
        out
    }
}

/// Companion ledger event so v1.3.1 sees a soft-deleted thread as archived.
pub fn soft_delete_event(thread: &ThreadId) -> Event {
    Event::ThreadArchived { thread: thread.clone(), archived: true }
}

/// Companion ledger event for "Bring back".
pub fn restore_event(thread: &ThreadId) -> Event {
    Event::ThreadArchived { thread: thread.clone(), archived: false }
}

/// Ledger event for instant archiving (no confirmation prompt).
pub fn archive_event(thread: &ThreadId) -> Event {
    Event::ThreadArchived { thread: thread.clone(), archived: true }
}

/// Ledger event for undoing an archive.
pub fn unarchive_event(thread: &ThreadId) -> Event {
    Event::ThreadArchived { thread: thread.clone(), archived: false }
}

/// New questions are refused while a thread is archived.
pub fn allow_new_question(thread: &Thread) -> bool {
    !thread.archived
}

/// 5-second Undo metadata for an instant archive that restores the thread's original place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveUndo {
    pub thread_id: ThreadId,
    pub original_index: usize,
    pub archived_at_secs: i64,
}

impl ArchiveUndo {
    pub fn new(thread_id: ThreadId, original_index: usize, archived_at_secs: i64) -> Self {
        Self { thread_id, original_index, archived_at_secs }
    }

    /// True while `now_secs` is inside the 5-second Undo window.
    pub fn can_undo(&self, now_secs: i64) -> bool {
        let elapsed = now_secs.saturating_sub(self.archived_at_secs);
        (0..=ARCHIVE_UNDO_SECS).contains(&elapsed)
    }

    /// Restores the thread into `list` at its original place if within the 5-second window.
    pub fn apply_undo(&self, list: &mut Vec<ThreadId>, now_secs: i64) -> bool {
        if !self.can_undo(now_secs) {
            return false;
        }
        if !list.contains(&self.thread_id) {
            let at = self.original_index.min(list.len());
            list.insert(at, self.thread_id.clone());
        }
        true
    }
}

/// Path to `<data>/deleted.sealed`.
pub fn file_path(data: &Path) -> PathBuf {
    data.join(FILE)
}

/// Error returned when saving `<data>/deleted.sealed` is refused or fails.
#[derive(Debug)]
pub enum SaveError {
    /// Existing file is corrupt, unreadable, or sealed with another key — never overwritten.
    LockedOrCorrupt,
    Io(io::Error),
}

impl SaveError {
    /// Translation key in `lang/{en,hi}.json`.
    pub fn message_key(&self) -> &'static str {
        match self {
            SaveError::LockedOrCorrupt => "deleted.error.locked_or_corrupt",
            SaveError::Io(_) => "deleted.error.io",
        }
    }
}

impl fmt::Display for SaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SaveError::LockedOrCorrupt => f.write_str(self.message_key()),
            SaveError::Io(e) => write!(f, "{}: {e}", self.message_key()),
        }
    }
}

impl std::error::Error for SaveError {}

/// Reads and unseals `<data>/deleted.sealed`.
///
/// Missing file returns `Some(DeletedStore::default())`. Corrupt, unreadable, or wrong-key files
/// return `None` without overwriting or deleting the file on disk. Callers MUST NOT overwrite
/// the file after receiving `None`.
pub fn load_checked(ledger: &Ledger, data: &Path) -> Option<DeletedStore> {
    let sealed = match fs::read(file_path(data)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Some(DeletedStore::default()),
        Err(_) => return None,
        Ok(bytes) => bytes,
    };
    let text = ledger.open_deleted(&sealed)?;
    serde_json::from_slice(&text).ok()
}

/// Writes `store` sealed with `ledger`'s key atomically to `<data>/deleted.sealed` (`0600` on Unix).
///
/// Refuses to overwrite if the existing file is corrupt, unreadable, or belongs to another key.
pub fn save(ledger: &Ledger, data: &Path, store: &DeletedStore) -> Result<(), SaveError> {
    if load_checked(ledger, data).is_none() {
        return Err(SaveError::LockedOrCorrupt);
    }
    let text = Zeroizing::new(serde_json::to_vec(store).map_err(|e| SaveError::Io(io::Error::other(e)))?);
    let sealed = ledger.close_deleted(&text).map_err(|e| SaveError::Io(io::Error::other(e)))?;
    write_atomic_0600(&file_path(data), &sealed).map_err(SaveError::Io)
}

/// Saves `updated` only when the prior [`load_checked`] call succeeded (`Some`).
pub fn save_after_load(
    ledger: &Ledger,
    data: &Path,
    loaded: Option<&DeletedStore>,
    updated: &DeletedStore,
) -> Result<(), SaveError> {
    if loaded.is_none() {
        return Err(SaveError::LockedOrCorrupt);
    }
    save(ledger, data, updated)
}

/// Warnings about branches hanging off a thread being deleted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BranchWarnings {
    /// Direct and nested child threads whose `Thread.branch` lineage descends from `target`.
    pub child_threads: Vec<ThreadId>,
    /// Unapplied `karya/*` branch names found in the supplied list.
    pub unapplied_karya_branches: Vec<String>,
}

impl BranchWarnings {
    pub fn is_empty(&self) -> bool {
        self.child_threads.is_empty() && self.unapplied_karya_branches.is_empty()
    }
}

/// Looks up all child sessions (direct and nested) attached to a parent being archived.
pub fn parent_archive_children(threads: &[Thread], parent: &ThreadId) -> Vec<ThreadId> {
    child_branches(threads, parent, &[]).child_threads
}

/// Detects child threads branched from `target` (including nested descendants) and unapplied
/// `karya/*` branches from `git_branches`.
///
/// Pure inspection: never runs git and never touches project files.
pub fn child_branches(
    threads: &[Thread],
    target: &ThreadId,
    git_branches: &[String],
) -> BranchWarnings {
    let mut ancestry = HashSet::new();
    ancestry.insert(target.clone());
    let mut child_threads = Vec::new();
    loop {
        let mut added = false;
        for thread in threads {
            if thread.id == *target || ancestry.contains(&thread.id) {
                continue;
            }
            if thread
                .branch
                .as_ref()
                .is_some_and(|(parent, _)| ancestry.contains(parent))
            {
                ancestry.insert(thread.id.clone());
                child_threads.push(thread.id.clone());
                added = true;
            }
        }
        if !added {
            break;
        }
    }

    let mut seen_branches = HashSet::new();
    let mut unapplied_karya_branches = Vec::new();
    for raw in git_branches {
        let trimmed = raw.trim();
        let normalized = trimmed.strip_prefix("refs/heads/").unwrap_or(trimmed);
        if normalized
            .strip_prefix("karya/")
            .is_some_and(|rest| !rest.is_empty())
            && seen_branches.insert(trimmed.to_owned())
        {
            unapplied_karya_branches.push(trimmed.to_owned());
        }
    }

    BranchWarnings { child_threads, unapplied_karya_branches }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::ledger::{EVENT_VERSION, ProjectId};

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "ks-code-deleted-{label}-{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn make_thread(id: &str, branch: Option<(&str, i64)>) -> Thread {
        Thread {
            id: ThreadId(id.into()),
            project: ProjectId("p".into()),
            title: id.into(),
            branch: branch.map(|(p, s)| (ThreadId(p.into()), s)),
            model: None,
            archived: false,
            private: false,
        }
    }

    #[test]
    fn soft_delete_restore_and_5_day_expiry() {
        assert_eq!(RETENTION_SECS, 5 * 86_400);
        let mut store = DeletedStore::default();
        let t1 = ThreadId("t1".into());
        let t2 = ThreadId("t2".into());
        let base = 1_700_000_000;

        store.mark_deleted(t1.clone(), base);
        store.mark_deleted(t2.clone(), base + 100);
        assert!(store.is_deleted(&t1));
        assert_eq!(store.entry(&t1).unwrap().deleted_at_secs, base);

        // Updating existing entry replaces timestamp without duplicating.
        store.mark_deleted(t1.clone(), base + 50);
        assert_eq!(store.entries.len(), 2);
        assert_eq!(store.entry(&t1).unwrap().deleted_at_secs, base + 50);

        // At exact 5-day mark -> NOT yet expired (still in bring-back window).
        assert!(store.expired_ids(base + 50 + RETENTION_SECS).is_empty());
        assert!(store.awaiting_removal_ids(base + 50 + RETENTION_SECS).is_empty());
        // 1 second past 5 days -> t1 hidden awaiting 1.6.0 removal, t2 still recent.
        let now = base + 50 + RETENTION_SECS + 1;
        assert_eq!(store.expired_ids(now), vec![t1.clone()]);
        assert_eq!(store.awaiting_removal_ids(now), vec![t1.clone()]);
        assert_eq!(
            store.recently_deleted(now).iter().map(|e| &e.thread_id).collect::<Vec<_>>(),
            vec![&t2]
        );

        // Clock skew (future deletion timestamp) never expires.
        assert!(store.expired_ids(base - 10).is_empty());

        // Bring back removes entry.
        assert!(store.restore(&t1));
        assert!(!store.restore(&t1));
        assert!(!store.is_deleted(&t1));
        assert!(store.is_deleted(&t2));
    }

    #[test]
    fn seal_unseal_permissions_domain_and_corrupt_fallback() {
        let dir = TempDir::new("seal");
        let ledger = Ledger::in_memory().unwrap();
        let other = Ledger::in_memory().unwrap();

        // Missing file -> empty default.
        assert_eq!(load_checked(&ledger, &dir.0), Some(DeletedStore::default()));

        let mut store = DeletedStore::default();
        store.mark_deleted(ThreadId("thread-1".into()), 1_700_000_123);
        save(&ledger, &dir.0, &store).unwrap();

        let path = file_path(&dir.0);
        let raw = fs::read(&path).unwrap();
        assert!(!raw.windows(8).any(|w| w == b"thread-1"), "plaintext leaked");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        assert_eq!(load_checked(&ledger, &dir.0), Some(store.clone()));
        assert_eq!(load_checked(&other, &dir.0), None);
        // Wrong key refuses to overwrite.
        assert!(matches!(save(&other, &dir.0, &store), Err(SaveError::LockedOrCorrupt)));

        // Domain separation: compact seal cannot open as deleted.
        let cross = ledger.close_compact(&ThreadId("thread-1".into()), b"{}").unwrap();
        assert!(ledger.open_deleted(&cross).is_none());

        // Corrupt file returns None and refuses save/overwrite cleanly.
        let corrupt = b"corrupt-deleted-sealed";
        fs::write(&path, corrupt).unwrap();
        let loaded = load_checked(&ledger, &dir.0);
        assert_eq!(loaded, None);
        assert!(matches!(
            save_after_load(&ledger, &dir.0, loaded.as_ref(), &store),
            Err(SaveError::LockedOrCorrupt)
        ));
        assert!(matches!(save(&ledger, &dir.0, &store), Err(SaveError::LockedOrCorrupt)));
        assert_eq!(fs::read(&path).unwrap(), corrupt);
    }

    #[test]
    fn v131_ledger_compat_with_thread_archived_event() {
        assert_eq!(EVENT_VERSION, 1);
        let mut ledger = Ledger::in_memory().unwrap();
        let project = ledger.add_project("App", None).unwrap();
        let thread = ledger.start_thread(&project, None).unwrap();
        assert!(!ledger.thread(&thread).unwrap().unwrap().archived);

        let mut store = DeletedStore::default();
        ledger.append(&[soft_delete_event(&thread)]).unwrap();
        store.mark_deleted(thread.clone(), 1_700_000_000);
        assert!(ledger.thread(&thread).unwrap().unwrap().archived);
        assert!(store.is_deleted(&thread));

        ledger.append(&[restore_event(&thread)]).unwrap();
        store.restore(&thread);
        assert!(!ledger.thread(&thread).unwrap().unwrap().archived);
        assert!(!store.is_deleted(&thread));
    }

    #[test]
    fn detects_nested_child_branches_and_unapplied_karya_branches() {
        let threads = vec![
            make_thread("root", None),
            make_thread("child", Some(("root", 5))),
            make_thread("grandchild", Some(("child", 12))),
            make_thread("unrelated", None),
            make_thread("unrelated-child", Some(("unrelated", 3))),
        ];
        let git_branches = vec![
            "main".into(),
            "feat/other".into(),
            "karya/helper-1".into(),
            "refs/heads/karya/helper-2".into(),
            "karya/helper-1".into(),
            "karya/".into(),
        ];

        let warnings = child_branches(&threads, &ThreadId("root".into()), &git_branches);
        assert_eq!(
            warnings.child_threads,
            vec![ThreadId("child".into()), ThreadId("grandchild".into())]
        );
        assert_eq!(
            parent_archive_children(&threads, &ThreadId("root".into())),
            vec![ThreadId("child".into()), ThreadId("grandchild".into())]
        );
        assert_eq!(
            warnings.unapplied_karya_branches,
            vec!["karya/helper-1", "refs/heads/karya/helper-2"]
        );
        assert!(!warnings.is_empty());

        let clean = child_branches(&threads, &ThreadId("unrelated-child".into()), &["main".into()]);
        assert!(clean.is_empty());
    }

    #[test]
    fn instant_archive_undo_restores_original_place_and_refuses_new_questions() {
        let mut ledger = Ledger::in_memory().unwrap();
        let project = ledger.add_project("App", None).unwrap();
        let t1 = ledger.start_thread(&project, None).unwrap();
        let t2 = ledger.start_thread(&project, None).unwrap();
        let t3 = ledger.start_thread(&project, None).unwrap();

        let mut list = vec![t1.clone(), t2.clone(), t3.clone()];
        assert!(allow_new_question(&ledger.thread(&t2).unwrap().unwrap()));

        // Instant archive removes t2 from active list and records index 1.
        let archived_at = 1_700_000_000;
        ledger.append(&[archive_event(&t2)]).unwrap();
        let undo = ArchiveUndo::new(t2.clone(), 1, archived_at);
        list.remove(1);
        assert!(!allow_new_question(&ledger.thread(&t2).unwrap().unwrap()));

        // Within 5 seconds -> Undo restores t2 to index 1.
        assert!(undo.can_undo(archived_at + 5));
        assert!(undo.apply_undo(&mut list, archived_at + 5));
        assert_eq!(list, vec![t1.clone(), t2.clone(), t3.clone()]);
        ledger.append(&[unarchive_event(&t2)]).unwrap();
        assert!(allow_new_question(&ledger.thread(&t2).unwrap().unwrap()));

        // Past 5 seconds -> Undo window expired.
        let mut expired_list = vec![t1, t3];
        assert!(!undo.can_undo(archived_at + 6));
        assert!(!undo.apply_undo(&mut expired_list, archived_at + 6));
        assert_eq!(expired_list.len(), 2);
    }
}
