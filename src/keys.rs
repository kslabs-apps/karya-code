//! The key of the ledger in the system's own key store: the Keychain on macOS, the Credential Manager
//! (protected by DPAPI) on Windows, both through gpui. See `specs/encryption.md`.

use gpui::AsyncApp;
use ks_code_core::ledger::{Key, Locked};
use ks_code_core::provider::{Secret, Source, Web};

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

fn model_name(id: &str) -> String {
    format!("{APP_ID}/model-key/{id}")
}

pub(crate) fn new_model_id() -> Result<String, String> {
    // The id of a key is a random number, which is all that is needed here.
    Key::generate().map(|k| format!("own-{}", k.id())).map_err(|e| e.to_string())
}

/// The address stands beside the key, so that a key never goes to another one, also when somebody changed the
/// settings file.
pub(crate) async fn keep_model_key(source: &Source, key: &Secret, cx: &AsyncApp) -> Result<(), String> {
    let write = cx.update(|cx| cx.write_credentials(&model_name(&source.id), &source.address, key.reveal().as_bytes()));
    write.await.map_err(|e| e.to_string())?;
    match model_key(source, cx).await {
        Some(kept) if kept.reveal() == key.reveal() => Ok(()),
        _ => {
            // Nothing will point to it: it must not stay behind.
            let _ = forget_model_key(source, cx).await;
            Err("the key store did not keep the key".into())
        }
    }
}

pub(crate) async fn model_key(source: &Source, cx: &AsyncApp) -> Option<Secret> {
    let (address, key) = cx.update(|cx| cx.read_credentials(&model_name(&source.id))).await.ok()??;
    let key = zeroize::Zeroizing::new(key);
    if address != source.address {
        return None;
    }
    Secret::new(std::str::from_utf8(&key).ok()?)
}

pub(crate) async fn forget_model_key(source: &Source, cx: &AsyncApp) -> Result<(), String> {
    cx.update(|cx| cx.delete_credentials(&model_name(&source.id))).await.map_err(|e| e.to_string())
}

/// What the person added, ready to be asked. One whose key is gone says so when it is.
pub(crate) async fn own_models(sources: &[Source], cx: &AsyncApp) -> Vec<Web> {
    let mut all = Vec::new();
    for source in sources.iter().filter(|s| s.is_good()) {
        let key = if source.key { model_key(source, cx).await } else { None };
        all.push(Web::new(source.clone(), key));
    }
    all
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
    fn dev_and_released_app_have_different_names() {
        assert_eq!(name("ab"), if cfg!(feature = "dev") { "com.ks.code.dev/ledger-key/ab" } else { "com.ks.code/ledger-key/ab" });
    }
}
