//! Looking for a newer version, and installing it (ks-utility's specs/app-update.md, decision D67).
//! ks-utility decides what is newer and whether a file is ours; this file fetches, with the `curl`
//! that is part of macOS and Windows. With the switch off, nothing is asked until a person asks.

use std::ffi::OsStr;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::{Duration, SystemTime};

use ks_code_core::ledger::Proof;
use ks_utility::app_update::confirm;
use ks_utility::app_update::install::{self, INSTALL_QUIT_AFTER, Installation, InstallError, MAC_QUIT_AFTER, Opened, Trust};
use ks_utility::app_update::manifest::{MANIFEST_URL, ManifestOutcome, Offer, read_manifest, safe_segment};
use ks_utility::app_update::signature::{self, Check};
use ks_utility::app_update::{self, MANIFEST_MAX_BYTES, MAX_RESPONSE_BYTES, Platform};
use ks_utility::sha256;

use crate::settings::{APP_ID, APP_NAME};

pub use ks_code_cli::updates::*;

const MAX_SUMS_BYTES: usize = 64 * 1024;
/// Larger than any installer of ours, so a wrong file cannot fill the disk.
const MAX_INSTALLER_BYTES: u64 = 500 << 20;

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

/// What a server answered: a `200`, or a `304` to a request that names an ETag.
#[derive(Debug, Default)]
pub struct Page {
    pub body: Vec<u8>,
    pub etag: Option<String>,
    pub unchanged: bool,
}

/// The network, so that tests have none.
pub trait Net: Send + Sync {
    /// A body of at most `max` bytes.
    fn page(&self, url: &str, headers: &[(&str, String)], max: usize) -> io::Result<Page>;
    /// The body of a `200`.
    fn get(&self, url: &str, headers: &[(&str, String)], max: usize) -> io::Result<Vec<u8>> {
        let page = self.page(url, headers, max)?;
        if page.unchanged { Err(io::Error::other("no content")) } else { Ok(page.body) }
    }
    /// A file of at most `most` bytes. What is there of it already stays, and only the rest is fetched.
    fn download(&self, url: &str, to: &Path, most: u64, progress: &Progress) -> io::Result<()>;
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
/// answer; the automatic check does not. A list that did not change since the last check (`304`) is not sent again.
pub fn check(net: &dyn Net, memory: &Memory, version: &str, platform: Option<Platform>, asked: bool, now: SystemTime) -> Learned {
    let at = now.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let learned = |answer, found| Learned { answer, at, found, seen: None };
    let Some(platform) = platform else { return learned(Answer::CouldNotCheck, None) };
    let mut headers = vec![("Accept", "application/json".to_owned()), ("User-Agent", repo().name().to_owned())];
    let before = memory.seen.as_ref().filter(|s| s.by == version && s.is_good());
    if let Some(seen) = before {
        headers.push(("If-None-Match", seen.etag.clone()));
    }
    let page = net.page(MANIFEST_URL, &headers, MANIFEST_MAX_BYTES).ok();
    if let (Some(seen), true) = (before, page.as_ref().is_some_and(|p| p.unchanged)) {
        // "Not now" is no "never": what was found is still there.
        let found = memory.known(version).cloned();
        let answer = if found.is_some() { Answer::Available } else { Answer::UpToDate };
        return Learned { seen: Some(seen.clone()), ..learned(answer, found) };
    }
    let page = page.filter(|p| !p.unchanged);
    let seen = page.as_ref().and_then(|p| p.etag.clone()).map(|etag| Seen { etag, by: version.to_owned() }).filter(Seen::is_good);
    let body = page.and_then(|p| String::from_utf8(p.body).ok());
    match body.map(|b| read_manifest(&b, APP, "app", platform, version)) {
        Some(ManifestOutcome::Available(offer)) => Learned { seen, ..learned(Answer::Available, Some(offer.into())) },
        Some(ManifestOutcome::UpToDate) => Learned { seen, ..learned(Answer::UpToDate, None) },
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

fn trouble(e: io::Error, progress: &Progress) -> Trouble {
    if progress.is_stopped() { Trouble::Stopped } else { Trouble::Download(e.to_string()) }
}

/// The list of checksums of a release with its signature, when one of these keys signed it.
pub fn signed_sums(net: &dyn Net, offer: &Offer, public_keys: &[String]) -> io::Result<Option<(Vec<u8>, String)>> {
    let repo = repo();
    let small = |url: &str| net.get(url, &[("User-Agent", repo.name().to_owned())], MAX_SUMS_BYTES);
    let sums = small(&offer.sums_url(&repo))?;
    let signature = String::from_utf8(small(&offer.sums_sig_url(&repo))?).unwrap_or_default();
    let keys: Vec<&str> = public_keys.iter().map(String::as_str).collect();
    Ok((signature::check(&sums, &signature, &keys) == Check::Valid).then_some((sums, signature)))
}

/// Fetches a file. One that does not have this checksum is deleted; of one that was broken off, what came stays.
pub fn fetch(net: &dyn Net, url: &str, file: &Path, most: u64, sha256: &str, progress: &Progress) -> Result<(), Trouble> {
    net.download(url, file, most, progress).map_err(|e| trouble(e, progress))?;
    if progress.is_stopped() {
        return Err(Trouble::Stopped);
    }
    let actual = sha256::sha256_file(file).map_err(|e| trouble(e, progress))?;
    if sha256::sha256_matches(&actual, sha256) {
        return Ok(());
    }
    let _ = std::fs::remove_file(file);
    Err(Trouble::Damaged)
}

/// Fetches the signed list, then the installer, into `dir`, which is emptied first. A file that is
/// not the one in the list is deleted. Blocks.
pub fn download(net: &dyn Net, found: &Found, dir: &Path, public_keys: &[String], progress: &Progress) -> Result<Verified, Trouble> {
    let failed = |e: io::Error| trouble(e, progress);
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).map_err(failed)?;
    let offer = found.offer();
    let (sums, signature) = signed_sums(net, &offer, public_keys).map_err(failed)?.ok_or(Trouble::NotVerified)?;
    let expected = signature::checksum(&sums, &offer.asset).ok_or(Trouble::NotVerified)?;
    if offer.sha256.as_ref().is_some_and(|hint| *hint != expected) {
        return Err(Trouble::NotVerified);
    }
    let file = dir.join(&offer.asset);
    if let Err(e) = fetch(net, &offer.asset_url(&repo()), &file, MAX_INSTALLER_BYTES, &expected, progress) {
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
/// `proof` is that of the open ledger: on macOS its key is handed over to the new version before the apps are swapped.
pub fn install(update: &Verified, trust: &Trust, proof: Option<&Proof>) -> Result<Handed, Trouble> {
    let before_swap = |new: &Path| {
        #[cfg(target_os = "macos")]
        if let Some(proof) = proof {
            ks_code_cli::hand_over::before_swap(new, proof);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (new, proof);
    };
    // The person has asked for this version, also when it was undone before.
    match install::install_before_swap(&update.file, APP_NAME, &update.sums, Some(&update.signature), trust, true, &before_swap) {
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
    fn command(max: u64) -> io::Result<Command> {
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
    fn page(&self, url: &str, headers: &[(&str, String)], max: usize) -> io::Result<Page> {
        let mut c = Curl::command(max as u64)?;
        for (name, value) in headers {
            c.arg("--header").arg(format!("{name}: {value}"));
        }
        // The status and the ETag of the last answer, after anything curl itself says there.
        c.args(["--write-out", "%{stderr}\\n%{http_code} %header{etag}"]);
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
        let said = String::from_utf8_lossy(&end.stderr);
        let (said, last) = said.trim_end().rsplit_once('\n').unwrap_or((&said, ""));
        if !end.status.success() {
            return Err(Curl::reason(said.as_bytes(), end.status));
        }
        let (status, etag) = last.split_once(' ').unwrap_or((last, ""));
        Ok(Page { body, etag: (!etag.is_empty()).then(|| etag.to_owned()), unchanged: status == "304" })
    }

    fn download(&self, url: &str, to: &Path, most: u64, progress: &Progress) -> io::Result<()> {
        // The size comes with the headers of the last answer, which curl writes into a file first.
        let head = to.with_added_extension("headers");
        let there = std::fs::metadata(to).map_or(0, |m| m.len());
        let mut c = Curl::command(most)?;
        if there > 0 {
            c.args(["--continue-at", "-"]);
        }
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
            if done > there {
                size = size.or_else(|| Some(there + content_length(&std::fs::read_to_string(&head).ok()?)?));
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
