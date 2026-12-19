//! Looking for a newer version, and installing it (ks-utility's specs/app-update.md, decision D67).
//! ks-utility decides what is newer and whether a file is ours; this file fetches, with the `curl`
//! that is part of macOS and Windows. With the switch off, nothing is asked until a person asks.

use std::ffi::OsStr;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::{Duration, SystemTime};

use ks_utility::app_update::confirm;
use ks_utility::app_update::install::{self, INSTALL_QUIT_AFTER, Installation, InstallError, MAC_QUIT_AFTER, Opened, Trust};
use ks_utility::app_update::manifest::{MANIFEST_URL, ManifestOutcome, Offer, read_manifest, safe_segment};
use ks_utility::app_update::signature::{self, Check};
use ks_utility::app_update::{self, MANIFEST_MAX_BYTES, MAX_RESPONSE_BYTES, Platform, Repo};
use ks_utility::sha256;
use serde::{Deserialize, Serialize};

use crate::settings::{APP_ID, APP_NAME};

/// The version of this build: `0.0.0` unless a release made it.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const APP: &str = "karya-code";
const REPO: &str = "kslabs-apps/karya-code";
const MAX_SUMS_BYTES: usize = 64 * 1024;
/// Larger than any installer of ours, so a wrong file cannot fill the disk.
const MAX_INSTALLER_BYTES: usize = 500 << 20;

fn repo() -> Repo {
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
    last_success: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_attempt: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    found: Option<Found>,
}

/// The newer version the last check found.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Found {
    pub version: String,
    tag: String,
    asset: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
    pub summary: Vec<String>,
}

impl Found {
    fn offer(&self) -> Offer {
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
        }
    }
}

/// The result of one check.
#[derive(Debug, Clone, PartialEq)]
pub struct Learned {
    pub answer: Answer,
    at: u64,
    found: Option<Found>,
}

/// How far a download is, and whether it goes on. Shared with the window.
#[derive(Debug, Default)]
pub struct Progress {
    percent: AtomicU8,
    stopped: AtomicBool,
}

impl Progress {
    pub fn percent(&self) -> u8 {
        self.percent.load(Ordering::Relaxed)
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }
}

/// The network, so that tests have none.
pub trait Net: Send + Sync {
    /// The body of a `200`, at most `max` bytes.
    fn get(&self, url: &str, headers: &[(&str, String)], max: usize) -> io::Result<Vec<u8>>;
    fn download(&self, url: &str, to: &Path, progress: &Progress) -> io::Result<()>;
}

/// Why an update was not installed. Nothing was changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    Stopped,
    Download(String),
    Damaged,
    NotVerified,
    Open(String),
}

/// One check, which blocks. A person who asks gets GitHub's own list when the KS Labs site has no
/// answer; the automatic check does not.
pub fn check(net: &dyn Net, version: &str, platform: Option<Platform>, asked: bool, now: SystemTime) -> Learned {
    let at = now.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let learned = |answer, found| Learned { answer, at, found };
    let Some(platform) = platform else { return learned(Answer::CouldNotCheck, None) };
    let headers = [("Accept", "application/json".to_owned()), ("User-Agent", repo().name().to_owned())];
    let body = net.get(MANIFEST_URL, &headers, MANIFEST_MAX_BYTES).ok().and_then(|b| String::from_utf8(b).ok());
    match body.map(|b| read_manifest(&b, APP, "app", platform, version)) {
        Some(ManifestOutcome::Available(offer)) => learned(Answer::Available, Some(offer.into())),
        Some(ManifestOutcome::UpToDate) => learned(Answer::UpToDate, None),
        Some(ManifestOutcome::CouldNotCheck) | None if asked => match ask_releases(net, version, platform) {
            Some(Some(found)) => learned(Answer::Available, Some(found)),
            Some(None) => learned(Answer::UpToDate, None),
            None => learned(Answer::CouldNotCheck, None),
        },
        _ => learned(Answer::CouldNotCheck, None),
    }
}

/// `None`: no answer. `Some(None)`: nothing newer.
fn ask_releases(net: &dyn Net, version: &str, platform: Platform) -> Option<Option<Found>> {
    let repo = repo();
    let body = String::from_utf8(net.get(&repo.releases_api_url(), &repo.request_headers(), MAX_RESPONSE_BYTES).ok()?).ok()?;
    let newest = app_update::parse_releases(&body, &repo, platform)?;
    if !app_update::is_newer(&newest.release.version, version) {
        return Some(None);
    }
    let asset = app_update::pick_asset(&newest.release.assets, platform, &repo)?;
    let found = Found { version: newest.release.version.clone(), tag: newest.tag, asset: asset.name.clone(), sha256: Some(asset.sha256.clone()), summary: Vec::new() };
    (safe_segment(&found.tag) && safe_segment(&found.asset)).then_some(Some(found))
}

/// An installer that the release's signed list names.
#[derive(Debug)]
pub struct Verified {
    pub file: PathBuf,
    sums: Vec<u8>,
    signature: String,
}

/// Fetches the signed list, then the installer, into `dir`, which is emptied first. A file that is
/// not the one in the list is deleted. Blocks.
pub fn download(net: &dyn Net, found: &Found, dir: &Path, public_keys: &[String], progress: &Progress) -> Result<Verified, Trouble> {
    let failed = |e: io::Error| if progress.is_stopped() { Trouble::Stopped } else { Trouble::Download(e.to_string()) };
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).map_err(failed)?;
    let (repo, offer) = (repo(), found.offer());
    let small = |url: &str| net.get(url, &[("User-Agent", repo.name().to_owned())], MAX_SUMS_BYTES).map_err(failed);
    let sums = small(&offer.sums_url(&repo))?;
    let signature = String::from_utf8(small(&offer.sums_sig_url(&repo))?).map_err(|_| Trouble::NotVerified)?;
    let keys: Vec<&str> = public_keys.iter().map(String::as_str).collect();
    if signature::check(&sums, &signature, &keys) != Check::Valid {
        return Err(Trouble::NotVerified);
    }
    let expected = signature::checksum(&sums, &offer.asset).ok_or(Trouble::NotVerified)?;
    if offer.sha256.as_ref().is_some_and(|hint| *hint != expected) {
        return Err(Trouble::NotVerified);
    }
    let file = dir.join(&offer.asset);
    let arrived = net.download(&offer.asset_url(&repo), &file, progress).map_err(failed).and_then(|()| {
        if progress.is_stopped() {
            return Err(Trouble::Stopped);
        }
        let actual = sha256::sha256_file(&file).map_err(failed)?;
        if sha256::sha256_matches(&actual, &expected) { Ok(()) } else { Err(Trouble::Damaged) }
    });
    if let Err(e) = arrived {
        let _ = std::fs::remove_file(&file);
        return Err(e);
    }
    Ok(Verified { file, sums, signature })
}

/// What the person is told after the hand-over, and when the app has to quit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Handed {
    /// The key of the text.
    pub said: &'static str,
    pub quit_after: Duration,
}

/// Installs a verified update as ks-utility does for every app: in place on macOS, through the
/// installer on Windows. ks-utility checks the signature, the file and the app in it once more.
pub fn install(update: &Verified, trust: &Trust) -> Result<Handed, Trouble> {
    // The person has asked for this version, also when it was undone before.
    match install::install_retrying(&update.file, APP_NAME, &update.sums, Some(&update.signature), trust, true) {
        Ok(Installation::Installing) => Ok(Handed { said: "common.appUpdate.installing", quit_after: INSTALL_QUIT_AFTER }),
        Ok(Installation::Handed { how: Opened::Windows, .. }) => Ok(Handed { said: "common.appUpdate.openedWindows", quit_after: Duration::ZERO }),
        Ok(Installation::Handed { how: Opened::Mac, .. }) => Ok(Handed { said: "common.appUpdate.openedMacCloses", quit_after: MAC_QUIT_AFTER }),
        Err(InstallError::Refused(_)) => Err(Trouble::NotVerified),
        Err(InstallError::Io(e)) => Err(Trouble::Open(e.to_string())),
    }
}

pub fn trust() -> Trust {
    Trust::suite(APP_ID, VERSION)
}

/// The version that could not start, after which macOS got the previous one back. A failure of a
/// version that is no longer newer is forgotten.
pub fn rolled_back() -> Option<String> {
    let version = confirm::failed_update(APP_ID)?.version;
    if app_update::is_newer(&version, VERSION) {
        return Some(version);
    }
    confirm::clear_failed_update(APP_ID);
    None
}

/// The system's own `curl`: no certificate list and no network code of ours, and a stopped download
/// is a program that is ended. Its settings file is not read, and only HTTPS is followed.
pub struct Curl;

impl Curl {
    fn command(max: usize) -> io::Result<Command> {
        let program = if cfg!(windows) {
            PathBuf::from(std::env::var_os("SystemRoot").ok_or(io::ErrorKind::NotFound)?).join(r"System32\curl.exe")
        } else {
            PathBuf::from("/usr/bin/curl")
        };
        let mut c = Command::new(program);
        c.args(["--disable", "--silent", "--show-error", "--fail", "--location", "--max-redirs", "5", "--proto", "=https", "--proto-redir", "=https"]);
        // A connection that brings almost nothing for 30 seconds is given up.
        c.args(["--connect-timeout", "15", "--speed-limit", "1", "--speed-time", "30", "--max-filesize", &max.to_string()]);
        c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            std::os::windows::process::CommandExt::creation_flags(&mut c, CREATE_NO_WINDOW);
        }
        Ok(c)
    }

    fn reason(stderr: &[u8], status: std::process::ExitStatus) -> io::Error {
        let said = String::from_utf8_lossy(stderr);
        let said = said.trim().trim_start_matches("curl: ");
        io::Error::other(if said.is_empty() { status.to_string() } else { said.to_owned() })
    }
}

impl Net for Curl {
    fn get(&self, url: &str, headers: &[(&str, String)], max: usize) -> io::Result<Vec<u8>> {
        let mut c = Curl::command(max)?;
        for (name, value) in headers {
            c.arg("--header").arg(format!("{name}: {value}"));
        }
        let mut child = c.args(["--max-time", "60", "--", url]).spawn()?;
        let mut body = Vec::new();
        // One byte more than allowed shows that there is more; what curl says is short.
        child.stdout.take().expect("piped").take(max as u64 + 1).read_to_end(&mut body)?;
        if body.len() > max {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other("the answer is too large"));
        }
        let end = child.wait_with_output()?;
        if end.status.success() { Ok(body) } else { Err(Curl::reason(&end.stderr, end.status)) }
    }

    fn download(&self, url: &str, to: &Path, progress: &Progress) -> io::Result<()> {
        // The size comes with the headers of the last answer, which curl writes into a file first.
        let head = to.with_added_extension("headers");
        let mut c = Curl::command(MAX_INSTALLER_BYTES)?;
        c.args([OsStr::new("--dump-header"), head.as_os_str(), OsStr::new("--output"), to.as_os_str(), OsStr::new("--"), OsStr::new(url)]);
        let mut child = c.spawn()?;
        let mut size = None;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if progress.is_stopped() {
                let _ = child.kill();
                let _ = child.wait();
                let _ = std::fs::remove_file(&head);
                return Err(io::ErrorKind::Interrupted.into());
            }
            let done = std::fs::metadata(to).map_or(0, |m| m.len());
            if done > 0 {
                size = size.or_else(|| content_length(&std::fs::read_to_string(&head).ok()?));
                if let Some(size) = size {
                    progress.percent.store((done * 100 / size).min(100) as u8, Ordering::Relaxed);
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        let _ = std::fs::remove_file(&head);
        if status.success() {
            return Ok(());
        }
        let mut said = Vec::new();
        child.stderr.take().expect("piped").read_to_end(&mut said)?;
        Err(Curl::reason(&said, status))
    }
}

/// The last `Content-Length`: each redirect before it has one of its own.
fn content_length(headers: &str) -> Option<u64> {
    let value = |line: &str| line.split_once(':').filter(|(name, _)| name.eq_ignore_ascii_case("content-length")).and_then(|(_, v)| v.trim().parse().ok());
    headers.lines().filter_map(value).next_back().filter(|n| *n > 0)
}

#[cfg(test)]
#[path = "updates_tests.rs"]
pub(crate) mod tests;
