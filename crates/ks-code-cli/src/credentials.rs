//! The ledger's key for the command: found, or made for a new ledger, in the system's key store. The window asks
//! gpui for it; on Windows the command asks the Credential Manager itself, with the same calls that gpui makes, so
//! that both see one entry: the same target name, user and bytes (`specs/cli.md`). On macOS the app's own program
//! is the command and uses the window's way, so a second program never asks the Keychain again after an update.

use ks_code_core::ledger::{Key, Locked};
use zeroize::Zeroizing;

use crate::keys::{NoKey, name, refused};
use crate::settings::APP_NAME;

/// A place that keeps small secrets by name.
pub trait Store {
    /// The bytes under a name; none when there is nothing.
    fn read(&self, name: &str) -> Result<Option<Zeroizing<Vec<u8>>>, String>;
    /// Keeps bytes under a name, for a user's name.
    fn write(&self, name: &str, user: &str, secret: &[u8]) -> Result<(), String>;
}

/// The key of this ledger, or a new one for a new ledger. A new one is in the store, and was read back, before
/// anything is encrypted with it. Never a new key for a ledger that has one.
pub fn key_for(ledger: &Locked, store: &dyn Store) -> Result<Key, NoKey> {
    let read = |id: &str| -> Result<Option<Key>, NoKey> {
        match store.read(&name(id)).map_err(refused)? {
            Some(secret) => Key::new(id, &secret).map(Some).ok_or_else(|| refused("the kept key has the wrong length")),
            None => Ok(None),
        }
    };
    if let Some(id) = ledger.key_id() {
        return read(id)?.ok_or(NoKey::Missing);
    }
    let key = Key::generate().map_err(refused)?;
    store.write(&name(key.id()), APP_NAME, key.secret()).map_err(refused)?;
    match read(key.id())? {
        Some(kept) if kept.secret() == key.secret() => Ok(key),
        _ => Err(refused("the key store did not keep the new key")),
    }
}

/// The name that gpui gives an entry in the Credential Manager.
pub fn target(url: &str) -> String {
    format!("zed:url={url}")
}

/// The Credential Manager on Windows. Elsewhere there is none, and the command is the app's own program.
pub struct System;

#[cfg(not(windows))]
impl Store for System {
    fn read(&self, _: &str) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
        Err("this command reads the key from the Credential Manager, which only Windows has".into())
    }

    fn write(&self, _: &str, _: &str, _: &[u8]) -> Result<(), String> {
        self.read("").map(drop)
    }
}

#[cfg(windows)]
#[allow(unsafe_code, non_snake_case)]
mod windows {
    use std::ffi::c_void;
    use std::io;

    use zeroize::Zeroizing;

    use super::{Store, System, target};

    const CRED_TYPE_GENERIC: u32 = 1;
    const CRED_PERSIST_LOCAL_MACHINE: u32 = 2;
    const ERROR_NOT_FOUND: i32 = 1168;
    /// Larger blobs are refused by `CredWriteW` with an error that says nothing.
    const MOST: usize = 5 * 512;

    #[repr(C)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    /// `CREDENTIALW`.
    #[repr(C)]
    struct Credential {
        flags: u32,
        kind: u32,
        target_name: *mut u16,
        comment: *mut u16,
        last_written: FileTime,
        blob_size: u32,
        blob: *mut u8,
        persist: u32,
        attribute_count: u32,
        attributes: *mut c_void,
        target_alias: *mut u16,
        user_name: *mut u16,
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn CredReadW(target_name: *const u16, kind: u32, flags: u32, credential: *mut *mut Credential) -> i32;
        fn CredWriteW(credential: *const Credential, flags: u32) -> i32;
        fn CredDeleteW(target_name: *const u16, kind: u32, flags: u32) -> i32;
        fn CredFree(buffer: *const c_void);
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetSystemTimeAsFileTime(time: *mut FileTime);
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
    }

    impl Store for System {
        fn read(&self, name: &str) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
            let target = wide(&target(name));
            let mut found: *mut Credential = std::ptr::null_mut();
            // SAFETY: `target` ends with a zero, and `found` is where the answer is put.
            if unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut found) } == 0 {
                let e = io::Error::last_os_error();
                return if e.raw_os_error() == Some(ERROR_NOT_FOUND) { Ok(None) } else { Err(e.to_string()) };
            }
            if found.is_null() {
                return Ok(None);
            }
            // SAFETY: the call worked, so `found` points to a credential until `CredFree`, and its blob has the size it says.
            let secret = unsafe {
                let credential = &*found;
                let blob = if credential.blob.is_null() { &mut [][..] } else { std::slice::from_raw_parts_mut(credential.blob, credential.blob_size as usize) };
                let secret = Zeroizing::new(blob.to_vec());
                // What the system lent is wiped before it is given back.
                zeroize::Zeroize::zeroize(blob);
                CredFree(found as *const c_void);
                secret
            };
            Ok(Some(secret))
        }

        fn write(&self, name: &str, user: &str, secret: &[u8]) -> Result<(), String> {
            if secret.len() > MOST {
                return Err(format!("a credential of {} bytes is more than the Credential Manager takes", secret.len()));
            }
            let (mut target, mut user) = (wide(&target(name)), wide(user));
            let mut credential = Credential {
                flags: 0,
                kind: CRED_TYPE_GENERIC,
                target_name: target.as_mut_ptr(),
                comment: std::ptr::null_mut(),
                last_written: FileTime { low: 0, high: 0 },
                blob_size: secret.len() as u32,
                blob: secret.as_ptr() as *mut u8,
                persist: CRED_PERSIST_LOCAL_MACHINE,
                attribute_count: 0,
                attributes: std::ptr::null_mut(),
                target_alias: std::ptr::null_mut(),
                user_name: user.as_mut_ptr(),
            };
            // SAFETY: the structure points to buffers that live until the call ends; the system does not change them.
            let done = unsafe {
                GetSystemTimeAsFileTime(&mut credential.last_written);
                CredWriteW(&credential, 0)
            };
            if done == 0 { Err(format!("Failed to write credentials to Windows Credential Manager: {}", io::Error::last_os_error())) } else { Ok(()) }
        }
    }

    /// Takes an entry away: only for the tests that made it.
    pub fn delete(name: &str) -> bool {
        let target = wide(&target(name));
        // SAFETY: `target` ends with a zero.
        unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) != 0 }
    }

    /// The user's name of an entry, as it was written.
    #[cfg(test)]
    pub fn user_of(name: &str) -> Option<String> {
        let target = wide(&target(name));
        let mut found: *mut Credential = std::ptr::null_mut();
        // SAFETY: as in `read`; the name is copied before the buffer goes back.
        unsafe {
            if CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut found) == 0 || found.is_null() {
                return None;
            }
            let mut end = 0;
            let name = (*found).user_name;
            while *name.add(end) != 0 {
                end += 1;
            }
            let user = String::from_utf16_lossy(std::slice::from_raw_parts(name, end));
            CredFree(found as *const c_void);
            Some(user)
        }
    }
}

#[cfg(windows)]
pub use windows::delete;

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;

    use super::*;

    /// A store in memory, as the key store of a person who has nothing yet.
    #[derive(Default)]
    struct Memory(RefCell<HashMap<String, Vec<u8>>>, bool);

    impl Store for Memory {
        fn read(&self, name: &str) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
            Ok(self.0.borrow().get(name).map(|v| Zeroizing::new(v.clone())))
        }

        fn write(&self, name: &str, user: &str, secret: &[u8]) -> Result<(), String> {
            assert_eq!(user, APP_NAME);
            if !self.1 {
                self.0.borrow_mut().insert(name.to_owned(), secret.to_vec());
            }
            Ok(())
        }
    }

    #[test]
    fn a_ledger_gets_one_key_and_never_another() {
        let dir = std::env::temp_dir().join(format!("ks-code-cli-key-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = Memory::default();
        let locked = Locked::open(&dir).unwrap();
        let key = key_for(&locked, &store).unwrap();
        locked.unlock(&key).unwrap().add_project("p", None).unwrap();
        let locked = Locked::open(&dir).unwrap();
        assert_eq!(locked.key_id(), Some(key.id()));
        assert_eq!(key_for(&locked, &store).unwrap().secret(), key.secret());
        assert_eq!(store.0.borrow().len(), 1);
        // The store has lost it: the command says so, and makes no other.
        let empty = Memory::default();
        assert_eq!(key_for(&locked, &empty).err(), Some(NoKey::Missing));
        assert!(empty.0.borrow().is_empty());
        drop(locked);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A store that takes everything and keeps nothing must not get a ledger.
    #[test]
    fn a_store_that_forgets_is_not_trusted() {
        let dir = std::env::temp_dir().join(format!("ks-code-cli-forgets-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let locked = Locked::open(&dir).unwrap();
        assert!(matches!(key_for(&locked, &Memory(RefCell::default(), true)), Err(NoKey::Refused(why)) if why.contains("did not keep")));
        drop(locked);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_target_is_the_one_gpui_makes() {
        assert_eq!(target("com.ks.code/ledger-key/ab"), "zed:url=com.ks.code/ledger-key/ab");
    }

    #[cfg(not(windows))]
    #[test]
    fn without_a_credential_manager_it_says_so() {
        assert!(System.read("a").unwrap_err().contains("Windows"));
    }

    /// Windows gives a session over SSH no Credential Manager (error 1312). Only there a test may leave out what needs
    /// it, and it says so past the test's own output, which is not shown when a test passes.
    #[cfg(windows)]
    fn no_store_over_ssh(store: &impl Store) -> bool {
        let none = std::env::var_os("SSH_CONNECTION").is_some() && store.read("com.ks.code.dev/nothing").is_err_and(|e| e.contains("(os error 1312)"));
        if none {
            use std::io::Write;
            let test = std::thread::current().name().unwrap_or_default().to_owned();
            let _ = writeln!(std::io::stderr(), "NOT RUN: {test}: no Credential Manager over SSH, start it in a window on the computer");
        }
        none
    }

    /// With a throw-away name: written, read and removed by the same code that the command uses.
    #[cfg(windows)]
    #[test]
    fn the_credential_manager_keeps_what_is_written() {
        if no_store_over_ssh(&System) {
            return;
        }
        let name = format!("{}/throw-away/{}", crate::settings::APP_ID, std::process::id());
        let secret = [7u8, 0, 255, 1, 2, 3];
        assert_eq!(System.read(&name).unwrap(), None);
        System.write(&name, APP_NAME, &secret).unwrap();
        assert_eq!(System.read(&name).unwrap().as_deref().map(Vec::as_slice), Some(&secret[..]));
        assert_eq!(windows::user_of(&name).as_deref(), Some(APP_NAME));
        assert!(System.write(&name, APP_NAME, &[0; 3000]).is_err());
        assert!(delete(&name));
        assert_eq!(System.read(&name).unwrap(), None);
    }
}
