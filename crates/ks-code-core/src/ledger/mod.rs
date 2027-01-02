//! The thread ledger: one SQLite file that holds every project, thread, message, tool call, model
//! switch and branch, as encrypted events that are only ever added. See `specs/ledger.md` and
//! `specs/encryption.md`.
//!
//! Several apps may have the ledger open (the window and `karya`), and one of them at a time writes: its
//! owner. The others follow what it writes and can take over. A command is one transaction: all its
//! events and their effect on the views are on the disk when it returns, or none of them.

pub(crate) mod crash;
mod event;
mod frame;
mod leases;
mod plain;
mod rewrite;
mod schema;
mod seal;
mod search;
mod views;

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rusqlite::{Connection, ErrorCode, OptionalExtension, Row, TransactionBehavior, params};

pub use event::{CallId, EVENT_VERSION, Event, MessageId, Mode, ModelRef, NoteId, ProjectId, Role, Seq, ThreadId, ToolStatus, TurnId, TurnOutcome};
pub use leases::BEFORE_FIRST;
pub use rewrite::{
    ChainVerifier, CompactPlan, RewriteReport, StagedCompact, cleanup_deleted_thread_files,
    free_disk_bytes, recover_rewrite_files, required_free_bytes, stage_compact_to_v2,
};
pub(crate) use leases::{Entry as LeaseEntry, FIRST as FIRST_LEASE, Stored};
pub use schema::APPLICATION_ID;
pub(crate) use seal::End;
pub use seal::{Key, Proof};
pub use search::{Hit, SessionHit, SessionHitKind};

use plain::Plain;
use leases::Change;
use seal::{Place, Seal};

use crate::spec_file;

/// The name of the encrypted ledger in the app's folder.
pub const FILE: &str = "conversations.db";
/// Locked by the owner as long as it runs; the system lets go of it also after a crash.
const LOCK: &str = "conversations.lock";
/// Held shared by every live handle (owner or reader), and exclusively during file-swap rewrites.
const OPEN_LOCK: &str = "conversations.open.lock";
/// How long another app may keep the file before it counts as in use: a checkpoint of a large WAL takes a moment.
const PATIENCE: Duration = Duration::from_secs(5);

pub(super) fn record_ledger_error(folder: &Path, err: &LedgerError) {
    match err {
        LedgerError::InUse => {
            crate::offline_ledger::record_fault_in_if_enabled(folder, crate::offline_ledger::EventCode::DbLockRetry);
        }
        LedgerError::File(e) => crate::offline_ledger::record_io_fault_in(folder, e),
        LedgerError::Sqlite(e) => crate::offline_ledger::record_sqlite_fault_in(folder, e),
        _ => {}
    }
}

/// Why the ledger could not do something.
#[derive(Debug)]
pub enum LedgerError {
    /// The file is a database of something else, or no database at all.
    NotALedger,
    /// A newer app wrote it. Nothing was changed.
    TooNew { found: i64, newest: i64 },
    /// Another running app is making, moving or updating it, or kept it locked for too long.
    InUse,
    /// Another app writes now: this one only reads, until it takes over. Nothing was written.
    NotOwner,
    /// The thread was passed on to another computer, or never was this one's. Nothing was written.
    HeldElsewhere,
    /// The change makes no sense in this ledger (an unknown thread, a call that ended already).
    Refused(&'static str),
    /// An event that cannot be read.
    BadEvent { seq: Seq, reason: String },
    /// The key is not the one the ledger was encrypted with. Nothing was changed.
    WrongKey,
    /// The system gave no random numbers.
    NoRandom(String),
    File(std::io::Error),
    Sqlite(rusqlite::Error),
}

impl fmt::Display for LedgerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LedgerError::NotALedger => f.write_str("the file is not a Karya Code ledger"),
            LedgerError::TooNew { found, newest } => write!(f, "the ledger has version {found}, this app knows {newest}"),
            LedgerError::InUse => f.write_str("the ledger is open in another app"),
            LedgerError::NotOwner => f.write_str("another app continues the conversations"),
            LedgerError::HeldElsewhere => f.write_str("another computer continues this conversation"),
            LedgerError::Refused(why) => write!(f, "refused: {why}"),
            LedgerError::BadEvent { seq, reason } => write!(f, "event {seq} cannot be read: {reason}"),
            LedgerError::WrongKey => f.write_str("the key does not open the ledger"),
            LedgerError::NoRandom(why) => write!(f, "the system gives no random numbers: {why}"),
            LedgerError::File(e) => write!(f, "file: {e}"),
            LedgerError::Sqlite(e) => write!(f, "SQLite: {e}"),
        }
    }
}

impl std::error::Error for LedgerError {}

impl From<rusqlite::Error> for LedgerError {
    fn from(e: rusqlite::Error) -> Self {
        match e.sqlite_error_code() {
            Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => LedgerError::InUse,
            Some(ErrorCode::NotADatabase) => LedgerError::NotALedger,
            _ => LedgerError::Sqlite(e),
        }
    }
}

pub type Result<T> = std::result::Result<T, LedgerError>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    pub folder: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    pub id: ThreadId,
    pub project: ProjectId,
    /// Empty until the first message or a rename gives it one.
    pub title: String,
    /// The thread it was branched from, and the last event they share.
    pub branch: Option<(ThreadId, Seq)>,
    pub model: Option<ModelRef>,
    pub archived: bool,
    /// Other chats may know nothing of it.
    pub private: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub id: NoteId,
    pub thread: ThreadId,
    pub text: String,
}

/// One thing in a conversation, in the order it happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub seq: Seq,
    /// When it was written by the computer's clock: for showing only, never for the order.
    pub at_ms: i64,
    /// True when it is shared with the thread this one was branched from.
    pub inherited: bool,
    pub body: Body,
}

/// Where a thread stands between its turns.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Standing {
    /// What the next question is, unless the person says otherwise.
    pub mode: Mode,
    /// A plan that waits for approval.
    pub plan: Option<String>,
    /// A spec that waits to be locked.
    pub draft: Option<String>,
    /// What was approved or locked last.
    pub spec: Option<String>,
    /// The file that the locked spec is in, seen from the project's folder.
    pub file: Option<String>,
}

/// What an update of a locked spec does to its file: the person sees it before they agree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecChange {
    pub file: String,
    pub before: String,
    pub after: String,
}

impl SpecChange {
    /// The changed lines of the spec itself. The lines about the file come only when nothing else changes: the
    /// day of the update is all that is new there.
    pub fn shown(&self) -> String {
        let spec = crate::diff::lines(spec_file::body(&self.before), spec_file::body(&self.after));
        if spec.is_empty() { crate::diff::lines(&self.before, &self.after) } else { spec }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    Message { id: MessageId, role: Role, text: String, model: Option<ModelRef> },
    /// `result` is none while it runs, and in a branch that starts before it ended.
    Tool { id: CallId, name: String, input: String, result: Option<(ToolStatus, String)> },
    ModelSwitched { to: ModelRef },
    /// The plan the person approved, or the spec they locked and the file it is in.
    Spec { text: String, path: Option<String> },
    /// Only for a turn that did not end well.
    TurnEnded { outcome: TurnOutcome, detail: String },
}

/// How many characters a title made from a message has at most.
const TITLE_LENGTH: usize = 60;

pub struct Ledger {
    /// The views in memory, and the file as `disk`.
    conn: Connection,
    seal: Arc<Seal>,
    end: End,
    /// This app's number while it is the owner.
    number: Option<i64>,
    /// Let go of after `conn`, so the next owner finds a closed file.
    lock: Option<Held>,
    /// Shared lock held while this handle keeps `conversations.db` attached; upgraded to exclusive
    /// during rewrite swaps so no live handle is left on an unlinked inode.
    open_lock: Option<Held>,
    /// Identity `(dev, ino)` (Unix) or `(volume, file index)` (Windows) of the attached file.
    file_id: Option<(u64, u64)>,
    /// The lock of `number`, see [`pen`].
    pen: Option<Held>,
    folder: Option<PathBuf>,
    /// `data_version` of the file at the last look: it changes when another app writes.
    seen: i64,
    plain_left: bool,
    clock: fn() -> i64,
    recovered: usize,
    /// Another computer's threads ([`Ledger::open_replica`]).
    replica: bool,
    /// The tool calls that [`Ledger::entries`] read last, by their places: the window reads the open conversation again
    /// after every write.
    texts: RefCell<HashMap<Seq, Stored>>,
    /// Highest `user_version` currently persisted in `disk`. Stays `2` on existing 1.8.0 stores until
    /// the first version 2 event is committed (`schema::set_user_version`).
    file_version: i64,
    /// Whether new events may be written as version 2 (deflate/framed). Stays `false` until the
    /// window has drawn and startup is confirmed (or the file is already at `user_version >= 3`).
    allow_v2: bool,
}

/// How much text [`Ledger::texts`] may hold.
const MOST_TEXTS: usize = 32 << 20;

fn system_clock() -> i64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    now.map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Opens the file at `path` beside an empty database in memory. The one in memory is the main one: a
/// table that someone put into the file can never take the place of one in memory.
fn attach(path: &Path) -> Result<Connection> {
    #[cfg(unix)]
    if path != Path::new(MEMORY) {
        // Only this user may read it; SQLite gives its -wal file the same mode.
        use std::os::unix::fs::OpenOptionsExt;
        let _ = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path);
    }
    let conn = Connection::open_in_memory()?;
    conn.set_prepared_statement_cache_capacity(64);
    conn.busy_timeout(PATIENCE)?;
    // Sorting and the like never go to a temporary file.
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    conn.pragma_update(None, "foreign_keys", true)?;
    conn.pragma_update(None, "trusted_schema", false)?;
    let name = path.to_str().ok_or(LedgerError::Refused("the folder's name is no Unicode text"))?;
    conn.execute("ATTACH ?1 AS disk", [name])?;
    Ok(conn)
}

const MEMORY: &str = ":memory:";

const OPEN_TURN: &str = "SELECT EXISTS (SELECT 1 FROM turns WHERE outcome IS NULL)";

/// When an app may become the owner.
#[derive(Clone, Copy)]
enum When {
    Now,
    NoAnswerRuns,
    OwnerGone,
}

/// The lock that the owner with this number holds as long as it runs; none when it is held. The one before
/// may still hold its own, so there are a few that take turns.
fn pen(folder: Option<&Path>, number: i64) -> Result<Option<Held>> {
    match folder {
        Some(folder) => lock(&folder.join(format!("owner-{}.lock", number % 4))),
        None => Ok(None),
    }
}

/// The right to show the window: one process at a time has it, until it ends. None: another one has it.
pub fn only_window(folder: &Path) -> Result<Option<Held>> {
    lock(&folder.join("window.lock"))
}

/// The owner's lock, or none when a running app has it.
fn take_lock(folder: &Path) -> Result<Option<Held>> {
    lock(&folder.join(LOCK))
}

/// Shared presence lock held by every open handle (owner or reader).
fn open_lock_shared(folder: &Path) -> Result<Option<Held>> {
    lock_shared(&folder.join(OPEN_LOCK))
}

/// A file that is held. It is given back by a call and not only by being closed: a program that is started in the same
/// moment has a copy of every open file until it runs, and would keep the lock for that long.
pub struct Held(File);

impl Drop for Held {
    fn drop(&mut self) {
        let _ = self.0.unlock(); // it is closed next, which gives it back too
    }
}

/// Holds a file exclusively as long as the result lives; none when another handle holds it.
pub(crate) fn lock(path: &Path) -> Result<Option<Held>> {
    let mut options = File::options();
    options.create(true).truncate(false).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(path).map_err(LedgerError::File)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(Held(file))),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(LedgerError::File(e)),
    }
}

/// Holds a file shared as long as the result lives; none when another handle holds it exclusively.
fn lock_shared(path: &Path) -> Result<Option<Held>> {
    let mut options = File::options();
    options.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(path).map_err(LedgerError::File)?;
    match file.try_lock_shared() {
        Ok(()) => Ok(Some(Held(file))),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(LedgerError::File(e)),
    }
}

/// A ledger that is not open yet: its key has to come from the system's key store first.
pub struct Locked {
    conn: Connection,
    lock: Option<Held>,
    open_lock: Option<Held>,
    file_id: Option<(u64, u64)>,
    key: Option<String>,
    folder: PathBuf,
    plain: Option<Plain>,
    plain_there: bool,
    clock: fn() -> i64,
    steps: &'static [schema::Step],
    newest: i64,
}

impl Locked {
    /// The ledger in the app's folder, or a new one.
    pub fn open(folder: &Path) -> Result<Locked> {
        Self::open_with(folder, system_clock, schema::STEPS, schema::NEWEST)
    }

    fn open_with(folder: &Path, clock: fn() -> i64, steps: &'static [schema::Step], newest: i64) -> Result<Locked> {
        let lock = take_lock(folder).inspect_err(|e| record_ledger_error(folder, e))?;
        if lock.is_some() {
            // Only recover stray rewrite files after acquiring the owner lock.
            rewrite::recover_rewrite_files_locked(folder).inspect_err(|e| record_ledger_error(folder, e))?;
        }
        let open_lock = open_lock_shared(folder).inspect_err(|e| record_ledger_error(folder, e))?;
        if open_lock.is_none() {
            let err = LedgerError::InUse;
            record_ledger_error(folder, &err);
            return Err(err);
        }
        let db_path = folder.join(FILE);
        if lock.is_none() && !db_path.exists() {
            let err = LedgerError::InUse;
            record_ledger_error(folder, &err);
            return Err(err);
        }
        let conn = attach(&db_path).inspect_err(|e| record_ledger_error(folder, e))?;
        schema::check(&conn, newest).inspect_err(|e| record_ledger_error(folder, e))?;
        // `schema::check` touched `disk`, so SQLite now holds this inode open.
        let file_id = crate::link::file_id(&db_path);
        // Looked at under the lock: without it, another app may have made the ledger just now.
        let key = schema::key_id(&conn).inspect_err(|e| record_ledger_error(folder, e))?;
        let current = schema::is_current(&conn, steps.len()).inspect_err(|e| record_ledger_error(folder, e))?;
        if lock.is_none() && !current {
            let err = LedgerError::InUse;
            record_ledger_error(folder, &err);
            return Err(err); // the other app makes or updates it
        }
        Self::prepare(&conn).inspect_err(|e| record_ledger_error(folder, e))?;
        // Beside an encrypted ledger a plain file that cannot be read is no reason not to start.
        let plain = match Plain::open(folder) {
            _ if lock.is_none() => None, // the owner moves it
            Err(_) if key.is_some() => None,
            plain => plain?,
        };
        let plain_there = folder.join(plain::PLAIN_FILE).exists();
        Ok(Locked { conn, lock, open_lock, file_id, key, folder: folder.into(), plain, plain_there, clock, steps, newest })
    }

    fn prepare(conn: &Connection) -> Result<()> {
        let disk = Some("disk");
        // Several apps read while one writes. No change where it is so already.
        conn.pragma_update(disk, "journal_mode", "WAL")?;
        // FULL: a command that returned is still there after a power cut.
        conn.pragma_update(disk, "synchronous", "FULL")?;
        Ok(())
    }

    /// Whether another running app is the owner: opened now, this one only reads until it takes over.
    pub fn has_owner(&self) -> bool {
        self.lock.is_none()
    }

    /// The id of the key this ledger needs. None: it is a new one and gets the key it is opened with.
    pub fn key_id(&self) -> Option<&str> {
        self.key.as_deref()
    }

    /// What tells whether a key is the right one; none for a new ledger.
    pub fn proof(&self) -> Result<Option<Proof>> {
        schema::proof(&self.conn)
    }

    /// Opens the ledger: checks and reads every event. When no other app is the owner, this one becomes it:
    /// it moves a plain ledger into it and marks turns that a crash cut off as interrupted. With a wrong key
    /// nothing is changed.
    pub fn unlock(self, key: &Key) -> Result<Ledger> {
        self.unlock_as(key, false)
    }

    fn unlock_as(mut self, key: &Key, replica: bool) -> Result<Ledger> {
        if self.key.as_deref().is_some_and(|id| id != key.id()) {
            return Err(LedgerError::WrongKey);
        }
        if let (None, Some(plain)) = (&self.key, &self.plain) {
            // The file here is new and empty; the copy takes its name. The plain one stays locked.
            self.conn.close().map_err(|(_, e)| e)?;
            plain.copy(&self.folder, key)?;
            let db_path = self.folder.join(FILE);
            self.conn = attach(&db_path)?;
            Self::prepare(&self.conn)?;
            self.file_id = crate::link::file_id(&db_path);
        }
        let (mut seal, _) = schema::unseal(&mut self.conn, self.steps, key)?;
        let mut seen = schema::pragma(&self.conn, "data_version")?;
        let in_memory = self.folder.as_os_str().is_empty();
        let end = match views::rebuild(&mut self.conn, &seal) {
            Ok(end) => {
                // Full key-authenticated chain verification passed: safe to remove any leftover `.old`
                // only when holding the owner lock.
                if !in_memory && self.lock.is_some() {
                    rewrite::remove_old_after_verified(&self.folder)?;
                }
                end
            }
            Err(e) if !in_memory && self.lock.is_some() && !matches!(e, LedgerError::WrongKey) && rewrite::has_valid_old(&self.folder) => {
                // The new file failed full chain verification (e.g. tampered event): restore `.old`.
                let _ = self.conn.close();
                rewrite::restore_old_db(&self.folder)?;
                let db_path = self.folder.join(FILE);
                self.conn = attach(&db_path)?;
                schema::check(&self.conn, self.newest)?;
                Self::prepare(&self.conn)?;
                self.file_id = crate::link::file_id(&db_path);
                let (old_seal, _) = schema::unseal(&mut self.conn, self.steps, key)?;
                seal = old_seal;
                seen = schema::pragma(&self.conn, "data_version")?;
                views::rebuild(&mut self.conn, &seal)?
            }
            Err(e) => return Err(e),
        };
        let plain_left = match self.plain {
            // The encrypted one is open: now, and only if everything is in it, the plain one goes.
            Some(plain) if plain.is_in(&self.conn, &seal)? => plain.remove().is_err(),
            _ => self.plain_there,
        };
        let file_version = schema::pragma(&self.conn, "user_version")?;
        let allow_v2 = in_memory || file_version >= schema::NEWEST;
        let first = in_memory || self.lock.is_some();
        let mut ledger = Ledger {
            conn: self.conn, seal: Arc::new(seal), end, number: None, lock: self.lock, open_lock: self.open_lock, file_id: self.file_id, pen: None, folder: (!in_memory).then_some(self.folder),
            seen, plain_left, clock: self.clock, recovered: 0, replica, texts: RefCell::default(), file_version, allow_v2,
        };
        // The first lock may be free while the owner runs: it took over, and the one before has just let go.
        if first && !ledger.own(When::NoAnswerRuns)? {
            ledger.lock = None;
        }
        Ok(ledger)
    }
}

impl Ledger {
    /// Opens the ledger in the app's folder with a key that is known already.
    pub fn open(folder: &Path, key: &Key) -> Result<Ledger> {
        Locked::open(folder)?.unlock(key)
    }

    /// Test-only helper for closing and immediately reopening a ledger: waits up to 2 seconds for
    /// ownership if a parallel test briefly holds the lock file while spawning a subprocess.
    #[cfg(test)]
    pub(crate) fn reopen_owned(folder: &Path, key: &Key) -> Ledger {
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            match Ledger::open(folder, key) {
                Ok(mut ledger) => {
                    if ledger.is_owner() {
                        return ledger;
                    }
                    match ledger.take_over_if_idle() {
                        Ok(true) => return ledger,
                        Ok(false) | Err(LedgerError::InUse | LedgerError::NotOwner) if std::time::Instant::now() < deadline => {}
                        Ok(false) => panic!("reopened ledger at {} is not owner", folder.display()),
                        Err(e) => panic!("reopened ledger takeover at {} failed: {e}", folder.display()),
                    }
                }
                Err(LedgerError::InUse | LedgerError::NotOwner) if std::time::Instant::now() < deadline => {}
                Err(e) => panic!("reopening ledger at {} failed: {e}", folder.display()),
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// A ledger that is gone when it is closed, for tests.
    pub fn in_memory() -> Result<Ledger> {
        let conn = attach(Path::new(MEMORY))?;
        let locked = Locked { conn, lock: None, open_lock: None, file_id: None, key: None, folder: PathBuf::new(), plain: None, plain_there: false, clock: system_clock, steps: schema::STEPS, newest: schema::NEWEST };
        locked.unlock(&Key::generate()?)
    }

    /// Allows writing version 2 events (and lazily bumping `user_version` to 3 in the same
    /// transaction as the first version 2 event). Called only after the window is up and startup
    /// has been confirmed so a failed update can still roll back cleanly to 1.8.0.
    pub fn enable_v2_events(&mut self) {
        self.allow_v2 = true;
    }

    /// Whether new events are currently written as version 2.
    pub fn allows_v2_events(&self) -> bool {
        self.allow_v2
    }

    /// Current SQLite `PRAGMA disk.user_version`.
    pub fn user_version(&self) -> Result<i64> {
        Ok(schema::pragma(&self.conn, "user_version")?)
    }

    /// Whether any version 1 (uncompressed TOML) events remain in `disk.events`.
    pub fn has_v1_events(&self) -> Result<bool> {
        Ok(self.conn.query_row("SELECT EXISTS (SELECT 1 FROM disk.events WHERE version = 1)", [], |r| r.get(0))?)
    }

    /// Whether any thread currently has an open (unfinished) turn.
    pub fn has_open_turn(&self) -> Result<bool> {
        self.open_turn()
    }

    /// Encrypts a model's key with this ledger's own one. It opens again only for the same model and address.
    pub fn close_secret(&self, model: &str, address: &str, secret: &str) -> Result<Vec<u8>> {
        self.seal.close_secret(model, address, secret)
    }

    pub fn open_secret(&self, model: &str, address: &str, record: &[u8]) -> Option<zeroize::Zeroizing<Vec<u8>>> {
        self.seal.open_secret(model, address, record)
    }

    /// Encrypts the dictionary of dictation with this ledger's key.
    pub fn close_words(&self, words: &[u8]) -> Result<Vec<u8>> {
        self.seal.close_words(words)
    }

    /// None when it was changed, or belongs to another ledger.
    pub fn open_words(&self, record: &[u8]) -> Option<zeroize::Zeroizing<Vec<u8>>> {
        self.seal.open_words(record)
    }

    /// Encrypts what the app keeps of Connected Computers (the paired computers, this computer's private key for
    /// them) with this ledger's key.
    pub fn close_computers(&self, text: &[u8]) -> Result<Vec<u8>> {
        self.seal.close_computers(text)
    }

    /// None when it was changed, or belongs to another ledger.
    pub fn open_computers(&self, record: &[u8]) -> Option<zeroize::Zeroizing<Vec<u8>>> {
        self.seal.open_computers(record)
    }

    /// Seals known addresses of paired computers (`connected/addresses`).
    pub fn close_connected_addresses(&self, text: &[u8]) -> Result<Vec<u8>> {
        self.seal.close_connected_addresses(text)
    }

    /// Opens known addresses of paired computers sealed by [`Self::close_connected_addresses`].
    pub fn open_connected_addresses(&self, record: &[u8]) -> Option<zeroize::Zeroizing<Vec<u8>>> {
        self.seal.open_connected_addresses(record)
    }

    /// Encrypts a user-written problem report note for the local journal with this ledger's key.
    pub fn close_note(&self, note: &[u8]) -> Result<Vec<u8>> {
        self.seal.close_note(note)
    }

    /// None when it was changed, or belongs to another ledger.
    pub fn open_note(&self, record: &[u8]) -> Option<zeroize::Zeroizing<Vec<u8>>> {
        self.seal.open_note(record)
    }

    /// Encrypts the helper task list of `thread` with this ledger's key.
    pub fn close_helpers(&self, thread: &str, text: &[u8]) -> Result<Vec<u8>> {
        self.seal.close_helpers(thread, text)
    }

    /// None when it was changed, or belongs to another thread or ledger.
    pub fn open_helpers(&self, thread: &str, record: &[u8]) -> Option<zeroize::Zeroizing<Vec<u8>>> {
        self.seal.open_helpers(thread, record)
    }

    /// A thread-safe sealer bound to this ledger and `thread` for persisting helpers from worker threads.
    pub fn helpers_seal(&self, thread: &str) -> HelpersSeal {
        HelpersSeal { seal: Arc::clone(&self.seal), thread: thread.into() }
    }

    /// Encrypts the unified "Waiting for you" queue with this ledger's key.
    pub fn close_attention(&self, text: &[u8]) -> Result<Vec<u8>> {
        self.seal.close_attention(text)
    }

    /// None when it was changed or belongs to another ledger.
    pub fn open_attention(&self, record: &[u8]) -> Option<zeroize::Zeroizing<Vec<u8>>> {
        self.seal.open_attention(record)
    }

    /// A thread-safe sealer bound to this ledger for `<data>/attention.sealed`.
    pub fn attention_seal(&self) -> AttentionSeal {
        AttentionSeal { seal: Arc::clone(&self.seal) }
    }

    /// A thread-safe sealer bound to this ledger for `<data>/queued_messages.sealed` (Feature A).
    pub fn queue_seal(&self) -> QueueSeal {
        QueueSeal { seal: Arc::clone(&self.seal) }
    }

    /// Encrypts per-project context and area notes with this ledger's key.
    pub fn close_project(&self, project: &str, text: &[u8]) -> Result<Vec<u8>> {
        self.seal.close_project(project, text)
    }

    /// None when it was changed or belongs to another project or ledger.
    pub fn open_project(&self, project: &str, record: &[u8]) -> Option<zeroize::Zeroizing<Vec<u8>>> {
        self.seal.open_project(project, record)
    }

    /// A thread-safe sealer bound to this ledger and `project` for `<data>/projects/<project_id>`.
    pub fn project_seal(&self, project: &str) -> ProjectSeal {
        ProjectSeal { seal: Arc::clone(&self.seal), project: project.into() }
    }

    /// Encrypts inter-agent mail files in `<data>/mail/` with this ledger's key.
    pub fn close_mail(&self, text: &[u8]) -> Result<Vec<u8>> {
        self.seal.close_mail(text)
    }

    /// None when it was changed or belongs to another ledger.
    pub fn open_mail(&self, record: &[u8]) -> Option<zeroize::Zeroizing<Vec<u8>>> {
        self.seal.open_mail(record)
    }

    /// A thread-safe sealer bound to this ledger for `<data>/mail/`.
    pub fn mail_seal(&self) -> MailSeal {
        MailSeal { seal: Arc::clone(&self.seal) }
    }

    /// Encrypts ordered task chains with this ledger's key, bound to `project`.
    pub fn close_chain(&self, project: &str, text: &[u8]) -> Result<Vec<u8>> {
        self.seal.close_chain(project, text)
    }

    /// None when it was changed or belongs to another project or ledger.
    pub fn open_chain(&self, project: &str, record: &[u8]) -> Option<zeroize::Zeroizing<Vec<u8>>> {
        self.seal.open_chain(project, record)
    }

    /// A thread-safe sealer bound to this ledger and `project` for `<data>/chains/<project_id>`.
    pub fn chain_seal(&self, project: &str) -> ChainSeal {
        ChainSeal { seal: Arc::clone(&self.seal), project: project.into() }
    }

    /// The app's data folder for this ledger; `None` for in-memory ledgers.
    pub fn data_folder(&self) -> Option<&Path> {
        self.folder.as_deref()
    }

    /// Encrypts a thread's compacted summary with this ledger's key, bound to that thread.
    pub fn close_compact(&self, thread: &ThreadId, text: &[u8]) -> Result<Vec<u8>> {
        self.seal.close_compact(thread.as_str(), text)
    }

    /// None when it was changed, belongs to another thread, or belongs to another ledger.
    pub fn open_compact(&self, thread: &ThreadId, record: &[u8]) -> Option<zeroize::Zeroizing<Vec<u8>>> {
        self.seal.open_compact(thread.as_str(), record)
    }

    /// Encrypts the 5-day soft-delete list with this ledger's key.
    pub fn close_deleted(&self, text: &[u8]) -> Result<Vec<u8>> {
        self.seal.close_deleted(text)
    }

    /// None when it was changed, or belongs to another ledger.
    pub fn open_deleted(&self, record: &[u8]) -> Option<zeroize::Zeroizing<Vec<u8>>> {
        self.seal.open_deleted(record)
    }

    /// Encrypts project-rules first-use consent with this ledger's key.
    pub fn close_rules(&self, text: &[u8]) -> Result<Vec<u8>> {
        self.seal.close_rules(text)
    }

    /// None when it was changed, or belongs to another ledger.
    pub fn open_rules(&self, record: &[u8]) -> Option<zeroize::Zeroizing<Vec<u8>>> {
        self.seal.open_rules(record)
    }

    /// What tells whether a key is the one of this ledger.
    pub fn proof(&self) -> Result<Option<Proof>> {
        schema::proof(&self.conn)
    }

    /// Whether a plain ledger is still beside this one, because it has something in it that this one has
    /// not, or because it could not be read or removed.
    pub fn plain_left(&self) -> bool {
        self.plain_left
    }

    /// Whether this app writes. If not, every change is refused with [`LedgerError::NotOwner`].
    pub fn is_owner(&self) -> bool {
        self.number.is_some()
    }

    /// Makes this app the owner, also when another one is running: that one can write nothing from then
    /// on, whatever it believes, and reads along after its next [`refresh`](Self::refresh). A turn it had
    /// open is marked as interrupted.
    pub fn take_over(&mut self) -> Result<()> {
        if !self.is_owner() {
            self.find_lock()?;
            self.own(When::Now)?;
        }
        Ok(())
    }

    /// Takes over when that cuts off no answer: no turn is open, or the app that had it has ended. This is
    /// what an app does before it writes. False: another app is in the middle of an answer.
    pub fn take_over_if_idle(&mut self) -> Result<bool> {
        if !self.is_owner() {
            self.find_lock()?;
            return self.own(When::NoAnswerRuns);
        }
        Ok(true)
    }

    /// Whether another app is in the middle of an answer, as far as this one has read.
    pub fn busy_elsewhere(&self) -> Result<bool> {
        Ok(!self.is_owner() && self.open_turn()?)
    }

    fn open_turn(&self) -> Result<bool> {
        Ok(self.conn.query_row(OPEN_TURN, [], |r| r.get(0))?)
    }

    /// Takes over when the owner has ended; false when it still runs.
    pub fn take_over_if_free(&mut self) -> Result<bool> {
        if !self.is_owner() {
            self.find_lock()?;
            return self.own(When::OwnerGone);
        }
        Ok(true)
    }

    fn find_lock(&mut self) -> Result<()> {
        if let (None, Some(folder)) = (&self.lock, &self.folder) {
            self.lock = take_lock(folder)?;
        }
        Ok(())
    }

    /// Releases this handle's shared open lock long enough to acquire an exclusive lock for a
    /// file-swap rewrite, refusing with [`LedgerError::InUse`] if any other live handle holds it.
    fn with_exclusive_open<T>(&mut self, folder: &Path, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        self.open_lock = None;
        let exclusive = match lock(&folder.join(OPEN_LOCK)) {
            Ok(Some(held)) => held,
            Ok(None) => {
                self.open_lock = open_lock_shared(folder).ok().flatten();
                let err = LedgerError::InUse;
                record_ledger_error(folder, &err);
                return Err(err);
            }
            Err(e) => {
                self.open_lock = open_lock_shared(folder).ok().flatten();
                record_ledger_error(folder, &e);
                return Err(e);
            }
        };
        let result = f(self);
        drop(exclusive);
        match open_lock_shared(folder) {
            Ok(shared) => self.open_lock = shared,
            Err(e) if result.is_ok() => {
                record_ledger_error(folder, &e);
                return Err(e);
            }
            Err(_) => {}
        }
        if let Err(ref e) = result {
            record_ledger_error(folder, e);
        }
        result
    }

    /// Checks whether `conversations.db` on disk still matches the open connection's file identity;
    /// reopens cleanly when swapped out from under this handle.
    fn reopen_if_replaced(&mut self) -> Result<bool> {
        let Some(folder) = self.folder.clone() else {
            return Ok(false);
        };
        let db_path = folder.join(FILE);
        let Some(disk_id) = crate::link::file_id(&db_path) else {
            let err = LedgerError::InUse;
            record_ledger_error(&folder, &err);
            return Err(err);
        };
        if self.file_id == Some(disk_id) {
            return Ok(false);
        }
        self.reopen_disk(&db_path)
            .inspect_err(|e| record_ledger_error(&folder, e))?;
        Ok(true)
    }

    fn reopen_disk(&mut self, db_path: &Path) -> Result<()> {
        let mut new_conn = attach(db_path)?;
        schema::check(&new_conn, schema::NEWEST)?;
        Locked::prepare(&new_conn)?;
        let new_id = crate::link::file_id(db_path).ok_or(LedgerError::InUse)?;
        // Verify ledger UUID, key, and event chain before swapping away the old connection.
        schema::head(&new_conn, &self.seal)?;
        let new_end = views::rebuild(&mut new_conn, &self.seal)?;
        let new_seen = schema::pragma(&new_conn, "data_version")?;
        let new_file_version = schema::pragma(&new_conn, "user_version")?;
        let lost = self.number.is_some() && self.number != Some(schema::owner(&new_conn)?);
        if lost {
            (self.number, self.lock, self.pen) = (None, None, None);
        }
        if new_file_version >= schema::NEWEST {
            self.allow_v2 = true;
        }
        self.texts.take();
        self.conn = new_conn;
        self.file_id = Some(new_id);
        self.end = new_end;
        self.seen = new_seen;
        self.file_version = new_file_version;
        Ok(())
    }

    /// Reads what others wrote and takes the next number, in one transaction that no other write can
    /// come between: from its end on, only this app's number is the right one. False, and nothing is
    /// changed, when it is not the moment.
    fn own(&mut self, when: When) -> Result<bool> {
        for _ in 0..3 {
            self.reopen_if_replaced()?;
            let tx = match self.conn.transaction_with_behavior(TransactionBehavior::Immediate) {
                Ok(tx) => tx,
                Err(e) => {
                    let err: LedgerError = e.into();
                    if let Some(folder) = &self.folder {
                        record_ledger_error(folder, &err);
                    }
                    return Err(err);
                }
            };
            if let Some(folder) = &self.folder {
                let disk_id = crate::link::file_id(&folder.join(FILE));
                if disk_id != self.file_id {
                    drop(tx);
                    if disk_id.is_none() {
                        let err = LedgerError::InUse;
                        record_ledger_error(folder, &err);
                        return Err(err);
                    }
                    continue;
                }
            }
            let end = views::replay(&tx, &self.seal, self.end)?;
            let before = schema::owner(&tx)?;
            let in_the_way = match when {
                When::Now => false,
                When::NoAnswerRuns => tx.query_row(OPEN_TURN, [], |r| r.get(0))?,
                When::OwnerGone => true,
            };
            if in_the_way && pen(self.folder.as_deref(), before)?.is_none() {
                return Ok(false); // what was read goes back with the transaction
            }
            let number = before + 1;
            // Before anyone can see the new number: whoever sees it also finds that its owner runs.
            let pen = pen(self.folder.as_deref(), number)?;
            schema::set_owner(&tx, number)?;
            if let Err(e) = tx.commit() {
                let err: LedgerError = e.into();
                if let Some(folder) = &self.folder {
                    record_ledger_error(folder, &err);
                }
                return Err(err);
            }
            (self.end, self.number, self.pen) = (end, Some(number), pen);
            self.recovered = self.end_interrupted_turns()?;
            return Ok(true);
        }
        let err = LedgerError::InUse;
        if let Some(folder) = &self.folder {
            record_ledger_error(folder, &err);
        }
        Err(err)
    }

    /// Reads what other apps wrote since the last look. True when there was something, or when this app is
    /// no longer the owner. Cheap when there was nothing, so it can be asked several times a second.
    pub fn refresh(&mut self) -> Result<bool> {
        if self.is_owner() {
            // After a take-over the one before may have let go only now.
            self.find_lock()?;
        }
        if self.reopen_if_replaced()? {
            return Ok(true);
        }
        let seen = schema::pragma(&self.conn, "data_version").map_err(|e| {
            let err: LedgerError = e.into();
            if let Some(folder) = &self.folder {
                record_ledger_error(folder, &err);
            }
            err
        })?;
        if seen == self.seen {
            return Ok(false);
        }
        let end = views::extend(&mut self.conn, &self.seal, self.end)?;
        let lost = self.number.is_some() && self.number != Some(schema::owner(&self.conn)?);
        if lost {
            (self.number, self.lock, self.pen) = (None, None, None);
        }
        let new = end != self.end;
        self.file_version = schema::pragma(&self.conn, "user_version")?;
        if self.file_version >= schema::NEWEST {
            self.allow_v2 = true;
        }
        (self.end, self.seen) = (end, seen);
        Ok(new || lost)
    }

    /// How many turns were found cut off when this app became the owner.
    pub fn recovered(&self) -> usize {
        self.recovered
    }

    fn end_interrupted_turns(&mut self) -> Result<usize> {
        if self.replica {
            return Ok(0);
        }
        let open: Vec<(String, String)> = {
            let mut q = self.conn.prepare("SELECT thread, id FROM turns WHERE outcome IS NULL ORDER BY seq")?;
            q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?
        };
        if open.is_empty() {
            return Ok(0);
        }
        // Only an older app leaves one open in a thread that is another computer's.
        let leases = self.leases()?;
        let events: Vec<Event> = open
            .into_iter()
            .map(|(thread, turn)| (ThreadId(thread), TurnId(turn)))
            .filter(|(thread, _)| leases.held(thread))
            .map(|(thread, turn)| Event::TurnEnded { thread, turn, outcome: TurnOutcome::Interrupted, detail: String::new() })
            .collect();
        self.append(&events)?;
        Ok(events.len())
    }

    /// Adds events in one transaction: all or none. Returns their places.
    pub fn append(&mut self, events: &[Event]) -> Result<Vec<Seq>> {
        let at = (self.clock)();
        self.append_at(&events.iter().map(|e| (at, e.clone())).collect::<Vec<_>>())
    }

    /// The one way anything is written: the events, each with its time, and `change`, all or nothing.
    fn commit(&mut self, events: &[(i64, Event)], change: Change<'_>) -> Result<Vec<Seq>> {
        if events.is_empty() && !matches!(change, Change::Entries(_)) {
            return Ok(Vec::new());
        }
        if self.number.is_none() {
            return Err(LedgerError::NotOwner);
        }
        let tx = match self.conn.transaction_with_behavior(TransactionBehavior::Immediate) {
            Ok(tx) => tx,
            Err(e) => {
                let err: LedgerError = e.into();
                if let Some(folder) = &self.folder {
                    record_ledger_error(folder, &err);
                }
                return Err(err);
            }
        };
        if let Some(folder) = &self.folder {
            let disk_id = crate::link::file_id(&folder.join(FILE));
            if disk_id != self.file_id {
                drop(tx);
                self.reopen_if_replaced()?;
                (self.number, self.lock, self.pen) = (None, None, None);
                return Err(LedgerError::NotOwner);
            }
        }
        // Nobody else can write until the end of this transaction. An app that slept, or was slow, finds here
        // that another one took over.
        if self.number != Some(schema::owner(&tx)?) {
            drop(tx);
            (self.number, self.lock, self.pen) = (None, None, None);
            return Err(LedgerError::NotOwner);
        }
        change.check(&tx, &self.seal, events)?;
        let write_version = if self.allow_v2 { EVENT_VERSION } else { 1 };
        let mut bumped_v3 = false;
        let mut places = Vec::with_capacity(events.len());
        let mut end = self.end;
        let write_res: Result<()> = (|| {
            for (at_ms, event) in events {
                let payload = event.encode_for(write_version).map_err(|reason| LedgerError::BadEvent { seq: 0, reason })?;
                let place = Place { seq: end.seq + 1, at_ms: *at_ms, version: write_version };
                let (record, next) = self.seal.close_event(&place, &end, &payload)?;
                leases::insert(&tx, &place, &record)?;
                views::apply(&tx, place.seq, event)?;
                places.push(place.seq);
                end = next;
            }
            if !events.is_empty() {
                if write_version == EVENT_VERSION && self.file_version < schema::NEWEST {
                    schema::set_user_version(&tx, schema::NEWEST)?;
                    bumped_v3 = true;
                }
                schema::set_head(&tx, &self.seal, &end)?;
            }
            crash::point()?;
            tx.commit()?;
            Ok(())
        })();
        if let Err(err) = write_res {
            if let Some(folder) = &self.folder {
                record_ledger_error(folder, &err);
            }
            return Err(err);
        }
        if bumped_v3 {
            self.file_version = schema::NEWEST;
        }
        self.end = end;
        crash::point()?;
        Ok(places)
    }

    /// A new id: 128 random bits from SQLite's generator, which the system's own seeds. No clock.
    pub(crate) fn new_id(&self) -> Result<String> {
        Ok(self.conn.query_row("SELECT lower(hex(randomblob(16)))", [], |r| r.get(0))?)
    }

    pub fn add_project(&mut self, name: &str, folder: Option<&str>) -> Result<ProjectId> {
        let project = ProjectId(self.new_id()?);
        self.append(&[Event::ProjectAdded { project: project.clone(), name: name.into(), folder: folder.map(Into::into) }])?;
        Ok(project)
    }

    pub fn start_thread(&mut self, project: &ProjectId, model: Option<ModelRef>) -> Result<ThreadId> {
        let thread = ThreadId(self.new_id()?);
        self.append(&[Event::ThreadStarted { thread: thread.clone(), project: project.clone(), title: String::new(), model }])?;
        Ok(thread)
    }

    /// A new thread that goes on from the entry `at` of `from`. The other thread stays as it is.
    pub fn branch(&mut self, from: &ThreadId, at: Seq) -> Result<ThreadId> {
        let title = self.thread(from)?.ok_or(LedgerError::Refused("no such thread"))?.title;
        let thread = ThreadId(self.new_id()?);
        self.append(&[Event::ThreadBranched { thread: thread.clone(), from: from.clone(), at, title }])?;
        Ok(thread)
    }

    /// Sets the model of a thread; nothing happens when it is that model already.
    pub fn switch_model(&mut self, thread: &ThreadId, model: &ModelRef) -> Result<()> {
        let now = self.thread(thread)?.ok_or(LedgerError::Refused("no such thread"))?.model;
        if now.as_ref() != Some(model) {
            self.append(&[Event::ModelSwitched { thread: thread.clone(), model: model.clone() }])?;
        }
        Ok(())
    }

    /// Writes down a question and that a turn starts for it, together. The first question gives a
    /// thread without a title its title. A review is done by another model and the thread keeps its own.
    pub fn begin_turn(&mut self, thread: &ThreadId, text: &str, model: &ModelRef, mode: Mode) -> Result<TurnId> {
        let now = self.thread(thread)?.ok_or(LedgerError::Refused("no such thread"))?;
        let (message, turn) = (MessageId(self.new_id()?), TurnId(self.new_id()?));
        let mut events = Vec::new();
        if now.model.as_ref() != Some(model) && mode != Mode::Review {
            events.push(Event::ModelSwitched { thread: thread.clone(), model: model.clone() });
        }
        if now.title.is_empty() {
            events.push(Event::ThreadRenamed { thread: thread.clone(), title: title_from(text) });
        }
        events.push(Event::MessageAdded { thread: thread.clone(), message, role: Role::User, text: text.into(), model: None });
        events.push(Event::TurnStarted { thread: thread.clone(), turn: turn.clone(), model: model.clone(), mode });
        self.append(&events)?;
        Ok(turn)
    }

    /// The person approves the plan that [`Standing::plan`] shows: from now on it is the thread's spec.
    pub fn approve_plan(&mut self, thread: &ThreadId) -> Result<()> {
        let text = self.standing(thread)?.plan.ok_or(LedgerError::Refused("no plan to approve"))?;
        self.append(&[Event::SpecFrozen { thread: thread.clone(), text, path: None }])?;
        Ok(())
    }

    /// The person locks the spec that [`Standing::draft`] shows. It is also written to a file in the project's
    /// folder, if there is one: the result says where.
    pub fn lock_spec(&mut self, thread: &ThreadId) -> Result<Option<String>> {
        let text = self.standing(thread)?.draft.ok_or(LedgerError::Refused("no spec to lock"))?;
        self.may_write(thread)?;
        let written = match self.place_of(thread)? {
            Some((folder, title)) => {
                Some(spec_file::write(&folder, &text, &title, &self.today()?).map_err(LedgerError::File)?)
            }
            None => None,
        };
        let path = written.as_ref().map(|w| w.relative.clone());
        if let Err(e) = self.append(&[Event::SpecFrozen { thread: thread.clone(), text, path: path.clone() }]) {
            // A file that the ledger knows nothing of would look locked.
            if let Some(written) = written {
                let _ = std::fs::remove_file(written.file);
            }
            return Err(e);
        }
        Ok(path)
    }

    /// Before a file is touched; [`Self::append`] looks again.
    fn may_write(&self, thread: &ThreadId) -> Result<()> {
        if self.number.is_none() {
            return Err(LedgerError::NotOwner);
        }
        if self.holds(thread)? { Ok(()) } else { Err(LedgerError::HeldElsewhere) }
    }

    /// The present day here, as `YYYY-MM-DD`.
    fn today(&self) -> Result<String> {
        Ok(self.conn.query_row("SELECT date(?1 / 1000, 'unixepoch', 'localtime')", [(self.clock)()], |r| r.get(0))?)
    }

    /// What [`Self::update_spec`] would change now; none when no spec waits or the thread has no file of one.
    pub fn spec_change(&self, thread: &ThreadId) -> Result<Option<SpecChange>> {
        let Standing { draft: Some(text), file: Some(file), .. } = self.standing(thread)? else { return Ok(None) };
        let Some((folder, _)) = self.place_of(thread)? else { return Ok(None) };
        let (before, after) = spec_file::revision(&folder, &file, &text, &self.today()?).map_err(LedgerError::File)?;
        Ok(Some(SpecChange { file, before, after }))
    }

    /// The spec that [`Standing::draft`] shows takes the place of the locked one, also in its file. `seen` is what
    /// the person agreed to: when the file is another one by now, nothing is written.
    pub fn update_spec(&mut self, thread: &ThreadId, seen: &SpecChange) -> Result<()> {
        self.may_write(thread)?;
        let now = self.spec_change(thread)?;
        let Some((folder, _)) = self.place_of(thread)?.filter(|_| now.as_ref() == Some(seen)) else {
            return Err(LedgerError::File(std::io::Error::other(format!("{} has changed since it was shown", seen.file))));
        };
        let text = self.standing(thread)?.draft.ok_or(LedgerError::Refused("no spec to lock"))?;
        let written = spec_file::update(&folder, &seen.file, &text, &self.today()?).map_err(LedgerError::File)?;
        if let Err(e) = self.append(&[Event::SpecFrozen { thread: thread.clone(), text, path: Some(written.relative) }]) {
            // The file and the ledger say the same, or nothing has happened.
            let _ = spec_file::replace(&written.file, &seen.before);
            return Err(e);
        }
        Ok(())
    }

    /// The file that [`Self::lock_spec`] would write now; none without a spec or a folder.
    pub fn spec_place(&self, thread: &ThreadId) -> Result<Option<String>> {
        match (self.standing(thread)?.draft, self.place_of(thread)?) {
            (Some(text), Some((folder, title))) => spec_file::next_name(&folder, &text, &title).map(Some).map_err(LedgerError::File),
            _ => Ok(None),
        }
    }

    /// The folder of a thread's project, and the thread's title.
    fn place_of(&self, thread: &ThreadId) -> Result<Option<(PathBuf, String)>> {
        let Some(thread) = self.thread(thread)? else { return Ok(None) };
        let folder = self.projects()?.into_iter().find(|p| p.id == thread.project).and_then(|p| p.folder);
        Ok(folder.map(|f| (f.into(), thread.title)))
    }

    /// Where the thread stands between its turns.
    pub fn standing(&self, thread: &ThreadId) -> Result<Standing> {
        let mut out = Standing::default();
        let mut last_turn: Option<(Seq, Mode, bool, Option<String>)> = None;
        let mut spec_at = 0;
        for views::Part { thread: id, until } in views::lineage(&self.conn, thread)? {
            let turn = self.conn.prepare_cached(
                "SELECT t.seq, t.mode, t.outcome = 'done' AND t.ended_seq <= ?2,
                        (SELECT m.text FROM messages m WHERE m.thread = ?1 AND m.seq > t.seq AND m.seq < t.ended_seq AND m.role = 'assistant' ORDER BY m.seq DESC LIMIT 1)
                 FROM turns t WHERE t.thread = ?1 AND t.seq <= ?2 AND t.mode <> 'review' ORDER BY t.seq DESC LIMIT 1",
            )?
            .query_row(params![id.0, until], |r| Ok((r.get(0)?, r.get::<_, String>(1)?, r.get::<_, Option<bool>>(2)?.unwrap_or(false), r.get(3)?)))
            .optional()?;
            if let Some((seq, mode, done, text)) = turn {
                let mode = Mode::from_word(&mode).ok_or(LedgerError::Refused("an unknown mode"))?;
                last_turn = Some((seq, mode, done, text));
            }
            let spec = self.conn.prepare_cached("SELECT seq, text, path FROM specs WHERE thread = ?1 AND seq <= ?2 ORDER BY seq DESC LIMIT 1")?
                .query_row(params![id.0, until], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .optional()?;
            if let Some((seq, text, file)) = spec {
                (spec_at, out.spec, out.file) = (seq, Some(text), file);
            }
        }
        if let Some((seq, mode, done, text)) = last_turn {
            out.mode = mode;
            match mode {
                Mode::Plan | Mode::Spec if spec_at > seq => out.mode = Mode::Build,
                Mode::Plan if done => out.plan = text,
                Mode::Spec if done => out.draft = text,
                _ => {}
            }
        }
        Ok(out)
    }

    /// Ends a turn; `rest` is the model's text that is not written down yet, if any.
    pub fn end_turn(&mut self, thread: &ThreadId, turn: &TurnId, model: &ModelRef, rest: &str, outcome: TurnOutcome, detail: &str) -> Result<()> {
        let mut events = Vec::new();
        if !rest.is_empty() {
            events.push(self.model_message(thread, model, rest)?);
        }
        events.push(Event::TurnEnded { thread: thread.clone(), turn: turn.clone(), outcome, detail: detail.into() });
        self.append(&events)?;
        Ok(())
    }

    /// Writes partial assistant text attributed to `model` without ending the turn (used when
    /// switching models mid-answer on `LimitReached`). Uses the existing `MessageAdded` event.
    pub fn save_model_text(&mut self, thread: &ThreadId, model: &ModelRef, text: &str) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        let event = self.model_message(thread, model, text)?;
        self.append(&[event])?;
        Ok(())
    }

    /// Writes down that a model calls a tool, after the text it wrote before that, if any.
    pub fn call_tool(&mut self, thread: &ThreadId, model: &ModelRef, text_before: &str, name: &str, input: &str) -> Result<CallId> {
        let call = CallId(self.new_id()?);
        let mut events = Vec::new();
        if !text_before.is_empty() {
            events.push(self.model_message(thread, model, text_before)?);
        }
        events.push(Event::ToolCalled { thread: thread.clone(), call: call.clone(), name: name.into(), input: input.into() });
        self.append(&events)?;
        Ok(call)
    }

    pub fn finish_tool(&mut self, thread: &ThreadId, call: &CallId, status: ToolStatus, output: &str) -> Result<()> {
        let seqs = self.append(&[Event::ToolFinished { thread: thread.clone(), call: call.clone(), status, output: output.into() }])?;
        if !output.trim().is_empty()
            && let Some(&seq) = seqs.first()
        {
            let tool_name: Option<String> = self
                .conn
                .prepare_cached("SELECT name FROM tool_calls WHERE id = ?1 AND thread = ?2")?
                .query_row(params![call.0, thread.0], |r| r.get(0))
                .optional()?;
            let _ = self.index_session_extra(
                thread,
                seq,
                SessionHitKind::ToolOutput,
                tool_name.as_deref().unwrap_or(""),
                output,
            );
        }
        Ok(())
    }

    /// Indexes a runtime thinking block into the in-memory `FTS5` session search index.
    pub fn index_thinking(&self, thread: &ThreadId, seq: Seq, text: &str) -> Result<()> {
        if text.trim().is_empty() {
            return Ok(());
        }
        self.index_session_extra(thread, seq, SessionHitKind::Thinking, "", text)
    }

    /// Indexes a tool-call output into the in-memory `FTS5` session search index.
    pub fn index_tool_output(&self, thread: &ThreadId, seq: Seq, tool_name: &str, output: &str) -> Result<()> {
        if output.trim().is_empty() {
            return Ok(());
        }
        self.index_session_extra(thread, seq, SessionHitKind::ToolOutput, tool_name, output)
    }

    /// Decrypts and indexes all completed tool-call outputs of `thread` into `session_search_extra`.
    /// Replaces previously indexed `tool_output` rows for `thread` so re-indexing is idempotent.
    pub fn index_thread_tool_outputs(&self, thread: &ThreadId) -> Result<usize> {
        views::ensure_session_extra(&self.conn)?;
        self.conn.execute(
            "DELETE FROM session_search_extra WHERE thread = ?1 AND kind = 'tool_output'",
            [&thread.0],
        )?;
        let entries = self.entries(thread)?;
        let mut count = 0usize;
        for entry in entries {
            if let Body::Tool { name, result: Some((_, output)), .. } = entry.body
                && !output.trim().is_empty()
            {
                self.index_session_extra(thread, entry.seq, SessionHitKind::ToolOutput, &name, &output)?;
                count += 1;
            }
        }
        Ok(count)
    }

    fn index_session_extra(
        &self,
        thread: &ThreadId,
        seq: Seq,
        kind: SessionHitKind,
        tool_name: &str,
        body: &str,
    ) -> Result<()> {
        views::ensure_session_extra(&self.conn)?;
        self.conn.prepare_cached(
            "INSERT INTO session_search_extra(kind, body, thread, tool_name, excerpt, seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?
        .execute(params![
            kind.word(),
            search::fold(body),
            thread.0,
            search::fold(tool_name),
            body,
            seq
        ])?;
        Ok(())
    }

    fn model_message(&self, thread: &ThreadId, model: &ModelRef, text: &str) -> Result<Event> {
        let message = MessageId(self.new_id()?);
        Ok(Event::MessageAdded { thread: thread.clone(), message, role: Role::Assistant, text: text.into(), model: Some(model.clone()) })
    }

    // ---- What other chats may know ----

    pub fn set_private(&mut self, thread: &ThreadId, private: bool) -> Result<()> {
        self.append(&[Event::ThreadPrivate { thread: thread.clone(), private }]).map(|_| ())
    }

    /// Whether the chat that `asker` is in may know of `thread`: only in the same project, and never when that
    /// one, or one it was branched from, is private. Every read for a model goes through this, so that nobody
    /// can forget it, and it looks at how things are now.
    fn may_know(&self, asker: &ThreadId, thread: &ThreadId) -> Result<bool> {
        if asker == thread {
            return Ok(true);
        }
        let (Some(a), Some(t)) = (self.thread(asker)?, self.thread(thread)?) else { return Ok(false) };
        if a.project != t.project {
            return Ok(false);
        }
        for part in views::lineage(&self.conn, thread)? {
            if self.thread(&part.thread)?.is_none_or(|t| t.private) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// [`Ledger::search`] for a model in the chat `asker`, without that chat.
    pub fn search_for(&self, asker: &ThreadId, typed: &str, limit: usize) -> Result<Vec<Hit>> {
        let mut out = Vec::new();
        for hit in self.search(typed, 1000)? {
            if out.len() < limit && hit.thread != *asker && self.may_know(asker, &hit.thread)? {
                out.push(hit);
            }
        }
        Ok(out)
    }

    /// [`Ledger::entries`] for a model in the chat `asker`; none when it may not know of the thread.
    pub fn entries_for(&self, asker: &ThreadId, thread: &ThreadId) -> Result<Option<Vec<Entry>>> {
        if self.may_know(asker, thread)? { self.entries(thread).map(Some) } else { Ok(None) }
    }

    /// The providers that the person knows this project's work goes to.
    pub fn agreed(&self, project: &ProjectId) -> Result<Vec<String>> {
        let mut q = self.conn.prepare_cached("SELECT provider FROM agreed WHERE project = ?1")?;
        Ok(q.query_map([&project.0], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn agree(&mut self, project: &ProjectId, provider: &str) -> Result<()> {
        self.append(&[Event::ProviderAgreed { project: project.clone(), provider: provider.into() }]).map(|_| ())
    }

    /// The notes of a project, the newest first. For the person; a model gets [`Ledger::notes_for`].
    pub fn notes(&self, project: &ProjectId) -> Result<Vec<Note>> {
        let mut q = self.conn.prepare_cached("SELECT n.id, n.thread, n.text FROM notes n JOIN threads t ON t.id = n.thread WHERE t.project = ?1 ORDER BY n.seq DESC")?;
        let all = q.query_map([&project.0], |r| Ok(Note { id: NoteId(r.get(0)?), thread: ThreadId(r.get(1)?), text: r.get(2)? }))?;
        Ok(all.collect::<rusqlite::Result<_>>()?)
    }

    /// The notes that a model in the chat `asker` may read: none that a private chat made.
    pub fn notes_for(&self, asker: &ThreadId) -> Result<Vec<Note>> {
        let Some(thread) = self.thread(asker)? else { return Ok(Vec::new()) };
        let mut out = Vec::new();
        for note in self.notes(&thread.project)? {
            if self.may_know(asker, &note.thread)? {
                out.push(note);
            }
        }
        Ok(out)
    }

    pub fn add_note(&mut self, thread: &ThreadId, text: &str) -> Result<()> {
        let note = NoteId(self.new_id()?);
        self.append(&[Event::NoteAdded { note, thread: thread.clone(), text: text.into() }]).map(|_| ())
    }

    pub fn remove_note(&mut self, note: &NoteId) -> Result<()> {
        self.append(&[Event::NoteRemoved { note: note.clone() }]).map(|_| ())
    }

    /// All projects, the one used last first.
    pub fn projects(&self) -> Result<Vec<Project>> {
        let mut q = self.conn.prepare_cached("SELECT id, name, folder FROM projects ORDER BY last_seq DESC, created_seq DESC")?;
        let all = q.query_map([], |r| Ok(Project { id: ProjectId(r.get(0)?), name: r.get(1)?, folder: r.get(2)? }))?;
        Ok(all.collect::<rusqlite::Result<_>>()?)
    }

    /// The threads of a project, the one used last first.
    pub fn threads(&self, project: &ProjectId, archived: bool) -> Result<Vec<Thread>> {
        let sql = format!("SELECT {THREAD} FROM threads WHERE project = ?1 AND archived = ?2 ORDER BY last_seq DESC, created_seq DESC");
        let mut q = self.conn.prepare_cached(&sql)?;
        Ok(q.query_map(params![project.0, archived], read_thread)?.collect::<rusqlite::Result<_>>()?)
    }

    /// Last-activity timestamp (`at_ms` from `disk.events`) per thread id, for sidebar display only.
    pub fn thread_last_times(&self) -> Result<std::collections::HashMap<String, i64>> {
        let mut stmt = self.conn.prepare(
            "SELECT t.id, e.at_ms FROM threads t JOIN disk.events e ON e.seq = t.last_seq",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        let mut map = std::collections::HashMap::new();
        for row in rows {
            let (id, at_ms) = row?;
            map.insert(id, at_ms);
        }
        Ok(map)
    }

    pub fn thread(&self, id: &ThreadId) -> Result<Option<Thread>> {
        let sql = format!("SELECT {THREAD} FROM threads WHERE id = ?1");
        Ok(self.conn.prepare_cached(&sql)?.query_row([&id.0], read_thread).optional()?)
    }

    /// The whole conversation of a thread, what it shares with the threads it was branched from
    /// included, in order.
    pub fn entries(&self, thread: &ThreadId) -> Result<Vec<Entry>> {
        self.conversation(thread, true)
    }

    /// The same for whoever wants the messages, or the names and ends of the tool calls: what tools were given and what
    /// they answered is left empty. That is much faster, since those texts have to be read from the file.
    pub fn entries_without_tool_texts(&self, thread: &ThreadId) -> Result<Vec<Entry>> {
        self.conversation(thread, false)
    }

    fn conversation(&self, thread: &ThreadId, texts: bool) -> Result<Vec<Entry>> {
        let mut out: Vec<Entry> = Vec::new();
        let parts = views::lineage(&self.conn, thread)?;
        // A result that came after the branch is not part of it, also when it is in a shared thread.
        for views::Part { thread: id, until } in &parts {
            let inherited = id != thread;
            let mut push = |sql: &str, read: &dyn Fn(&Row<'_>) -> rusqlite::Result<Body>| -> Result<()> {
                let mut q = self.conn.prepare_cached(sql)?;
                let rows = q.query_map(params![id.0, until], |r| {
                    Ok(Entry { seq: r.get("seq")?, at_ms: r.get("at_ms")?, inherited, body: read(r)? })
                })?;
                for entry in rows {
                    out.push(entry?);
                }
                Ok(())
            };
            push(
                "SELECT m.*, e.at_ms FROM messages m JOIN disk.events e USING (seq) WHERE m.thread = ?1 AND m.seq <= ?2",
                &|r| {
                    Ok(Body::Message {
                        id: MessageId(r.get("id")?),
                        role: word(r, "role", Role::from_word)?,
                        text: r.get("text")?,
                        model: read_model(r)?,
                    })
                },
            )?;
            push(
                "SELECT s.*, e.at_ms FROM model_switches s JOIN disk.events e USING (seq) WHERE s.thread = ?1 AND s.seq <= ?2",
                &|r| Ok(Body::ModelSwitched { to: ModelRef { provider: r.get("provider")?, model: r.get("model")? } }),
            )?;
            push("SELECT s.*, e.at_ms FROM specs s JOIN disk.events e USING (seq) WHERE s.thread = ?1 AND s.seq <= ?2", &|r| Ok(Body::Spec { text: r.get("text")?, path: r.get("path")? }))?;
            push(
                "SELECT t.ended_seq AS seq, t.outcome, t.detail, e.at_ms
                 FROM turns t JOIN disk.events e ON e.seq = t.ended_seq
                 WHERE t.thread = ?1 AND t.ended_seq <= ?2 AND t.outcome <> 'done'",
                &|r| Ok(Body::TurnEnded { outcome: word(r, "outcome", TurnOutcome::from_word)?, detail: r.get("detail")? }),
            )?;
            if !texts {
                push(
                    "SELECT t.seq, t.id, t.name, iif(t.finished_seq <= ?2, t.status, NULL) AS status, e.at_ms
                     FROM tool_calls t JOIN disk.events e USING (seq) WHERE t.thread = ?1 AND t.seq <= ?2",
                    &|r| {
                        let ended = r.get::<_, Option<String>>("status")?.is_some();
                        let result = if ended { Some((word(r, "status", ToolStatus::from_word)?, String::new())) } else { None };
                        Ok(Body::Tool { id: CallId(r.get("id")?), name: r.get("name")?, input: String::new(), result })
                    },
                )?;
            }
        }
        if texts {
            self.tools(thread, &parts, &mut out)?;
        }
        out.sort_by_key(|e| e.seq);
        Ok(out)
    }

    /// Adds the tool calls of a conversation. What they were given and what they answered is only in the
    /// events, so it is read and decrypted here.
    fn tools(&self, thread: &ThreadId, parts: &[views::Part], out: &mut Vec<Entry>) -> Result<()> {
        // Each place with the number of its call: the call itself, and its end when that is part of the conversation.
        let mut places: Vec<(Seq, usize)> = Vec::new();
        let (mut calls, mut inherited): (Vec<Option<Entry>>, Vec<bool>) = Default::default();
        for views::Part { thread: id, until } in parts {
            let mut q = self.conn.prepare_cached("SELECT seq, iif(finished_seq <= ?2, finished_seq, NULL) FROM tool_calls WHERE thread = ?1 AND seq <= ?2")?;
            let mut rows = q.query(params![id.0, until])?;
            while let Some(r) = rows.next()? {
                places.push((r.get(0)?, calls.len()));
                places.extend(r.get::<_, Option<Seq>>(1)?.map(|end| (end, calls.len())));
                calls.push(None);
                inherited.push(id != thread);
            }
        }
        places.sort_unstable();
        let mut events = leases::Reader::new(&self.conn, &self.seal);
        let mut before = self.texts.take();
        let (mut kept, mut size) = (HashMap::new(), 0);
        for (seq, n) in places {
            let stored = before.remove(&seq).map_or_else(|| events.event(seq), Ok)?;
            size += if let Event::ToolCalled { input: text, .. } | Event::ToolFinished { output: text, .. } = &stored.event { text.len() } else { 0 };
            if size <= MOST_TEXTS {
                kept.insert(seq, stored.clone());
            }
            let Stored { at_ms, event, .. } = stored;
            match (event, &mut calls[n]) {
                (Event::ToolCalled { call: id, name, input, .. }, call @ None) => {
                    *call = Some(Entry { seq, at_ms, inherited: inherited[n], body: Body::Tool { id, name, input, result: None } });
                }
                (Event::ToolFinished { call: ended, status, output, .. }, Some(Entry { body: Body::Tool { id, result, .. }, .. })) if ended == *id => {
                    *result = Some((status, output));
                }
                _ => return Err(LedgerError::BadEvent { seq, reason: "it is not the tool call that it was".into() }),
            }
        }
        out.extend(calls.into_iter().flatten());
        self.texts.replace(kept);
        Ok(())
    }

    /// The threads whose title or messages have all the words that were typed, each as a beginning;
    /// the newest match first, one line per thread, at most `limit`.
    pub fn search(&self, typed: &str, limit: usize) -> Result<Vec<Hit>> {
        let Some(question) = search::question(typed) else { return Ok(Vec::new()) };
        let mut q = self.conn.prepare_cached(
            "SELECT s.thread, t.title, m.seq, m.text
             FROM (SELECT thread, max(rowid) AS row FROM search WHERE search MATCH ?1 GROUP BY thread) s
             JOIN threads t ON t.id = s.thread LEFT JOIN messages m ON m.seq = s.row
             ORDER BY s.row DESC LIMIT ?2",
        )?;
        let hits = q.query_map(params![question, i64::try_from(limit).unwrap_or(i64::MAX)], |r| {
            let text: Option<String> = r.get(3)?;
            Ok(Hit {
                thread: ThreadId(r.get(0)?),
                title: r.get(1)?,
                message: r.get(2)?,
                excerpt: text.map_or(String::new(), |t| search::excerpt(&t, typed)),
            })
        })?;
        Ok(hits.collect::<rusqlite::Result<_>>()?)
    }

    /// Searches thread titles, messages, thinking blocks, tool-call names, and tool-call outputs
    /// using SQLite `FTS5` (newest match first, at most `limit` results).
    pub fn search_sessions(&self, typed: &str, limit: usize) -> Result<Vec<SessionHit>> {
        let Some(question) = search::question(typed) else {
            return Ok(Vec::new());
        };
        views::ensure_session_extra(&self.conn)?;
        let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
        let mut q = self.conn.prepare_cached(
            "SELECT kind, thread, title, seq, tool_name, excerpt FROM (
                 SELECT s.kind AS kind, s.thread AS thread, t.title AS title, s.rowid AS seq,
                        s.tool_name AS tool_name, s.excerpt AS excerpt
                 FROM session_search s
                 JOIN threads t ON t.id = s.thread
                 WHERE session_search MATCH ?1
                 UNION ALL
                 SELECT e.kind AS kind, e.thread AS thread, t.title AS title, e.seq AS seq,
                        e.tool_name AS tool_name, e.excerpt AS excerpt
                 FROM session_search_extra e
                 JOIN threads t ON t.id = e.thread
                 WHERE session_search_extra MATCH ?1
             )
             ORDER BY seq DESC
             LIMIT ?2",
        )?;
        let hits = q.query_map(params![question, limit_i64], |r| {
            let kind_word: String = r.get(0)?;
            let kind = SessionHitKind::from_word(&kind_word).unwrap_or(SessionHitKind::Message);
            let raw_tool: String = r.get(4)?;
            let raw_excerpt: String = r.get(5)?;
            Ok(SessionHit {
                thread: ThreadId(r.get(1)?),
                title: r.get(2)?,
                kind,
                seq: r.get(3)?,
                tool_name: (!raw_tool.is_empty()).then_some(raw_tool),
                excerpt: search::excerpt(&raw_excerpt, typed),
            })
        })?;
        Ok(hits.collect::<rusqlite::Result<_>>()?)
    }

    /// [`Ledger::search_sessions`] for a model in the chat `asker`, respecting project and privacy boundaries.
    pub fn search_sessions_for(&self, asker: &ThreadId, typed: &str, limit: usize) -> Result<Vec<SessionHit>> {
        let mut out = Vec::new();
        for hit in self.search_sessions(typed, 1000)? {
            if out.len() < limit && hit.thread != *asker && self.may_know(asker, &hit.thread)? {
                out.push(hit);
            }
        }
        Ok(out)
    }

    /// Works every view out again from the events, as every start does.
    #[cfg(test)]
    fn rebuild_views(&mut self) -> Result<()> {
        views::rebuild(&mut self.conn, &self.seal).map(|_| ())
    }
}

const THREAD: &str = "id, project, title, parent, branch_seq, provider, model, archived, private";

fn read_thread(r: &Row<'_>) -> rusqlite::Result<Thread> {
    let parent: Option<String> = r.get("parent")?;
    Ok(Thread {
        id: ThreadId(r.get("id")?),
        project: ProjectId(r.get("project")?),
        title: r.get("title")?,
        branch: parent.map(ThreadId).zip(r.get("branch_seq")?),
        model: read_model(r)?,
        archived: r.get("archived")?,
        private: r.get("private")?,
    })
}

fn read_model(r: &Row<'_>) -> rusqlite::Result<Option<ModelRef>> {
    let (provider, model): (Option<String>, Option<String>) = (r.get("provider")?, r.get("model")?);
    Ok(provider.zip(model).map(|(provider, model)| ModelRef { provider, model }))
}

fn word<T>(r: &Row<'_>, column: &str, read: fn(&str) -> Option<T>) -> rusqlite::Result<T> {
    let text: String = r.get(column)?;
    read(&text).ok_or_else(|| rusqlite::Error::InvalidColumnName(format!("{column} = {text}")))
}

/// The first line with something in it, cut to a title's length at an akshar.
fn title_from(text: &str) -> String {
    use unicode_segmentation::UnicodeSegmentation;
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    match line.grapheme_indices(true).nth(TITLE_LENGTH) {
        Some((cut, _)) => format!("{}…", line[..cut].trim_end()),
        None => line.to_owned(),
    }
}

/// Thread-safe handle to seal and unseal one thread's helper task list without borrowing [`Ledger`].
#[derive(Clone)]
pub struct HelpersSeal {
    seal: Arc<Seal>,
    thread: String,
}

impl HelpersSeal {
    pub fn close(&self, text: &[u8]) -> Result<Vec<u8>> {
        self.seal.close_helpers(&self.thread, text)
    }

    pub fn open(&self, record: &[u8]) -> Option<zeroize::Zeroizing<Vec<u8>>> {
        self.seal.open_helpers(&self.thread, record)
    }
}

/// Thread-safe handle to seal and unseal `<data>/attention.sealed` without borrowing [`Ledger`].
#[derive(Clone)]
pub struct AttentionSeal {
    seal: Arc<Seal>,
}

impl AttentionSeal {
    pub fn close(&self, text: &[u8]) -> Result<Vec<u8>> {
        self.seal.close_attention(text)
    }

    pub fn open(&self, record: &[u8]) -> Option<zeroize::Zeroizing<Vec<u8>>> {
        self.seal.open_attention(record)
    }
}

/// Thread-safe handle to seal and unseal `<data>/queued_messages.sealed` (Feature A).
#[derive(Clone)]
pub struct QueueSeal {
    seal: Arc<Seal>,
}

impl QueueSeal {
    pub fn close(&self, text: &[u8]) -> Result<Vec<u8>> {
        self.seal.close_queue(text)
    }

    pub fn open(&self, record: &[u8]) -> Option<zeroize::Zeroizing<Vec<u8>>> {
        self.seal.open_queue(record)
    }
}

/// Thread-safe handle to seal and unseal one project's context file without borrowing [`Ledger`].
#[derive(Clone)]
pub struct ProjectSeal {
    seal: Arc<Seal>,
    project: String,
}

impl ProjectSeal {
    pub fn close(&self, text: &[u8]) -> Result<Vec<u8>> {
        self.seal.close_project(&self.project, text)
    }

    pub fn open(&self, record: &[u8]) -> Option<zeroize::Zeroizing<Vec<u8>>> {
        self.seal.open_project(&self.project, record)
    }
}

/// Thread-safe handle to seal and unseal inter-agent mail files in `<data>/mail/` without borrowing [`Ledger`].
#[derive(Clone)]
pub struct MailSeal {
    seal: Arc<Seal>,
}

impl MailSeal {
    pub fn close(&self, text: &[u8]) -> Result<Vec<u8>> {
        self.seal.close_mail(text)
    }

    pub fn open(&self, record: &[u8]) -> Option<zeroize::Zeroizing<Vec<u8>>> {
        self.seal.open_mail(record)
    }
}

/// Thread-safe handle to seal and unseal one project's ordered task chains without borrowing [`Ledger`].
#[derive(Clone)]
pub struct ChainSeal {
    seal: Arc<Seal>,
    project: String,
}

impl ChainSeal {
    pub fn close(&self, text: &[u8]) -> Result<Vec<u8>> {
        self.seal.close_chain(&self.project, text)
    }

    pub fn open(&self, record: &[u8]) -> Option<zeroize::Zeroizing<Vec<u8>>> {
        self.seal.open_chain(&self.project, record)
    }
}

#[cfg(test)]
mod tests;
