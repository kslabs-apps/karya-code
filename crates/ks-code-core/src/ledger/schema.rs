//! The versioned schema. Two kinds of tables with two version numbers:
//!
//! - **What cannot be worked out again** (`events`, `ledger_meta`): `PRAGMA user_version`, moved
//!   forward by [`STEPS`], one step per version, all in one transaction. A step never rewrites an event.
//! - **The views** (`views.rs`): `VIEWS_VERSION` in `ledger_meta`. When it differs they are dropped
//!   and worked out again from the events, so a change of a view needs no migration.

use rusqlite::{Connection, Transaction, TransactionBehavior};

use super::LedgerError;

/// "KScL": marks the file as a Karya Code ledger (`PRAGMA application_id`).
pub const APPLICATION_ID: i32 = 0x4B53_634C;

pub(super) type Step = fn(&Transaction<'_>) -> rusqlite::Result<()>;

/// `STEPS[n]` moves a ledger from version `n` to `n + 1`. Append only: a released step never changes.
pub(super) const STEPS: &[Step] = &[version_1];

fn version_1(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(
        "CREATE TABLE events (
             seq     INTEGER PRIMARY KEY AUTOINCREMENT,
             at_ms   INTEGER NOT NULL,
             version INTEGER NOT NULL,
             payload TEXT    NOT NULL
         ) STRICT;
         CREATE TRIGGER events_are_never_changed BEFORE UPDATE ON events
             BEGIN SELECT RAISE(ABORT, 'events are append-only'); END;
         CREATE TRIGGER events_are_never_deleted BEFORE DELETE ON events
             BEGIN SELECT RAISE(ABORT, 'events are append-only'); END;
         CREATE TABLE ledger_meta (key TEXT PRIMARY KEY, value INTEGER NOT NULL) STRICT, WITHOUT ROWID;",
    )
}

fn pragma(conn: &Connection, name: &str) -> rusqlite::Result<i64> {
    conn.query_row(&format!("PRAGMA {name}"), [], |r| r.get(0))
}

/// Refuses a file that is not ours or comes from a newer app, before anything is written to it.
pub(super) fn check(conn: &Connection, newest: usize) -> Result<(), LedgerError> {
    let version = pragma(conn, "user_version")?;
    let id = pragma(conn, "application_id")?;
    let tables: i64 = conn.query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get(0))?;
    if version == 0 && id == 0 && tables == 0 {
        return Ok(()); // a new, empty file
    }
    if id != i64::from(APPLICATION_ID) {
        return Err(LedgerError::NotALedger);
    }
    if version < 1 || version > newest as i64 {
        return Err(LedgerError::TooNew { found: version, newest: newest as i64 });
    }
    Ok(())
}

/// Moves the ledger to the newest version: every missing step or none.
pub(super) fn migrate(conn: &mut Connection, steps: &[Step]) -> Result<(), LedgerError> {
    let version = pragma(conn, "user_version")? as usize;
    if version == steps.len() {
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    for step in &steps[version..] {
        step(&tx)?;
    }
    tx.pragma_update(None, "application_id", APPLICATION_ID)?;
    tx.pragma_update(None, "user_version", steps.len() as i64)?;
    tx.commit()?;
    Ok(())
}
