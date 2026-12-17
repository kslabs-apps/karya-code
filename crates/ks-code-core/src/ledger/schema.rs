//! The versioned file. It holds only `events` (encrypted, `seal.rs`) and `ledger_meta`; the views are
//! in memory (`views.rs`). `PRAGMA user_version` is moved forward by [`STEPS`], one step per version,
//! all in one transaction. A step never rewrites an event. Version 1 was the plain file (`plain.rs`).

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use super::seal::{End, Key, Seal, random};
use super::{LedgerError, Result};

/// "KScL": marks the file as a Karya Code ledger (`PRAGMA application_id`).
pub const APPLICATION_ID: i32 = 0x4B53_634C;

pub(super) type Step = fn(&Transaction<'_>) -> rusqlite::Result<()>;

/// The version before the first step.
const BEFORE: i64 = 1;

/// `STEPS[n]` moves a ledger to version `n + 2`. Append only: a released step never changes.
pub(super) const STEPS: &[Step] = &[version_2];

fn version_2(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(
        "CREATE TABLE disk.events (
             seq     INTEGER PRIMARY KEY,
             at_ms   INTEGER NOT NULL,
             version INTEGER NOT NULL,
             sealed  BLOB    NOT NULL
         ) STRICT;
         CREATE TRIGGER disk.events_are_never_changed BEFORE UPDATE ON events
             BEGIN SELECT RAISE(ABORT, 'events are append-only'); END;
         CREATE TRIGGER disk.events_are_never_deleted BEFORE DELETE ON events
             BEGIN SELECT RAISE(ABORT, 'events are append-only'); END;
         CREATE TABLE disk.ledger_meta (key TEXT PRIMARY KEY, value BLOB NOT NULL) STRICT, WITHOUT ROWID;",
    )
}

pub(super) fn pragma(conn: &Connection, name: &str) -> rusqlite::Result<i64> {
    conn.query_row(&format!("PRAGMA disk.{name}"), [], |r| r.get(0))
}

/// Refuses a file that is not ours or comes from a newer app, before anything is written to it.
pub(super) fn check(conn: &Connection, newest: usize) -> Result<()> {
    let version = pragma(conn, "user_version")?;
    let id = pragma(conn, "application_id")?;
    let tables: i64 = conn.query_row("SELECT count(*) FROM disk.sqlite_schema", [], |r| r.get(0))?;
    if version == 0 && id == 0 && tables == 0 {
        return Ok(()); // a new, empty file
    }
    if id != i64::from(APPLICATION_ID) || version <= BEFORE {
        return Err(LedgerError::NotALedger);
    }
    let newest = newest as i64 + BEFORE;
    if version > newest {
        return Err(LedgerError::TooNew { found: version, newest });
    }
    Ok(())
}

fn meta(conn: &Connection, key: &str) -> Result<Option<Vec<u8>>> {
    Ok(conn.query_row("SELECT value FROM disk.ledger_meta WHERE key = ?1", [key], |r| r.get(0)).optional()?)
}

/// The id of the key the ledger was encrypted with; none in a new, empty file.
pub(super) fn key_id(conn: &Connection) -> Result<Option<String>> {
    if pragma(conn, "user_version")? == 0 {
        return Ok(None);
    }
    let id = meta(conn, "key")?.and_then(|id| String::from_utf8(id).ok());
    id.map(Some).ok_or(LedgerError::NotALedger)
}

pub(super) fn set_head(conn: &Connection, seal: &Seal, end: &End) -> Result<()> {
    conn.prepare_cached("INSERT OR REPLACE INTO disk.ledger_meta VALUES ('head', ?1)")?.execute([seal.close_head(end)?])?;
    Ok(())
}

/// Moves the ledger to the newest version, every missing step or none, and opens its seal. A new file
/// gets its id, the id of its key and its first head in the same transaction.
pub(super) fn unseal(conn: &mut Connection, steps: &[Step], key: &Key) -> Result<(Seal, End)> {
    let version = pragma(conn, "user_version")?;
    let done = usize::try_from((version - BEFORE).max(0)).unwrap_or(0);
    if version != 0 {
        // Before any step: a file that the key does not open is left as it is.
        let seal = read_seal(conn, key)?;
        if done == steps.len() {
            return Ok(seal);
        }
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    for step in &steps[done..] {
        step(&tx)?;
    }
    if version == 0 {
        let ledger: [u8; 16] = random()?;
        tx.execute("INSERT INTO disk.ledger_meta VALUES ('ledger', ?1), ('key', ?2)", params![ledger, key.id().as_bytes()])?;
        set_head(&tx, &Seal::new(key, ledger), &End::default())?;
    }
    tx.pragma_update(Some("disk"), "application_id", APPLICATION_ID)?;
    tx.pragma_update(Some("disk"), "user_version", steps.len() as i64 + BEFORE)?;
    tx.commit()?;
    read_seal(conn, key)
}

fn read_seal(conn: &Connection, key: &Key) -> Result<(Seal, End)> {
    let ledger = meta(conn, "ledger")?.and_then(|id| id.try_into().ok()).ok_or(LedgerError::NotALedger)?;
    let seal = Seal::new(key, ledger);
    let head = meta(conn, "head")?.ok_or(LedgerError::NotALedger)?;
    let end = seal.open_head(&head).ok_or(LedgerError::WrongKey)?;
    Ok((seal, end))
}
