//! The views: tables worked out from the events, for reading fast. They are only ever in memory, since
//! they hold everything in plain text; only what a tool was given and what it answered stays in its event
//! until somebody looks at the thread (`Ledger::entries`). `apply` is the only code that writes them, both when an event is
//! added and when all of them are worked out at the start, so the two can never disagree. It also refuses an event that makes no sense, which undoes the whole transaction.

use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::event::*;
use super::seal::{End, Place, Seal};
use super::{LedgerError, schema, search};

const TABLES: &[&str] = &["session_search", "search", "agreed", "notes", "specs", "turns", "model_switches", "tool_calls", "messages", "threads", "projects"];

const CREATE_TABLES: &str = "
CREATE TABLE projects (
    id TEXT PRIMARY KEY, name TEXT NOT NULL, folder TEXT,
    created_seq INTEGER NOT NULL, last_seq INTEGER NOT NULL
) STRICT;
CREATE TABLE threads (
    id TEXT PRIMARY KEY, project TEXT NOT NULL REFERENCES projects(id), title TEXT NOT NULL,
    parent TEXT REFERENCES threads(id), branch_seq INTEGER,
    provider TEXT, model TEXT, archived INTEGER NOT NULL DEFAULT 0,
    created_seq INTEGER NOT NULL, last_seq INTEGER NOT NULL,
    first_provider TEXT, first_model TEXT, private INTEGER NOT NULL DEFAULT 0
) STRICT;
CREATE TABLE messages (
    seq INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE, thread TEXT NOT NULL REFERENCES threads(id),
    role TEXT NOT NULL, text TEXT NOT NULL, provider TEXT, model TEXT
) STRICT;
CREATE TABLE tool_calls (
    seq INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE, thread TEXT NOT NULL REFERENCES threads(id),
    name TEXT NOT NULL, status TEXT, finished_seq INTEGER
) STRICT;
CREATE TABLE model_switches (
    seq INTEGER PRIMARY KEY, thread TEXT NOT NULL REFERENCES threads(id),
    provider TEXT NOT NULL, model TEXT NOT NULL
) STRICT;
CREATE TABLE turns (
    seq INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE, thread TEXT NOT NULL REFERENCES threads(id),
    provider TEXT NOT NULL, model TEXT NOT NULL, outcome TEXT, detail TEXT, ended_seq INTEGER, mode TEXT NOT NULL
) STRICT;
CREATE TABLE specs (
    seq INTEGER PRIMARY KEY, thread TEXT NOT NULL REFERENCES threads(id), text TEXT NOT NULL, path TEXT
) STRICT;
CREATE TABLE agreed (project TEXT NOT NULL REFERENCES projects(id), provider TEXT NOT NULL, UNIQUE (project, provider)) STRICT;
CREATE TABLE notes (
    seq INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE, thread TEXT NOT NULL REFERENCES threads(id), text TEXT NOT NULL
) STRICT;";

const CREATE_INDEXES: &str = "
CREATE INDEX threads_by_project ON threads(project, last_seq);
CREATE INDEX messages_by_thread ON messages(thread, seq);
CREATE INDEX tool_calls_by_thread ON tool_calls(thread, seq);
CREATE INDEX model_switches_by_thread ON model_switches(thread, seq);
CREATE INDEX turns_by_thread ON turns(thread, seq);
CREATE UNIQUE INDEX one_open_turn ON turns(thread) WHERE outcome IS NULL;
CREATE INDEX specs_by_thread ON specs(thread, seq);
CREATE VIRTUAL TABLE search USING fts5(
    body, thread UNINDEXED, tokenize = \"unicode61 categories 'L* N* Co Mn Mc'\"
);
CREATE VIRTUAL TABLE session_search USING fts5(
    kind UNINDEXED, body, thread UNINDEXED, tool_name, excerpt UNINDEXED,
    tokenize = \"unicode61 categories 'L* N* Co Mn Mc'\"
);";

/// Creates the optional runtime FTS5 table holding encrypted-at-rest texts indexed on demand
/// (thinking blocks and tool-call outputs). Kept outside `TABLES` so `views::dump` compares only
/// deterministic event-head views.
pub(super) fn ensure_session_extra(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE VIRTUAL TABLE IF NOT EXISTS session_search_extra USING fts5(
             kind UNINDEXED, body, thread UNINDEXED, tool_name, excerpt UNINDEXED, seq UNINDEXED,
             tokenize = \"unicode61 categories 'L* N* Co Mn Mc'\"
         );",
    )
}

/// Deferred activity timestamps and thread->project mapping collected during full rebuild so
/// `last_seq` updates happen once per thread/project instead of twice per event.
#[derive(Default)]
struct Bulk {
    thread_project: HashMap<String, String>,
    thread_last: HashMap<String, Seq>,
    project_last: HashMap<String, Seq>,
}

impl Bulk {
    fn add_project(&mut self, project: &str, seq: Seq) {
        self.project_last.insert(project.to_owned(), seq);
    }

    fn touch_project(&mut self, project: &str, seq: Seq) -> Result<(), LedgerError> {
        let Some(last) = self.project_last.get_mut(project) else {
            return refuse("no such project");
        };
        *last = seq;
        Ok(())
    }

    fn add_thread(&mut self, thread: &str, project: &str, seq: Seq) {
        self.thread_project.insert(thread.to_owned(), project.to_owned());
        self.thread_last.insert(thread.to_owned(), seq);
        self.project_last.insert(project.to_owned(), seq);
    }

    fn touch(&mut self, thread: &str, seq: Seq) -> Result<(), LedgerError> {
        let Some(project) = self.thread_project.get(thread) else {
            return refuse("no such thread");
        };
        self.thread_last.insert(thread.to_owned(), seq);
        self.project_last.insert(project.clone(), seq);
        Ok(())
    }

    fn flush(self, tx: &Transaction<'_>) -> Result<(), LedgerError> {
        let mut update_thread = tx.prepare_cached("UPDATE threads SET last_seq = ?1 WHERE id = ?2")?;
        for (id, seq) in self.thread_last {
            update_thread.execute(params![seq, id])?;
        }
        let mut update_project = tx.prepare_cached("UPDATE projects SET last_seq = ?1 WHERE id = ?2")?;
        for (id, seq) in self.project_last {
            update_project.execute(params![seq, id])?;
        }
        Ok(())
    }
}

fn populate_search(tx: &Transaction<'_>) -> Result<(), LedgerError> {
    let mut insert_search = tx.prepare_cached("INSERT INTO search(rowid, body, thread) VALUES (?1, ?2, ?3)")?;
    let mut insert_session = tx.prepare_cached(
        "INSERT INTO session_search(rowid, kind, body, thread, tool_name, excerpt) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    {
        let mut threads = tx.prepare_cached("SELECT created_seq, title, id FROM threads")?;
        let mut rows = threads.query([])?;
        while let Some(row) = rows.next()? {
            let seq: Seq = row.get(0)?;
            let title: String = row.get(1)?;
            let id: String = row.get(2)?;
            let folded = search::fold(&title);
            insert_search.execute(params![seq, &folded, &id])?;
            insert_session.execute(params![seq, "title", &folded, &id, "", &title])?;
        }
    }
    {
        let mut messages = tx.prepare_cached("SELECT seq, text, thread FROM messages")?;
        let mut rows = messages.query([])?;
        while let Some(row) = rows.next()? {
            let seq: Seq = row.get(0)?;
            let text: String = row.get(1)?;
            let thread: String = row.get(2)?;
            let folded = search::fold(&text);
            insert_search.execute(params![seq, &folded, &thread])?;
            insert_session.execute(params![seq, "message", &folded, &thread, "", &text])?;
        }
    }
    {
        let mut tools = tx.prepare_cached("SELECT seq, name, thread FROM tool_calls")?;
        let mut rows = tools.query([])?;
        while let Some(row) = rows.next()? {
            let seq: Seq = row.get(0)?;
            let name: String = row.get(1)?;
            let thread: String = row.get(2)?;
            let folded = search::fold(&name);
            insert_session.execute(params![seq, "tool_call", &folded, &thread, &folded, &name])?;
        }
    }
    Ok(())
}

/// Makes every view anew from all events, in one transaction, and checks the whole chain up to the
/// head: an event that was changed or moved, or that is missing, is an error. Returns the last event.
pub(super) fn rebuild(conn: &mut Connection, seal: &Seal) -> Result<End, LedgerError> {
    let tx = conn.transaction()?;
    for table in TABLES {
        // Only those in memory, whatever someone put into the file.
        tx.execute_batch(&format!("DROP TABLE IF EXISTS main.{table}"))?;
    }
    tx.execute_batch(CREATE_TABLES)?;
    let mut bulk = Bulk::default();
    let end = replay_with(&tx, seal, End::default(), Some(&mut bulk))?;
    bulk.flush(&tx)?;
    if let Err(e) = tx.execute_batch(CREATE_INDEXES) {
        return match e {
            rusqlite::Error::SqliteFailure(err, _) if err.code == rusqlite::ErrorCode::ConstraintViolation => {
                refuse("the id is taken, or a turn is already running")
            }
            other => Err(other.into()),
        };
    }
    populate_search(&tx)?;
    ensure_session_extra(&tx)?;
    tx.commit()?;
    Ok(end)
}

/// Adds what another app wrote after `from` to the views, with the same checks. The events and the
/// head are read in one transaction, so a write that happens meanwhile is seen whole or not at all.
pub(super) fn extend(conn: &mut Connection, seal: &Seal, from: End) -> Result<End, LedgerError> {
    let tx = conn.transaction()?;
    let end = replay(&tx, seal, from)?;
    tx.commit()?;
    Ok(end)
}

pub(super) fn replay(tx: &Transaction<'_>, seal: &Seal, from: End) -> Result<End, LedgerError> {
    replay_with(tx, seal, from, None)
}

fn replay_with(tx: &Transaction<'_>, seal: &Seal, from: End, mut bulk: Option<&mut Bulk>) -> Result<End, LedgerError> {
    let head = schema::head(tx, seal)?;
    let mut end = from;
    let mut later = tx.prepare_cached("SELECT seq, at_ms, version, sealed FROM disk.events WHERE seq > ?1 ORDER BY seq")?;
    let mut rows = later.query([from.seq])?;
    while let Some(row) = rows.next()? {
        let place = Place { seq: row.get(0)?, at_ms: row.get(1)?, version: row.get(2)? };
        let (payload, next) = seal.open_event(&place, &end, row.get_ref(3)?.as_blob().map_err(rusqlite::Error::from)?)?;
        let event = Event::decode_head(place.version, &payload).map_err(|reason| LedgerError::BadEvent { seq: place.seq, reason })?;
        apply_with(tx, place.seq, &event, bulk.as_deref_mut())?;
        end = next;
    }
    if end != head {
        return Err(LedgerError::BadEvent { seq: head.seq, reason: "events are missing at the end".into() });
    }
    Ok(end)
}

fn refuse<T>(why: &'static str) -> Result<T, LedgerError> {
    Err(LedgerError::Refused(why))
}

/// Runs a change that must touch exactly one row.
fn one(tx: &Transaction<'_>, sql: &str, args: impl rusqlite::Params, otherwise: &'static str) -> Result<(), LedgerError> {
    match tx.prepare_cached(sql)?.execute(args)? {
        1 => Ok(()),
        _ => refuse(otherwise),
    }
}

/// Runs an insert; an id that is there already is refused.
fn insert(tx: &Transaction<'_>, sql: &str, args: impl rusqlite::Params) -> Result<(), LedgerError> {
    match tx.prepare_cached(sql)?.execute(args) {
        Ok(_) => Ok(()),
        Err(rusqlite::Error::SqliteFailure(e, _)) if e.code == rusqlite::ErrorCode::ConstraintViolation => {
            refuse("the id is taken, or a turn is already running")
        }
        Err(e) => Err(e.into()),
    }
}

/// Something happened in a thread: it and its project move to the top of their lists.
fn touch(tx: &Transaction<'_>, seq: Seq, thread: &ThreadId) -> Result<(), LedgerError> {
    one(tx, "UPDATE threads SET last_seq = ?1 WHERE id = ?2", params![seq, thread.0], "no such thread")?;
    one(tx, "UPDATE projects SET last_seq = ?1 WHERE id = (SELECT project FROM threads WHERE id = ?2)", params![seq, thread.0], "no such project")
}

fn index(tx: &Transaction<'_>, row: Seq, thread: &ThreadId, body: &str) -> Result<(), LedgerError> {
    let folded = search::fold(body);
    tx.prepare_cached("INSERT INTO search(rowid, body, thread) VALUES (?1, ?2, ?3)")?
        .execute(params![row, &folded, thread.0])?;
    Ok(())
}

fn index_session(
    tx: &Transaction<'_>,
    row: Seq,
    kind: &str,
    thread: &ThreadId,
    tool_name: &str,
    body: &str,
) -> Result<(), LedgerError> {
    tx.prepare_cached(
        "INSERT INTO session_search(rowid, kind, body, thread, tool_name, excerpt) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?
    .execute(params![row, kind, search::fold(body), thread.0, search::fold(tool_name), body])?;
    Ok(())
}

pub(super) fn apply(tx: &Transaction<'_>, seq: Seq, event: &Event) -> Result<(), LedgerError> {
    apply_with(tx, seq, event, None)
}

fn touch_or_defer(tx: &Transaction<'_>, seq: Seq, thread: &ThreadId, bulk: Option<&mut Bulk>) -> Result<(), LedgerError> {
    match bulk {
        Some(bulk) => bulk.touch(&thread.0, seq),
        None => touch(tx, seq, thread),
    }
}

fn apply_with(tx: &Transaction<'_>, seq: Seq, event: &Event, bulk: Option<&mut Bulk>) -> Result<(), LedgerError> {
    match event {
        Event::ProjectAdded { project, name, folder } => {
            insert(
                tx,
                "INSERT INTO projects VALUES (?1, ?2, ?3, ?4, ?4)",
                params![project.0, name, folder, seq],
            )?;
            if let Some(bulk) = bulk {
                bulk.add_project(&project.0, seq);
            }
            Ok(())
        }
        Event::ProjectRenamed { project, name } => {
            one(tx, "UPDATE projects SET name = ?1 WHERE id = ?2", params![name, project.0], "no such project")
        }
        Event::ThreadStarted { thread, project, title, model } => {
            let (provider, model) = split(model);
            match bulk {
                Some(bulk) => {
                    bulk.touch_project(&project.0, seq)?;
                    insert(
                        tx,
                        "INSERT INTO threads VALUES (?1, ?2, ?3, NULL, NULL, ?4, ?5, 0, ?6, ?6, ?4, ?5, 0)",
                        params![thread.0, project.0, title, provider, model, seq],
                    )?;
                    bulk.add_thread(&thread.0, &project.0, seq);
                    Ok(())
                }
                None => {
                    one(tx, "UPDATE projects SET last_seq = ?1 WHERE id = ?2", params![seq, project.0], "no such project")?;
                    insert(
                        tx,
                        "INSERT INTO threads VALUES (?1, ?2, ?3, NULL, NULL, ?4, ?5, 0, ?6, ?6, ?4, ?5, 0)",
                        params![thread.0, project.0, title, provider, model, seq],
                    )?;
                    index(tx, seq, thread, title)?;
                    index_session(tx, seq, "title", thread, "", title)
                }
            }
        }
        Event::ThreadBranched { thread, from, at, title } => {
            if *at >= seq || !entry_in_lineage(tx, from, *at)? {
                return refuse("a branch starts at an entry of its thread");
            }
            let model = model_at(tx, from, *at)?;
            let (provider, model) = split(&model);
            insert(
                tx,
                "INSERT INTO threads SELECT ?1, project, ?2, id, ?3, ?4, ?5, 0, ?6, ?6, NULL, NULL, private FROM threads WHERE id = ?7",
                params![thread.0, title, at, provider, model, seq, from.0],
            )?;
            match bulk {
                Some(bulk) => {
                    let Some(project) = bulk.thread_project.get(&from.0).cloned() else {
                        return refuse("no such thread");
                    };
                    bulk.add_thread(&thread.0, &project, seq);
                    Ok(())
                }
                None => {
                    touch(tx, seq, thread)?;
                    index(tx, seq, thread, title)?;
                    index_session(tx, seq, "title", thread, "", title)
                }
            }
        }
        // A new name or the archive is no activity: the thread keeps its place in the list.
        Event::ThreadRenamed { thread, title } => {
            one(tx, "UPDATE threads SET title = ?1 WHERE id = ?2", params![title, thread.0], "no such thread")?;
            if bulk.is_none() {
                let folded = search::fold(title);
                tx.execute(
                    "UPDATE search SET body = ?1 WHERE rowid = (SELECT created_seq FROM threads WHERE id = ?2)",
                    params![&folded, thread.0],
                )?;
                tx.execute(
                    "UPDATE session_search SET body = ?1, excerpt = ?2 WHERE rowid = (SELECT created_seq FROM threads WHERE id = ?3)",
                    params![&folded, title, thread.0],
                )?;
            }
            Ok(())
        }
        Event::ThreadArchived { thread, archived } => {
            one(tx, "UPDATE threads SET archived = ?1 WHERE id = ?2", params![archived, thread.0], "no such thread")
        }
        Event::ThreadPrivate { thread, private } => {
            one(tx, "UPDATE threads SET private = ?1 WHERE id = ?2", params![private, thread.0], "no such thread")
        }
        Event::ProviderAgreed { project, provider } => {
            tx.execute("INSERT OR IGNORE INTO agreed VALUES (?1, ?2)", params![project.0, provider])?;
            Ok(())
        }
        Event::NoteAdded { note, thread, text } => insert(tx, "INSERT INTO notes VALUES (?1, ?2, ?3, ?4)", params![seq, note.0, thread.0, text]),
        Event::NoteRemoved { note } => one(tx, "DELETE FROM notes WHERE id = ?1", params![note.0], "no such note"),
        Event::ModelSwitched { thread, model } => {
            one(
                tx,
                "UPDATE threads SET provider = ?1, model = ?2 WHERE id = ?3",
                params![model.provider, model.model, thread.0],
                "no such thread",
            )?;
            insert(
                tx,
                "INSERT INTO model_switches VALUES (?1, ?2, ?3, ?4)",
                params![seq, thread.0, model.provider, model.model],
            )
        }
        Event::MessageAdded { thread, message, role, text, model } => {
            let is_bulk = bulk.is_some();
            touch_or_defer(tx, seq, thread, bulk)?;
            if model.is_some() != (*role == Role::Assistant) {
                return refuse("a model's message names its model, a person's does not");
            }
            let (provider, model) = split(model);
            insert(
                tx,
                "INSERT INTO messages VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![seq, message.0, thread.0, role.word(), text, provider, model],
            )?;
            if !is_bulk {
                index(tx, seq, thread, text)?;
                index_session(tx, seq, "message", thread, "", text)?;
            }
            Ok(())
        }
        Event::ToolCalled { thread, call, name, .. } => {
            let is_bulk = bulk.is_some();
            touch_or_defer(tx, seq, thread, bulk)?;
            insert(
                tx,
                "INSERT INTO tool_calls VALUES (?1, ?2, ?3, ?4, NULL, NULL)",
                params![seq, call.0, thread.0, name],
            )?;
            if !is_bulk {
                index_session(tx, seq, "tool_call", thread, name, name)?;
            }
            Ok(())
        }
        Event::ToolFinished { thread, call, status, .. } => {
            touch_or_defer(tx, seq, thread, bulk)?;
            one(
                tx,
                "UPDATE tool_calls SET status = ?1, finished_seq = ?2 WHERE id = ?3 AND thread = ?4 AND status IS NULL",
                params![status.word(), seq, call.0, thread.0],
                "no such open tool call",
            )
        }
        Event::TurnStarted { thread, turn, model, mode } => {
            touch_or_defer(tx, seq, thread, bulk)?;
            insert(
                tx,
                "INSERT INTO turns VALUES (?1, ?2, ?3, ?4, ?5, NULL, NULL, NULL, ?6)",
                params![seq, turn.0, thread.0, model.provider, model.model, mode.word()],
            )
        }
        Event::SpecFrozen { thread, text, path } => {
            touch_or_defer(tx, seq, thread, bulk)?;
            insert(tx, "INSERT INTO specs VALUES (?1, ?2, ?3, ?4)", params![seq, thread.0, text, path])
        }
        Event::TurnEnded { thread, turn, outcome, detail } => {
            touch_or_defer(tx, seq, thread, bulk)?;
            one(
                tx,
                "UPDATE turns SET outcome = ?1, detail = ?2, ended_seq = ?3 WHERE id = ?4 AND thread = ?5 AND outcome IS NULL",
                params![outcome.word(), detail, seq, turn.0, thread.0],
                "no such open turn",
            )
        }
    }
}

fn split(model: &Option<ModelRef>) -> (Option<&str>, Option<&str>) {
    match model {
        Some(m) => (Some(&m.provider), Some(&m.model)),
        None => (None, None),
    }
}

/// One thread a conversation is made of, and the last event of it that belongs to the conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Part {
    pub thread: ThreadId,
    pub until: Seq,
}

/// The thread and the threads it was branched from, each with its last shared event, oldest first.
pub(super) fn lineage(conn: &Connection, thread: &ThreadId) -> Result<Vec<Part>, LedgerError> {
    let mut parts = Vec::new();
    let mut next = Some((thread.clone(), Seq::MAX));
    let mut ask = conn.prepare_cached("SELECT parent, branch_seq FROM threads WHERE id = ?1")?;
    while let Some((id, until)) = next {
        let (parent, at): (Option<String>, Option<Seq>) = ask
            .query_row([&id.0], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?
            .ok_or(LedgerError::Refused("no such thread"))?;
        // A branch of a branch may start before its parent did: the earlier limit counts.
        next = parent.zip(at).map(|(p, at)| (ThreadId(p), at.min(until)));
        parts.push(Part { thread: id, until });
    }
    parts.reverse();
    Ok(parts)
}

/// Whether `seq` is something a person sees in this conversation, so a branch can start there.
fn entry_in_lineage(conn: &Connection, thread: &ThreadId, seq: Seq) -> Result<bool, LedgerError> {
    for part in lineage(conn, thread)? {
        let here: bool = conn
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM messages WHERE seq = ?1 AND thread = ?2)
                     OR EXISTS (SELECT 1 FROM tool_calls WHERE seq = ?1 AND thread = ?2)
                     OR EXISTS (SELECT 1 FROM model_switches WHERE seq = ?1 AND thread = ?2)
                     OR EXISTS (SELECT 1 FROM specs WHERE seq = ?1 AND thread = ?2)
                     OR EXISTS (SELECT 1 FROM turns WHERE ended_seq = ?1 AND thread = ?2)",
            )?
            .query_row(params![seq, part.thread.0], |r| r.get(0))?;
        if here && seq <= part.until {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The model the conversation was set to at `seq`: the last switch before it, else the first thread's
/// own model.
fn model_at(conn: &Connection, thread: &ThreadId, seq: Seq) -> Result<Option<ModelRef>, LedgerError> {
    let parts = lineage(conn, thread)?;
    for part in parts.iter().rev() {
        let found = conn
            .prepare_cached("SELECT provider, model FROM model_switches WHERE thread = ?1 AND seq <= ?2 ORDER BY seq DESC LIMIT 1")?
            .query_row(params![part.thread.0, part.until.min(seq)], |r| Ok(ModelRef { provider: r.get(0)?, model: r.get(1)? }))
            .optional()?;
        if found.is_some() {
            return Ok(found);
        }
    }
    let first = &parts[0].thread;
    Ok(conn.query_row("SELECT first_provider, first_model FROM threads WHERE id = ?1", [&first.0], |r| {
        let (provider, model): (Option<String>, Option<String>) = (r.get(0)?, r.get(1)?);
        Ok(provider.zip(model).map(|(provider, model)| ModelRef { provider, model }))
    })?)
}

/// Everything in the views as text, one line per row, to compare two ledgers in tests.
#[cfg(test)]
pub(super) fn dump(conn: &Connection) -> Vec<String> {
    let mut out = Vec::new();
    for table in TABLES {
        let mut all = conn.prepare(&format!("SELECT rowid, * FROM {table} ORDER BY rowid")).unwrap();
        let n = all.column_count();
        let mut rows = all.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            let cells: Vec<String> = (1..n).map(|i| format!("{:?}", row.get_ref(i).unwrap())).collect();
            out.push(format!("{table}: {}", cells.join(" | ")));
        }
    }
    out
}
