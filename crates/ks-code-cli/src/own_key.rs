//! macOS asks the person before a program reads a Keychain entry that another build made, also another version of
//! this app. So every version makes the entry of the ledger's key its own (`specs/encryption.md`, "Without a
//! question"). Here is what is done in which order, for any place that keeps entries; the Keychain itself is in
//! `keychain.rs`.
//!
//! **The order that must never change:** the usual entry is removed only after the second one was read back and holds
//! the key that has opened the ledger.

use ks_code_core::ledger::{Key, Proof};
use zeroize::Zeroizing;

use crate::keys::{NoKey, name, refused};

/// Why an entry could not be read, written or removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The system would have to ask the person first.
    Asks,
    /// The person said no.
    Denied,
    Other(String),
}

/// A place that keeps entries by name, each with a note that can be read without a question.
pub trait Entries {
    /// The note of an entry, empty when it has none; `None` when there is no entry.
    fn note(&self, name: &str) -> Result<Option<String>, Failure>;
    /// `ask`: whether the system may ask the person. If not, that is [`Failure::Asks`].
    fn read(&self, name: &str, ask: bool) -> Result<Option<Zeroizing<Vec<u8>>>, Failure>;
    /// False: an entry of this name is there already, and stays as it is.
    fn add(&self, name: &str, note: &str, secret: &[u8]) -> Result<bool, Failure>;
    fn remove(&self, name: &str) -> Result<(), Failure>;
    /// The names of all entries that begin so.
    fn names(&self, start: &str) -> Result<Vec<String>, Failure>;
}

/// A key and the name of the entry it was read from.
#[derive(Debug)]
pub struct Held {
    key: Key,
    from: String,
}

impl From<Key> for Held {
    fn from(key: Key) -> Held {
        Held { from: name(key.id()), key }
    }
}

impl std::ops::Deref for Held {
    type Target = Key;

    fn deref(&self) -> &Key {
        &self.key
    }
}

#[derive(Debug)]
pub enum Found {
    Key(Held),
    /// These entries are there, but the system asks the person first.
    Asks(Vec<String>),
}

fn next_names(id: &str) -> String {
    format!("{}/next-", name(id))
}

/// The second entry, named after the build it is for (its `cdhash`).
pub fn next_name(id: &str, build: &str) -> String {
    format!("{}{}", next_names(id), build.get(..12).unwrap_or("unsigned"))
}

/// Whether a name is one of this app variant's entries for the key of a ledger. Nothing else is ever touched.
pub fn is_ours(entry: &str) -> bool {
    let hex = |text: &str, length| text.len() == length && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    let Some(rest) = entry.strip_prefix(&name("")) else { return false };
    match rest.split_once('/') {
        None => hex(rest, 32),
        Some((id, next)) => hex(id, 32) && next.strip_prefix("next-").is_some_and(|build| hex(build, 12)),
    }
}

/// Whether an entry can be read without a question and holds this key.
fn holds(store: &dyn Entries, name: &str, key: &Key) -> Result<bool, Failure> {
    Ok(store.read(name, false)?.is_some_and(|secret| secret[..] == key.secret()[..]))
}

/// Looks for the key of a ledger without any question: in the entry that this build made, else in the usual one, else
/// in one that another build left. What does not open the ledger is passed over.
pub fn find(store: &dyn Entries, proof: &Proof, build: &str) -> Result<Found, NoKey> {
    let id = proof.key_id();
    let (usual, next) = (name(id), next_name(id, build));
    let (mut asks, mut wrong, mut trouble) = (Vec::new(), None, None);
    let mut look = |entry: &str| match store.read(entry, false) {
        Ok(Some(secret)) => match Key::new(id, &secret).map(|key| Held { key, from: entry.into() }) {
            Some(held) if proof.fits(&held) => Some(held),
            other => {
                wrong = wrong.take().or(other);
                None
            }
        },
        Ok(None) => None,
        Err(Failure::Other(reason)) => {
            trouble.get_or_insert(reason);
            None
        }
        Err(_) => {
            if !asks.iter().any(|a| a == entry) {
                asks.push(entry.to_owned());
            }
            None
        }
    };
    for (entry, only_own) in [(&usual, true), (&next, true), (&usual, false)] {
        let looked_at = !only_own || (!build.is_empty() && matches!(store.note(entry), Ok(Some(note)) if note == build));
        if let Some(held) = looked_at.then(|| look(entry)).flatten() {
            return Ok(Found::Key(held));
        }
    }
    let others = store.names(&next_names(id));
    for entry in others.iter().flatten() {
        if let Some(held) = look(entry) {
            return Ok(Found::Key(held));
        }
    }
    if let Err(e) = others {
        trouble.get_or_insert(format!("{e:?}"));
    }
    match (asks.is_empty(), wrong, trouble) {
        (false, ..) => Ok(Found::Asks(asks)),
        // The ledger says that it is the wrong one.
        (_, Some(held), _) => Ok(Found::Key(held)),
        (_, _, Some(reason)) => Err(NoKey::Refused(reason)),
        _ => Err(NoKey::Missing),
    }
}

/// Reads one of these entries; the system may ask the person. Blocks until they have answered. After a no they are
/// not asked about another one.
pub fn ask(store: &dyn Entries, proof: &Proof, entries: &[String]) -> Result<Held, NoKey> {
    let mut wrong = None;
    for entry in entries {
        match store.read(entry, true) {
            Ok(Some(secret)) => match Key::new(proof.key_id(), &secret).map(|key| Held { key, from: entry.clone() }) {
                Some(held) if proof.fits(&held) => return Ok(held),
                other => wrong = wrong.or(other),
            },
            Ok(None) => {}
            Err(Failure::Other(reason)) => return Err(NoKey::Refused(reason)),
            Err(_) => return Err(NoKey::Denied),
        }
    }
    wrong.ok_or(NoKey::Missing)
}

/// A key for a new ledger, kept and read back before anything is encrypted with it.
pub fn new_key(store: &dyn Entries, build: &str) -> Result<Held, NoKey> {
    let key = Key::generate().map_err(refused)?;
    let entry = name(key.id());
    let kept = store.add(&entry, build, key.secret()).and_then(|new| Ok(new && holds(store, &entry, &key)?));
    match kept {
        Ok(true) => Ok(key.into()),
        Ok(false) => Err(refused("the key store did not keep the new key")),
        Err(e) => Err(refused(format!("{e:?}"))),
    }
}

/// Makes the entry of a key that **has opened this ledger** this build's own, so that the next start asks nothing.
/// Any error ends it at once: what is there stays, and the next start goes on. `owner`: this app
/// has the lock of that ledger. `waits`: an update has begun or is not confirmed yet, or the previous app is still
/// there; then the usual entry stays as it is, for the way back, and so does the entry of the version that waits. An
/// update can begin while this runs, so it is asked again directly before anything goes.
pub fn make_own(store: &dyn Entries, owner: bool, held: &Held, build: &str, waits: &dyn Fn() -> bool) -> Result<(), Failure> {
    // Of several running copies only the one that has the ledger's lock changes entries.
    if build.is_empty() || !owner {
        return Ok(());
    }
    let (usual, next) = (name(held.id()), next_name(held.id(), build));
    let ours = store.note(&usual)?.is_some_and(|note| note == build);
    let mut there = store.note(&next)?.is_some();
    if there {
        let good = match holds(store, &next, held) {
            // The key lies in the entry it was read from, so one that nobody can read is worth nothing.
            Err(Failure::Asks) if held.from != next => false,
            other => other?,
        };
        if !good {
            store.remove(&next)?;
            there = false;
        }
    }
    if ours && holds(store, &usual, held)? {
        return remove_next(store, held.id(), waits);
    }
    // 1. The second entry, read back.
    if !there {
        store.add(&next, build, held.secret())?;
    }
    if !holds(store, &next, held)? {
        return Err(Failure::Other("the second entry was not kept".into()));
    }
    // 2. Only now the usual one goes, and comes again as this build's own.
    let there = store.note(&usual)?.is_some();
    if waits() {
        return Ok(());
    }
    if there {
        store.remove(&usual)?;
    }
    if !store.add(&usual, build, held.secret())? || !holds(store, &usual, held)? {
        return Err(Failure::Other("the usual entry was not kept".into()));
    }
    // 3. The second one is not needed any more, nor what updates that were stopped or taken back left.
    remove_next(store, held.id(), waits)
}

/// An update says that it has begun before its version makes an entry. So if such an entry is in the list, `waits` is
/// true afterwards.
fn remove_next(store: &dyn Entries, id: &str, waits: &dyn Fn() -> bool) -> Result<(), Failure> {
    for entry in store.names(&next_names(id))? {
        if waits() {
            return Ok(());
        }
        store.remove(&entry)?;
    }
    Ok(())
}

/// What the old version writes to the new one: the id of the key, a line end, and the key.
pub const MESSAGE: usize = 32 + 1 + 32;

pub fn message(key: &Key) -> Option<Zeroizing<[u8; MESSAGE]>> {
    let id: &[u8; 32] = key.id().as_bytes().try_into().ok()?;
    let mut message = Zeroizing::new([b'\n'; MESSAGE]);
    message[..32].copy_from_slice(id);
    message[33..].copy_from_slice(key.secret());
    Some(message)
}

/// The new version keeps a key that the old one hands over, in the entry of its own build and nowhere else. An entry
/// that is there already is fine if it holds the same key.
pub fn take(store: &dyn Entries, message: &[u8], build: &str) -> bool {
    let Some((id, secret)) = message.split_at_checked(32) else { return false };
    let (Ok(id), Some((b'\n', secret))) = (std::str::from_utf8(id), secret.split_first()) else { return false };
    let next = next_name(id, build);
    if !is_ours(&next) {
        return false;
    }
    let Some(key) = Key::new(id, secret) else { return false };
    store.add(&next, build, key.secret()).is_ok() && holds(store, &next, &key) == Ok(true)
}

#[cfg(test)]
#[path = "own_key_tests.rs"]
mod tests;
