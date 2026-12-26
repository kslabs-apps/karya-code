//! The key of the ledger as the command asks for it, and the keys of a person's own models, which lie in a
//! file beside the ledger (`specs/encryption.md`). Where the system keeps the ledger's key is not here: on Windows the
//! window asks gpui and the command the Credential Manager (`credentials.rs`), on macOS both use `own_key.rs`.

use std::io;
use std::path::Path;

use ks_code_core::ledger::{Key, Ledger};
use ks_code_core::provider::{Secret, Source, Web};
use ks_utility::atomic::write_atomic;

use crate::settings::APP_ID;

/// Why there is no key. The ledger stays as it is in both cases.
#[derive(Debug, PartialEq)]
pub enum NoKey {
    /// The system does not have the key this ledger names.
    Missing,
    /// The Mac asked, and the person said no.
    Denied,
    Refused(String),
}

impl NoKey {
    /// The text that says what is wrong, and the reason.
    pub fn said(self) -> (&'static str, String) {
        match self {
            NoKey::Missing => ("error.key_missing", String::new()),
            NoKey::Denied => ("error.key_denied", String::new()),
            NoKey::Refused(reason) => ("error.key_refused", reason),
        }
    }
}

/// The name in the key store. Never used twice, since the id of every key is random.
pub fn name(id: &str) -> String {
    format!("{APP_ID}/ledger-key/{id}")
}

pub fn refused(e: impl std::fmt::Display) -> NoKey {
    NoKey::Refused(e.to_string())
}

// ---- Keys of models that the person added ----
//
// They are not in the system's store: it would ask the person about each of them. One file in the app's
// folder holds them, encrypted with the key of the ledger.

const MODEL_KEYS: &str = "model-keys.json";

pub fn new_model_id() -> Result<String, String> {
    // The id of a key is a random number, which is all that is needed here.
    Key::generate().map(|k| format!("own-{}", k.id())).map_err(|e| e.to_string())
}

/// The encrypted keys by the id of their model, in hexadecimal digits.
type Kept = std::collections::BTreeMap<String, String>;

fn kept(folder: &Path) -> io::Result<Kept> {
    match std::fs::read(folder.join(MODEL_KEYS)) {
        Ok(text) => serde_json::from_slice(&text).map_err(io::Error::other),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Kept::new()),
        Err(e) => Err(e),
    }
}

fn keep(folder: &Path, kept: &Kept) -> io::Result<()> {
    let path = folder.join(MODEL_KEYS);
    write_atomic(&path, &serde_json::to_vec(kept).map_err(io::Error::other)?)?;
    #[cfg(unix)]
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    Ok(())
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok()).collect()
}

/// The address is bound to the key, so that a key never goes to another one, also when somebody changed the
/// settings file.
pub fn keep_model_key(ledger: &Ledger, folder: &Path, source: &Source, key: &Secret) -> Result<(), String> {
    let sealed = ledger.close_secret(&source.id, &source.address, key.reveal()).map_err(|e| e.to_string())?;
    // A file that cannot be read is not written over: it may hold other keys.
    let mut all = kept(folder).map_err(|e| e.to_string())?;
    all.insert(source.id.clone(), sealed.iter().map(|b| format!("{b:02x}")).collect());
    keep(folder, &all).map_err(|e| e.to_string())
}

pub fn model_key(ledger: &Ledger, folder: &Path, source: &Source) -> Option<Secret> {
    let sealed = from_hex(kept(folder).ok()?.get(&source.id)?)?;
    Secret::new(std::str::from_utf8(&ledger.open_secret(&source.id, &source.address, &sealed)?).ok()?)
}

pub fn forget_model_key(folder: &Path, source: &Source) -> Result<(), String> {
    let mut all = kept(folder).map_err(|e| e.to_string())?;
    if all.remove(&source.id).is_none() {
        return Ok(());
    }
    keep(folder, &all).map_err(|e| e.to_string())
}

/// What the person added, ready to be asked. One whose key is gone says so when it is.
pub fn own_models(ledger: &Ledger, folder: &Path, sources: &[Source]) -> Vec<Web> {
    let key = |s: &Source| if s.key { model_key(ledger, folder, s) } else { None };
    sources.iter().filter(|s| s.is_good()).map(|s| Web::new(s.clone(), key(s))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_models_key_is_encrypted_beside_the_ledger_and_for_one_address() {
        use ks_code_core::provider::Kind;
        let dir = std::env::temp_dir().join(format!("ks-code-model-keys-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ledger = Ledger::in_memory().unwrap();
        let source = |id: &str, address: &str| Source::new(id, Kind::OpenAi, address, "m", "32000", true).unwrap();
        let (one, two) = (source("own-1", "https://a.example/v1"), source("own-2", "https://a.example/v1"));
        let read = |s: &Source| model_key(&ledger, &dir, s).map(|k| k.reveal().to_owned());
        assert_eq!(read(&one), None);
        keep_model_key(&ledger, &dir, &one, &Secret::new("sk-4711").unwrap()).unwrap();
        keep_model_key(&ledger, &dir, &two, &Secret::new("sk-4712").unwrap()).unwrap();
        assert_eq!((read(&one), read(&two)), (Some("sk-4711".into()), Some("sk-4712".into())));
        assert_eq!(read(&source("own-1", "https://b.example/v1")), None, "a changed settings file sends it nowhere else");
        assert!(model_key(&Ledger::in_memory().unwrap(), &dir, &one).is_none(), "with the key of another ledger");
        let path = dir.join(MODEL_KEYS);
        assert!(!std::fs::read_to_string(&path).unwrap().contains("sk-47"));
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&path).unwrap().permissions()) & 0o777, 0o600);
        forget_model_key(&dir, &one).unwrap();
        assert_eq!((read(&one), read(&two)), (None, Some("sk-4712".into())));
        // What cannot be read is left alone.
        std::fs::write(&path, "half a fi").unwrap();
        assert!(keep_model_key(&ledger, &dir, &one, &Secret::new("sk-1").unwrap()).is_err() && read(&two).is_none());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "half a fi");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn dev_and_released_app_have_different_names() {
        assert_eq!(name("ab"), if cfg!(feature = "dev") { "com.ks.code.dev/ledger-key/ab" } else { "com.ks.code/ledger-key/ab" });
    }
}
