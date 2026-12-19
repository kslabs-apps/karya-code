//! The key of the ledger in the system's own key store: the Keychain on macOS, the Credential Manager
//! (protected by DPAPI) on Windows, both through gpui. See `specs/encryption.md`.

use std::io;
use std::path::Path;

use gpui::AsyncApp;
use ks_code_core::ledger::{Key, Ledger, Locked};
use ks_code_core::provider::{Secret, Source, Web};
use ks_utility::atomic::write_atomic;

use crate::settings::{APP_ID, APP_NAME};

/// Why there is no key. The ledger stays as it is in both cases.
#[derive(Debug, PartialEq)]
pub(crate) enum NoKey {
    /// The system does not have the key this ledger names.
    Missing,
    Refused(String),
}

impl NoKey {
    /// The text that says what is wrong, and the reason.
    pub fn said(self) -> (&'static str, String) {
        match self {
            NoKey::Missing => ("error.key_missing", String::new()),
            NoKey::Refused(reason) => ("error.key_refused", reason),
        }
    }
}

pub(crate) enum Keys {
    System,
    /// For tests and the self-test, which never touch the real store.
    #[cfg(any(test, feature = "ks-selftest"))]
    Memory(Memory),
}

#[cfg(any(test, feature = "ks-selftest"))]
#[derive(Default)]
pub(crate) struct Memory {
    pub kept: std::cell::RefCell<Vec<Key>>,
    /// Told about every new key.
    pub told: Option<fn(&Key)>,
    pub refuses: bool,
}

/// The name in the key store. Never used twice, since the id of every key is random.
fn name(id: &str) -> String {
    format!("{APP_ID}/ledger-key/{id}")
}

fn refused(e: impl std::fmt::Display) -> NoKey {
    NoKey::Refused(e.to_string())
}

impl Keys {
    /// The key of this ledger, or a new one for a new ledger. A new one is in the store, and was read
    /// back, before anything is encrypted with it.
    pub async fn key_for(&self, ledger: &Locked, cx: &AsyncApp) -> Result<Key, NoKey> {
        if let Some(id) = ledger.key_id() {
            // Never a new key for a ledger that has one.
            return self.read(id, cx).await?.ok_or(NoKey::Missing);
        }
        let key = Key::generate().map_err(refused)?;
        self.write(&key, cx).await?;
        match self.read(key.id(), cx).await? {
            Some(kept) if kept.secret() == key.secret() => Ok(key),
            _ => Err(refused("the key store did not keep the new key")),
        }
    }

    async fn read(&self, id: &str, cx: &AsyncApp) -> Result<Option<Key>, NoKey> {
        match self {
            Keys::System => match cx.update(|cx| cx.read_credentials(&name(id))).await.map_err(refused)? {
                Some((_, secret)) => Key::new(id, &zeroize::Zeroizing::new(secret)).map(Some).ok_or_else(|| refused("the kept key has the wrong length")),
                None => Ok(None),
            },
            #[cfg(any(test, feature = "ks-selftest"))]
            Keys::Memory(m) if m.refuses => Err(refused("refused, to test this")),
            #[cfg(any(test, feature = "ks-selftest"))]
            Keys::Memory(m) => Ok(m.kept.borrow().iter().find(|k| k.id() == id).cloned()),
        }
    }

    /// Takes a key out of the system's store: only for the check that put it there.
    #[cfg(feature = "ks-selftest")]
    pub async fn forget(&self, id: &str, cx: &AsyncApp) -> Result<(), NoKey> {
        cx.update(|cx| cx.delete_credentials(&name(id))).await.map_err(refused)
    }

    async fn write(&self, key: &Key, cx: &AsyncApp) -> Result<(), NoKey> {
        match self {
            Keys::System => cx.update(|cx| cx.write_credentials(&name(key.id()), APP_NAME, key.secret())).await.map_err(refused),
            #[cfg(any(test, feature = "ks-selftest"))]
            Keys::Memory(m) => {
                if let Some(told) = m.told {
                    told(key);
                }
                m.kept.borrow_mut().push(key.clone());
                Ok(())
            }
        }
    }
}

// ---- Keys of models that the person added ----
//
// They are not in the system's store: it would ask the person about each of them. One file in the app's
// folder holds them, encrypted with the key of the ledger.

const MODEL_KEYS: &str = "model-keys.json";

pub(crate) fn new_model_id() -> Result<String, String> {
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
pub(crate) fn keep_model_key(ledger: &Ledger, folder: &Path, source: &Source, key: &Secret) -> Result<(), String> {
    let sealed = ledger.close_secret(&source.id, &source.address, key.reveal()).map_err(|e| e.to_string())?;
    // A file that cannot be read is not written over: it may hold other keys.
    let mut all = kept(folder).map_err(|e| e.to_string())?;
    all.insert(source.id.clone(), sealed.iter().map(|b| format!("{b:02x}")).collect());
    keep(folder, &all).map_err(|e| e.to_string())
}

pub(crate) fn model_key(ledger: &Ledger, folder: &Path, source: &Source) -> Option<Secret> {
    let sealed = from_hex(kept(folder).ok()?.get(&source.id)?)?;
    Secret::new(std::str::from_utf8(&ledger.open_secret(&source.id, &source.address, &sealed)?).ok()?)
}

pub(crate) fn forget_model_key(folder: &Path, source: &Source) -> Result<(), String> {
    let mut all = kept(folder).map_err(|e| e.to_string())?;
    if all.remove(&source.id).is_none() {
        return Ok(());
    }
    keep(folder, &all).map_err(|e| e.to_string())
}

/// What the person added, ready to be asked. One whose key is gone says so when it is.
pub(crate) fn own_models(ledger: &Ledger, folder: &Path, sources: &[Source]) -> Vec<Web> {
    let key = |s: &Source| if s.key { model_key(ledger, folder, s) } else { None };
    sources.iter().filter(|s| s.is_good()).map(|s| Web::new(s.clone(), key(s))).collect()
}

/// DEV builds of 2026-12-19 had one entry in the system's store for each model. Only they did: this can go
/// when none of them is left. The system asks about the first one of each address; the others had the same key.
#[cfg(feature = "dev")]
pub(crate) async fn bring_over_model_keys(ledger: &Ledger, folder: &Path, sources: &[Source], cx: &AsyncApp) {
    let old = |id: &str| format!("{APP_ID}/model-key/{id}");
    let mut found: Vec<(String, Secret)> = Vec::new();
    for source in sources.iter().filter(|s| s.key && s.is_good()) {
        if model_key(ledger, folder, source).is_some() {
            continue;
        }
        let known = found.iter().find(|(address, _)| *address == source.address).map(|(_, key)| key.clone());
        let key = match known {
            Some(key) => key,
            None => {
                let (address, key) = match cx.update(|cx| cx.read_credentials(&old(&source.id))).await {
                    Ok(Some(entry)) => entry,
                    Ok(None) => continue,
                    // The person said no: they are not asked about the next one.
                    Err(_) => return,
                };
                let key = zeroize::Zeroizing::new(key);
                let Some(key) = std::str::from_utf8(&key).ok().and_then(Secret::new).filter(|_| address == source.address) else { continue };
                found.push((address, key.clone()));
                key
            }
        };
        if keep_model_key(ledger, folder, source, &key).is_ok() && model_key(ledger, folder, source).is_some() {
            let _ = cx.update(|cx| cx.delete_credentials(&old(&source.id))).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use ks_code_core::ledger::FILE;

    #[gpui::test]
    async fn a_ledger_gets_one_key_and_never_another(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join(format!("ks-code-keys-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cx = cx.to_async();
        let keys = Keys::Memory(Memory::default());
        let refusing = Keys::Memory(Memory { refuses: true, ..Default::default() });

        let locked = Locked::open(&dir).unwrap();
        assert!(matches!(refusing.key_for(&locked, &cx).await, Err(NoKey::Refused(_))));
        let key = keys.key_for(&locked, &cx).await.unwrap();
        locked.unlock(&key).unwrap().add_project("p", None).unwrap();

        let before = std::fs::read(dir.join(FILE)).unwrap();
        let locked = Locked::open(&dir).unwrap();
        assert_eq!(locked.key_id(), Some(key.id()));
        assert_eq!(keys.key_for(&locked, &cx).await.unwrap().secret(), key.secret());
        let empty = Keys::Memory(Memory::default());
        assert_eq!(empty.key_for(&locked, &cx).await.err(), Some(NoKey::Missing));
        let Keys::Memory(empty) = empty else { unreachable!() };
        assert!(empty.kept.borrow().is_empty(), "no new key was made");
        assert!(matches!(refusing.key_for(&locked, &cx).await, Err(NoKey::Refused(_))));
        drop(locked);
        assert!(std::fs::read(dir.join(FILE)).unwrap() == before);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// gpui's test platform takes every credential and keeps none: such a store must not get a ledger.
    #[gpui::test]
    async fn a_store_that_forgets_is_not_trusted(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join(format!("ks-code-forgets-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let locked = Locked::open(&dir).unwrap();
        assert!(matches!(Keys::System.key_for(&locked, &cx.to_async()).await, Err(NoKey::Refused(why)) if why.contains("did not keep")));
        drop(locked);
        std::fs::remove_dir_all(&dir).unwrap();
    }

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
