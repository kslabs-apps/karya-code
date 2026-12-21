//! What was done, for the person: one line for each step. Never a text: not what was typed, not a label, not a title.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::json;

/// A larger file is put aside, over the one that was put aside before.
const LARGEST: u64 = 1 << 20;

pub struct Journal(Option<Box<dyn Write>>);

impl Journal {
    pub fn none() -> Journal {
        Journal(None)
    }

    pub fn to(place: impl Write + 'static) -> Journal {
        Journal(Some(Box::new(place)))
    }

    pub fn open(path: &Path) -> io::Result<Journal> {
        if std::fs::metadata(path).is_ok_and(|m| m.len() > LARGEST) {
            std::fs::rename(path, path.with_extension("old"))?;
        }
        let mut options = OpenOptions::new();
        options.append(true).create(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let file: File = options.open(path)?;
        Ok(Journal::to(file))
    }

    /// `role` and `app` are names that the system or this program gives.
    pub fn note(&mut self, tool: &str, app: &str, role: &str, state: &str) -> io::Result<()> {
        let Some(place) = &mut self.0 else { return Ok(()) };
        let time = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_secs());
        let line = json!({ "time": time, "tool": tool, "app": app, "role": role, "state": state });
        place.write_all(format!("{line}\n").as_bytes())?;
        place.flush()
    }
}

impl Journal {
    /// The one that the person named, if any.
    pub fn of(policy: &crate::policy::Policy) -> Result<Journal, String> {
        policy.log.as_deref().map_or(Ok(Journal::none()), Journal::open).map_err(|e| format!("the log cannot be opened: {e}"))
    }
}
