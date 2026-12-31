//! Looking for a newer version, and installing it (ks-utility's specs/app-update.md, decision D67).
//! Delegates checking, retry/resume, verification, and the system `curl` transport to
//! `ks_utility::app_update::{engine, curl}`. With the switch off, nothing is asked until a person asks.

use std::io;
use std::path::Path;
use std::time::SystemTime;

use ks_code_core::ledger::Proof;
use ks_utility::app_update::Platform;
use ks_utility::app_update::engine::{self, CheckOutcome, UpdateConfig};
use ks_utility::app_update::install::{self, InstallError, Trust};
use ks_utility::app_update::manifest::Offer;
use ks_utility::app_update::signature::{self, Check};
use ks_utility::sha256;

use crate::settings::{APP_ID, APP_NAME};

pub use ks_code_cli::updates::*;
pub use ks_utility::app_update::curl::CurlTransport as Curl;
pub use ks_utility::app_update::engine::{
    DownloadResult, Handed, NetError, Page, Progress, Trouble, UpdateNet as Net, Verified,
};

const MAX_SUMS_BYTES: usize = 64 * 1024;
/// Larger than any installer of ours, so a wrong file cannot fill the disk.
const MAX_INSTALLER_BYTES: u64 = 500 << 20;

/// Shared updater configuration for Karya Code.
pub fn config() -> UpdateConfig {
    UpdateConfig {
        max_sums_bytes: MAX_SUMS_BYTES,
        max_installer_bytes: MAX_INSTALLER_BYTES,
        ..UpdateConfig::new(APP, "app", APP_NAME, repo())
    }
}

/// Fetches the body of a `200` response.
pub fn get_page(net: &dyn Net, url: &str, headers: &[(&str, &str)], max: usize, progress: &Progress) -> Result<Vec<u8>, NetError> {
    let page = net.page(url, headers, max, progress)?;
    if page.unchanged || page.status != 200 {
        return Err(NetError::Http { status: page.status, retry_after: page.retry_after, detail: String::new() });
    }
    Ok(page.body)
}

/// One check, which blocks. A person who asks gets GitHub's own list when the KS Labs site has no
/// answer; the automatic check does not. A list that did not change since the last check (`304`) is not sent again.
pub fn check(net: &dyn Net, memory: &Memory, version: &str, platform: Option<Platform>, asked: bool, now: SystemTime) -> Learned {
    let at = now.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let learned = |answer, found, seen| Learned { answer, at, found, seen };
    let Some(platform) = platform else { return learned(Answer::CouldNotCheck, None, None) };
    let before = memory.seen.as_ref().filter(|s| s.by == version && s.is_good());
    let known = memory.known(version).map(Found::offer);
    let result = engine::check(
        &config(),
        net,
        platform,
        version,
        known.as_ref(),
        before.map(|s| s.etag.as_str()),
        asked,
        now,
    );
    let seen = result
        .etag
        .map(|etag| Seen { etag, by: version.to_owned() })
        .filter(Seen::is_good);
    match result.outcome {
        CheckOutcome::Available(offer) => learned(Answer::Available, Some(offer.into()), seen),
        CheckOutcome::UpToDate => learned(Answer::UpToDate, None, seen),
        CheckOutcome::Busy { .. } | CheckOutcome::CouldNotCheck => learned(Answer::CouldNotCheck, None, None),
    }
}

fn net_trouble(e: NetError, progress: &Progress) -> Trouble {
    if progress.is_stopped() || matches!(e, NetError::Stopped) {
        Trouble::Stopped
    } else {
        Trouble::Download(e.to_string())
    }
}

fn io_trouble(e: io::Error, progress: &Progress) -> Trouble {
    if progress.is_stopped() { Trouble::Stopped } else { Trouble::Download(e.to_string()) }
}

/// The list of checksums of a release with its signature, when one of these keys signed it.
pub fn signed_sums(net: &dyn Net, offer: &Offer, public_keys: &[String]) -> Result<Option<(Vec<u8>, String)>, NetError> {
    let repo = repo();
    let progress = Progress::new();
    let headers = [("User-Agent", repo.name())];
    let sums = get_page(net, &offer.sums_url(&repo), &headers, MAX_SUMS_BYTES, &progress)?;
    let signature = String::from_utf8(get_page(net, &offer.sums_sig_url(&repo), &headers, MAX_SUMS_BYTES, &progress)?).unwrap_or_default();
    let keys: Vec<&str> = public_keys.iter().map(String::as_str).collect();
    Ok((signature::check(&sums, &signature, &keys) == Check::Valid).then_some((sums, signature)))
}

/// Fetches a file. One that does not have this checksum is deleted; of one that was broken off, what came stays.
pub fn fetch(net: &dyn Net, url: &str, file: &Path, most: u64, sha256: &str, progress: &Progress) -> Result<(), Trouble> {
    let resume_from = std::fs::metadata(file).map_or(0, |m| m.len());
    net.download(url, file, resume_from, most, progress).map_err(|e| net_trouble(e, progress))?;
    if progress.is_stopped() {
        return Err(Trouble::Stopped);
    }
    let actual = sha256::sha256_file(file).map_err(|e| io_trouble(e, progress))?;
    if sha256::sha256_matches(&actual, sha256) {
        return Ok(());
    }
    let _ = std::fs::remove_file(file);
    Err(Trouble::Damaged)
}

/// Fetches and verifies the signed list and installer into `dir` using `ks_utility::app_update::engine`.
pub fn download(net: &dyn Net, found: &Found, dir: &Path, public_keys: &[String], progress: &Progress) -> Result<Verified, Trouble> {
    let keys: Vec<&str> = public_keys.iter().map(String::as_str).collect();
    engine::download(&config(), net, &found.offer(), dir, &keys, progress)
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
        Ok(installation) => Ok(engine::handed_from(installation)),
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
    engine::rolled_back(APP_ID, VERSION).filter(|v| !v.is_empty())
}

#[cfg(test)]
#[path = "updates_tests.rs"]
pub(crate) mod tests;
