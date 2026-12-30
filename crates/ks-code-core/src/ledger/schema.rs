//! The versioned file. It holds only `events` (encrypted, `seal.rs`) and `ledger_meta`; the views are
//! in memory (`views.rs`). `PRAGMA user_version` is moved forward by [`STEPS`], one step per version,
//! all in one transaction. A step never rewrites an event. Version 1 was the plain file (`plain.rs`).

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use super::seal::{End, Key, Proof, Seal, random};
use super::{LedgerError, Result};

/// "KScL": marks the file as a Karya Code ledger (`PRAGMA application_id`).
pub const APPLICATION_ID: i32 = 0x4B53_634C;

pub(super) type Step = fn(&Transaction<'_>) -> rusqlite::Result<()>;

/// The version before the first step.
const BEFORE: i64 = 1;

/// The highest `user_version` this code reads and writes. `STEPS` stops at 2 so opening a 1.8.0
/// store never bumps it eagerly; `user_version = 3` is written lazily in the same transaction as
/// the first version 2 event (`schema::set_user_version`).
pub(super) const NEWEST: i64 = 3;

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

// `user_version = 3` means events of version 2 may exist (written lazily on the first v2 event,
// never at open time). Karya Code up to 1.8.0 checks `user_version > 2` before touching anything
// and refuses cleanly.

pub(super) fn set_user_version(tx: &Transaction<'_>, version: i64) -> Result<()> {
    tx.pragma_update(Some("disk"), "user_version", version)?;
    Ok(())
}

pub(super) fn pragma(conn: &Connection, name: &str) -> rusqlite::Result<i64> {
    conn.query_row(&format!("PRAGMA disk.{name}"), [], |r| r.get(0))
}

/// Refuses a file that is not ours or comes from a newer app, before anything is written to it.
pub(super) fn check(conn: &Connection, newest: i64) -> Result<()> {
    let version = pragma(conn, "user_version")?;
    let id = pragma(conn, "application_id")?;
    let tables: i64 = conn.query_row("SELECT count(*) FROM disk.sqlite_schema", [], |r| r.get(0))?;
    if version == 0 && id == 0 && tables == 0 {
        return Ok(()); // a new, empty file
    }
    if id != i64::from(APPLICATION_ID) || version <= BEFORE {
        return Err(LedgerError::NotALedger);
    }
    if version > newest {
        return Err(LedgerError::TooNew { found: version, newest });
    }
    Ok(())
}

/// Whether the file has every open-time step already, so that opening it changes nothing.
pub(super) fn is_current(conn: &Connection, open_steps: usize) -> Result<bool> {
    Ok(pragma(conn, "user_version")? >= open_steps as i64 + BEFORE)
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

/// The number of the app that may write (`Ledger::take_over`). It only ever grows; 0: nobody has written yet.
pub(super) fn owner(conn: &Connection) -> Result<i64> {
    meta(conn, "owner")?.map_or(Ok(0), |n| Ok(i64::from_le_bytes(n.try_into().map_err(|_| LedgerError::NotALedger)?)))
}

pub(super) fn set_owner(conn: &Connection, number: i64) -> Result<()> {
    conn.execute("INSERT OR REPLACE INTO disk.ledger_meta VALUES ('owner', ?1)", [number.to_le_bytes()])?;
    Ok(())
}

/// Who may write in threads that were passed on (`leases.rs`), encrypted. Not there before the first one.
pub(super) fn leases(conn: &Connection) -> Result<Option<Vec<u8>>> {
    meta(conn, "leases")
}

pub(super) fn set_leases(conn: &Connection, row: &[u8]) -> Result<()> {
    conn.execute("INSERT OR REPLACE INTO disk.ledger_meta VALUES ('leases', ?1)", [row])?;
    Ok(())
}

pub(super) fn head(conn: &Connection, seal: &Seal) -> Result<End> {
    let head = meta(conn, "head")?.ok_or(LedgerError::NotALedger)?;
    seal.open_head(&head).ok_or(LedgerError::WrongKey)
}

/// What tells whether a key is the one of this ledger; none in a new, empty file.
pub(super) fn proof(conn: &Connection) -> Result<Option<Proof>> {
    let Some(key) = key_id(conn)? else { return Ok(None) };
    let ledger = meta(conn, "ledger")?.and_then(|id| id.try_into().ok()).ok_or(LedgerError::NotALedger)?;
    Ok(Some(Proof { key, ledger, head: meta(conn, "head")?.ok_or(LedgerError::NotALedger)? }))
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
        if done >= steps.len() {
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
    let end = head(conn, &seal)?;
    Ok((seal, end))
}
