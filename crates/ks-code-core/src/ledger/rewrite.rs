//! Crash-safe ledger rewrite for permanent deletion and "Clear all chats" (`09a` §§5–7).
//!
//! Writes a fresh SQLite ledger file (`conversations.db.rewriting`) with the **exact same
//! `ledger` UUID and `key` id** so `model-keys.json` and every other sealed side file remain
//! readable, preserves original `seq` numbers, anchors the tail so `seq` never goes backwards,
//! verifies the rewritten file read-only before swapping, and swaps atomically with crash
//! recovery on startup (`recover_rewrite_files`).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde_json::Value;

use super::event::{EVENT_VERSION, Event, NoteId, ProjectId, Seq, ThreadId};
use super::leases::{BEFORE_FIRST, Leases, Stored, read_event};
use super::seal::{End, Place, Seal};
use super::{FILE, Ledger, LedgerError, Locked, MEMORY, Result, attach, pen, schema, views};

const REWRITING_SUFFIX: &str = ".rewriting";
const OLD_SUFFIX: &str = ".old";
const WAL_SUFFIX: &str = "-wal";
const SHM_SUFFIX: &str = "-shm";
/// The new file is written without a WAL. A journal that a crash left would be played back into the next new file.
const JOURNAL_SUFFIX: &str = "-journal";
const RENAME_RETRIES: usize = 10;
const RENAME_RETRY_DELAY: Duration = Duration::from_millis(50);

/// Summary returned by [`Ledger::rewrite_deleting`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RewriteReport {
    /// Every deleted thread, including transitively branched descendants.
    pub dropped_threads: Vec<ThreadId>,
    /// Every note belonging to a deleted thread (used to prune `settings.pinned`).
    pub dropped_notes: Vec<NoteId>,
}

type ThreadRow = (String, String, String, Option<String>, Option<Seq>, Option<String>, Option<String>, bool, bool);
type MessageRow = (Seq, String, String, String, String, Option<String>, Option<String>);
type ToolCallRow = (Seq, String, String, String, Option<String>, Option<Seq>);
type TurnRow = (Seq, String, String, String, String, Option<String>, Option<String>, Option<Seq>, String);

/// Snapshot of surviving views used to verify `.rewriting` matches pre-rewrite state identically.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SurvivingSnapshot {
    projects: Vec<(String, String, Option<String>)>,
    threads: Vec<ThreadRow>,
    messages: Vec<MessageRow>,
    tool_calls: Vec<ToolCallRow>,
    model_switches: Vec<(Seq, String, String, String)>,
    turns: Vec<TurnRow>,
    specs: Vec<(Seq, String, String, Option<String>)>,
    notes: Vec<(Seq, String, String, String)>,
    agreed: Vec<(String, String)>,
}

fn side_path(base: &Path, suffix: &str) -> PathBuf {
    let mut os = base.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

fn remove_if_exists(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(LedgerError::File(e)),
    }
}

fn remove_side_files(base: &Path) -> Result<()> {
    remove_if_exists(&side_path(base, WAL_SUFFIX))?;
    remove_if_exists(&side_path(base, SHM_SUFFIX))?;
    remove_if_exists(&side_path(base, JOURNAL_SUFFIX))?;
    Ok(())
}

fn sync_file(path: &Path) -> Result<()> {
    // Win32 FlushFileBuffers requires GENERIC_WRITE; opening read-only fails with os error 5.
    let file = fs::File::options().write(true).open(path).map_err(LedgerError::File)?;
    file.sync_all().map_err(LedgerError::File)
}

fn sync_dir(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        fs::File::open(dir).and_then(|f| f.sync_all()).map_err(LedgerError::File)?;
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
    }
    Ok(())
}

fn rename_with_retry(from: &Path, to: &Path) -> Result<()> {
    let mut last_err = None;
    for attempt in 0..RENAME_RETRIES {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) => {
                let retryable = cfg!(windows) || matches!(e.kind(), io::ErrorKind::PermissionDenied | io::ErrorKind::WouldBlock);
                if !retryable || attempt + 1 == RENAME_RETRIES {
                    return Err(LedgerError::File(e));
                }
                last_err = Some(e);
                thread::sleep(RENAME_RETRY_DELAY);
            }
        }
    }
    Err(LedgerError::File(last_err.unwrap_or_else(|| io::Error::other("rename failed"))))
}

fn create_private_file(path: &Path) -> Result<()> {
    let mut options = fs::File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path).map(|_| ()).map_err(LedgerError::File)
}

/// Light structural validity check for crash recovery (header, application_id, user_version, schema).
pub(super) fn db_looks_valid(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else { return false };
    if meta.len() < 100 {
        return false;
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let Ok(conn) = Connection::open_with_flags(path, flags) else { return false };
    let Ok(app_id) = conn.query_row("PRAGMA application_id", [], |r| r.get::<_, i64>(0)) else { return false };
    let Ok(version) = conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)) else { return false };
    if app_id != i64::from(schema::APPLICATION_ID) || !(2..=schema::NEWEST).contains(&version) {
        return false;
    }
    let tables: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_schema WHERE type = 'table' AND name IN ('events', 'ledger_meta')",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if tables != 2 {
        return false;
    }
    conn.query_row("PRAGMA quick_check(1)", [], |r| r.get::<_, String>(0))
        .is_ok_and(|res| res == "ok")
}

/// Whether a structurally valid `conversations.db.old` fallback exists in `folder`.
pub(super) fn has_valid_old(folder: &Path) -> bool {
    let old = side_path(&folder.join(FILE), OLD_SUFFIX);
    old.exists() && db_looks_valid(&old)
}

/// Restores `conversations.db.old` over `conversations.db` when the new file fails full chain verification.
pub(super) fn restore_old_db(folder: &Path) -> Result<()> {
    let db = folder.join(FILE);
    let old = side_path(&db, OLD_SUFFIX);
    remove_side_files(&db)?;
    remove_if_exists(&db)?;
    rename_with_retry(&old, &db)?;
    sync_dir(folder)?;
    Ok(())
}

/// Deletes `conversations.db.old` (and its side files) only after the new file has passed full
/// key-authenticated chain verification.
pub(super) fn remove_old_after_verified(folder: &Path) -> Result<()> {
    let old = side_path(&folder.join(FILE), OLD_SUFFIX);
    if old.exists() {
        remove_side_files(&old)?;
        remove_if_exists(&old)?;
        sync_dir(folder)?;
    }
    Ok(())
}

/// Recovers any half-finished rewrite swap for one database file (`conversations.db` or
/// `conversations.before-connected.db`).
fn recover_single_db(db: &Path) -> Result<bool> {
    let rewriting = side_path(db, REWRITING_SUFFIX);
    let old = side_path(db, OLD_SUFFIX);
    let mut changed = false;

    for stray in [
        side_path(&old, WAL_SUFFIX),
        side_path(&old, SHM_SUFFIX),
        side_path(&rewriting, WAL_SUFFIX),
        side_path(&rewriting, SHM_SUFFIX),
        side_path(&rewriting, JOURNAL_SUFFIX),
    ] {
        if stray.exists() {
            remove_if_exists(&stray)?;
            changed = true;
        }
    }

    let has_db = db.exists();
    let has_rewriting = rewriting.exists();
    let has_old = old.exists();

    match (has_db, has_old, has_rewriting) {
        // State 1: crash before swap (`db` + `.rewriting`).
        (true, false, true) => {
            remove_if_exists(&rewriting)?;
            changed = true;
        }
        // State 2: crash mid-swap (`.old` present, `db` missing, with or without `.rewriting`).
        (false, true, _) => {
            remove_side_files(db)?;
            rename_with_retry(&old, db)?;
            if has_rewriting {
                remove_if_exists(&rewriting)?;
            }
            changed = true;
        }
        // States 3 & 4: `db` + `.old` both exist (with or without stray `.rewriting`).
        (true, true, _) => {
            if has_rewriting {
                remove_if_exists(&rewriting)?;
                changed = true;
            }
            if !db_looks_valid(db) && db_looks_valid(&old) {
                // State 4: corrupt `db` + valid `.old`.
                remove_side_files(db)?;
                remove_if_exists(db)?;
                rename_with_retry(&old, db)?;
                changed = true;
            }
            // State 3: both structurally valid — keep `.old` until full key-authenticated chain
            // verification passes (`Locked::unlock_as` or `ChainVerifier::verify_and_remove_old`).
        }
        _ => {}
    }

    Ok(changed)
}

/// Completes or rolls back any interrupted ledger rewrite in `folder`.
///
/// Caller MUST hold `conversations.lock`.
pub(crate) fn recover_rewrite_files_locked(folder: &Path) -> Result<()> {
    let mut changed = recover_single_db(&folder.join(FILE))?;
    changed |= recover_single_db(&folder.join(BEFORE_FIRST))?;
    if changed {
        sync_dir(folder)?;
    }
    Ok(())
}

/// Completes or rolls back any interrupted ledger rewrite in `folder` after acquiring
/// `conversations.lock`. Refuses with [`LedgerError::InUse`] if another live process holds the
/// lock.
pub fn recover_rewrite_files(folder: &Path) -> Result<()> {
    let _lock = match super::take_lock(folder) {
        Ok(Some(held)) => held,
        Ok(None) => {
            let err = LedgerError::InUse;
            super::record_ledger_error(folder, &err);
            return Err(err);
        }
        Err(e) => {
            super::record_ledger_error(folder, &e);
            return Err(e);
        }
    };
    recover_rewrite_files_locked(folder).inspect_err(|e| super::record_ledger_error(folder, e))
}

/// Transitively expands `seed` with every descendant `ThreadBranched` thread.
fn expand_drop_threads(conn: &Connection, seed: &HashSet<ThreadId>) -> Result<HashSet<ThreadId>> {
    let mut q = conn.prepare("SELECT id, parent FROM threads")?;
    let rows: Vec<(String, Option<String>)> = q
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut dropped: HashSet<ThreadId> = seed.clone();
    loop {
        let mut added = false;
        for (id, parent) in &rows {
            if let Some(p) = parent
                && dropped.contains(&ThreadId(p.clone()))
                && dropped.insert(ThreadId(id.clone()))
            {
                added = true;
            }
        }
        if !added {
            break;
        }
    }
    Ok(dropped)
}

fn decode_all_events(conn: &Connection, seal: &Seal, expected_end: End) -> Result<Vec<Stored>> {
    let mut out = Vec::new();
    each_event(conn, seal, expected_end, |stored| {
        out.push(stored);
        Ok(())
    })?;
    Ok(out)
}

/// Goes through every event of the file, whole, one after the other.
fn each_event(conn: &Connection, seal: &Seal, expected_end: End, mut each: impl FnMut(Stored) -> Result<()>) -> Result<()> {
    let mut end = End::default();
    let mut q = conn.prepare("SELECT seq, at_ms, version, sealed FROM disk.events ORDER BY seq")?;
    let mut rows = q.query([])?;
    while let Some(row) = rows.next()? {
        let place = Place { seq: row.get(0)?, at_ms: row.get(1)?, version: row.get(2)? };
        let blob = row.get_ref(3)?.as_blob().map_err(rusqlite::Error::from)?;
        let (payload, next) = seal.open_event(&place, &end, blob)?;
        each(read_event(place, &payload)?)?;
        end = next;
    }
    if end != expected_end {
        return Err(LedgerError::BadEvent { seq: expected_end.seq, reason: "events are missing at the end".into() });
    }
    Ok(())
}

fn snapshot_surviving(conn: &Connection, dropped: &HashSet<ThreadId>, remove_all_projects: bool) -> Result<SurvivingSnapshot> {
    let keep_thread = |id: &str| !remove_all_projects && !dropped.contains(&ThreadId(id.to_owned()));

    let projects = if remove_all_projects {
        Vec::new()
    } else {
        let mut q = conn.prepare("SELECT id, name, folder FROM projects ORDER BY id")?;
        q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?
    };

    let threads = {
        let mut q = conn.prepare(
            "SELECT id, project, title, parent, branch_seq, provider, model, archived, private FROM threads ORDER BY id",
        )?;
        let rows: Vec<_> = q
            .query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        rows.into_iter().filter(|r| keep_thread(&r.0)).collect()
    };

    let messages = {
        let mut q = conn.prepare("SELECT seq, id, thread, role, text, provider, model FROM messages ORDER BY seq")?;
        let rows: Vec<_> = q
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))?
            .collect::<rusqlite::Result<_>>()?;
        rows.into_iter().filter(|r| keep_thread(&r.2)).collect()
    };

    let tool_calls = {
        let mut q = conn.prepare(
            "SELECT seq, id, thread, name, status, finished_seq FROM tool_calls ORDER BY seq",
        )?;
        let rows: Vec<_> = q
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?
            .collect::<rusqlite::Result<_>>()?;
        rows.into_iter().filter(|r| keep_thread(&r.2)).collect()
    };

    let model_switches = {
        let mut q = conn.prepare("SELECT seq, thread, provider, model FROM model_switches ORDER BY seq")?;
        let rows: Vec<_> = q
            .query_map([], |r| Ok((r.get(0)?, r.get::<_, String>(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        rows.into_iter().filter(|r| keep_thread(&r.1)).collect()
    };

    let turns = {
        let mut q = conn.prepare(
            "SELECT seq, id, thread, provider, model, outcome, detail, ended_seq, mode FROM turns ORDER BY seq",
        )?;
        let rows: Vec<_> = q
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?)))?
            .collect::<rusqlite::Result<_>>()?;
        rows.into_iter().filter(|r| keep_thread(&r.2)).collect()
    };

    let specs = {
        let mut q = conn.prepare("SELECT seq, thread, text, path FROM specs ORDER BY seq")?;
        let rows: Vec<_> = q
            .query_map([], |r| Ok((r.get(0)?, r.get::<_, String>(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        rows.into_iter().filter(|r| keep_thread(&r.1)).collect()
    };

    let notes = {
        let mut q = conn.prepare("SELECT seq, id, thread, text FROM notes ORDER BY seq")?;
        let rows: Vec<_> = q
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        rows.into_iter().filter(|r| keep_thread(&r.2)).collect()
    };

    let agreed = if remove_all_projects {
        Vec::new()
    } else {
        let mut q = conn.prepare("SELECT project, provider FROM agreed ORDER BY project, provider")?;
        q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?
    };

    Ok(SurvivingSnapshot { projects, threads, messages, tool_calls, model_switches, turns, specs, notes, agreed })
}

struct FilteredEvents {
    kept: Vec<Stored>,
    dropped_notes: Vec<NoteId>,
}

fn filter_events(
    events: Vec<Stored>,
    dropped: &HashSet<ThreadId>,
    remove_all_projects: bool,
    old_end_seq: Seq,
    anchor_thread: Option<(ThreadId, bool)>,
    anchor_project: Option<(ProjectId, String)>,
    now_ms: i64,
) -> FilteredEvents {
    if remove_all_projects {
        let mut dropped_notes = Vec::new();
        let mut seen = HashSet::new();
        for stored in &events {
            if let Event::NoteAdded { note, .. } = &stored.event
                && seen.insert(note.clone())
            {
                dropped_notes.push(note.clone());
            }
        }
        return FilteredEvents { kept: Vec::new(), dropped_notes };
    }

    let mut note_thread: HashMap<NoteId, ThreadId> = HashMap::new();
    let mut dropped_notes = Vec::new();
    let mut seen_notes = HashSet::new();
    let mut kept = Vec::with_capacity(events.len());

    for stored in events {
        if let Event::NoteAdded { note, thread, .. } = &stored.event {
            note_thread.insert(note.clone(), thread.clone());
        }
        let drop_it = match &stored.event {
            Event::NoteRemoved { note } => note_thread.get(note).is_some_and(|t| dropped.contains(t)),
            event => event.thread().is_some_and(|t| dropped.contains(t)),
        };
        if drop_it {
            if let Event::NoteAdded { note, .. } = &stored.event
                && seen_notes.insert(note.clone())
            {
                dropped_notes.push(note.clone());
            }
            continue;
        }
        kept.push(stored);
    }

    // Never let `end.seq` move backwards when kept events remain: append one idempotent anchor
    // event at `old_end_seq` so future events get `old_end_seq + 1`.
    if let Some(last) = kept.last()
        && last.seq < old_end_seq
    {
        let anchor = if let Some((thread, archived)) = anchor_thread {
            Some(Event::ThreadArchived { thread, archived })
        } else {
            anchor_project.map(|(project, name)| Event::ProjectRenamed { project, name })
        };
        if let Some(event) = anchor {
            kept.push(Stored { seq: old_end_seq, at_ms: now_ms, event });
        }
    }

    FilteredEvents { kept, dropped_notes }
}

fn write_rewritten_conn(
    conn: &mut Connection,
    seal: &Seal,
    key_id_bytes: &[u8],
    new_owner: i64,
    leases: Option<&Leases>,
    kept: &[Stored],
    write_version: i64,
) -> Result<End> {
    let ledger_id = seal.ledger_id();
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    for step in schema::STEPS {
        step(&tx)?;
    }
    tx.execute(
        "INSERT INTO disk.ledger_meta VALUES ('ledger', ?1), ('key', ?2)",
        params![ledger_id, key_id_bytes],
    )?;
    schema::set_owner(&tx, new_owner)?;
    if let Some(leases) = leases {
        leases.write_to(&tx, seal)?;
    }

    let mut end = End::default();
    let mut wrote_v2 = false;
    for stored in kept {
        let payload = stored.event.encode_for(write_version).map_err(|reason| LedgerError::BadEvent { seq: stored.seq, reason })?;
        let place = Place { seq: stored.seq, at_ms: stored.at_ms, version: write_version };
        let (record, next) = seal.close_event(&place, &end, &payload)?;
        super::leases::insert(&tx, &place, &record)?;
        if write_version == EVENT_VERSION {
            wrote_v2 = true;
        }
        end = next;
    }

    schema::set_head(&tx, seal, &end)?;
    tx.pragma_update(Some("disk"), "application_id", schema::APPLICATION_ID)?;
    tx.pragma_update(Some("disk"), "user_version", if wrote_v2 { schema::NEWEST } else { 2 })?;
    tx.commit()?;
    Ok(end)
}

/// Opens `path` read-only with an in-memory main database for verification.
fn attach_readonly(path: &Path) -> Result<Connection> {
    let conn = Connection::open_in_memory_with_flags(
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_URI,
    )?;
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    conn.pragma_update(None, "foreign_keys", true)?;
    conn.pragma_update(None, "trusted_schema", false)?;
    let path_str = path.to_str().ok_or(LedgerError::Refused("the folder's name is no Unicode text"))?;
    let normalized = if cfg!(windows) {
        path_str.replace('\\', "/")
    } else {
        path_str.to_owned()
    };
    let uri = format!("file:{}?mode=ro", normalized.replace('%', "%25").replace('?', "%3f").replace('#', "%23"));
    conn.execute("ATTACH ?1 AS disk", [uri])?;
    Ok(conn)
}

struct ExpectedRewrite<'a> {
    key_id: &'a [u8],
    end_floor: Option<Seq>,
    dropped: &'a HashSet<ThreadId>,
    snapshot: &'a SurvivingSnapshot,
    kept: &'a [Stored],
    remove_all_projects: bool,
}

fn verify_rewritten_conn(
    conn: &mut Connection,
    seal: &Seal,
    expected: &ExpectedRewrite<'_>,
) -> Result<End> {
    schema::check(conn, schema::NEWEST)?;
    let got_ledger: Vec<u8> = conn
        .query_row("SELECT value FROM disk.ledger_meta WHERE key = 'ledger'", [], |r| r.get(0))
        .optional()?
        .ok_or(LedgerError::NotALedger)?;
    if got_ledger.as_slice() != seal.ledger_id() {
        return Err(LedgerError::Refused("rewritten ledger UUID mismatch"));
    }
    let got_key: Vec<u8> = conn
        .query_row("SELECT value FROM disk.ledger_meta WHERE key = 'key'", [], |r| r.get(0))
        .optional()?
        .ok_or(LedgerError::NotALedger)?;
    if got_key.as_slice() != expected.key_id {
        return Err(LedgerError::Refused("rewritten key id mismatch"));
    }
    let new_end = views::rebuild(conn, seal)?;
    if let Some(floor) = expected.end_floor {
        if new_end.seq < floor {
            return Err(LedgerError::Refused("rewritten ledger seq ceiling went backwards"));
        }
    } else if new_end != End::default() {
        return Err(LedgerError::Refused("empty rewritten ledger must reset head to default"));
    }

    // Every event that was kept is there with everything in it, in its place, and nothing else: no event of a dropped
    // thread. What tools were given and what they answered is in no view, so this is what compares it.
    let mut wanted = expected.kept.iter();
    each_event(conn, seal, new_end, |stored| {
        if let Some(t) = stored.event.thread()
            && (expected.remove_all_projects || expected.dropped.contains(t))
        {
            return Err(LedgerError::Refused("dropped thread event survived rewrite"));
        }
        if wanted.next() != Some(&stored) {
            return Err(LedgerError::Refused("an event changed during rewrite"));
        }
        Ok(())
    })?;
    if wanted.next().is_some() {
        return Err(LedgerError::Refused("an event is missing after rewrite"));
    }

    let got_snapshot = snapshot_surviving(conn, &HashSet::new(), false)?;
    if got_snapshot != *expected.snapshot {
        return Err(LedgerError::Refused("surviving ledger state changed during rewrite"));
    }
    Ok(new_end)
}

enum BackupPlan {
    None,
    Remove,
    Replace { rewriting: PathBuf, target: PathBuf },
}

fn prepare_before_connected(
    folder: &Path,
    seal: &Seal,
    dropped: &HashSet<ThreadId>,
    remove_all_projects: bool,
    now_ms: i64,
    write_version: i64,
) -> Result<BackupPlan> {
    let backup = folder.join(BEFORE_FIRST);
    if !backup.exists() {
        return Ok(BackupPlan::None);
    }
    let mut src = attach_readonly(&backup)?;
    schema::check(&src, schema::NEWEST)?;
    let src_ledger: Vec<u8> = src
        .query_row("SELECT value FROM disk.ledger_meta WHERE key = 'ledger'", [], |r| r.get(0))
        .optional()?
        .ok_or(LedgerError::NotALedger)?;
    if src_ledger.as_slice() != seal.ledger_id() {
        return Err(LedgerError::Refused("before-connected backup belongs to another ledger"));
    }
    let src_key: Vec<u8> = src
        .query_row("SELECT value FROM disk.ledger_meta WHERE key = 'key'", [], |r| r.get(0))
        .optional()?
        .ok_or(LedgerError::NotALedger)?;
    let old_owner = schema::owner(&src)?;
    let old_leases = Leases::read(&src, seal)?;
    let old_end = views::rebuild(&mut src, seal)?;
    let events = decode_all_events(&src, seal, old_end)?;
    let backup_dropped = expand_drop_threads(&src, dropped)?;
    let expected = snapshot_surviving(&src, &backup_dropped, remove_all_projects)?;
    let anchor_thread = expected.threads.first().map(|t| (ThreadId(t.0.clone()), t.7));
    let anchor_project = expected.projects.first().map(|p| (ProjectId(p.0.clone()), p.1.clone()));
    let filtered = filter_events(events, &backup_dropped, remove_all_projects, old_end.seq, anchor_thread, anchor_project, now_ms);
    let _ = src.close();

    if filtered.kept.is_empty() {
        return Ok(BackupPlan::Remove);
    }

    let rewriting = side_path(&backup, REWRITING_SUFFIX);
    remove_if_exists(&rewriting)?;
    remove_side_files(&rewriting)?;
    create_private_file(&rewriting)?;

    let res = (|| {
        let mut dst = attach(&rewriting)?;
        let mut pruned_leases = old_leases;
        if let Some(l) = &mut pruned_leases {
            l.remove_threads(&backup_dropped);
        }
        write_rewritten_conn(&mut dst, seal, &src_key, old_owner + 1, pruned_leases.as_ref(), &filtered.kept, write_version)?;
        dst.close().map_err(|(_, e)| LedgerError::Sqlite(e))?;
        sync_file(&rewriting)?;

        let mut check = attach_readonly(&rewriting)?;
        verify_rewritten_conn(
            &mut check,
            seal,
            &ExpectedRewrite {
                key_id: &src_key,
                end_floor: Some(old_end.seq),
                dropped: &backup_dropped,
                snapshot: &expected,
                kept: &filtered.kept,
                remove_all_projects,
            },
        )?;
        let _ = check.close();
        Ok(())
    })();

    if let Err(e) = res {
        let _ = remove_if_exists(&rewriting);
        let _ = remove_side_files(&rewriting);
        return Err(e);
    }

    Ok(BackupPlan::Replace { rewriting, target: backup })
}

fn swap_file(target: &Path, rewriting: &Path) -> Result<()> {
    swap_file_inner(target, rewriting, None, true)
}

fn swap_file_inner(
    target: &Path,
    rewriting: &Path,
    before_second_rename: Option<&dyn Fn() -> Result<()>>,
    remove_old_after: bool,
) -> Result<()> {
    let old = side_path(target, OLD_SUFFIX);
    remove_if_exists(&old)?;
    remove_side_files(&old)?;
    remove_side_files(target)?;
    rename_with_retry(target, &old)?;
    if let Some(parent) = target.parent() {
        sync_dir(parent)?;
    }
    if let Some(hook) = before_second_rename {
        hook()?;
    }
    rename_with_retry(rewriting, target)?;
    if let Some(parent) = target.parent() {
        sync_dir(parent)?;
    }
    if remove_old_after {
        remove_if_exists(&old)?;
        remove_side_files(&old)?;
        if let Some(parent) = target.parent() {
            sync_dir(parent)?;
        }
    }
    Ok(())
}

impl Ledger {
    /// Rewrites this ledger dropping `drop_threads` (and any transitively branched child threads),
    /// or dropping every project and thread when `remove_all_projects` is true.
    ///
    /// Preserves the exact `ledger` UUID and `key` id so `model-keys.json` and sealed side files
    /// continue to open. Refuses while not owner, in a replica, while any turn is running, or
    /// while any thread is lent to another computer.
    pub fn rewrite_deleting(
        &mut self,
        drop_threads: &HashSet<ThreadId>,
        remove_all_projects: bool,
    ) -> Result<RewriteReport> {
        self.rewrite_deleting_inner(drop_threads, remove_all_projects, None)
    }

    fn restore_conn_after_failed_swap(&mut self, folder: &Path, db_path: &Path) {
        let _ = recover_rewrite_files_locked(folder);
        if let Ok(mut restored) = attach(db_path)
            && Locked::prepare(&restored).is_ok()
            && let Ok(restored_end) = views::rebuild(&mut restored, &self.seal)
        {
            self.file_id = crate::link::file_id(db_path);
            self.seen = schema::pragma(&restored, "data_version").unwrap_or(self.seen);
            self.end = restored_end;
            self.conn = restored;
        }
    }

    fn rewrite_deleting_inner(
        &mut self,
        drop_threads: &HashSet<ThreadId>,
        remove_all_projects: bool,
        before_second_rename: Option<&dyn Fn() -> Result<()>>,
    ) -> Result<RewriteReport> {
        if !self.is_owner() {
            return Err(LedgerError::NotOwner);
        }
        if self.replica {
            return Err(LedgerError::Refused("nobody writes in a replica"));
        }
        if self.open_turn()? {
            return Err(LedgerError::Refused("an answer is running"));
        }
        if !self.written_elsewhere()?.is_empty() {
            return Err(LedgerError::HeldElsewhere);
        }

        if let Some(folder) = self.folder.clone() {
            return self.with_exclusive_open(&folder, |this| {
                this.rewrite_deleting_on_disk(&folder, drop_threads, remove_all_projects, before_second_rename)
            });
        }

        self.rewrite_deleting_in_memory(drop_threads, remove_all_projects)
    }

    fn rewrite_deleting_in_memory(
        &mut self,
        drop_threads: &HashSet<ThreadId>,
        remove_all_projects: bool,
    ) -> Result<RewriteReport> {
        // Nothing of a deleted thread stays in memory.
        self.texts.take();
        let dropped = if remove_all_projects {
            let mut q = self.conn.prepare("SELECT id FROM threads")?;
            q.query_map([], |r| r.get::<_, String>(0).map(ThreadId))?
                .collect::<rusqlite::Result<HashSet<_>>>()?
        } else {
            expand_drop_threads(&self.conn, drop_threads)?
        };

        let old_end = self.end;
        let old_owner = schema::owner(&self.conn)?;
        let new_owner = old_owner + 1;
        let key_id_bytes: Vec<u8> = self
            .conn
            .query_row("SELECT value FROM disk.ledger_meta WHERE key = 'key'", [], |r| r.get(0))
            .optional()?
            .ok_or(LedgerError::NotALedger)?;
        let mut pruned_leases = Leases::read(&self.conn, &self.seal)?;
        if let Some(leases) = &mut pruned_leases {
            leases.remove_threads(&dropped);
        }

        let expected = snapshot_surviving(&self.conn, &dropped, remove_all_projects)?;
        let anchor_thread = expected.threads.first().map(|t| (ThreadId(t.0.clone()), t.7));
        let anchor_project = expected.projects.first().map(|p| (ProjectId(p.0.clone()), p.1.clone()));
        let events = decode_all_events(&self.conn, &self.seal, old_end)?;
        let filtered = filter_events(
            events,
            &dropped,
            remove_all_projects,
            old_end.seq,
            anchor_thread,
            anchor_project,
            (self.clock)(),
        );
        let expected_end_floor = (!filtered.kept.is_empty()).then_some(old_end.seq);

        let mut report = RewriteReport {
            dropped_threads: dropped.iter().cloned().collect(),
            dropped_notes: filtered.dropped_notes,
        };
        report.dropped_threads.sort_by(|a, b| a.0.cmp(&b.0));

        let write_version = if self.allow_v2 { EVENT_VERSION } else { 1 };
        let mut new_conn = attach(Path::new(MEMORY))?;
        write_rewritten_conn(&mut new_conn, &self.seal, &key_id_bytes, new_owner, pruned_leases.as_ref(), &filtered.kept, write_version)?;
        let new_end = verify_rewritten_conn(
            &mut new_conn,
            &self.seal,
            &ExpectedRewrite {
                key_id: &key_id_bytes,
                end_floor: expected_end_floor,
                dropped: &dropped,
                snapshot: &expected,
                kept: &filtered.kept,
                remove_all_projects,
            },
        )?;
        self.file_version = schema::pragma(&new_conn, "user_version")?;
        self.conn = new_conn;
        self.end = new_end;
        self.number = Some(new_owner);
        self.seen = schema::pragma(&self.conn, "data_version")?;
        Ok(report)
    }

    fn rewrite_deleting_on_disk(
        &mut self,
        folder: &Path,
        drop_threads: &HashSet<ThreadId>,
        remove_all_projects: bool,
        before_second_rename: Option<&dyn Fn() -> Result<()>>,
    ) -> Result<RewriteReport> {
        // Nothing of a deleted thread stays in memory.
        self.texts.take();
        let dropped = if remove_all_projects {
            let mut q = self.conn.prepare("SELECT id FROM threads")?;
            q.query_map([], |r| r.get::<_, String>(0).map(ThreadId))?
                .collect::<rusqlite::Result<HashSet<_>>>()?
        } else {
            expand_drop_threads(&self.conn, drop_threads)?
        };

        let old_end = self.end;
        let old_owner = schema::owner(&self.conn)?;
        let new_owner = old_owner + 1;
        let key_id_bytes: Vec<u8> = self
            .conn
            .query_row("SELECT value FROM disk.ledger_meta WHERE key = 'key'", [], |r| r.get(0))
            .optional()?
            .ok_or(LedgerError::NotALedger)?;
        let mut pruned_leases = Leases::read(&self.conn, &self.seal)?;
        if let Some(leases) = &mut pruned_leases {
            leases.remove_threads(&dropped);
        }

        let expected = snapshot_surviving(&self.conn, &dropped, remove_all_projects)?;
        let anchor_thread = expected.threads.first().map(|t| (ThreadId(t.0.clone()), t.7));
        let anchor_project = expected.projects.first().map(|p| (ProjectId(p.0.clone()), p.1.clone()));
        let events = decode_all_events(&self.conn, &self.seal, old_end)?;
        let filtered = filter_events(
            events,
            &dropped,
            remove_all_projects,
            old_end.seq,
            anchor_thread,
            anchor_project,
            (self.clock)(),
        );
        let expected_end_floor = (!filtered.kept.is_empty()).then_some(old_end.seq);

        let mut report = RewriteReport {
            dropped_threads: dropped.iter().cloned().collect(),
            dropped_notes: filtered.dropped_notes,
        };
        report.dropped_threads.sort_by(|a, b| a.0.cmp(&b.0));

        let write_version = if self.allow_v2 { EVENT_VERSION } else { 1 };
        let db_path = folder.join(FILE);
        let rewriting = side_path(&db_path, REWRITING_SUFFIX);
        remove_if_exists(&rewriting)?;
        remove_side_files(&rewriting)?;
        create_private_file(&rewriting)?;

        // Write & verify `.rewriting` and optional `conversations.before-connected.db`.
        let prepare_result = (|| {
            let mut dst = attach(&rewriting)?;
            write_rewritten_conn(&mut dst, &self.seal, &key_id_bytes, new_owner, pruned_leases.as_ref(), &filtered.kept, write_version)?;
            dst.close().map_err(|(_, e)| LedgerError::Sqlite(e))?;
            sync_file(&rewriting)?;

            let mut check = attach_readonly(&rewriting)?;
            verify_rewritten_conn(
                &mut check,
                &self.seal,
                &ExpectedRewrite {
                    key_id: &key_id_bytes,
                    end_floor: expected_end_floor,
                    dropped: &dropped,
                    snapshot: &expected,
                    kept: &filtered.kept,
                    remove_all_projects,
                },
            )?;
            let _ = check.close();

            let backup_plan = prepare_before_connected(folder, &self.seal, &dropped, remove_all_projects, (self.clock)(), write_version)?;
            Ok(backup_plan)
        })();

        let backup_plan = match prepare_result {
            Ok(plan) => plan,
            Err(e) => {
                let _ = remove_if_exists(&rewriting);
                let _ = remove_side_files(&rewriting);
                return Err(e);
            }
        };

        // Checkpoint before dropping handles so SQLite flushes all WAL frames cleanly.
        if let Err(e) = self.conn.execute_batch("PRAGMA disk.wal_checkpoint(TRUNCATE)") {
            let _ = remove_if_exists(&rewriting);
            if let BackupPlan::Replace { rewriting: ref b_rw, .. } = backup_plan {
                let _ = remove_if_exists(b_rw);
            }
            return Err(e.into());
        }

        // Replace `self.conn` with an empty in-memory connection so the disk file handle closes
        // completely before rename (mandatory on Windows).
        let old_conn = std::mem::replace(&mut self.conn, Connection::open_in_memory()?);
        let _ = old_conn.close();

        if let Err(e) = swap_file_inner(&db_path, &rewriting, before_second_rename, false) {
            if let BackupPlan::Replace { rewriting: ref b_rw, .. } = backup_plan {
                let _ = remove_if_exists(b_rw);
            }
            self.restore_conn_after_failed_swap(folder, &db_path);
            return Err(e);
        }

        match backup_plan {
            BackupPlan::None => {}
            BackupPlan::Remove => {
                let backup = folder.join(BEFORE_FIRST);
                remove_side_files(&backup)?;
                remove_if_exists(&backup)?;
                sync_dir(folder)?;
            }
            BackupPlan::Replace { rewriting: b_rw, target: b_target } => {
                let _ = swap_file(&b_target, &b_rw);
            }
        }

        let mut new_conn = attach(&db_path)?;
        Locked::prepare(&new_conn)?;
        let new_end = views::rebuild(&mut new_conn, &self.seal)?;
        // Only remove `.old` once the newly opened file passes full key-authenticated verification.
        remove_old_after_verified(folder)?;
        self.file_id = crate::link::file_id(&db_path);
        self.file_version = schema::pragma(&new_conn, "user_version")?;
        self.conn = new_conn;
        self.end = new_end;
        self.seen = schema::pragma(&self.conn, "data_version")?;
        self.number = Some(new_owner);
        self.pen = pen(Some(folder), new_owner)?;

        Ok(report)
    }
}

fn remove_path_any(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path).map_err(LedgerError::File),
        Ok(_) => fs::remove_file(path).map_err(LedgerError::File),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(LedgerError::File(e)),
    }
}

fn safe_child_id(id: &str) -> bool {
    !id.is_empty() && !id.contains('/') && !id.contains('\\') && !id.contains("..")
}

/// Removes companion side files belonging to deleted threads.
///
/// Deletes `<data>/helpers/<tid>`, `<data>/compact/<tid>`, `<data>/undo/<tid>`, unreferenced
/// `<data>/pictures/<id>`, prunes dropped threads from `deleted.sealed`, `attention.sealed`, and
/// `mail`, and removes `<data>/projects/` and `<data>/chains/` when `remove_all_projects` is
/// true. **Never touches `model-keys.json` or any user project folder.**
pub fn cleanup_deleted_thread_files(
    ledger: &Ledger,
    data: &Path,
    dropped_threads: &[ThreadId],
    remove_all_projects: bool,
    protected_picture_ids: &HashSet<String>,
) -> Result<()> {
    let dropped_set: HashSet<ThreadId> = dropped_threads.iter().cloned().collect();

    for tid in dropped_threads {
        if !safe_child_id(tid.as_str()) {
            continue;
        }
        remove_path_any(&data.join("helpers").join(tid.as_str()))?;
        remove_path_any(&data.join("compact").join(tid.as_str()))?;
        remove_path_any(&data.join("undo").join(tid.as_str()))?;
    }

    if remove_all_projects {
        remove_path_any(&data.join("helpers"))?;
        remove_path_any(&data.join("compact"))?;
        remove_path_any(&data.join("undo"))?;
        remove_path_any(&data.join("projects"))?;
        remove_path_any(&data.join("chains"))?;
    }

    // Remove unreferenced pictures. Read surviving threads' sealed `pictures/index-<thread>`
    // files AND message text so active, archived, and unsent pictures are all protected.
    // On ANY read error while scanning surviving threads, delete ZERO picture files.
    let pictures_dir = data.join("pictures");
    if pictures_dir.is_dir() {
        let mut surviving_ids: HashSet<String> = HashSet::new();
        let mut surviving_text = String::new();
        let mut scan_failed = false;
        if !remove_all_projects {
            match crate::pictures::collect_referenced_picture_ids_except(ledger, data, &dropped_set) {
                Ok(ids) => surviving_ids.extend(ids),
                Err(_) => scan_failed = true,
            }
            if !scan_failed {
                match ledger.projects() {
                    Ok(projects) => {
                        'scan: for proj in projects {
                            for archived in [false, true] {
                                let threads = match ledger.threads(&proj.id, archived) {
                                    Ok(ts) => ts,
                                    Err(_) => {
                                        scan_failed = true;
                                        break 'scan;
                                    }
                                };
                                for t in threads {
                                    if dropped_set.contains(&t.id) {
                                        continue;
                                    }
                                    let entries = match ledger.entries_without_tool_texts(&t.id) {
                                        Ok(es) => es,
                                        Err(_) => {
                                            scan_failed = true;
                                            break 'scan;
                                        }
                                    };
                                    for e in entries {
                                        if let super::Body::Message { text, .. } = e.body {
                                            surviving_text.push_str(&text);
                                            surviving_text.push('\n');
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Err(_) => scan_failed = true,
                }
            }
        }
        if !scan_failed
            && let Ok(entries) = fs::read_dir(&pictures_dir)
        {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                // Handle dropped threads' index-<tid> files directly.
                if let Some(tid_part) = name.strip_prefix("index-") {
                    if remove_all_projects || dropped_set.contains(&ThreadId(tid_part.to_owned())) {
                        let _ = remove_path_any(&entry.path());
                    }
                    continue;
                }
                let stem = entry
                    .path()
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let protected = protected_picture_ids.contains(&name)
                    || (!stem.is_empty() && protected_picture_ids.contains(&stem))
                    || surviving_ids.contains(&name)
                    || (!stem.is_empty() && surviving_ids.contains(&stem));
                if protected {
                    continue;
                }
                if remove_all_projects || !surviving_text.contains(&name) {
                    let _ = remove_path_any(&entry.path());
                }
            }
        }
    }

    // Prune deleted.sealed.
    if let Some(mut store) = crate::deleted_store::load_checked(ledger, data) {
        let mut changed = false;
        for tid in dropped_threads {
            changed |= store.restore(tid);
        }
        if remove_all_projects && !store.entries.is_empty() {
            store.entries.clear();
            changed = true;
        }
        if changed {
            let _ = crate::deleted_store::save(ledger, data, &store);
        }
    }

    // Prune attention.sealed.
    let attention = crate::attention::AttentionHub::open(data.to_path_buf(), ledger.attention_seal());
    for tid in dropped_threads {
        let _ = attention.remove_all_for_thread(tid);
    }

    // Prune mail messages referencing dropped threads.
    let mail_dir = data.join("mail");
    if remove_all_projects {
        remove_path_any(&mail_dir)?;
    } else if !dropped_set.is_empty() {
        let messages_dir = mail_dir.join("messages");
        if messages_dir.is_dir() {
            let seal = ledger.mail_seal();
            if let Ok(entries) = fs::read_dir(&messages_dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    let Ok(raw) = fs::read(&path) else { continue };
                    let Some(plain) = seal.open(&raw) else { continue };
                    let Ok(val) = serde_json::from_slice::<Value>(&plain) else { continue };
                    let hit = ["from_thread", "to_thread", "origin_thread"]
                        .iter()
                        .filter_map(|k| val.get(*k).and_then(Value::as_str))
                        .any(|tid| dropped_set.contains(&ThreadId(tid.to_owned())));
                    if hit {
                        let _ = remove_if_exists(&path);
                    }
                }
            }
        }
    }

    // Clean leftover queued_messages.sealed entries referencing dropped threads if present.
    let queue_path = data.join("queued_messages.sealed");
    if remove_all_projects {
        remove_if_exists(&queue_path)?;
    } else if !dropped_set.is_empty() && queue_path.exists() {
        let seal = ledger.queue_seal();
        if let Ok(raw) = fs::read(&queue_path)
            && let Some(plain) = seal.open(&raw)
            && let Ok(mut val) = serde_json::from_slice::<Value>(&plain)
            && let Some(items) = val.get_mut("items").and_then(Value::as_array_mut)
        {
            let before = items.len();
            items.retain(|item| {
                item.get("thread")
                    .and_then(Value::as_str)
                    .is_none_or(|t| !dropped_set.contains(&ThreadId(t.to_owned())))
            });
            if items.len() != before
                && let Ok(encoded) = serde_json::to_vec(&val)
                && let Ok(sealed) = seal.close(&encoded)
            {
                let _ = crate::compact::write_atomic_0600(&queue_path, &sealed);
            }
        }
    }

    Ok(())
}

// ---- Streaming background compaction (v1 -> v2) ----

/// Bytes free for writing in `folder`, using safe OS tools (`ks-code-core` forbids `unsafe`).
/// Returns `None` if free space cannot be determined (fail-safe: background compaction refuses to start).
pub fn free_disk_bytes(folder: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        let out = std::process::Command::new("/bin/df").arg("-k").arg(folder).output().ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8(out.stdout).ok()?;
        let line = text.lines().nth(1)?;
        let kb: u64 = line.split_whitespace().nth(3)?.parse().ok()?;
        kb.checked_mul(1024)
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let raw = folder.to_str()?;
        let clean = strip_windows_extended_prefix(raw);
        let script = format!(
            "[System.IO.DriveInfo]::new((Split-Path -Qualifier '{}')).AvailableFreeSpace",
            clean.replace('\'', "''")
        );
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        String::from_utf8(out.stdout).ok()?.trim().parse::<u64>().ok()
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = folder;
        None
    }
}

#[cfg(any(windows, test))]
fn strip_windows_extended_prefix(path: &str) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        path.to_string()
    }
}

/// Minimum free disk bytes required before starting background compaction: 110% of the store size.
pub fn required_free_bytes(db_bytes: u64) -> u64 {
    db_bytes.saturating_add(db_bytes / 10)
}

fn check_free_disk_for(db_bytes: u64, available: Option<u64>) -> Result<()> {
    let needed = required_free_bytes(db_bytes);
    match available {
        Some(avail) if avail >= needed => Ok(()),
        Some(_) | None => Err(LedgerError::Refused("not enough free disk space to compact")),
    }
}

/// Immutable snapshot of what a background streaming compaction needs. Holds no lock on `Ledger`.
pub struct CompactPlan {
    folder: PathBuf,
    db_path: PathBuf,
    rewriting: PathBuf,
    db_bytes: u64,
    seal: Arc<Seal>,
    key_id_bytes: Vec<u8>,
    owner: i64,
    leases_blob: Option<Vec<u8>>,
    src_end: End,
}

/// Result of Phase 1 (`stage_compact_to_v2`): a verified `.rewriting` file covering up to `src_end`.
pub struct StagedCompact {
    folder: PathBuf,
    db_path: PathBuf,
    rewriting: PathBuf,
    src_end: End,
    dst_end: End,
    /// Number of events streamed into `.rewriting`.
    pub events_written: usize,
}

impl Drop for StagedCompact {
    fn drop(&mut self) {
        // If Phase 2 never consumed `self.rewriting`, clean up so no partial file lingers.
        if self.rewriting.exists() {
            let _ = remove_if_exists(&self.rewriting);
            let _ = remove_side_files(&self.rewriting);
        }
    }
}

/// Thread-safe handle to verify the newly swapped `conversations.db` end-to-end and remove `.old`
/// only after every event's AEAD tag and chain link checks out.
#[derive(Clone)]
pub struct ChainVerifier {
    seal: Arc<Seal>,
    expected_end: End,
}

impl ChainVerifier {
    /// Streams through every event up to the compacted head on a read-only connection and verifies
    /// the cryptographic chain. Deletes `conversations.db.old` **only** if verification passes.
    pub fn verify_and_remove_old(&self, folder: &Path) -> Result<bool> {
        let db_path = folder.join(FILE);
        let conn = attach_readonly(&db_path)?;
        let mut end = End::default();
        let mut q = conn.prepare(
            "SELECT seq, at_ms, version, sealed FROM disk.events WHERE seq <= ?1 ORDER BY seq",
        )?;
        let mut rows = q.query([self.expected_end.seq])?;
        while let Some(row) = rows.next()? {
            let place = Place { seq: row.get(0)?, at_ms: row.get(1)?, version: row.get(2)? };
            let blob = row.get_ref(3)?.as_blob().map_err(rusqlite::Error::from)?;
            let (_payload, next) = self.seal.open_event(&place, &end, blob)?;
            end = next;
        }
        drop(rows);
        drop(q);
        let _ = conn.close();
        if end != self.expected_end {
            return Err(LedgerError::BadEvent {
                seq: self.expected_end.seq,
                reason: "events are missing after compaction".into(),
            });
        }
        remove_old_after_verified(folder)?;
        Ok(true)
    }
}

/// Phase 1 (runs on a background thread with zero lock on `Ledger`): streams events one row at a
/// time from a second read-only connection into `conversations.db.rewriting`, compressing each as
/// version 2, then verifies `.rewriting` row-by-row against the source in lockstep (O(1) memory).
pub fn stage_compact_to_v2(plan: &CompactPlan, cancel: &AtomicBool) -> Result<StagedCompact> {
    if cancel.load(Ordering::Acquire) {
        return Err(LedgerError::Refused("rewrite cancelled"));
    }
    check_free_disk_for(plan.db_bytes, free_disk_bytes(&plan.folder))?;
    remove_if_exists(&plan.rewriting)?;
    remove_side_files(&plan.rewriting)?;
    create_private_file(&plan.rewriting)?;

    let res = (|| {
        let src = attach_readonly(&plan.db_path)?;
        let mut dst = attach(&plan.rewriting)?;
        let tx = dst.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for step in schema::STEPS {
            step(&tx)?;
        }
        tx.execute(
            "INSERT INTO disk.ledger_meta VALUES ('ledger', ?1), ('key', ?2)",
            params![plan.seal.ledger_id(), plan.key_id_bytes],
        )?;
        schema::set_owner(&tx, plan.owner)?;
        if let Some(leases) = &plan.leases_blob {
            schema::set_leases(&tx, leases)?;
        }

        let mut src_end = End::default();
        let mut dst_end = End::default();
        let mut events_written = 0usize;
        {
            let mut q = src.prepare(
                "SELECT seq, at_ms, version, sealed FROM disk.events WHERE seq <= ?1 ORDER BY seq",
            )?;
            let mut rows = q.query([plan.src_end.seq])?;
            while let Some(row) = rows.next()? {
                if cancel.load(Ordering::Acquire) {
                    return Err(LedgerError::Refused("rewrite cancelled"));
                }
                let place = Place { seq: row.get(0)?, at_ms: row.get(1)?, version: row.get(2)? };
                let blob = row.get_ref(3)?.as_blob().map_err(rusqlite::Error::from)?;
                let (payload, next_src) = plan.seal.open_event(&place, &src_end, blob)?;
                let stored = read_event(place, &payload)?;
                src_end = next_src;

                let v2_payload = stored
                    .event
                    .encode_for(EVENT_VERSION)
                    .map_err(|reason| LedgerError::BadEvent { seq: stored.seq, reason })?;
                let v2_place = Place { seq: stored.seq, at_ms: stored.at_ms, version: EVENT_VERSION };
                let (v2_record, next_dst) = plan.seal.close_event(&v2_place, &dst_end, &v2_payload)?;
                super::leases::insert(&tx, &v2_place, &v2_record)?;
                dst_end = next_dst;
                events_written += 1;
            }
        }
        if src_end != plan.src_end {
            return Err(LedgerError::BadEvent {
                seq: plan.src_end.seq,
                reason: "source changed or lost events while streaming".into(),
            });
        }
        schema::set_head(&tx, &plan.seal, &dst_end)?;
        tx.pragma_update(Some("disk"), "application_id", schema::APPLICATION_ID)?;
        schema::set_user_version(&tx, schema::NEWEST)?;
        tx.commit()?;
        dst.close().map_err(|(_, e)| LedgerError::Sqlite(e))?;
        sync_file(&plan.rewriting)?;

        // Full lockstep streaming verification of `.rewriting` vs `src` (O(1) memory).
        let check = attach_readonly(&plan.rewriting)?;
        schema::check(&check, schema::NEWEST)?;
        let got_head = schema::head(&check, &plan.seal)?;
        if got_head != dst_end {
            return Err(LedgerError::Refused("staged rewrite head mismatch"));
        }
        {
            let mut src_q = src.prepare(
                "SELECT seq, at_ms, version, sealed FROM disk.events WHERE seq <= ?1 ORDER BY seq",
            )?;
            let mut chk_q = check.prepare(
                "SELECT seq, at_ms, version, sealed FROM disk.events ORDER BY seq",
            )?;
            let mut src_rows = src_q.query([plan.src_end.seq])?;
            let mut chk_rows = chk_q.query([])?;
            let (mut s_end, mut c_end) = (End::default(), End::default());
            loop {
                if cancel.load(Ordering::Acquire) {
                    return Err(LedgerError::Refused("rewrite cancelled"));
                }
                match (src_rows.next()?, chk_rows.next()?) {
                    (Some(sr), Some(cr)) => {
                        let sp = Place { seq: sr.get(0)?, at_ms: sr.get(1)?, version: sr.get(2)? };
                        let sb = sr.get_ref(3)?.as_blob().map_err(rusqlite::Error::from)?;
                        let (spl, ns) = plan.seal.open_event(&sp, &s_end, sb)?;
                        let s_ev = read_event(sp, &spl)?;
                        s_end = ns;

                        let cp = Place { seq: cr.get(0)?, at_ms: cr.get(1)?, version: cr.get(2)? };
                        let cb = cr.get_ref(3)?.as_blob().map_err(rusqlite::Error::from)?;
                        let (cpl, nc) = plan.seal.open_event(&cp, &c_end, cb)?;
                        let c_ev = read_event(cp, &cpl)?;
                        c_end = nc;

                        if cp.version != EVENT_VERSION || s_ev != c_ev {
                            return Err(LedgerError::Refused("an event changed during streaming compaction"));
                        }
                    }
                    (None, None) => break,
                    _ => return Err(LedgerError::Refused("event count mismatch during streaming compaction")),
                }
            }
            if s_end != plan.src_end || c_end != dst_end {
                return Err(LedgerError::Refused("chain end mismatch during streaming compaction"));
            }
        }
        let _ = check.close();
        let _ = src.close();

        Ok(StagedCompact {
            folder: plan.folder.clone(),
            db_path: plan.db_path.clone(),
            rewriting: plan.rewriting.clone(),
            src_end: plan.src_end,
            dst_end,
            events_written,
        })
    })();

    if let Err(e) = res {
        super::record_ledger_error(&plan.folder, &e);
        let _ = remove_if_exists(&plan.rewriting);
        let _ = remove_side_files(&plan.rewriting);
        return Err(e);
    }
    res
}

impl Ledger {
    /// Checks preconditions (owner, not replica, v2 enabled, v1 events present) and returns a
    /// lock-free [`CompactPlan`] for [`stage_compact_to_v2`]. The free-disk check runs on the
    /// background thread at the start of [`stage_compact_to_v2`] so calling this from the UI thread
    /// never spawns a subprocess.
    pub fn prepare_background_compact(&self) -> Result<CompactPlan> {
        if !self.is_owner() {
            return Err(LedgerError::NotOwner);
        }
        if self.replica {
            return Err(LedgerError::Refused("nobody compacts a replica"));
        }
        if !self.allow_v2 {
            return Err(LedgerError::Refused("version 2 events are not enabled yet"));
        }
        if !self.has_v1_events()? {
            return Err(LedgerError::Refused("no version 1 events to compact"));
        }
        let folder = self.folder.clone().ok_or(LedgerError::Refused("in-memory ledger cannot compact"))?;
        let db_path = folder.join(FILE);
        let db_bytes = fs::metadata(&db_path).map_err(LedgerError::File)?.len();
        let key_id_bytes: Vec<u8> = self
            .conn
            .query_row("SELECT value FROM disk.ledger_meta WHERE key = 'key'", [], |r| r.get(0))
            .optional()?
            .ok_or(LedgerError::NotALedger)?;
        let owner = schema::owner(&self.conn)?;
        let leases_blob = schema::leases(&self.conn)?;
        Ok(CompactPlan {
            rewriting: side_path(&db_path, REWRITING_SUFFIX),
            folder,
            db_path,
            db_bytes,
            seal: Arc::clone(&self.seal),
            key_id_bytes,
            owner,
            leases_blob,
            src_end: self.end,
        })
    }

    #[cfg(test)]
    pub(crate) fn prepare_background_compact_with_free(
        &self,
        free_fn: impl FnOnce(&Path) -> Option<u64>,
    ) -> Result<CompactPlan> {
        let plan = self.prepare_background_compact()?;
        check_free_disk_for(plan.db_bytes, free_fn(&plan.folder))?;
        Ok(plan)
    }

    /// Phase 2 (short catch-up step holding `&mut self`; keeps in-memory views alive so there is no
    /// full rebuild pause): appends only delta events written since `staged.src_end`, swaps
    /// `conversations.db -> .old` and `.rewriting -> conversations.db`, and returns a
    /// [`ChainVerifier`]. Caller runs `verifier.verify_and_remove_old(folder)` on a background
    /// thread so `.old` is never deleted until full chain verification passes.
    pub fn finish_background_compact(&mut self, mut staged: StagedCompact) -> Result<ChainVerifier> {
        if !self.is_owner() {
            return Err(LedgerError::NotOwner);
        }
        if self.replica {
            return Err(LedgerError::Refused("nobody compacts a replica"));
        }
        if !self.allow_v2 {
            return Err(LedgerError::Refused("version 2 events are not enabled yet"));
        }
        if self.folder.as_deref() != Some(staged.folder.as_path()) {
            return Err(LedgerError::Refused("staged rewrite belongs to another folder"));
        }
        let folder = staged.folder.clone();
        self.with_exclusive_open(&folder, |this| this.finish_background_compact_locked(&mut staged))
    }

    fn finish_background_compact_locked(&mut self, staged: &mut StagedCompact) -> Result<ChainVerifier> {
        if self.end.seq < staged.src_end.seq {
            return Err(LedgerError::Refused("ledger was rewritten while staging"));
        }

        // Collect only delta events appended while Phase 1 streamed.
        let mut deltas = Vec::new();
        self.each_after(staged.src_end, |stored| {
            deltas.push(stored);
            Ok(())
        })?;
        let old_owner = schema::owner(&self.conn)?;
        let new_owner = old_owner + 1;
        let leases_blob = schema::leases(&self.conn)?;

        let mut dst = attach(&staged.rewriting)?;
        let final_end = {
            let tx = dst.transaction_with_behavior(TransactionBehavior::Immediate)?;
            schema::set_owner(&tx, new_owner)?;
            if let Some(leases) = &leases_blob {
                schema::set_leases(&tx, leases)?;
            }
            let mut end = staged.dst_end;
            for stored in &deltas {
                let payload = stored
                    .event
                    .encode_for(EVENT_VERSION)
                    .map_err(|reason| LedgerError::BadEvent { seq: stored.seq, reason })?;
                let place = Place { seq: stored.seq, at_ms: stored.at_ms, version: EVENT_VERSION };
                let (record, next) = self.seal.close_event(&place, &end, &payload)?;
                super::leases::insert(&tx, &place, &record)?;
                end = next;
            }
            schema::set_head(&tx, &self.seal, &end)?;
            schema::set_user_version(&tx, schema::NEWEST)?;
            tx.commit()?;
            end
        };
        dst.close().map_err(|(_, e)| LedgerError::Sqlite(e))?;
        sync_file(&staged.rewriting)?;

        // Checkpoint old DB, detach `disk` (leaving all in-memory views untouched!), swap keeping
        // `.old`, and re-attach the compacted file.
        self.conn.execute_batch("PRAGMA disk.wal_checkpoint(TRUNCATE)")?;
        self.conn.flush_prepared_statement_cache();
        self.conn.execute("DETACH DATABASE disk", [])?;

        let swap_res = swap_file_inner(&staged.db_path, &staged.rewriting, None, false);
        if let Err(e) = swap_res {
            let _ = recover_rewrite_files_locked(&staged.folder);
            let db_str = staged.db_path.to_str().ok_or(LedgerError::Refused("the folder's name is no Unicode text"))?;
            let _ = self.conn.execute("ATTACH ?1 AS disk", [db_str]);
            let _ = Locked::prepare(&self.conn);
            self.file_id = crate::link::file_id(&staged.db_path);
            return Err(e);
        }
        // Consumed successfully — prevent `StagedCompact::drop` from touching the target path.
        staged.rewriting = PathBuf::new();

        let db_str = staged.db_path.to_str().ok_or(LedgerError::Refused("the folder's name is no Unicode text"))?;
        self.conn.execute("ATTACH ?1 AS disk", [db_str])?;
        Locked::prepare(&self.conn)?;
        self.file_id = crate::link::file_id(&staged.db_path);
        self.end = final_end;
        self.number = Some(new_owner);
        self.pen = pen(Some(&staged.folder), new_owner)?;
        self.seen = schema::pragma(&self.conn, "data_version")?;
        self.file_version = schema::NEWEST;
        self.texts.take();

        Ok(ChainVerifier { seal: Arc::clone(&self.seal), expected_end: final_end })
    }
}

/// Counts total bytes of `needle` inside every non-lock file under `dir` (test helper).
#[cfg(test)]
fn count_bytes_in_dir(dir: &Path, needle: &[u8]) -> usize {
    let mut count = 0;
    let Ok(entries) = fs::read_dir(dir) else { return 0 };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            count += count_bytes_in_dir(&path, needle);
        } else if path.extension().is_none_or(|e| e != "lock")
            && let Ok(bytes) = fs::read(&path)
        {
            count += bytes.windows(needle.len()).filter(|w| *w == needle).count();
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::{Body, Key, Mode, ModelRef, TurnOutcome};
    use ks_code_connected_wire::{Bytes32, Mark};

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(name: &str) -> Self {
            static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "ks-code-rewrite-{name}-{}-{}",
                std::process::id(),
                N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn key() -> Key {
        Key::new("rewrite-test", &[9; 32]).unwrap()
    }

    fn model() -> ModelRef {
        ModelRef::new("fake", "one")
    }

    fn ask(ledger: &mut Ledger, thread: &ThreadId, q: &str, a: &str) {
        let turn = ledger.begin_turn(thread, q, &model(), Mode::Quick).unwrap();
        ledger.end_turn(thread, &turn, &model(), a, TurnOutcome::Done, "").unwrap();
    }

    #[test]
    fn clear_all_keeps_projects_and_model_key_across_restart() {
        let dir = TempDir::new("clear-all");
        let k = key();
        let sealed_key;
        let (p1, p2);
        let all_threads: Vec<ThreadId>;
        {
            let mut l = Ledger::open(&dir.0, &k).unwrap();
            p1 = l.add_project("One", None).unwrap();
            p2 = l.add_project("Two", None).unwrap();
            let t1 = l.start_thread(&p1, Some(model())).unwrap();
            let t2 = l.start_thread(&p1, Some(model())).unwrap();
            let t3 = l.start_thread(&p2, Some(model())).unwrap();
            ask(&mut l, &t1, "q1", "a1");
            ask(&mut l, &t2, "q2", "a2");
            ask(&mut l, &t3, "q3", "a3");
            sealed_key = l.close_secret("own-1", "https://example.test", "sk-secret-value").unwrap();
            // Simulate model-keys.json staying untouched.
            fs::write(dir.0.join("model-keys.json"), b"{\"keep\":true}").unwrap();
            all_threads = vec![t1, t2, t3];
            let drop_set: HashSet<ThreadId> = all_threads.iter().cloned().collect();
            let report = l.rewrite_deleting(&drop_set, false).unwrap();
            assert_eq!(report.dropped_threads.len(), 3);
            cleanup_deleted_thread_files(&l, &dir.0, &report.dropped_threads, false, &HashSet::new()).unwrap();

            assert_eq!(l.projects().unwrap().len(), 2);
            assert!(l.threads(&p1, false).unwrap().is_empty());
            assert!(l.threads(&p2, false).unwrap().is_empty());
            assert_eq!(
                l.open_secret("own-1", "https://example.test", &sealed_key).as_deref().map(Vec::as_slice),
                Some(b"sk-secret-value".as_slice())
            );
        }

        // Restart and verify everything still holds.
        let l = Ledger::reopen_owned(&dir.0, &k);
        assert_eq!(l.projects().unwrap().len(), 2);
        assert!(l.threads(&p1, false).unwrap().is_empty());
        assert!(l.threads(&p2, false).unwrap().is_empty());
        assert_eq!(
            l.open_secret("own-1", "https://example.test", &sealed_key).as_deref().map(Vec::as_slice),
            Some(b"sk-secret-value".as_slice())
        );
        assert_eq!(fs::read(dir.0.join("model-keys.json")).unwrap(), b"{\"keep\":true}");
    }

    #[test]
    fn delete_one_highest_seq_leaves_others_intact_no_seq_reuse_and_zero_residual_bytes() {
        let dir = TempDir::new("delete-one");
        let k = key();
        let secret_sentence = "UNIQUE-CANARY-SENTENCE-994812";
        let (t1, t2, t3, old_end_seq, sealed_key);
        let p;
        {
            let mut l = Ledger::open(&dir.0, &k).unwrap();
            p = l.add_project("App", None).unwrap();
            t1 = l.start_thread(&p, Some(model())).unwrap();
            t2 = l.start_thread(&p, Some(model())).unwrap();
            ask(&mut l, &t1, "first question", "first answer");
            ask(&mut l, &t2, "second question", "second answer");
            // Create a `conversations.before-connected.db` copy with t3 as well so we prove backup rewriting.
            t3 = l.start_thread(&p, Some(model())).unwrap();
            ask(&mut l, &t3, secret_sentence, "deleted answer");
            let backup_entry = vec![(t3.clone(), super::super::leases::Entry::Here { number: 2 })];
            l.pass(&backup_entry, &[]).unwrap();
            assert!(dir.0.join(BEFORE_FIRST).exists());

            sealed_key = l.close_secret("own-1", "https://example.test", "sk-keep").unwrap();
            old_end_seq = l.last().seq;

            // Create companion files for t3 and a surviving picture referenced by t1.
            fs::create_dir_all(dir.0.join("helpers").join(t3.as_str())).unwrap();
            fs::write(dir.0.join("helpers").join(t3.as_str()).join("state"), b"helper").unwrap();
            fs::create_dir_all(dir.0.join("compact")).unwrap();
            fs::write(dir.0.join("compact").join(t3.as_str()), b"compact").unwrap();
            fs::create_dir_all(dir.0.join("undo")).unwrap();
            fs::write(dir.0.join("undo").join(t3.as_str()), b"undo").unwrap();
            fs::create_dir_all(dir.0.join("pictures")).unwrap();
            fs::write(dir.0.join("pictures").join("orphan.png"), b"png").unwrap();

            let mut drop_set = HashSet::new();
            drop_set.insert(t3.clone());
            let report = l.rewrite_deleting(&drop_set, false).unwrap();
            assert_eq!(report.dropped_threads, vec![t3.clone()]);
            cleanup_deleted_thread_files(&l, &dir.0, &report.dropped_threads, false, &HashSet::new()).unwrap();

            // `new_end.seq` did NOT go backwards thanks to the idempotent anchor event.
            assert!(l.last().seq >= old_end_seq, "new_end {} < old_end {}", l.last().seq, old_end_seq);
            let next_seqs = l.append(&[Event::ThreadArchived { thread: t1.clone(), archived: false }]).unwrap();
            assert_eq!(next_seqs[0], old_end_seq + 1, "must never reuse deleted seq");

            // Companion files removed.
            assert!(!dir.0.join("helpers").join(t3.as_str()).exists());
            assert!(!dir.0.join("compact").join(t3.as_str()).exists());
            assert!(!dir.0.join("undo").join(t3.as_str()).exists());
            assert!(!dir.0.join("pictures").join("orphan.png").exists());

            // event_at walks across gaps cleanly.
            let stored = l.event_at(old_end_seq).unwrap();
            assert_eq!(stored.seq, old_end_seq);

            // Surviving chats & model key untouched.
            assert!(l.thread(&t3).unwrap().is_none());
            assert_eq!(l.entries(&t1).unwrap().len(), 2);
            assert_eq!(l.entries(&t2).unwrap().len(), 2);
            assert_eq!(
                l.open_secret("own-1", "https://example.test", &sealed_key).as_deref().map(Vec::as_slice),
                Some(b"sk-keep".as_slice())
            );
            assert_eq!(count_bytes_in_dir(&dir.0, secret_sentence.as_bytes()), 0);
        }

        let reopened = Ledger::reopen_owned(&dir.0, &k);
        assert!(reopened.thread(&t3).unwrap().is_none());
        assert_eq!(reopened.entries(&t1).unwrap().len(), 2);
        assert_eq!(reopened.entries(&t2).unwrap().len(), 2);
        assert_eq!(
            reopened.entries(&t1).unwrap().into_iter().find_map(|e| match e.body { Body::Message { text, .. } => Some(text), _ => None }),
            Some("first question".into())
        );
        assert_eq!(reopened.threads(&p, false).unwrap().len(), 2);
    }

    #[test]
    fn crash_recovery_handles_all_four_states_and_stray_side_files() {
        let k = key();

        // Helper to build a valid ledger file at `path`.
        let make_valid = |dir: &Path, marker: &str| {
            let mut l = Ledger::open(dir, &k).unwrap();
            let p = l.add_project(marker, None).unwrap();
            let _ = l.start_thread(&p, None).unwrap();
        };

        // State 1: db + .rewriting (+ stray side files) -> keep db, delete .rewriting & strays.
        {
            let dir = TempDir::new("crash-1");
            make_valid(&dir.0, "orig");
            fs::write(dir.0.join("conversations.db.rewriting"), b"partial").unwrap();
            fs::write(dir.0.join("conversations.db.rewriting-wal"), b"wal").unwrap();
            fs::write(dir.0.join("conversations.db.old-shm"), b"shm").unwrap();
            recover_rewrite_files(&dir.0).unwrap();
            assert!(dir.0.join(FILE).exists());
            assert!(!dir.0.join("conversations.db.rewriting").exists());
            assert!(!dir.0.join("conversations.db.rewriting-wal").exists());
            assert!(!dir.0.join("conversations.db.old-shm").exists());
            let l = Ledger::reopen_owned(&dir.0, &k);
            assert_eq!(l.projects().unwrap()[0].name, "orig");
        }

        // State 2: .old + .rewriting, db missing -> restore .old -> db, delete .rewriting.
        {
            let dir = TempDir::new("crash-2");
            make_valid(&dir.0, "restored");
            fs::rename(dir.0.join(FILE), dir.0.join("conversations.db.old")).unwrap();
            fs::write(dir.0.join("conversations.db.rewriting"), b"half").unwrap();
            recover_rewrite_files(&dir.0).unwrap();
            assert!(dir.0.join(FILE).exists());
            assert!(!dir.0.join("conversations.db.old").exists());
            assert!(!dir.0.join("conversations.db.rewriting").exists());
            let l = Ledger::reopen_owned(&dir.0, &k);
            assert_eq!(l.projects().unwrap()[0].name, "restored");
        }

        // State 3: valid db + valid .old -> recover_rewrite_files KEEPS .old until full
        // key-authenticated chain verification in Ledger::open succeeds and deletes it.
        {
            let dir = TempDir::new("crash-3");
            let other = TempDir::new("crash-3-old");
            make_valid(&dir.0, "new-good");
            make_valid(&other.0, "old-copy");
            fs::copy(other.0.join(FILE), dir.0.join("conversations.db.old")).unwrap();
            recover_rewrite_files(&dir.0).unwrap();
            assert!(dir.0.join(FILE).exists());
            assert!(dir.0.join("conversations.db.old").exists(), ".old must stay until key verification");
            let l = Ledger::reopen_owned(&dir.0, &k);
            assert_eq!(l.projects().unwrap()[0].name, "new-good");
            assert!(!dir.0.join("conversations.db.old").exists(), ".old deleted after full verification");
        }

        // State 4: corrupt db + valid .old -> restore .old -> db.
        {
            let dir = TempDir::new("crash-4");
            make_valid(&dir.0, "old-good");
            fs::rename(dir.0.join(FILE), dir.0.join("conversations.db.old")).unwrap();
            fs::write(dir.0.join(FILE), b"corrupt-bytes-not-sqlite").unwrap();
            recover_rewrite_files(&dir.0).unwrap();
            assert!(dir.0.join(FILE).exists());
            assert!(!dir.0.join("conversations.db.old").exists());
            let l = Ledger::reopen_owned(&dir.0, &k);
            assert_eq!(l.projects().unwrap()[0].name, "old-good");
        }

        // State 5: structurally valid db (passes quick_check) with tampered event byte + valid .old
        // -> recover keeps .old; Ledger::open catches tamper and falls back to .old!
        {
            let dir = TempDir::new("crash-5");
            let other = TempDir::new("crash-5-old");
            make_valid(&dir.0, "tampered-new");
            make_valid(&other.0, "intact-old");
            {
                let raw = Connection::open(dir.0.join(FILE)).unwrap();
                raw.execute_batch("DROP TRIGGER events_are_never_changed").unwrap();
                let mut blob: Vec<u8> = raw.query_row("SELECT sealed FROM events WHERE seq = 1", [], |r| r.get(0)).unwrap();
                let mid = blob.len() / 2;
                blob[mid] ^= 0xFF;
                raw.execute("UPDATE events SET sealed = ?1 WHERE seq = 1", [blob]).unwrap();
            }
            fs::copy(other.0.join(FILE), dir.0.join("conversations.db.old")).unwrap();
            recover_rewrite_files(&dir.0).unwrap();
            assert!(dir.0.join("conversations.db.old").exists());
            let l = Ledger::reopen_owned(&dir.0, &k);
            assert_eq!(l.projects().unwrap()[0].name, "intact-old");
            assert!(!dir.0.join("conversations.db.old").exists());
        }
    }

    #[test]
    fn streaming_compact_converts_v1_to_v2_with_concurrent_writes_and_keeps_old_until_verified() {
        let dir = TempDir::new("stream-compact");
        let k = key();
        let mut l = Ledger::open(&dir.0, &k).unwrap();
        assert!(!l.allows_v2_events() && l.user_version().unwrap() == 2);
        let p = l.add_project("App", None).unwrap();
        let t = l.start_thread(&p, None).unwrap();
        let big = "line of tool output that compresses cleanly\n".repeat(400);
        let c1 = l.call_tool(&t, &ModelRef::new("a", "m"), "", "read", "{}").unwrap();
        l.finish_tool(&t, &c1, crate::ledger::ToolStatus::Done, &big).unwrap();
        assert!(l.has_v1_events().unwrap() && l.user_version().unwrap() == 2);

        l.enable_v2_events();
        let plan = l.prepare_background_compact().unwrap();
        let cancel = AtomicBool::new(false);
        let staged = stage_compact_to_v2(&plan, &cancel).unwrap();
        assert!(staged.events_written >= 4);

        // Concurrent write arriving while Phase 1 streamed (before Phase 2 catch-up).
        let c2 = l.call_tool(&t, &ModelRef::new("a", "m"), "", "read", "{\"n\":2}").unwrap();
        l.finish_tool(&t, &c2, crate::ledger::ToolStatus::Done, "live concurrent output").unwrap();
        let before = l.entries(&t).unwrap();

        let verifier = l.finish_background_compact(staged).unwrap();
        assert!(!l.has_v1_events().unwrap());
        assert_eq!(l.user_version().unwrap(), 3);
        assert_eq!(l.entries(&t).unwrap(), before);
        assert!(dir.0.join("conversations.db.old").exists(), ".old must remain until Phase 3 verifies");

        verifier.verify_and_remove_old(&dir.0).unwrap();
        assert!(!dir.0.join("conversations.db.old").exists(), ".old deleted after full chain verification");
        drop(l);

        let reopened = Ledger::reopen_owned(&dir.0, &k);
        assert!(!reopened.has_v1_events().unwrap());
        assert_eq!(reopened.user_version().unwrap(), 3);
        assert_eq!(reopened.entries(&t).unwrap(), before);
    }

    #[test]
    fn streaming_compact_refuses_low_disk_and_respects_cancel() {
        assert!(check_free_disk_for(1_000, Some(1_099)).is_err());
        assert!(check_free_disk_for(1_000, None).is_err());
        assert!(check_free_disk_for(1_000, Some(1_100)).is_ok());
        assert_eq!(strip_windows_extended_prefix(r"\\?\C:\Users\demo"), r"C:\Users\demo");
        assert_eq!(strip_windows_extended_prefix(r"\\?\UNC\srv\share\dir"), r"\\srv\share\dir");
        assert_eq!(strip_windows_extended_prefix(r"C:\plain"), r"C:\plain");

        let dir = TempDir::new("stream-cancel");
        let k = key();
        let mut l = Ledger::open(&dir.0, &k).unwrap();
        let p = l.add_project("P", None).unwrap();
        let t = l.start_thread(&p, None).unwrap();
        l.begin_turn(&t, "hello", &ModelRef::new("a", "m"), Mode::Quick).unwrap();
        l.enable_v2_events();
        assert!(l.prepare_background_compact_with_free(|_| Some(10)).is_err());

        let plan = l.prepare_background_compact().unwrap();
        let cancel = AtomicBool::new(true);
        assert!(stage_compact_to_v2(&plan, &cancel).is_err());
        assert!(!dir.0.join("conversations.db.rewriting").exists());
        assert!(l.has_v1_events().unwrap());
        assert_eq!(l.user_version().unwrap(), 2);
    }

    #[test]
    fn refuses_open_turn_and_lent_thread_and_drops_branches_transitively() {
        let mut l = Ledger::in_memory().unwrap();
        let p = l.add_project("App", None).unwrap();
        let root = l.start_thread(&p, Some(model())).unwrap();
        let other = l.start_thread(&p, Some(model())).unwrap();
        ask(&mut l, &root, "q1", "a1");
        let at = l.entries(&root).unwrap()[0].seq;
        let child = l.branch(&root, at).unwrap();
        let note_text = "keep-track-of-note";
        l.add_note(&root, note_text).unwrap();

        // Refuse while an answer is running.
        let turn = l.begin_turn(&other, "running", &model(), Mode::Quick).unwrap();
        let err = l.rewrite_deleting(&HashSet::from([root.clone()]), false).unwrap_err();
        assert!(matches!(err, LedgerError::Refused("an answer is running")));
        l.end_turn(&other, &turn, &model(), "done", TurnOutcome::Done, "").unwrap();

        // Refuse while any thread is lent.
        let remote = Bytes32([42; 32]);
        let end_mark = Mark::START;
        l.pass(
            &[(other.clone(), super::super::leases::Entry::Given { number: 2, to: remote, end: end_mark })],
            &[],
        )
        .unwrap();
        let err = l.rewrite_deleting(&HashSet::from([root.clone()]), false).unwrap_err();
        assert!(matches!(err, LedgerError::HeldElsewhere));

        // Return the lent thread, then deleting root drops child transitively and reports dropped note.
        l.pass(
            &[(other.clone(), super::super::leases::Entry::Here { number: 3 })],
            &[],
        )
        .unwrap();
        let report = l.rewrite_deleting(&HashSet::from([root.clone()]), false).unwrap();
        assert!(report.dropped_threads.contains(&root));
        assert!(report.dropped_threads.contains(&child));
        assert_eq!(report.dropped_notes.len(), 1);
        assert!(l.thread(&root).unwrap().is_none());
        assert!(l.thread(&child).unwrap().is_none());
        assert!(l.thread(&other).unwrap().is_some());
    }

    #[test]
    fn remove_all_projects_resets_ledger_to_empty() {
        let dir = TempDir::new("remove-all");
        let k = key();
        let mut l = Ledger::open(&dir.0, &k).unwrap();
        let p = l.add_project("App", None).unwrap();
        let t = l.start_thread(&p, Some(model())).unwrap();
        ask(&mut l, &t, "hi", "hello");
        fs::create_dir_all(dir.0.join("projects")).unwrap();
        fs::write(dir.0.join("projects").join(p.as_str()), b"proj").unwrap();

        let report = l.rewrite_deleting(&HashSet::new(), true).unwrap();
        assert_eq!(report.dropped_threads, vec![t]);
        cleanup_deleted_thread_files(&l, &dir.0, &report.dropped_threads, true, &HashSet::new()).unwrap();
        assert!(l.projects().unwrap().is_empty());
        assert_eq!(l.last(), End::default());
        assert!(!dir.0.join("projects").exists());
    }

    #[test]
    fn failed_second_rename_restores_original_ledger_without_restart() {
        let dir = TempDir::new("swap-fail");
        let k = key();
        let mut l = Ledger::open(&dir.0, &k).unwrap();
        let p = l.add_project("App", None).unwrap();
        let t1 = l.start_thread(&p, Some(model())).unwrap();
        let t2 = l.start_thread(&p, Some(model())).unwrap();
        ask(&mut l, &t1, "keep one", "answer one");
        ask(&mut l, &t2, "drop two", "answer two");

        let hook = || Err(LedgerError::File(io::Error::other("simulated second rename failure")));
        let err = l
            .rewrite_deleting_inner(&HashSet::from([t2.clone()]), false, Some(&hook))
            .unwrap_err();
        assert!(err.to_string().contains("simulated second rename failure"));

        // Same `Ledger` instance still has ALL original chats without restarting!
        assert!(l.thread(&t1).unwrap().is_some());
        assert!(l.thread(&t2).unwrap().is_some());
        assert_eq!(l.entries(&t1).unwrap().len(), 2);
        assert_eq!(l.entries(&t2).unwrap().len(), 2);
    }

    #[test]
    fn cleanup_preserves_surviving_archived_and_protected_pictures() {
        let dir = TempDir::new("pic-keep");
        let k = key();
        let mut l = Ledger::open(&dir.0, &k).unwrap();
        let p = l.add_project("App", None).unwrap();
        let ta = l.start_thread(&p, Some(model())).unwrap();
        let tb = l.start_thread(&p, Some(model())).unwrap();
        let tc = l.start_thread(&p, Some(model())).unwrap();
        ask(&mut l, &ta, "pic-a.png", "done");
        ask(&mut l, &tb, "pic-b.png", "done");
        ask(&mut l, &tc, "pic-c.png", "done");
        l.append(&[Event::ThreadArchived { thread: tc.clone(), archived: true }]).unwrap();

        let pics = dir.0.join("pictures");
        fs::create_dir_all(&pics).unwrap();
        for name in ["pic-a.png", "pic-b.png", "pic-c.png", "pic-draft.png"] {
            fs::write(pics.join(name), b"png").unwrap();
        }

        let report = l.rewrite_deleting(&HashSet::from([ta]), false).unwrap();
        let protected = HashSet::from(["pic-draft.png".to_owned()]);
        cleanup_deleted_thread_files(&l, &dir.0, &report.dropped_threads, false, &protected).unwrap();

        assert!(!pics.join("pic-a.png").exists(), "deleted chat's unreferenced picture goes");
        assert!(pics.join("pic-b.png").exists(), "surviving active chat's picture stays");
        assert!(pics.join("pic-c.png").exists(), "surviving archived chat's picture stays");
        assert!(pics.join("pic-draft.png").exists(), "unsent protected picture stays");
    }

    // issue: CD-175
    #[test]
    fn rewrite_refuses_while_another_live_handle_holds_ledger_open() {
        let dir = TempDir::new("rewrite-refuse-open");
        let k = key();
        let mut owner = Ledger::open(&dir.0, &k).unwrap();
        let p = owner.add_project("App", None).unwrap();
        let t = owner.start_thread(&p, Some(model())).unwrap();
        ask(&mut owner, &t, "q1", "a1");

        let reader = Ledger::open(&dir.0, &k).unwrap();
        assert!(!reader.is_owner());

        // A4: rewrite must refuse while another live handle has the ledger open.
        let err = owner.rewrite_deleting(&HashSet::from([t.clone()]), false).unwrap_err();
        assert!(matches!(err, LedgerError::InUse), "expected InUse, got {err:?}");

        // A7: real lock contention must write DB_LOCK_RETRY to fault-journal.jsonl.
        let journal_path = crate::offline_ledger::fault_journal_path(&dir.0);
        let raw = fs::read_to_string(&journal_path)
            .expect("real InUse fault should create fault-journal.jsonl");
        assert!(
            raw.contains("DB_LOCK_RETRY"),
            "expected DB_LOCK_RETRY in fault-journal.jsonl, got: {raw}"
        );

        drop(reader);
        // Once the second handle closes, rewrite succeeds.
        let report = owner.rewrite_deleting(&HashSet::from([t.clone()]), false).unwrap();
        assert_eq!(report.dropped_threads, vec![t.clone()]);
        assert!(owner.thread(&t).unwrap().is_none());
    }

    #[test]
    fn recover_rewrite_files_respects_lock_and_locked_open_skips_it() {
        let dir = TempDir::new("recover-lock");
        let k = key();
        let mut owner = Ledger::open(&dir.0, &k).unwrap();
        let p = owner.add_project("App", None).unwrap();
        let _t = owner.start_thread(&p, Some(model())).unwrap();

        let rewriting = dir.0.join("conversations.db.rewriting");
        fs::write(&rewriting, b"in-progress-conversion").unwrap();

        // Direct recover_rewrite_files must refuse while owner holds conversations.lock.
        let err = recover_rewrite_files(&dir.0).unwrap_err();
        assert!(matches!(err, LedgerError::InUse), "expected InUse, got {err:?}");
        assert!(rewriting.exists(), "recover_rewrite_files must not delete active .rewriting");

        // Opening a second (non-owner) handle must skip recovery and leave .rewriting intact.
        let second = Locked::open(&dir.0).unwrap();
        assert!(second.has_owner());
        assert!(rewriting.exists(), "Locked::open without lock must not delete .rewriting");
        drop(second);

        // Once the owner drops (releasing conversations.lock), recovery runs and cleans up.
        drop(owner);
        recover_rewrite_files(&dir.0).unwrap();
        assert!(!rewriting.exists(), "recovery should clean up stray .rewriting once unlocked");
    }

    #[test]
    fn swapped_ledger_reopens_on_own_and_refresh_without_losing_turn() {
        let k = key();

        // Helper: rewrite a separate copy of `dir` to replace `dir/conversations.db` with a fresh
        // inode and bumped owner number (modeling an external/legacy rewrite swap).
        let swap_with_rewritten = |dir: &Path, drop_thread: &ThreadId| {
            let copy_dir = TempDir::new("swap-copy");
            for name in [FILE, "conversations.db-wal", "conversations.db-shm"] {
                let src = dir.join(name);
                if src.exists() {
                    fs::copy(&src, copy_dir.0.join(name)).unwrap();
                }
            }
            let mut copy_ledger = Ledger::open(&copy_dir.0, &k).unwrap();
            copy_ledger.rewrite_deleting(&HashSet::from([drop_thread.clone()]), false).unwrap();
            drop(copy_ledger);
            remove_side_files(&dir.join(FILE)).unwrap();
            // Copy into `dir` under a temp name then rename so the replacement definitely has a new inode.
            let staged = dir.join("conversations.db.external-swap");
            fs::copy(copy_dir.0.join(FILE), &staged).unwrap();
            fs::rename(&staged, dir.join(FILE)).unwrap();
        };

        // Case 1: `own()` (`take_over_if_idle`) after external inode swap reopens and preserves the new turn.
        {
            let dir = TempDir::new("swap-own");
            let mut owner = Ledger::open(&dir.0, &k).unwrap();
            let p = owner.add_project("App", None).unwrap();
            let t_keep = owner.start_thread(&p, Some(model())).unwrap();
            let t_drop = owner.start_thread(&p, Some(model())).unwrap();
            ask(&mut owner, &t_keep, "initial q", "initial a");
            ask(&mut owner, &t_drop, "drop q", "drop a");
            // Checkpoint so the external copy sees every committed row.
            owner.conn.execute_batch("PRAGMA disk.wal_checkpoint(TRUNCATE)").unwrap();

            let mut reader = Ledger::open(&dir.0, &k).unwrap();
            drop(owner);
            swap_with_rewritten(&dir.0, &t_drop);

            assert!(reader.take_over_if_idle().unwrap());
            ask(&mut reader, &t_keep, "after-swap-question", "after-swap-answer");
            drop(reader);

            let reopened = Ledger::open(&dir.0, &k).unwrap();
            assert!(reopened.thread(&t_drop).unwrap().is_none(), "deleted thread must stay gone");
            let texts: Vec<String> = reopened
                .entries(&t_keep)
                .unwrap()
                .into_iter()
                .filter_map(|e| match e.body {
                    Body::Message { text, .. } => Some(text),
                    _ => None,
                })
                .collect();
            assert!(
                texts.iter().any(|t| t == "after-swap-question"),
                "turn written after swap must NOT be lost in old unlinked inode; got: {texts:?}"
            );
        }

        // Case 2: `refresh()` after external inode swap reopens the new file and returns true.
        {
            let dir = TempDir::new("swap-refresh");
            let mut owner = Ledger::open(&dir.0, &k).unwrap();
            let p = owner.add_project("App", None).unwrap();
            let t_keep = owner.start_thread(&p, Some(model())).unwrap();
            let t_drop = owner.start_thread(&p, Some(model())).unwrap();
            ask(&mut owner, &t_keep, "q", "a");
            ask(&mut owner, &t_drop, "gone", "gone");
            owner.conn.execute_batch("PRAGMA disk.wal_checkpoint(TRUNCATE)").unwrap();

            let mut reader = Ledger::open(&dir.0, &k).unwrap();
            drop(owner);
            swap_with_rewritten(&dir.0, &t_drop);

            assert!(reader.refresh().unwrap(), "refresh must report change when inode was swapped");
            assert!(reader.thread(&t_drop).unwrap().is_none(), "reader must see the new rewritten file");
            assert!(reader.thread(&t_keep).unwrap().is_some());
        }
    }

    #[test]
    fn finish_background_compact_refuses_while_another_live_handle_holds_ledger_open() {
        let dir = TempDir::new("compact-refuse-open");
        let k = key();
        let mut owner = Ledger::open(&dir.0, &k).unwrap();
        let p = owner.add_project("App", None).unwrap();
        let t = owner.start_thread(&p, Some(model())).unwrap();
        ask(&mut owner, &t, "q", "a");
        owner.enable_v2_events();
        let plan = owner.prepare_background_compact().unwrap();
        let cancel = AtomicBool::new(false);
        let staged = stage_compact_to_v2(&plan, &cancel).unwrap();

        let reader = Ledger::open(&dir.0, &k).unwrap();
        let Err(err) = owner.finish_background_compact(staged) else {
            panic!("expected finish_background_compact to refuse while reader holds ledger open");
        };
        assert!(matches!(err, LedgerError::InUse), "expected InUse, got {err:?}");
        assert!(!dir.0.join("conversations.db.rewriting").exists());
        drop(reader);
        assert!(owner.has_v1_events().unwrap(), "v1 events stay intact when swap refused");
    }

    // issue: CD-176
    #[test]
    fn sqlite_disk_full_writes_op_disk_full_to_fault_journal() {
        let dir = TempDir::new("disk-full-fault");
        let k = key();
        let mut l = Ledger::open(&dir.0, &k).unwrap();
        let p = l.add_project("App", None).unwrap();
        let t = l.start_thread(&p, Some(model())).unwrap();
        // Force a real SQLite SQLITE_FULL error on the next write without touching disk free space.
        let pages: i64 = l.conn.query_row("PRAGMA disk.page_count", [], |r| r.get(0)).unwrap();
        l.conn.pragma_update(Some("disk"), "max_page_count", pages.max(1)).unwrap();

        let big = "x".repeat(64 * 1024);
        let err = l.call_tool(&t, &model(), "", "read", &big).unwrap_err();
        assert!(
            matches!(&err, LedgerError::Sqlite(e) if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DiskFull)),
            "expected SQLite DiskFull, got {err:?}"
        );

        let journal_path = crate::offline_ledger::fault_journal_path(&dir.0);
        let raw = fs::read_to_string(&journal_path)
            .expect("real SQLITE_FULL fault should write fault-journal.jsonl");
        assert!(
            raw.contains("OP_DISK_FULL"),
            "expected OP_DISK_FULL in fault-journal.jsonl, got: {raw}"
        );
    }
}
