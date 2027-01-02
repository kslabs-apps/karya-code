//! The copy of another computer's threads, `connected/<computer>/conversations.db`: a ledger of its own with
//! its own key. Only what that computer sends is written into it, each event after it was checked, and nothing
//! of it ever goes into this computer's `conversations.db` by itself. Everything in it can be sent again, so a
//! copy that is damaged is made anew.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use ks_code_connected_wire::{Bytes32, EVENT_COSTS, Id, MOST_KEPT, Mark, Origin, Project, ThreadEvent};

use super::share::{Book, read, step};
use crate::ledger::{Event, FILE, Key, Ledger, LedgerError, ProjectId, Result, Stored, ThreadId, crash};

const FOLDER: &str = "connected";
/// Where a copy is written anew before it takes the place of the old one.
const NEXT: &str = "next";
const KEY: &str = "key";
/// About how much text goes into one transaction while a copy is written anew.
const BATCH: usize = 4 << 20;
/// Maximum time spent retrying `open_replica` when another handle briefly holds the file (`InUse`).
const OPEN_RETRY: std::time::Duration = std::time::Duration::from_secs(1);

fn open_replica_retrying(folder: &Path, key: &Key, limit: std::time::Duration) -> Result<Ledger> {
    open_replica_with(|| Ledger::open_replica(folder, key), limit)
}

fn open_replica_with(
    mut open: impl FnMut() -> Result<Ledger>,
    limit: std::time::Duration,
) -> Result<Ledger> {
    let deadline = std::time::Instant::now() + limit;
    let mut step = std::time::Duration::from_millis(10);
    loop {
        match open() {
            Err(LedgerError::InUse) => {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                if remaining.is_zero() {
                    return Err(LedgerError::InUse);
                }
                std::thread::sleep(step.min(remaining));
                step = (step * 2).min(std::time::Duration::from_millis(50));
            }
            other => return other,
        }
    }
}

/// What became of events that came.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Came {
    /// They are in the copy, or were already.
    Kept { new: bool },
    /// Some before them are missing here.
    Gap,
    /// The copy has another history than the sender.
    Other,
    /// The thread it is a branch of is not here yet, or not far enough.
    NoParent,
    /// This cannot be: nothing of it was kept, and the thread is not synced any further.
    Bad(&'static str),
}

pub(super) struct Replica {
    folder: PathBuf,
    peer: Bytes32,
    ledger: Ledger,
    pub book: Book,
    /// [`MOST_KEPT`]; less in a test.
    pub most: usize,
}

fn folder_of(app: &Path, peer: &Bytes32) -> PathBuf {
    app.join(FOLDER).join(peer.to_string())
}

fn make_folder(folder: &Path) -> Result<()> {
    let mut make = fs::DirBuilder::new();
    make.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
    make.create(folder).map_err(LedgerError::File)
}

/// Removes the files a copy consists of, and nothing else that may be in the folder. The database goes last.
fn clear(folder: &Path) -> Result<()> {
    for end in ["-wal", "-shm", "-journal", ""] {
        remove(&folder.join(format!("{FILE}{end}")))?;
    }
    remove_keys(folder, None)
}

fn remove(file: &Path) -> Result<()> {
    match fs::remove_file(file) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(LedgerError::File(e)),
        _ => Ok(()),
    }
}

/// Keys of copies that are gone.
fn remove_keys(folder: &Path, but: Option<&str>) -> Result<()> {
    for file in fs::read_dir(folder).map_err(LedgerError::File)? {
        let file = file.map_err(LedgerError::File)?.path();
        if file.extension().is_some_and(|e| e == KEY) && file.file_stem().and_then(|s| s.to_str()) != but {
            remove(&file)?;
        }
    }
    Ok(())
}

/// The file of a key, when its id is one that this app makes: the id comes out of a file.
fn key_file(folder: &Path, id: &str) -> Option<PathBuf> {
    Id::try_from(id.to_owned()).ok().map(|id| folder.join(format!("{}.{KEY}", id.as_str())))
}

/// A new key, encrypted with the ledger's own one and on the disk before anything is encrypted with it.
fn new_key(own: &Ledger, folder: &Path, peer: &Bytes32) -> Result<Key> {
    let key = Key::generate()?;
    let file = key_file(folder, key.id()).ok_or(LedgerError::WrongKey)?;
    let mut options = fs::File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(file).map_err(LedgerError::File)?;
    file.write_all(&own.close_replica_key(peer, &key)?).and_then(|()| file.sync_all()).map_err(LedgerError::File)?;
    Ok(key)
}

/// The copy that is in the folder. None: there is none that can be used.
fn existing(own: &Ledger, folder: &Path, peer: &Bytes32) -> Result<Option<(Ledger, Book)>> {
    let opened = || -> Result<Option<(Ledger, Book)>> {
        let Some(id) = Ledger::key_id_in(folder)? else { return Ok(None) };
        let record = key_file(folder, &id).and_then(|f| fs::read(f).ok());
        let Some(key) = record.and_then(|r| own.open_replica_key(peer, &r)).filter(|k| k.id() == id) else { return Ok(None) };
        let ledger = Ledger::open_replica(folder, &key)?;
        let mut book = Book::default();
        book.follow(&ledger)?;
        Ok(Some((ledger, book)))
    };
    match opened() {
        // Damaged, or from a newer app. What the disk or another app is the reason of says nothing about the copy.
        Err(LedgerError::NotALedger | LedgerError::WrongKey | LedgerError::TooNew { .. } | LedgerError::BadEvent { .. } | LedgerError::Refused(_)) => Ok(None),
        Err(LedgerError::Sqlite(e)) if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseCorrupt) => Ok(None),
        other => other,
    }
}

impl Replica {
    /// Opens the copy of `peer` beside this computer's own ledger, or makes an empty one.
    pub fn open(app: &Path, own: &Ledger, peer: Bytes32) -> Result<Replica> {
        let folder = folder_of(app, &peer);
        make_folder(&folder)?;
        let (ledger, book) = match existing(own, &folder, &peer)? {
            Some(there) => there,
            None => {
                clear(&folder)?;
                crash::point()?;
                let key = new_key(own, &folder, &peer)?;
                crash::point()?;
                (Ledger::open_replica(&folder, &key)?, Book::default())
            }
        };
        Ok(Replica { folder, peer, ledger, book, most: MOST_KEPT })
    }

    /// "Remove that computer's threads". The copy must not be open.
    pub fn remove(app: &Path, peer: &Bytes32) -> Result<()> {
        let folder = folder_of(app, peer);
        for folder in [folder.join(NEXT), folder] {
            if !folder.exists() {
                continue;
            }
            clear(&folder)?;
            for lock in ["conversations.lock", "conversations.open.lock", "owner-0.lock", "owner-1.lock", "owner-2.lock", "owner-3.lock"] {
                remove(&folder.join(lock))?;
            }
            // Only when it is empty: whatever else somebody put there is not ours.
            let _ = fs::remove_dir(&folder);
        }
        Ok(())
    }

    pub fn peer(&self) -> Bytes32 {
        self.peer
    }

    /// For reading only.
    pub fn ledger(&self) -> &Ledger {
        &self.ledger
    }

    pub fn event(&self, thread: &ThreadId, number: u64) -> Result<Stored> {
        let seq = self.book.get(thread).and_then(|l| l.seq(number)).ok_or(LedgerError::Refused("no such event"))?;
        self.ledger.event_at(seq)
    }

    fn has_room(&self, texts: impl Iterator<Item = usize>) -> bool {
        texts.fold(self.book.size(), |all, text| all.saturating_add(text).saturating_add(EVENT_COSTS)) <= self.most
    }

    /// The projects that are shared now, by their names now. False, and nothing is written, when they were named
    /// so often that there is no room any more.
    pub fn name_projects(&mut self, projects: &[Project]) -> Result<bool> {
        let there: HashMap<String, String> = self.ledger.projects()?.into_iter().map(|p| (p.id.0, p.name)).collect();
        let now = self.ledger.now();
        let mut events = Vec::new();
        for p in projects {
            let (project, name) = (ProjectId(p.id.as_str().into()), p.name.clone());
            match there.get(p.id.as_str()) {
                None => events.push((now, Event::ProjectAdded { project, name, folder: None })),
                Some(before) if *before != name => events.push((now, Event::ProjectRenamed { project, name })),
                _ => {}
            }
        }
        let names = |(_, e): &(i64, Event)| if let Event::ProjectAdded { name, .. } | Event::ProjectRenamed { name, .. } = e { name.len() } else { 0 };
        if !events.is_empty() && !self.has_room(events.iter().map(names)) {
            return Ok(false);
        }
        self.write(&events)?;
        Ok(true)
    }

    fn write(&mut self, events: &[(i64, Event)]) -> Result<()> {
        crash::point()?;
        self.ledger.append_to_replica(events)?;
        self.book.follow(&self.ledger)
    }

    /// Adds events that came for a thread of `project` that begins at `offered`. All of them or none.
    pub fn add(&mut self, thread: &ThreadId, (project, offered): (&ProjectId, Option<&Origin>), after: Mark, events: &[ThreadEvent], end: Mark) -> Result<Came> {
        let known = self.book.mark(thread);
        if after.count > known.count {
            return Ok(Came::Gap);
        }
        // What is here already has to be the same, up to where either of the two ends.
        let here = |count: u64| match self.book.get(thread) {
            Some(line) => line.mark_at(count),
            None => (count == 0).then_some(Mark::START),
        };
        if here(after.count) != Some(after) {
            return Ok(Came::Other);
        }
        let mut mark = after;
        let mut new = Vec::new();
        for event in events {
            if mark.count >= known.count {
                new.push(event);
            }
            mark = step(mark, event);
            if mark.count <= known.count && here(mark.count) != Some(mark) {
                return Ok(Came::Other);
            }
        }
        if mark != end {
            return Ok(Came::Bad("the hash is not that of the events"));
        }
        if new.is_empty() {
            return Ok(Came::Kept { new: false });
        }
        if !self.has_room(new.iter().map(|e| e.payload.len())) {
            return Ok(Came::Bad("that computer shares more than is kept here"));
        }
        let mut checked = Vec::with_capacity(new.len());
        let mut notes = HashSet::new();
        for (number, sent) in (known.count + 1..).zip(new) {
            let came = match read(sent, thread, number) {
                Ok(came) => came,
                Err(why) => return Ok(Came::Bad(why)),
            };
            if number == 1 && came.origin.as_ref() != offered {
                return Ok(Came::Bad("the thread begins at another place than was offered"));
            }
            let mut event = came.event;
            match &mut event {
                Event::ThreadStarted { project: p, .. } => *p = project.clone(),
                Event::ThreadBranched { from, at, .. } => {
                    let origin = came.origin.as_ref();
                    let (Some(parent), Some(seq)) = (self.book.get(from), origin.and_then(|o| self.book.seq_of(o))) else { return Ok(Came::NoParent) };
                    if parent.project != *project {
                        return Ok(Came::Bad("a branch is in another project than its thread"));
                    }
                    *at = seq;
                }
                Event::NoteAdded { note, .. } => {
                    notes.insert(note.clone());
                }
                Event::NoteRemoved { note } if !notes.contains(note) && self.book.thread_of_note(note) != Some(thread) => {
                    return Ok(Came::Bad("a note belongs to another thread"));
                }
                _ => {}
            }
            checked.push((came.at_ms, event));
        }
        match self.write(&checked) {
            Ok(()) => Ok(Came::Kept { new: true }),
            // The same check that every event of a ledger goes through.
            Err(LedgerError::Refused(why)) => Ok(Came::Bad(why)),
            Err(e) => Err(e),
        }
    }

    /// A thread and every branch that comes from it.
    pub fn with_branches(&self, threads: HashSet<ThreadId>) -> HashSet<ThreadId> {
        let comes_from = |id: &ThreadId| self.book.lineage(id).is_none_or(|l| l.iter().any(|t| threads.contains(t)));
        self.book.threads().map(|(id, _)| id).filter(|id| comes_from(id)).cloned().collect()
    }

    /// Writes the copy anew without these threads and without projects that are not in `projects`. A crash
    /// leaves the old one, the new one, or none, which is then filled again.
    pub fn without(&mut self, own: &Ledger, threads: &HashSet<ThreadId>, projects: &HashSet<ProjectId>) -> Result<()> {
        let dropped = self.with_branches(threads.clone());
        // The key of the ledger that takes this one's place is found beside it under its own id, so the two
        // can never be mixed up.
        let next = self.folder.join(NEXT);
        make_folder(&next)?;
        clear(&next)?;
        let key = new_key(own, &self.folder, &self.peer)?;
        crash::point()?;
        {
            let mut to = Ledger::open_replica(&next, &key)?;
            let mut places = HashMap::new();
            let mut batch: Vec<(i64, Event)> = Vec::new();
            let mut size = 0;
            self.ledger.each_after(Default::default(), |stored| {
                let keep = match &stored.event {
                    Event::ProjectAdded { project, .. } | Event::ProjectRenamed { project, .. } => projects.contains(project),
                    Event::ProviderAgreed { .. } => false,
                    Event::NoteRemoved { note } => self.book.thread_of_note(note).is_some_and(|t| !dropped.contains(t)),
                    event => event.thread().is_some_and(|t| !dropped.contains(t)),
                };
                if !keep {
                    return Ok(());
                }
                let mut event = stored.event;
                if let Event::ThreadBranched { at, .. } = &mut event {
                    *at = *places.get(at).ok_or(LedgerError::Refused("a branch of nothing"))?;
                }
                size += match &event {
                    Event::MessageAdded { text, .. } | Event::SpecFrozen { text, .. } | Event::NoteAdded { text, .. } => text.len(),
                    Event::ToolCalled { input, .. } => input.len(),
                    Event::ToolFinished { output, .. } => output.len(),
                    _ => 0,
                } + 200;
                batch.push((stored.at_ms, event));
                places.insert(stored.seq, to.last().seq + batch.len() as i64);
                if size > BATCH {
                    to.append_to_replica(&batch)?;
                    batch.clear();
                    size = 0;
                }
                Ok(())
            })?;
            to.append_to_replica(&batch)?;
        }
        if next.join(format!("{FILE}-wal")).exists() {
            return Err(LedgerError::Refused("the copy is not complete"));
        }
        crash::point()?;
        // Windows lets nobody take the place of a file that is open.
        self.ledger = Ledger::in_memory()?;
        self.book = Book::default();
        for end in ["-wal", "-shm", "-journal", ""] {
            remove(&self.folder.join(format!("{FILE}{end}")))?;
        }
        crash::point()?;
        fs::rename(next.join(FILE), self.folder.join(FILE)).map_err(LedgerError::File)?;
        crash::point()?;
        remove_keys(&self.folder, Some(key.id()))?;
        self.ledger = open_replica_retrying(&self.folder, &key, OPEN_RETRY)?;
        self.book.follow(&self.ledger)
    }
}

#[cfg(test)]
mod retry_tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn open_replica_retries_only_in_use_and_preserves_error() {
        let mut attempts = 0usize;
        let ledger = open_replica_with(
            || {
                attempts += 1;
                if attempts < 3 {
                    Err(LedgerError::InUse)
                } else {
                    Ledger::in_memory()
                }
            },
            Duration::from_secs(1),
        );
        assert!(ledger.is_ok());
        assert_eq!(attempts, 3);

        let mut wrong_attempts = 0usize;
        let err = open_replica_with(
            || {
                wrong_attempts += 1;
                Err(LedgerError::WrongKey)
            },
            Duration::from_secs(1),
        );
        assert!(matches!(err, Err(LedgerError::WrongKey)));
        assert_eq!(wrong_attempts, 1, "must not retry non-InUse errors");

        let err = open_replica_with(|| Err(LedgerError::InUse), Duration::from_millis(30));
        match err {
            Err(e @ LedgerError::InUse) => assert_eq!(e.to_string(), LedgerError::InUse.to_string()),
            Err(other) => panic!("expected InUse, got {other}"),
            Ok(_) => panic!("expected InUse, got Ok"),
        }
    }
}
