//! What the app remembers between checks for a newer version, in the settings file, and the version of this
//! build. The checking and the installing are in the app's `updates.rs`.

use std::time::{Duration, SystemTime};

use ks_utility::app_update::manifest::{Offer, safe_segment};
use ks_utility::app_update::{self, Repo};
use serde::{Deserialize, Serialize};

/// The version of this build: `0.0.0` unless a release made it.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const APP: &str = "karya-code";
pub const REPO: &str = "kslabs-apps/karya-code";

pub fn repo() -> Repo {
    Repo::parse(REPO).expect("a constant")
}

/// What is remembered between starts, in the settings file. Times are seconds since 1970.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Memory {
    /// "Check for updates automatically".
    pub automatic: bool,
    /// The update waits to be shown at the next start, because the app was busy.
    pub show_at_start: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_success: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_attempt: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub found: Option<Found>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seen: Option<Seen>,
}

/// The state of the site's list that `found` comes from. An unchanged list gives the same answer only to the
/// same version of the app, so another one asks for the list anew.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Seen {
    pub etag: String,
    pub by: String,
}

impl Seen {
    /// The settings file can be changed by hand, and this becomes part of a request.
    pub fn is_good(&self) -> bool {
        let quoted = self.etag.strip_prefix("W/").unwrap_or(&self.etag);
        quoted.len() > 2 && self.etag.len() <= 200 && quoted.starts_with('"') && quoted.ends_with('"') && self.etag.bytes().all(|b| b.is_ascii_graphic())
    }
}

/// The newer version the last check found.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Found {
    pub version: String,
    pub tag: String,
    pub asset: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    pub summary: Vec<String>,
}

impl Found {
    pub fn offer(&self) -> Offer {
        Offer { version: self.version.clone(), tag: self.tag.clone(), asset: self.asset.clone(), sha256: self.sha256.clone(), summary: self.summary.clone() }
    }

    pub fn notes_url(&self) -> String {
        self.offer().release_page_url(&repo())
    }
}

impl From<Offer> for Found {
    fn from(o: Offer) -> Found {
        Found { version: o.version, tag: o.tag, asset: o.asset, sha256: o.sha256, summary: o.summary }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Available,
    UpToDate,
    CouldNotCheck,
}

/// A build from source (a DEV build counts as one): it asks nobody and is never offered a production file.
pub fn is_dev_build(version: &str) -> bool {
    app_update::is_dev_build(version) || app_update::parse_version(version).is_none()
}

impl Memory {
    /// The update the last check found, if it is still newer than the running version.
    pub fn known(&self, version: &str) -> Option<&Found> {
        // The file can be changed by hand, so the parts of an address are checked again.
        self.found.as_ref().filter(|f| !is_dev_build(version) && app_update::is_newer(&f.version, version) && safe_segment(&f.tag) && safe_segment(&f.asset))
    }

    /// Whether the app asks by itself now, as it was opened.
    pub fn is_due(&self, version: &str, now: SystemTime) -> bool {
        let at = |s: Option<u64>| s.and_then(|s| SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(s)));
        !is_dev_build(version) && app_update::check_due_after(self.automatic, version, at(self.last_success), at(self.last_attempt), now)
    }

    /// Takes over what a check learned. The switch may have been moved meanwhile, so it stays.
    pub fn learn(&mut self, learned: Learned) {
        self.last_attempt = Some(learned.at);
        if learned.answer != Answer::CouldNotCheck {
            self.last_success = Some(learned.at);
            self.found = learned.found;
            self.seen = learned.seen;
        }
    }
}

/// The result of one check.
#[derive(Debug, Clone, PartialEq)]
pub struct Learned {
    pub answer: Answer,
    pub at: u64,
    pub found: Option<Found>,
    pub seen: Option<Seen>,
}
