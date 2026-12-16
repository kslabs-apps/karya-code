//! The views: tables worked out from the events, for reading fast. `apply` is the only code that
//! writes them, both when an event is added and when all of them are worked out again, so the two can
//! never disagree. It also refuses an event that makes no sense, which undoes the whole transaction.

use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::event::*;
use super::{LedgerError, schema::APPLICATION_ID, search};

/// Change this number with any change of the tables below or of `apply`: the views of every ledger
/// are then worked out again the next time it is opened.
pub const VIEWS_VERSION: i64 = 1;

const TABLES: &[&str] = &["search", "turns", "model_switches", "tool_calls", "messages", "threads", "projects"];

const CREATE: &str = "
CREATE TABLE projects (
    id TEXT PRIMARY KEY, name TEXT NOT NULL, folder TEXT,
    created_seq INTEGER NOT NULL, last_seq INTEGER NOT NULL
) STRICT;
CREATE TABLE threads (
    id TEXT PRIMARY KEY, project TEXT NOT NULL REFERENCES projects(id), title TEXT NOT NULL,
    parent TEXT REFERENCES threads(id), branch_seq INTEGER,
    provider TEXT, model TEXT, archived INTEGER NOT NULL DEFAULT 0,
    created_seq INTEGER NOT NULL, last_seq INTEGER NOT NULL
) STRICT;
CREATE INDEX threads_by_project ON threads(project, last_seq);
CREATE TABLE messages (
    seq INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE, thread TEXT NOT NULL REFERENCES threads(id),
    role TEXT NOT NULL, text TEXT NOT NULL, provider TEXT, model TEXT
) STRICT;
CREATE INDEX messages_by_thread ON messages(thread, seq);
CREATE TABLE tool_calls (
    seq INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE, thread TEXT NOT NULL REFERENCES threads(id),
    name TEXT NOT NULL, input TEXT NOT NULL, status TEXT, output TEXT, finished_seq INTEGER
) STRICT;
CREATE INDEX tool_calls_by_thread ON tool_calls(thread, seq);
CREATE TABLE model_switches (
    seq INTEGER PRIMARY KEY, thread TEXT NOT NULL REFERENCES threads(id),
    provider TEXT NOT NULL, model TEXT NOT NULL
) STRICT;
CREATE INDEX model_switches_by_thread ON model_switches(thread, seq);
CREATE TABLE turns (
    seq INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE, thread TEXT NOT NULL REFERENCES threads(id),
    provider TEXT NOT NULL, model TEXT NOT NULL, outcome TEXT, detail TEXT, ended_seq INTEGER
) STRICT;
CREATE INDEX turns_by_thread ON turns(thread, seq);
CREATE UNIQUE INDEX one_open_turn ON turns(thread) WHERE outcome IS NULL;
CREATE VIRTUAL TABLE search USING fts5(
    body, thread UNINDEXED, tokenize = \"unicode61 categories 'L* N* Co Mn Mc'\"
);";

/// Works the views out again when they are missing or of another version. Returns whether it did.
pub(super) fn refresh(conn: &mut Connection) -> Result<bool, LedgerError> {
    let found: Option<i64> =
        conn.query_row("SELECT value FROM ledger_meta WHERE key = 'views'", [], |r| r.get(0)).optional()?;
    if found == Some(VIEWS_VERSION) {
        return Ok(false);
    }
    rebuild(conn)?;
    Ok(true)
}

/// Drops every view and replays all events, in one transaction.
pub(super) fn rebuild(conn: &mut Connection) -> Result<(), LedgerError> {
    debug_assert_eq!(conn.query_row("PRAGMA application_id", [], |r| r.get::<_, i32>(0)).ok(), Some(APPLICATION_ID));
    let tx = conn.transaction()?;
    for table in TABLES {
        tx.execute_batch(&format!("DROP TABLE IF EXISTS {table}"))?;
    }
    tx.execute_batch(CREATE)?;
    {
        let mut all = tx.prepare("SELECT seq, version, payload FROM events ORDER BY seq")?;
        let mut rows = all.query([])?;
        while let Some(row) = rows.next()? {
            let (seq, version, payload): (Seq, i64, String) = (row.get(0)?, row.get(1)?, row.get(2)?);
            let event = Event::decode(version, &payload).map_err(|reason| LedgerError::BadEvent { seq, reason })?;
            apply(&tx, seq, &event)?;
        }
    }
    tx.execute("INSERT OR REPLACE INTO ledger_meta VALUES ('views', ?1)", [VIEWS_VERSION])?;
    tx.commit()?;
    Ok(())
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
    tx.prepare_cached("INSERT INTO search(rowid, body, thread) VALUES (?1, ?2, ?3)")?
        .execute(params![row, search::fold(body), thread.0])?;
    Ok(())
}

pub(super) fn apply(tx: &Transaction<'_>, seq: Seq, event: &Event) -> Result<(), LedgerError> {
    match event {
        Event::ProjectAdded { project, name, folder } => insert(
            tx,
            "INSERT INTO projects VALUES (?1, ?2, ?3, ?4, ?4)",
            params![project.0, name, folder, seq],
        ),
        Event::ProjectRenamed { project, name } => {
            one(tx, "UPDATE projects SET name = ?1 WHERE id = ?2", params![name, project.0], "no such project")
        }
        Event::ThreadStarted { thread, project, title, model } => {
            one(tx, "UPDATE projects SET last_seq = ?1 WHERE id = ?2", params![seq, project.0], "no such project")?;
            let (provider, model) = split(model);
            insert(
                tx,
                "INSERT INTO threads VALUES (?1, ?2, ?3, NULL, NULL, ?4, ?5, 0, ?6, ?6)",
                params![thread.0, project.0, title, provider, model, seq],
            )?;
            index(tx, seq, thread, title)
        }
        Event::ThreadBranched { thread, from, at, title } => {
            if *at >= seq || !entry_in_lineage(tx, from, *at)? {
                return refuse("a branch starts at an entry of its thread");
            }
            let model = model_at(tx, from, *at)?;
            let (provider, model) = split(&model);
            insert(
                tx,
                "INSERT INTO threads SELECT ?1, project, ?2, id, ?3, ?4, ?5, 0, ?6, ?6 FROM threads WHERE id = ?7",
                params![thread.0, title, at, provider, model, seq, from.0],
            )?;
            touch(tx, seq, thread)?;
            index(tx, seq, thread, title)
        }
        // A new name or the archive is no activity: the thread keeps its place in the list.
        Event::ThreadRenamed { thread, title } => {
            one(tx, "UPDATE threads SET title = ?1 WHERE id = ?2", params![title, thread.0], "no such thread")?;
            tx.execute(
                "UPDATE search SET body = ?1 WHERE rowid = (SELECT created_seq FROM threads WHERE id = ?2)",
                params![search::fold(title), thread.0],
            )?;
            Ok(())
        }
        Event::ThreadArchived { thread, archived } => {
            one(tx, "UPDATE threads SET archived = ?1 WHERE id = ?2", params![archived, thread.0], "no such thread")
        }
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
            touch(tx, seq, thread)?;
            if model.is_some() != (*role == Role::Assistant) {
                return refuse("a model's message names its model, a person's does not");
            }
            let (provider, model) = split(model);
            insert(
                tx,
                "INSERT INTO messages VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![seq, message.0, thread.0, role.word(), text, provider, model],
            )?;
            index(tx, seq, thread, text)
        }
        Event::ToolCalled { thread, call, name, input } => {
            touch(tx, seq, thread)?;
            insert(
                tx,
                "INSERT INTO tool_calls VALUES (?1, ?2, ?3, ?4, ?5, NULL, NULL, NULL)",
                params![seq, call.0, thread.0, name, input],
            )
        }
        Event::ToolFinished { thread, call, status, output } => {
            touch(tx, seq, thread)?;
            one(
                tx,
                "UPDATE tool_calls SET status = ?1, output = ?2, finished_seq = ?3 WHERE id = ?4 AND thread = ?5 AND status IS NULL",
                params![status.word(), output, seq, call.0, thread.0],
                "no such open tool call",
            )
        }
        Event::TurnStarted { thread, turn, model } => {
            touch(tx, seq, thread)?;
            insert(
                tx,
                "INSERT INTO turns VALUES (?1, ?2, ?3, ?4, ?5, NULL, NULL, NULL)",
                params![seq, turn.0, thread.0, model.provider, model.model],
            )
        }
        Event::TurnEnded { thread, turn, outcome, detail } => {
            touch(tx, seq, thread)?;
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
    let created: Seq = conn.query_row("SELECT created_seq FROM threads WHERE id = ?1", [&first.0], |r| r.get(0))?;
    let (version, payload): (i64, String) =
        conn.query_row("SELECT version, payload FROM events WHERE seq = ?1", [created], |r| Ok((r.get(0)?, r.get(1)?)))?;
    match Event::decode(version, &payload) {
        Ok(Event::ThreadStarted { model, .. }) => Ok(model),
        Ok(_) => Ok(None),
        Err(reason) => Err(LedgerError::BadEvent { seq: created, reason }),
    }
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
