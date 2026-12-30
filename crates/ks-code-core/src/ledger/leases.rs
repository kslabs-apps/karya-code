//! Which threads this ledger may write in, and what Connected Computers needs of the file beside that
//! (`specs/connected-computers.md`): events with their own times, one event by its place, the copy before the
//! first "Continue here". A ledger that never passed a thread on has no row of it and is handled as ever.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use ks_code_connected_wire::{Bytes32, Mark};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::event::{EVENT_VERSION, Event, Seq, ThreadId};
use super::seal::{End, Key, Place, Seal};
use super::{FILE, Ledger, LedgerError, Result, attach, schema};

/// The number of a thread that was never passed on.
pub(crate) const FIRST: u64 = 1;
/// The copy of the ledger from before the first thread was passed on.
pub const BEFORE_FIRST: &str = "conversations.before-connected.db";

/// Who writes in a thread. A thread without an entry was started here, or before there was this feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "kebab-case", deny_unknown_fields)]
pub(crate) enum Entry {
    /// This ledger.
    Here { number: u64 },
    /// It was this one, up to `end`. Whoever asks again gets this same answer.
    Given { number: u64, to: Bytes32, end: Mark },
    /// Not this one: only the beginning is here, since a branch needs it.
    There { number: u64, holder: Bytes32 },
}

impl Entry {
    pub fn number(&self) -> u64 {
        match self {
            Entry::Here { number } | Entry::Given { number, .. } | Entry::There { number, .. } => *number,
        }
    }
}

/// The row `leases`. Another version, or a word that is not known, is an error and nothing is written: a
/// newer app may mean something by it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Leases {
    version: u32,
    threads: BTreeMap<String, Entry>,
}

impl Default for Leases {
    fn default() -> Leases {
        Leases { version: 1, threads: BTreeMap::new() }
    }
}

impl Leases {
    pub fn get(&self, thread: &ThreadId) -> Option<Entry> {
        self.threads.get(thread.as_str()).copied()
    }

    pub fn held(&self, thread: &ThreadId) -> bool {
        matches!(self.get(thread), None | Some(Entry::Here { .. }))
    }

    /// How many threads of this ledger are written on that computer now.
    pub fn given_to(&self, computer: &Bytes32) -> usize {
        self.threads.values().filter(|e| matches!(e, Entry::Given { to, .. } if to == computer)).count()
    }

    /// None: the file has no such row.
    pub(super) fn read(conn: &Connection, seal: &Seal) -> Result<Option<Leases>> {
        let Some(row) = schema::leases(conn)? else { return Ok(None) };
        let read = seal.open_leases(&row).and_then(|text| serde_json::from_slice::<Leases>(&text).ok()).filter(|l| l.version == 1);
        read.map(Some).ok_or(LedgerError::Refused("who may write in the threads cannot be read"))
    }

    pub(super) fn remove_threads(&mut self, dropped: &std::collections::HashSet<ThreadId>) -> bool {
        let before = self.threads.len();
        self.threads.retain(|id, _| !dropped.contains(&ThreadId(id.clone())));
        self.threads.len() != before
    }

    pub(super) fn write_to(&self, conn: &Connection, seal: &Seal) -> Result<()> {
        self.write(conn, seal)
    }

    fn write(&self, conn: &Connection, seal: &Seal) -> Result<()> {
        let text = serde_json::to_vec(self).map_err(|_| LedgerError::Refused("who may write cannot be written"))?;
        schema::set_leases(conn, &seal.close_leases(&text)?)
    }
}

/// What is written beside the events, in the same transaction.
#[derive(Clone, Copy)]
pub(super) enum Change<'a> {
    /// Nothing: each event has to be in a thread that is held here.
    None,
    /// These entries, and events of threads that are held elsewhere too. Only for taking a thread.
    Entries(&'a [(ThreadId, Entry)]),
    /// A replica: its threads are all written elsewhere, and nobody looks for leases in it.
    Replica,
    /// What an older app does.
    #[cfg(test)]
    OlderApp,
}

impl Change<'_> {
    pub(super) fn check(&self, conn: &Connection, seal: &Seal, events: &[(i64, Event)]) -> Result<()> {
        match self {
            Change::None => {
                let Some(leases) = Leases::read(conn, seal)? else { return Ok(()) };
                for (_, event) in events {
                    if let Some(thread) = thread_of(conn, event)?
                        && !leases.held(&thread)
                    {
                        return Err(LedgerError::HeldElsewhere);
                    }
                }
                Ok(())
            }
            Change::Entries(new) => {
                let mut leases = Leases::read(conn, seal)?.unwrap_or_default();
                for (_, event) in events {
                    // A note is found by its own id; whoever made the list looked whose it is.
                    if !matches!(event, Event::NoteRemoved { .. }) && event.thread().is_none_or(|t| !new.iter().any(|(n, _)| n == t)) {
                        return Err(LedgerError::Refused("an event of a thread that is not taken"));
                    }
                }
                for (thread, entry) in *new {
                    let before = leases.get(thread);
                    // Numbers only grow, and what this ledger may write in never becomes a mere beginning.
                    let fits = match (entry, before) {
                        // Also one that was given away: the other one went on, and a branch of that begins here.
                        (Entry::There { number, .. }, Some(Entry::There { number: before, .. } | Entry::Given { number: before, .. })) => *number >= before,
                        (Entry::There { .. }, None) => !is_there(conn, thread)?,
                        (Entry::There { .. }, _) => false,
                        (Entry::Given { number, .. }, _) => leases.held(thread) && *number > before.map_or(FIRST, |b| b.number()),
                        (Entry::Here { number }, _) => *number > before.map_or(FIRST, |b| b.number()),
                    };
                    if !fits {
                        return Err(LedgerError::Refused("the thread was passed on since"));
                    }
                    leases.threads.insert(thread.0.clone(), *entry);
                }
                leases.write(conn, seal)
            }
            Change::Replica => Ok(()),
            #[cfg(test)]
            Change::OlderApp => Ok(()),
        }
    }
}

fn is_there(conn: &Connection, thread: &ThreadId) -> Result<bool> {
    Ok(conn.query_row("SELECT EXISTS (SELECT 1 FROM threads WHERE id = ?1)", [thread.as_str()], |r| r.get(0))?)
}

/// The thread that an event belongs to; none for what is said of a project. A note that is taken away
/// belongs to the thread it was made in.
fn thread_of(conn: &Connection, event: &Event) -> Result<Option<ThreadId>> {
    match event {
        Event::NoteRemoved { note } => {
            Ok(conn.prepare_cached("SELECT thread FROM notes WHERE id = ?1")?.query_row([note.as_str()], |r| r.get(0).map(ThreadId)).optional()?)
        }
        event => Ok(event.thread().cloned()),
    }
}

/// An event as it lies in the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Stored {
    pub seq: Seq,
    pub at_ms: i64,
    pub event: Event,
}

pub(super) fn read_event(place: Place, payload: &[u8]) -> Result<Stored> {
    let event = Event::decode(place.version, payload).map_err(|reason| LedgerError::BadEvent { seq: place.seq, reason })?;
    Ok(Stored { seq: place.seq, at_ms: place.at_ms, event })
}

/// Reads single events by their places, each checked against the record before it.
pub(super) struct Reader<'a> {
    conn: &'a Connection,
    seal: &'a Seal,
    /// The one read last: whoever reads in order mostly needs no other look at the one before.
    last: End,
}

impl<'a> Reader<'a> {
    pub fn new(conn: &'a Connection, seal: &'a Seal) -> Reader<'a> {
        Reader { conn, seal, last: End::default() }
    }

    /// The end that the event `seq` was bound to. After "delete for good" there are gaps, so the one before is
    /// looked for.
    fn before(&self, seq: Seq) -> Result<Option<End>> {
        if seq == self.last.seq + 1 {
            return Ok(Some(self.last));
        }
        let mut q = self.conn.prepare_cached("SELECT seq, substr(sealed, -16) FROM disk.events WHERE seq < ?1 ORDER BY seq DESC LIMIT 1")?;
        let before: Option<(Seq, Vec<u8>)> = q.query_row([seq], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        Ok(before.map_or(Some(End::default()), |(seq, tag)| End::of(seq, &tag)))
    }

    pub fn event(&mut self, seq: Seq) -> Result<Stored> {
        let missing = || LedgerError::BadEvent { seq, reason: "it is not there".into() };
        let before = self.before(seq)?.ok_or_else(missing)?;
        let mut q = self.conn.prepare_cached("SELECT at_ms, version, sealed FROM disk.events WHERE seq = ?1")?;
        let mut rows = q.query([seq])?;
        let row = rows.next()?.ok_or_else(missing)?;
        let place = Place { seq, at_ms: row.get(0)?, version: row.get(1)? };
        let (payload, end) = self.seal.open_event(&place, &before, row.get_ref(2)?.as_blob().map_err(rusqlite::Error::from)?)?;
        self.last = end;
        read_event(place, &payload)
    }
}

impl Ledger {
    /// Whether this computer may write in a thread. False after it was passed on to another one.
    pub fn holds(&self, thread: &ThreadId) -> Result<bool> {
        Ok(self.leases()?.held(thread))
    }

    /// The threads of this ledger that another computer writes in now, with that computer.
    pub fn written_elsewhere(&self) -> Result<Vec<(ThreadId, Bytes32)>> {
        let leases = self.leases()?;
        Ok(leases
            .threads
            .iter()
            .filter_map(|(id, e)| match e {
                Entry::Here { .. } => None,
                Entry::Given { to, .. } => Some((ThreadId(id.clone()), *to)),
                Entry::There { holder, .. } => Some((ThreadId(id.clone()), *holder)),
            })
            .collect())
    }

    pub(crate) fn leases(&self) -> Result<Leases> {
        Ok(Leases::read(&self.conn, &self.seal)?.unwrap_or_default())
    }

    /// The last event that this app knows.
    pub(crate) fn last(&self) -> End {
        self.end
    }

    pub(crate) fn now(&self) -> i64 {
        (self.clock)()
    }

    /// Goes through the events after `from` up to the last one this app knows, so that they fit to the views.
    /// The chain is checked as at every start. Returns the place it got to.
    pub(crate) fn each_after(&self, from: End, mut each: impl FnMut(Stored) -> Result<()>) -> Result<End> {
        let mut end = from;
        let mut q = self.conn.prepare_cached("SELECT seq, at_ms, version, sealed FROM disk.events WHERE seq > ?1 AND seq <= ?2 ORDER BY seq")?;
        let mut rows = q.query([from.seq, self.end.seq])?;
        while let Some(r) = rows.next()? {
            let place = Place { seq: r.get(0)?, at_ms: r.get(1)?, version: r.get(2)? };
            let (payload, next) = self.seal.open_event(&place, &end, r.get_ref(3)?.as_blob().map_err(rusqlite::Error::from)?)?;
            each(read_event(place, &payload)?)?;
            end = next;
        }
        if end != self.end {
            return Err(LedgerError::BadEvent { seq: self.end.seq, reason: "events are missing at the end".into() });
        }
        Ok(end)
    }

    /// One event by its place.
    pub(crate) fn event_at(&self, seq: Seq) -> Result<Stored> {
        Reader::new(&self.conn, &self.seal).event(seq)
    }

    /// Adds events with their own times to a replica.
    pub(crate) fn append_to_replica(&mut self, events: &[(i64, Event)]) -> Result<Vec<Seq>> {
        if !self.replica {
            return Err(LedgerError::Refused("this is no replica"));
        }
        self.commit(events, Change::Replica)
    }

    /// Adds events with their own times to threads that are held here.
    pub(crate) fn append_at(&mut self, events: &[(i64, Event)]) -> Result<Vec<Seq>> {
        self.commit(events, Change::None)
    }

    /// Passes a thread on or takes one: the entries and the events together, or nothing. Before the first time
    /// the whole file is copied.
    pub(crate) fn pass(&mut self, entries: &[(ThreadId, Entry)], events: &[(i64, Event)]) -> Result<()> {
        if self.replica {
            return Err(LedgerError::Refused("nobody writes in a replica"));
        }
        if !self.is_owner() {
            return Err(LedgerError::NotOwner);
        }
        self.copy_before_first()?;
        self.commit(events, Change::Entries(entries)).map(|_| ())
    }

    #[cfg(test)]
    pub(crate) fn append_as_an_older_app(&mut self, event: Event) -> Result<()> {
        let at = self.now();
        self.commit(&[(at, event)], Change::OlderApp).map(|_| ())
    }

    /// Copies the file beside itself while it has no leases yet. A copy that is there already is replaced only
    /// when everything in it is in this ledger too; otherwise the new one gets another name.
    fn copy_before_first(&self) -> Result<()> {
        let Some(folder) = &self.folder else { return Ok(()) };
        if Leases::read(&self.conn, &self.seal)?.is_some() {
            return Ok(());
        }
        let next = folder.join("conversations.before-connected.new");
        match fs::remove_file(&next) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(LedgerError::File(e)),
            _ => {}
        }
        super::crash::point()?;
        private_file(&next)?;
        let name = next.to_str().ok_or(LedgerError::Refused("the folder's name is no Unicode text"))?;
        // SQLite's own way to write a consistent copy of a file that is in use.
        self.conn.execute("VACUUM disk INTO ?1", [name])?;
        fs::File::options().write(true).open(&next).and_then(|f| f.sync_all()).map_err(LedgerError::File)?;
        super::crash::point()?;
        if self.beginning_in(&next)? != Some(self.end) {
            return Err(LedgerError::Refused("the copy of the ledger is not the same"));
        }
        let place = self.free_place(folder)?;
        fs::rename(&next, &place).map_err(LedgerError::File)?;
        #[cfg(unix)]
        fs::File::open(folder).and_then(|f| f.sync_all()).map_err(LedgerError::File)?;
        super::crash::point()
    }

    fn free_place(&self, folder: &Path) -> Result<PathBuf> {
        let mut place = folder.join(BEFORE_FIRST);
        let mut n = 2;
        while place.exists() && !matches!(self.beginning_in(&place), Ok(Some(_))) {
            place = folder.join(format!("conversations.before-connected-{n}.db"));
            n += 1;
        }
        Ok(place)
    }

    /// The end of the ledger in another file, when that one is whole and is the beginning of this one.
    fn beginning_in(&self, file: &Path) -> Result<Option<End>> {
        let conn = Connection::open_with_flags(file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
        let row = |conn: &Connection, sql: &str, seq: Seq| conn.query_row(sql, [seq], |r| r.get::<_, Vec<u8>>(0)).optional();
        let head: Option<Vec<u8>> = conn.query_row("SELECT value FROM ledger_meta WHERE key = 'head'", [], |r| r.get(0)).optional()?;
        let Some(head) = head.and_then(|h| self.seal.open_head(&h)) else { return Ok(None) };
        let mut end = End::default();
        let mut q = conn.prepare("SELECT seq, at_ms, version, sealed FROM events ORDER BY seq")?;
        let mut rows = q.query([])?;
        while let Some(r) = rows.next()? {
            let place = Place { seq: r.get(0)?, at_ms: r.get(1)?, version: r.get(2)? };
            end = self.seal.open_event(&place, &end, r.get_ref(3)?.as_blob().map_err(rusqlite::Error::from)?)?.1;
        }
        if end != head {
            return Ok(None);
        }
        // The tag of a record stands for everything before it.
        let same = end.seq == 0 || row(&self.conn, "SELECT sealed FROM disk.events WHERE seq = ?1", end.seq)?.and_then(|r| End::of(end.seq, &r)) == Some(end);
        Ok(same.then_some(end))
    }

    /// Encrypts the key of a replica, which opens again only for the same computer.
    pub(crate) fn close_replica_key(&self, computer: &Bytes32, key: &Key) -> Result<Vec<u8>> {
        self.seal.close_replica_key(computer, key)
    }

    pub(crate) fn open_replica_key(&self, computer: &Bytes32, record: &[u8]) -> Option<Key> {
        self.seal.open_replica_key(computer, record)
    }

    /// The copy of another computer's threads in `folder`. A turn that is open in it runs there, so nothing
    /// is marked as interrupted.
    pub(crate) fn open_replica(folder: &Path, key: &Key) -> Result<Ledger> {
        let ledger = super::Locked::open(folder)?.unlock_as(key, true)?;
        if ledger.is_owner() { Ok(ledger) } else { Err(LedgerError::InUse) }
    }

    /// The id of the key that the ledger in `folder` needs; none when there is no ledger.
    pub(crate) fn key_id_in(folder: &Path) -> Result<Option<String>> {
        let file = folder.join(FILE);
        if !file.exists() {
            return Ok(None);
        }
        let conn = attach(&file)?;
        schema::check(&conn, schema::NEWEST)?;
        schema::key_id(&conn)
    }

    #[cfg(test)]
    pub(crate) fn has_leases(&self) -> bool {
        schema::leases(&self.conn).unwrap().is_some()
    }
}

/// An empty file that only this user can read.
fn private_file(path: &Path) -> Result<()> {
    let mut options = fs::File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path).map(|_| ()).map_err(LedgerError::File)
}

pub(super) fn insert(tx: &Connection, place: &Place, record: &[u8]) -> Result<()> {
    debug_assert!(matches!(place.version, 1 | EVENT_VERSION));
    tx.prepare_cached("INSERT INTO disk.events VALUES (?1, ?2, ?3, ?4)")?.execute(params![place.seq, place.at_ms, place.version, record])?;
    Ok(())
}
