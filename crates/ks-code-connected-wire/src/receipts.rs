//! Durable receipt book for remote commands (C9, page 75): stores only `(peer_key, number, state)`,
//! never chat text. One JSON line per state change, synced to disk; an incomplete trailing line from a
//! crash is truncated on open. Keeps at most [`MAX_RECEIPTS`] entries.
//! Free of Karya: knows no ledger and no window.

use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{Bytes32, Outcome};

/// Most receipt entries kept on disk and in memory.
pub const MAX_RECEIPTS: usize = 1000;

/// Recorded state of one remote command number from one paired computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReceiptState {
    /// Written before acting. If found alone after a crash, the command is never repeated; answer `unknown`.
    Started,
    Done,
    NotFound,
    Running,
}

impl ReceiptState {
    /// Maps a stored state to the wire [`Outcome`]. `Started` with no final line means outcome is `Unknown`.
    pub fn to_outcome(self) -> Outcome {
        match self {
            ReceiptState::Started => Outcome::Unknown,
            ReceiptState::Done => Outcome::Done,
            ReceiptState::NotFound => Outcome::NotFound,
            ReceiptState::Running => Outcome::Running,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Line {
    p: Bytes32,
    n: u64,
    s: ReceiptState,
}

/// Persistent append-only receipt log.
pub struct Receipts {
    path: PathBuf,
    entries: BTreeMap<(Bytes32, u64), ReceiptState>,
    order: VecDeque<(Bytes32, u64)>,
    lines: usize,
}

impl Receipts {
    /// Opens the receipt file (or starts empty if absent). Truncates any trailing incomplete line left by a crash.
    pub fn open(path: impl Into<PathBuf>) -> io::Result<Receipts> {
        let path = path.into();
        let mut book = Receipts { path, entries: BTreeMap::new(), order: VecDeque::new(), lines: 0 };
        let bytes = match fs::read(&book.path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(book),
            other => other?,
        };
        let valid_len = bytes.iter().rposition(|&b| b == b'\n').map_or(0, |pos| pos + 1);
        if valid_len < bytes.len() {
            let file = OpenOptions::new().write(true).open(&book.path)?;
            file.set_len(valid_len as u64)?;
            file.sync_all()?;
        }
        for raw in bytes[..valid_len].split(|&b| b == b'\n') {
            if raw.is_empty() {
                continue;
            }
            if let Ok(line) = serde_json::from_slice::<Line>(raw) {
                book.insert_mem(line.p, line.n, line.s);
                book.lines += 1;
            }
        }
        Ok(book)
    }

    pub fn get(&self, peer: Bytes32, number: u64) -> Option<ReceiptState> {
        self.entries.get(&(peer, number)).copied()
    }

    /// Writes a state durably to disk and syncs it before returning.
    pub fn record(&mut self, peer: Bytes32, number: u64, state: ReceiptState) -> io::Result<()> {
        if let Some(parent) = self.path.parent() {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
            builder.create(parent)?;
        }
        let mut line = serde_json::to_vec(&Line { p: peer, n: number, s: state }).map_err(io::Error::other)?;
        line.push(b'\n');
        let mut options = OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&self.path)?;
        file.write_all(&line)?;
        file.sync_all()?;
        self.insert_mem(peer, number, state);
        self.lines += 1;
        if self.lines > MAX_RECEIPTS * 2 {
            self.compact()?;
        }
        Ok(())
    }

    /// Records [`ReceiptState::Started`] only when `number` has never been seen for `peer`.
    /// Returns `Ok(None)` when newly started (caller may act now), or `Ok(Some(existing))` when already known.
    pub fn begin(&mut self, peer: Bytes32, number: u64) -> io::Result<Option<ReceiptState>> {
        if let Some(existing) = self.get(peer, number) {
            return Ok(Some(existing));
        }
        self.record(peer, number, ReceiptState::Started)?;
        Ok(None)
    }

    fn insert_mem(&mut self, peer: Bytes32, number: u64, state: ReceiptState) {
        let key = (peer, number);
        if self.entries.insert(key, state).is_none() {
            self.order.push_back(key);
            while self.order.len() > MAX_RECEIPTS {
                if let Some(old) = self.order.pop_front() {
                    self.entries.remove(&old);
                }
            }
        }
    }

    fn compact(&mut self) -> io::Result<()> {
        let tmp = self.path.with_extension("tmp");
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&tmp)?;
        let mut count = 0;
        for &(p, n) in &self.order {
            if let Some(&s) = self.entries.get(&(p, n)) {
                let mut line = serde_json::to_vec(&Line { p, n, s }).map_err(io::Error::other)?;
                line.push(b'\n');
                file.write_all(&line)?;
                count += 1;
            }
        }
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, &self.path)?;
        if let Some(parent) = self.path.parent()
            && let Ok(dir) = File::open(parent)
        {
            let _ = dir.sync_all();
        }
        self.lines = count;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ks-receipts-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.join("receipts")
    }

    #[test]
    fn survives_reopen_truncates_partial_line_and_caps_at_1000() {
        let path = temp("basic");
        let peer = Bytes32([0x11; 32]);
        let mut book = Receipts::open(&path).unwrap();
        assert_eq!(book.begin(peer, 1).unwrap(), None);
        assert_eq!(book.begin(peer, 1).unwrap(), Some(ReceiptState::Started), "never runs twice");
        assert_eq!(ReceiptState::Started.to_outcome(), Outcome::Unknown);
        book.record(peer, 1, ReceiptState::Done).unwrap();
        assert_eq!(book.begin(peer, 2).unwrap(), None); // left Started as if crashed

        // Simulate a partial trailing line written during a crash.
        let mut raw = OpenOptions::new().append(true).open(&path).unwrap();
        raw.write_all(br#"{"p":"1111"#).unwrap();
        drop(raw);

        let mut reopened = Receipts::open(&path).unwrap();
        assert_eq!(reopened.get(peer, 1), Some(ReceiptState::Done));
        assert_eq!(reopened.get(peer, 2), Some(ReceiptState::Started));
        assert_eq!(reopened.get(peer, 3), None);
        assert!(fs::read_to_string(&path).unwrap().ends_with('\n'));

        // Exceed 1000 entries and trigger compaction.
        for n in 10..2050 {
            reopened.record(peer, n, ReceiptState::Done).unwrap();
        }
        assert!(reopened.get(peer, 1).is_none());
        assert_eq!(reopened.get(peer, 2049), Some(ReceiptState::Done));
        let final_book = Receipts::open(&path).unwrap();
        assert_eq!(final_book.entries.len(), MAX_RECEIPTS);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }
}
