//! The key of the ledger in the system's own key store: the Keychain on macOS, the Credential Manager
//! (protected by DPAPI) on Windows, both through gpui. See `specs/encryption.md`.

use gpui::AsyncApp;
use ks_code_core::ledger::{Key, Locked};

#[cfg(feature = "dev")]
use std::path::Path;
#[cfg(feature = "dev")]
use ks_code_core::ledger::Ledger;
#[cfg(feature = "dev")]
use ks_code_core::provider::{Secret, Source};
pub(crate) use ks_code_cli::keys::{NoKey, forget_model_key, keep_model_key, model_key, name, new_model_id, own_models, refused};

#[cfg(feature = "dev")]
use crate::settings::APP_ID;
use crate::settings::APP_NAME;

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

    /// The command (`ks-code-cli`, which declares the Credential Manager's calls by hand) and the window (gpui)
    /// meet in one entry: the same name, user and bytes, whichever of them writes first. With a throw-away name.
    #[cfg(windows)]
    #[test]
    fn the_command_and_the_window_see_one_entry() {
        use ks_code_cli::credentials::{Store, System, delete};
        let (name, secret) = (name(&format!("throw-away-{}", std::process::id())), [9u8; 32]);
        let outcome = std::rc::Rc::new(std::cell::RefCell::new(Err("it did not run".to_owned())));
        let told = outcome.clone();
        gpui_platform::application().run(move |cx| {
            cx.spawn(async move |cx| {
                let mut run = async || -> Result<(), String> {
                    // The window writes, the command reads.
                    cx.update(|cx| cx.write_credentials(&name, APP_NAME, &secret)).await.map_err(|e| e.to_string())?;
                    let read = System.read(&name)?;
                    if read.as_deref().map(Vec::as_slice) != Some(&secret[..]) {
                        return Err(format!("the command read {read:?}"));
                    }
                    delete(&name);
                    // The command writes, the window reads.
                    System.write(&name, APP_NAME, &secret)?;
                    let (user, bytes) = cx.update(|cx| cx.read_credentials(&name)).await.map_err(|e| e.to_string())?.ok_or("the window found nothing")?;
                    cx.update(|cx| cx.delete_credentials(&name)).await.map_err(|e| e.to_string())?;
                    if user != APP_NAME || bytes != secret {
                        return Err(format!("the window read {user} and {} bytes", bytes.len()));
                    }
                    Ok(())
                };
                *told.borrow_mut() = run().await;
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
        assert_eq!(*outcome.borrow(), Ok(()));
    }
}
