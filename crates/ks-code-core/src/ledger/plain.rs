//! Moving a ledger of version 1, which was not encrypted, into an encrypted one, so that a crash at any
//! moment loses nothing (`specs/encryption.md`).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, TransactionBehavior, params};

use super::seal::{End, Key, Place, Seal};
use super::{FILE, LedgerError, Result, attach, schema};

pub(super) const PLAIN_FILE: &str = "ledger.db";
/// The encrypted copy until it is complete and compared.
const COPY: &str = "conversations.new";

/// The plain ledger, locked against every other app.
pub(super) struct Plain {
    conn: Connection,
    path: PathBuf,
}

/// The files SQLite may have made for a database.
fn files(path: &Path) -> [PathBuf; 4] {
    ["", "-wal", "-shm", "-journal"].map(|end| {
        let mut name = path.as_os_str().to_owned();
        name.push(end);
        name.into()
    })
}

fn remove(path: &Path) -> io::Result<()> {
    // The database itself last: without it nothing would come back for the others.
    for file in files(path).iter().rev() {
        match fs::remove_file(file) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

impl Plain {
    /// None when there is no plain ledger in the folder.
    pub fn open(folder: &Path) -> Result<Option<Plain>> {
        let path = folder.join(PLAIN_FILE);
        if !path.exists() {
            return Ok(None);
        }
        let conn = Connection::open(&path)?;
        conn.busy_timeout(super::PATIENCE)?;
        let number = |name: &str| conn.query_row(&format!("PRAGMA {name}"), [], |r| r.get::<_, i64>(0));
        let (version, id) = (number("user_version")?, number("application_id")?);
        if id != i64::from(schema::APPLICATION_ID) {
            return Err(LedgerError::NotALedger);
        }
        if version != 1 {
            return Err(LedgerError::TooNew { found: version, newest: 1 });
        }
        conn.pragma_update(None, "locking_mode", "EXCLUSIVE")?;
        conn.pragma_update(None, "trusted_schema", false)?;
        conn.execute_batch("BEGIN IMMEDIATE; COMMIT")?;
        Ok(Some(Plain { conn, path }))
    }

    /// Goes through all events in order until `each` says stop. Returns whether it got to the end.
    fn every(&self, mut each: impl FnMut(Place, &str) -> Result<bool>) -> Result<bool> {
        let mut all = self.conn.prepare("SELECT seq, at_ms, version, payload FROM events ORDER BY seq")?;
        let mut rows = all.query([])?;
        while let Some(r) = rows.next()? {
            let place = Place { seq: r.get(0)?, at_ms: r.get(1)?, version: r.get(2)? };
            if !each(place, r.get_ref(3)?.as_str().map_err(rusqlite::Error::from)?)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Makes the encrypted ledger from this one. Afterwards both are there.
    pub fn copy(&self, folder: &Path, key: &Key) -> Result<()> {
        let copy = folder.join(COPY);
        // What a crash left is of no use: its key may be another one.
        remove(&copy).map_err(LedgerError::File)?;
        {
            let mut conn = attach(&copy)?;
            let (seal, mut end) = schema::unseal(&mut conn, schema::STEPS, key)?;
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            self.every(|place, payload| {
                let (record, next) = seal.close_event(&place, &end, payload.as_bytes())?;
                tx.prepare_cached("INSERT INTO disk.events VALUES (?1, ?2, ?3, ?4)")?.execute(params![place.seq, place.at_ms, place.version, record])?;
                end = next;
                Ok(true)
            })?;
            schema::set_head(&tx, &seal, &end)?;
            tx.commit()?;
            conn.close().map_err(|(_, e)| e)?;
        }
        {
            let mut conn = attach(&copy)?;
            let (seal, _) = schema::unseal(&mut conn, schema::STEPS, key)?;
            if !self.is_in(&conn, &seal)? {
                return Err(LedgerError::Refused("the encrypted copy is not the same"));
            }
            conn.close().map_err(|(_, e)| e)?;
        }
        if files(&copy)[1].exists() {
            return Err(LedgerError::Refused("the encrypted copy is not complete"));
        }
        fs::rename(&copy, folder.join(FILE)).map_err(LedgerError::File)?;
        // The new name has to be on the disk before the plain file goes. Windows has no such call.
        #[cfg(unix)]
        fs::File::open(folder).and_then(|f| f.sync_all()).map_err(LedgerError::File)?;
        Ok(())
    }

    /// Whether every event of this ledger is in the encrypted one, at the same place.
    pub fn is_in(&self, conn: &Connection, seal: &Seal) -> Result<bool> {
        let mut all = conn.prepare("SELECT seq, at_ms, version, sealed FROM disk.events ORDER BY seq")?;
        let mut rows = all.query([])?;
        let mut end = End::default();
        self.every(|place, payload| {
            let Some(r) = rows.next()? else { return Ok(false) };
            let there = Place { seq: r.get(0)?, at_ms: r.get(1)?, version: r.get(2)? };
            let (text, next) = seal.open_event(&there, &end, r.get_ref(3)?.as_blob().map_err(rusqlite::Error::from)?)?;
            end = next;
            Ok(there == place && text.as_slice() == payload.as_bytes())
        })
    }

    #[cfg(test)]
    pub fn count(&self) -> i64 {
        self.conn.query_row("SELECT count(*) FROM events", [], |r| r.get(0)).unwrap()
    }

    pub fn remove(self) -> io::Result<()> {
        drop(self.conn);
        remove(&self.path)
    }
}
