//! The thread ledger: one SQLite file that holds every project, thread, message, tool call, model
//! switch and branch, as events that are only ever added. See `specs/ledger.md`.
//!
//! One app has the ledger open at a time. A command is one transaction: all its events and their
//! effect on the views are on the disk when it returns, or none of them.

mod event;
mod schema;
mod search;
mod views;

use std::fmt;
use std::path::Path;

use rusqlite::{Connection, ErrorCode, OptionalExtension, Row, TransactionBehavior, params};

pub use event::{CallId, EVENT_VERSION, Event, MessageId, ModelRef, ProjectId, Role, Seq, ThreadId, ToolStatus, TurnId, TurnOutcome};
pub use schema::APPLICATION_ID;
pub use search::Hit;
pub use views::VIEWS_VERSION;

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
    conn: Connection,
    clock: fn() -> i64,
    recovered: usize,
}

fn system_clock() -> i64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    now.map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

impl Ledger {
    /// Opens the ledger at `path`, makes it when there is none, brings an older one up to date, and
    /// marks turns that a crash cut off as interrupted.
    pub fn open(path: &Path) -> Result<Ledger> {
        Self::open_with(path, system_clock, schema::STEPS)
    }

    fn open_with(path: &Path, clock: fn() -> i64, steps: &[schema::Step]) -> Result<Ledger> {
        #[cfg(unix)]
        {
            // Only this user may read it; SQLite gives its -wal file the same mode.
            use std::os::unix::fs::OpenOptionsExt;
            let _ = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path);
        }
        Self::start(Connection::open(path)?, clock, steps)
    }

    /// A ledger that is gone when it is closed, for tests.
    pub fn in_memory() -> Result<Ledger> {
        Self::start(Connection::open_in_memory()?, system_clock, schema::STEPS)
    }

    fn start(mut conn: Connection, clock: fn() -> i64, steps: &[schema::Step]) -> Result<Ledger> {
        conn.busy_timeout(std::time::Duration::from_millis(500))?;
        schema::check(&conn, steps.len())?;
        // One app at a time: the lock is taken by the first write below and kept until the end.
        conn.pragma_update(None, "locking_mode", "EXCLUSIVE")?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        // FULL: a command that returned is still there after a power cut.
        conn.pragma_update(None, "synchronous", "FULL")?;
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.pragma_update(None, "trusted_schema", false)?;
        conn.transaction_with_behavior(TransactionBehavior::Immediate)?.commit()?;
        schema::migrate(&mut conn, steps)?;
        views::refresh(&mut conn)?;
        let mut ledger = Ledger { conn, clock, recovered: 0 };
        ledger.recovered = ledger.end_interrupted_turns()?;
        Ok(ledger)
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
        for event in events {
            let payload = event.encode().map_err(|reason| LedgerError::BadEvent { seq: 0, reason })?;
            tx.prepare_cached("INSERT INTO events(at_ms, version, payload) VALUES (?1, ?2, ?3)")?
                .execute(params![at, EVENT_VERSION, payload])?;
            let seq = tx.last_insert_rowid();
            views::apply(&tx, seq, event)?;
            places.push(seq);
        }
        tx.commit()?;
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
                "SELECT m.*, e.at_ms FROM messages m JOIN events e USING (seq) WHERE m.thread = ?1 AND m.seq <= ?2",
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
                 FROM tool_calls t JOIN events e USING (seq) WHERE t.thread = ?1 AND t.seq <= ?2",
                &|r| {
                    let ended = r.get::<_, Option<String>>("status")?.is_some();
                    let result = if ended { Some((word(r, "status", ToolStatus::from_word)?, r.get("output")?)) } else { None };
                    Ok(Body::Tool { id: CallId(r.get("id")?), name: r.get("name")?, input: r.get("input")?, result })
                },
            )?;
            push(
                "SELECT s.*, e.at_ms FROM model_switches s JOIN events e USING (seq) WHERE s.thread = ?1 AND s.seq <= ?2",
                &|r| Ok(Body::ModelSwitched { to: ModelRef { provider: r.get("provider")?, model: r.get("model")? } }),
            )?;
            push(
                "SELECT t.ended_seq AS seq, t.outcome, t.detail, e.at_ms
                 FROM turns t JOIN events e ON e.seq = t.ended_seq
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

    /// Works every view out again from the events.
    pub fn rebuild_views(&mut self) -> Result<()> {
        views::rebuild(&mut self.conn)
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
