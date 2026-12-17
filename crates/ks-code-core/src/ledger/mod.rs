//! The thread ledger: one SQLite file that holds every project, thread, message, tool call, model
//! switch and branch, as encrypted events that are only ever added. See `specs/ledger.md` and
//! `specs/encryption.md`.
//!
//! One app has the ledger open at a time. A command is one transaction: all its events and their
//! effect on the views are on the disk when it returns, or none of them.

mod event;
mod plain;
mod schema;
mod seal;
mod search;
mod views;

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, ErrorCode, OptionalExtension, Row, TransactionBehavior, params};

pub use event::{CallId, EVENT_VERSION, Event, MessageId, ModelRef, ProjectId, Role, Seq, ThreadId, ToolStatus, TurnId, TurnOutcome};
pub use schema::APPLICATION_ID;
pub use seal::Key;
pub use search::Hit;

use plain::Plain;
use seal::{End, Place, Seal};

/// The name of the encrypted ledger in the app's folder.
pub const FILE: &str = "conversations.db";
/// How long another app may keep the file before it counts as in use.
const PATIENCE: Duration = Duration::from_millis(500);

/// Why the ledger could not do something.
#[derive(Debug)]
pub enum LedgerError {
    /// The file is a database of something else, or no database at all.
    NotALedger,
    /// A newer app wrote it. Nothing was changed.
    TooNew { found: i64, newest: i64 },
    /// Another running app has it open.
    InUse,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    Message { id: MessageId, role: Role, text: String, model: Option<ModelRef> },
    /// `result` is none while it runs, and in a branch that starts before it ended.
    Tool { id: CallId, name: String, input: String, result: Option<(ToolStatus, String)> },
    ModelSwitched { to: ModelRef },
    /// Only for a turn that did not end well.
    TurnEnded { outcome: TurnOutcome, detail: String },
}

/// How many characters a title made from a message has at most.
const TITLE_LENGTH: usize = 60;

pub struct Ledger {
    /// The views in memory, and the file as `disk`.
    conn: Connection,
    seal: Seal,
    end: End,
    plain_left: bool,
    clock: fn() -> i64,
    recovered: usize,
}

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

/// A ledger that is locked against every other app and not open yet: its key has to come from the
/// system's key store first.
pub struct Locked {
    conn: Connection,
    key: Option<String>,
    folder: PathBuf,
    plain: Option<Plain>,
    plain_there: bool,
    clock: fn() -> i64,
    steps: &'static [schema::Step],
}

impl Locked {
    /// The ledger in the app's folder, or a new one.
    pub fn open(folder: &Path) -> Result<Locked> {
        Self::open_with(folder, system_clock, schema::STEPS)
    }

    fn open_with(folder: &Path, clock: fn() -> i64, steps: &'static [schema::Step]) -> Result<Locked> {
        let conn = Self::lock(attach(&folder.join(FILE))?, steps)?;
        let key = schema::key_id(&conn)?;
        // Beside an encrypted ledger a plain file that cannot be read is no reason not to start.
        let plain = match Plain::open(folder) {
            Err(_) if key.is_some() => None,
            plain => plain?,
        };
        let plain_there = folder.join(plain::PLAIN_FILE).exists();
        Ok(Locked { conn, key, folder: folder.into(), plain, plain_there, clock, steps })
    }

    fn lock(mut conn: Connection, steps: &[schema::Step]) -> Result<Connection> {
        schema::check(&conn, steps.len())?;
        // One app at a time: the lock is taken by the first write below and kept until the end.
        let disk = Some("disk");
        conn.pragma_update(disk, "locking_mode", "EXCLUSIVE")?;
        conn.pragma_update(disk, "journal_mode", "WAL")?;
        // FULL: a command that returned is still there after a power cut.
        conn.pragma_update(disk, "synchronous", "FULL")?;
        conn.transaction_with_behavior(TransactionBehavior::Immediate)?.commit()?;
        Ok(conn)
    }

    /// The id of the key this ledger needs. None: it is a new one and gets the key it is opened with.
    pub fn key_id(&self) -> Option<&str> {
        self.key.as_deref()
    }

    /// Opens the ledger: checks and reads every event, moves a plain ledger into it, and marks turns that
    /// a crash cut off as interrupted. With a wrong key nothing is changed.
    pub fn unlock(mut self, key: &Key) -> Result<Ledger> {
        if self.key.as_deref().is_some_and(|id| id != key.id()) {
            return Err(LedgerError::WrongKey);
        }
        if let (None, Some(plain)) = (&self.key, &self.plain) {
            // The file here is new and empty; the copy takes its name. The plain one stays locked.
            self.conn.close().map_err(|(_, e)| e)?;
            plain.copy(&self.folder, key)?;
            self.conn = Self::lock(attach(&self.folder.join(FILE))?, self.steps)?;
        }
        let (seal, end) = schema::unseal(&mut self.conn, self.steps, key)?;
        views::rebuild(&mut self.conn, &seal, &end)?;
        let plain_left = match self.plain {
            // The encrypted one is open: now, and only if everything is in it, the plain one goes.
            Some(plain) if plain.is_in(&self.conn, &seal)? => plain.remove().is_err(),
            _ => self.plain_there,
        };
        let mut ledger = Ledger { conn: self.conn, seal, end, plain_left, clock: self.clock, recovered: 0 };
        ledger.recovered = ledger.end_interrupted_turns()?;
        Ok(ledger)
    }
}

impl Ledger {
    /// Opens the ledger in the app's folder with a key that is known already.
    pub fn open(folder: &Path, key: &Key) -> Result<Ledger> {
        Locked::open(folder)?.unlock(key)
    }

    /// A ledger that is gone when it is closed, for tests.
    pub fn in_memory() -> Result<Ledger> {
        let conn = Locked::lock(attach(Path::new(MEMORY))?, schema::STEPS)?;
        let locked = Locked { conn, key: None, folder: PathBuf::new(), plain: None, plain_there: false, clock: system_clock, steps: schema::STEPS };
        locked.unlock(&Key::generate()?)
    }

    /// Whether a plain ledger is still beside this one, because it has something in it that this one has
    /// not, or because it could not be read or removed.
    pub fn plain_left(&self) -> bool {
        self.plain_left
    }

    /// How many turns were found cut off when the ledger was opened.
    pub fn recovered(&self) -> usize {
        self.recovered
    }

    fn end_interrupted_turns(&mut self) -> Result<usize> {
        let open: Vec<(String, String)> = {
            let mut q = self.conn.prepare("SELECT thread, id FROM turns WHERE outcome IS NULL ORDER BY seq")?;
            q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?
        };
        let events: Vec<Event> = open
            .into_iter()
            .map(|(thread, turn)| Event::TurnEnded {
                thread: ThreadId(thread),
                turn: TurnId(turn),
                outcome: TurnOutcome::Interrupted,
                detail: String::new(),
            })
            .collect();
        self.append(&events)?;
        Ok(events.len())
    }

    /// Adds events in one transaction: all or none. Returns their places.
    pub fn append(&mut self, events: &[Event]) -> Result<Vec<Seq>> {
        if events.is_empty() {
            return Ok(Vec::new());
        }
        let at = (self.clock)();
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut places = Vec::with_capacity(events.len());
        let mut end = self.end;
        for event in events {
            let payload = event.encode().map_err(|reason| LedgerError::BadEvent { seq: 0, reason })?;
            let place = Place { seq: end.seq + 1, at_ms: at, version: EVENT_VERSION };
            let (record, next) = self.seal.close_event(&place, &end, &payload)?;
            tx.prepare_cached("INSERT INTO disk.events VALUES (?1, ?2, ?3, ?4)")?.execute(params![place.seq, at, EVENT_VERSION, record])?;
            views::apply(&tx, place.seq, event)?;
            places.push(place.seq);
            end = next;
        }
        schema::set_head(&tx, &self.seal, &end)?;
        tx.commit()?;
        self.end = end;
        Ok(places)
    }

    /// A new id: 128 random bits from SQLite's generator, which the system's own seeds. No clock.
    fn new_id(&self) -> Result<String> {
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
    /// thread without a title its title.
    pub fn begin_turn(&mut self, thread: &ThreadId, text: &str, model: &ModelRef) -> Result<TurnId> {
        let now = self.thread(thread)?.ok_or(LedgerError::Refused("no such thread"))?;
        let (message, turn) = (MessageId(self.new_id()?), TurnId(self.new_id()?));
        let mut events = Vec::new();
        if now.model.as_ref() != Some(model) {
            events.push(Event::ModelSwitched { thread: thread.clone(), model: model.clone() });
        }
        if now.title.is_empty() {
            events.push(Event::ThreadRenamed { thread: thread.clone(), title: title_from(text) });
        }
        events.push(Event::MessageAdded { thread: thread.clone(), message, role: Role::User, text: text.into(), model: None });
        events.push(Event::TurnStarted { thread: thread.clone(), turn: turn.clone(), model: model.clone() });
        self.append(&events)?;
        Ok(turn)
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
        self.append(&[Event::ToolFinished { thread: thread.clone(), call: call.clone(), status, output: output.into() }])?;
        Ok(())
    }

    fn model_message(&self, thread: &ThreadId, model: &ModelRef, text: &str) -> Result<Event> {
        let message = MessageId(self.new_id()?);
        Ok(Event::MessageAdded { thread: thread.clone(), message, role: Role::Assistant, text: text.into(), model: Some(model.clone()) })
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

    pub fn thread(&self, id: &ThreadId) -> Result<Option<Thread>> {
        let sql = format!("SELECT {THREAD} FROM threads WHERE id = ?1");
        Ok(self.conn.prepare_cached(&sql)?.query_row([&id.0], read_thread).optional()?)
    }

    /// The whole conversation of a thread, what it shares with the threads it was branched from
    /// included, in order.
    pub fn entries(&self, thread: &ThreadId) -> Result<Vec<Entry>> {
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
                "SELECT t.seq, t.id, t.name, t.input, e.at_ms,
                        iif(t.finished_seq <= ?2, t.status, NULL) AS status, t.output
                 FROM tool_calls t JOIN disk.events e USING (seq) WHERE t.thread = ?1 AND t.seq <= ?2",
                &|r| {
                    let ended = r.get::<_, Option<String>>("status")?.is_some();
                    let result = if ended { Some((word(r, "status", ToolStatus::from_word)?, r.get("output")?)) } else { None };
                    Ok(Body::Tool { id: CallId(r.get("id")?), name: r.get("name")?, input: r.get("input")?, result })
                },
            )?;
            push(
                "SELECT s.*, e.at_ms FROM model_switches s JOIN disk.events e USING (seq) WHERE s.thread = ?1 AND s.seq <= ?2",
                &|r| Ok(Body::ModelSwitched { to: ModelRef { provider: r.get("provider")?, model: r.get("model")? } }),
            )?;
            push(
                "SELECT t.ended_seq AS seq, t.outcome, t.detail, e.at_ms
                 FROM turns t JOIN disk.events e ON e.seq = t.ended_seq
                 WHERE t.thread = ?1 AND t.ended_seq <= ?2 AND t.outcome <> 'done'",
                &|r| Ok(Body::TurnEnded { outcome: word(r, "outcome", TurnOutcome::from_word)?, detail: r.get("detail")? }),
            )?;
        }
        out.sort_by_key(|e| e.seq);
        Ok(out)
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

    /// Works every view out again from the events, as every start does.
    #[cfg(test)]
    fn rebuild_views(&mut self) -> Result<()> {
        views::rebuild(&mut self.conn, &self.seal, &self.end)
    }
}

const THREAD: &str = "id, project, title, parent, branch_seq, provider, model, archived";

fn read_thread(r: &Row<'_>) -> rusqlite::Result<Thread> {
    let parent: Option<String> = r.get("parent")?;
    Ok(Thread {
        id: ThreadId(r.get("id")?),
        project: ProjectId(r.get("project")?),
        title: r.get("title")?,
        branch: parent.map(ThreadId).zip(r.get("branch_seq")?),
        model: read_model(r)?,
        archived: r.get("archived")?,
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

#[cfg(test)]
mod tests;
