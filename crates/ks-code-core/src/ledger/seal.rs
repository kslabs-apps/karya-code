//! The encryption of the ledger's records (`specs/encryption.md`): XChaCha20-Poly1305 with a random
//! nonce per record. Each record is bound to its ledger, its place and time, and to the record before
//! it, so none can be changed, moved, left out or put in without being noticed.

use std::fmt;

use chacha20poly1305::aead::{Aead, Generate, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use ks_code_connected_wire::Bytes32;
use zeroize::Zeroizing;

use super::{LedgerError, Result, Seq};

const NONCE: usize = 24;
const TAG: usize = 16;

/// The key of one ledger. Its id stands in the ledger, the secret only in the system's key store.
#[derive(Clone)]
pub struct Key {
    id: String,
    secret: Zeroizing<[u8; 32]>,
}

impl Key {
    /// A new random key with a new random id.
    pub fn generate() -> Result<Key> {
        let id: [u8; 16] = random()?;
        Ok(Key { id: id.iter().map(|b| format!("{b:02x}")).collect(), secret: Zeroizing::new(random()?) })
    }

    /// A key as the key store keeps it; none when the secret has not the length of a key.
    pub fn new(id: &str, secret: &[u8]) -> Option<Key> {
        Some(Key { id: id.into(), secret: Zeroizing::new(secret.try_into().ok()?) })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// For the key store only.
    pub fn secret(&self) -> &[u8; 32] {
        &self.secret
    }
}

/// Never the secret, also not in a message of a failed test.
impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Key({})", self.id)
    }
}

/// A record of the ledger that only its own key opens: so a key is tried without opening the ledger.
#[derive(Debug, Clone)]
pub struct Proof {
    pub(super) key: String,
    pub(super) ledger: [u8; 16],
    pub(super) head: Vec<u8>,
}

impl Proof {
    /// The id of the key that the ledger names.
    pub fn key_id(&self) -> &str {
        &self.key
    }

    pub fn fits(&self, key: &Key) -> bool {
        self.key == key.id() && Seal::new(key, self.ledger).open_head(&self.head).is_some()
    }
}

/// Random bytes from the system's own generator.
pub(super) fn random<const N: usize>() -> Result<[u8; N]> {
    <[u8; N]>::try_generate().map_err(|e| LedgerError::NoRandom(e.to_string()))
}

/// The last event of the ledger: the next one is bound to it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct End {
    pub seq: Seq,
    tag: [u8; TAG],
}

impl End {
    /// The end behind a record as it lies in the file. Whether the record is whole shows only when it, or the one
    /// after it, is opened.
    pub(super) fn of(seq: Seq, record: &[u8]) -> Option<End> {
        Some(End { seq, tag: *record.last_chunk()? })
    }
}

/// What is readable beside an encrypted event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Place {
    pub seq: Seq,
    pub at_ms: i64,
    pub version: i64,
}

/// The key of an open ledger together with the ledger's id.
pub(super) struct Seal {
    cipher: XChaCha20Poly1305,
    ledger: [u8; 16],
}

impl Seal {
    pub fn new(key: &Key, ledger: [u8; 16]) -> Seal {
        Seal { cipher: XChaCha20Poly1305::new(key.secret().into()), ledger }
    }

    pub(super) fn ledger_id(&self) -> [u8; 16] {
        self.ledger
    }

    fn close(&self, text: &[u8], bound: &[u8]) -> Result<Vec<u8>> {
        let nonce: [u8; NONCE] = random()?;
        let sealed = self.cipher.encrypt(&XNonce::from(nonce), Payload { msg: text, aad: bound });
        // Only a text of many gigabytes is too long for the cipher.
        let sealed = sealed.map_err(|_| LedgerError::Refused("the text is too long"))?;
        Ok([&nonce[..], &sealed].concat())
    }

    fn open(&self, record: &[u8], bound: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        let (nonce, sealed) = record.split_first_chunk::<NONCE>()?;
        self.cipher.decrypt(&XNonce::from(*nonce), Payload { msg: sealed, aad: bound }).ok().map(Zeroizing::new)
    }

    fn event_bound(&self, place: &Place, before: &End) -> Vec<u8> {
        let numbers = [place.seq, place.at_ms, place.version, before.seq].map(i64::to_le_bytes);
        [b"ks-code event 2\0", &self.ledger[..], numbers.as_flattened(), &before.tag].concat()
    }

    fn head_bound(&self) -> Vec<u8> {
        [b"ks-code head 2\0", &self.ledger[..]].concat()
    }

    /// The record of an event that comes after `before`, and the new end.
    pub fn close_event(&self, place: &Place, before: &End, payload: &str) -> Result<(Vec<u8>, End)> {
        let record = self.close(payload.as_bytes(), &self.event_bound(place, before))?;
        let end = End { seq: place.seq, tag: *record.last_chunk().expect("a record ends with its tag") };
        Ok((record, end))
    }

    /// The payload of an event, if it is exactly the one that was written there.
    pub fn open_event(&self, place: &Place, before: &End, record: &[u8]) -> Result<(Zeroizing<String>, End)> {
        let bad = |reason: &str| LedgerError::BadEvent { seq: place.seq, reason: reason.into() };
        let text = self.open(record, &self.event_bound(place, before)).ok_or_else(|| bad("it was changed, moved or damaged, or one before it is missing"))?;
        let text = std::str::from_utf8(&text).map(|t| Zeroizing::new(t.to_owned())).map_err(|_| bad("it is no text"))?;
        Ok((text, End { seq: place.seq, tag: *record.last_chunk().ok_or_else(|| bad("it is too short"))? }))
    }

    /// Bound to this ledger, the model and its address. The length keeps the two apart.
    fn secret_bound(&self, model: &str, address: &str) -> Vec<u8> {
        [b"ks-code model key 1\0", &self.ledger[..], &(model.len() as u64).to_le_bytes(), model.as_bytes(), address.as_bytes()].concat()
    }

    pub fn close_secret(&self, model: &str, address: &str, secret: &str) -> Result<Vec<u8>> {
        self.close(secret.as_bytes(), &self.secret_bound(model, address))
    }

    pub fn open_secret(&self, model: &str, address: &str, record: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        self.open(record, &self.secret_bound(model, address))
    }

    fn leases_bound(&self) -> Vec<u8> {
        [b"ks-code leases 1\0", &self.ledger[..]].concat()
    }

    /// Who may write in the threads that were passed on.
    pub fn close_leases(&self, text: &[u8]) -> Result<Vec<u8>> {
        self.close(text, &self.leases_bound())
    }

    pub fn open_leases(&self, record: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        self.open(record, &self.leases_bound())
    }

    /// Bound to this ledger and to the computer whose threads are in the replica.
    fn replica_bound(&self, computer: &Bytes32) -> Vec<u8> {
        [b"ks-code replica key 1\0", &self.ledger[..], &computer.0].concat()
    }

    pub fn close_replica_key(&self, computer: &Bytes32, key: &Key) -> Result<Vec<u8>> {
        let text = Zeroizing::new([&key.secret()[..], key.id().as_bytes()].concat());
        self.close(&text, &self.replica_bound(computer))
    }

    pub fn open_replica_key(&self, computer: &Bytes32, record: &[u8]) -> Option<Key> {
        let text = self.open(record, &self.replica_bound(computer))?;
        let (secret, id) = text.split_at_checked(32)?;
        Key::new(std::str::from_utf8(id).ok()?, secret)
    }

    /// The dictionary of dictation, bound to this ledger and to being that.
    fn words_bound(&self) -> Vec<u8> {
        [b"ks-code voice words 1\0", &self.ledger[..]].concat()
    }

    pub fn close_words(&self, words: &[u8]) -> Result<Vec<u8>> {
        self.close(words, &self.words_bound())
    }

    pub fn open_words(&self, record: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        self.open(record, &self.words_bound())
    }

    /// The paired computers of Connected Computers and this computer's private key for them, bound to this
    /// ledger and to being that.
    fn computers_bound(&self) -> Vec<u8> {
        [b"ks-code connected computers 1\0", &self.ledger[..]].concat()
    }

    pub fn close_computers(&self, text: &[u8]) -> Result<Vec<u8>> {
        self.close(text, &self.computers_bound())
    }

    pub fn open_computers(&self, record: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        self.open(record, &self.computers_bound())
    }

    /// Known addresses of paired computers (`connected/addresses`), bound to this ledger and to being that.
    fn connected_addresses_bound(&self) -> Vec<u8> {
        [b"ks-code connected addresses 1\0", &self.ledger[..]].concat()
    }

    pub fn close_connected_addresses(&self, text: &[u8]) -> Result<Vec<u8>> {
        self.close(text, &self.connected_addresses_bound())
    }

    pub fn open_connected_addresses(&self, record: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        self.open(record, &self.connected_addresses_bound())
    }

    /// A user-written problem report note in the local journal, bound to this ledger and to being that.
    fn note_bound(&self) -> Vec<u8> {
        [b"ks-code journal note 1\0", &self.ledger[..]].concat()
    }

    pub fn close_note(&self, note: &[u8]) -> Result<Vec<u8>> {
        self.close(note, &self.note_bound())
    }

    pub fn open_note(&self, record: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        self.open(record, &self.note_bound())
    }

    /// The per-thread helper task list, bound to this ledger and thread id.
    fn helpers_bound(&self, thread: &str) -> Vec<u8> {
        [b"ks-code helpers 1\0", &self.ledger[..], thread.as_bytes()].concat()
    }

    pub fn close_helpers(&self, thread: &str, text: &[u8]) -> Result<Vec<u8>> {
        self.close(text, &self.helpers_bound(thread))
    }

    pub fn open_helpers(&self, thread: &str, record: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        self.open(record, &self.helpers_bound(thread))
    }

    /// A compacted thread summary, bound to this ledger and its thread.
    fn compact_bound(&self, thread: &str) -> Vec<u8> {
        [b"ks-code compact 1\0", &self.ledger[..], thread.as_bytes()].concat()
    }

    pub fn close_compact(&self, thread: &str, text: &[u8]) -> Result<Vec<u8>> {
        self.close(text, &self.compact_bound(thread))
    }

    pub fn open_compact(&self, thread: &str, record: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        self.open(record, &self.compact_bound(thread))
    }

    /// Soft-deleted threads (5-day "Recently deleted"), bound to this ledger.
    fn deleted_bound(&self) -> Vec<u8> {
        [b"ks-code deleted 1\0", &self.ledger[..]].concat()
    }

    pub fn close_deleted(&self, text: &[u8]) -> Result<Vec<u8>> {
        self.close(text, &self.deleted_bound())
    }

    pub fn open_deleted(&self, record: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        self.open(record, &self.deleted_bound())
    }

    /// Project rules first-use consent (`<data>/rules-consent`), bound to this ledger.
    fn rules_bound(&self) -> Vec<u8> {
        [b"ks-code rules consent 1\0", &self.ledger[..]].concat()
    }

    pub fn close_rules(&self, text: &[u8]) -> Result<Vec<u8>> {
        self.close(text, &self.rules_bound())
    }

    pub fn open_rules(&self, record: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        self.open(record, &self.rules_bound())
    }

    /// Unified "Waiting for you" list (`<data>/attention.sealed`), bound to this ledger.
    fn attention_bound(&self) -> Vec<u8> {
        [b"ks-code attention 1\0", &self.ledger[..]].concat()
    }

    pub fn close_attention(&self, text: &[u8]) -> Result<Vec<u8>> {
        self.close(text, &self.attention_bound())
    }

    pub fn open_attention(&self, record: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        self.open(record, &self.attention_bound())
    }

    /// Queued messages written while an answer runs (`<data>/queued_messages.sealed`, Feature A).
    fn queue_bound(&self) -> Vec<u8> {
        [b"ks-code queue 1\0", &self.ledger[..]].concat()
    }

    pub fn close_queue(&self, text: &[u8]) -> Result<Vec<u8>> {
        self.close(text, &self.queue_bound())
    }

    pub fn open_queue(&self, record: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        self.open(record, &self.queue_bound())
    }

    /// Per-project context and area notes (`<data>/projects/<project_id>`), bound to this ledger and project id.
    fn project_bound(&self, project: &str) -> Vec<u8> {
        [b"ks-code project 1\0", &self.ledger[..], project.as_bytes()].concat()
    }

    pub fn close_project(&self, project: &str, text: &[u8]) -> Result<Vec<u8>> {
        self.close(text, &self.project_bound(project))
    }

    pub fn open_project(&self, project: &str, record: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        self.open(record, &self.project_bound(project))
    }

    /// Inter-agent mail files (`<data>/mail/`), bound to this ledger.
    fn mail_bound(&self) -> Vec<u8> {
        [b"ks-code mail 1\0", &self.ledger[..]].concat()
    }

    pub fn close_mail(&self, text: &[u8]) -> Result<Vec<u8>> {
        self.close(text, &self.mail_bound())
    }

    pub fn open_mail(&self, record: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        self.open(record, &self.mail_bound())
    }

    /// Ordered task chains (`<data>/chains/<project_id>`), bound to this ledger and project id.
    fn chain_bound(&self, project: &str) -> Vec<u8> {
        [b"ks-code chain 1\0", &self.ledger[..], project.as_bytes()].concat()
    }

    pub fn close_chain(&self, project: &str, text: &[u8]) -> Result<Vec<u8>> {
        self.close(text, &self.chain_bound(project))
    }

    pub fn open_chain(&self, project: &str, record: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        self.open(record, &self.chain_bound(project))
    }

    pub fn close_head(&self, end: &End) -> Result<Vec<u8>> {
        self.close(&[&end.seq.to_le_bytes()[..], &end.tag].concat(), &self.head_bound())
    }

    /// The end of the ledger as it was written down. None: the key is another one, or the head was changed.
    pub fn open_head(&self, record: &[u8]) -> Option<End> {
        let text = self.open(record, &self.head_bound())?;
        let (seq, tag) = text.split_first_chunk::<8>()?;
        Some(End { seq: Seq::from_le_bytes(*seq), tag: tag.try_into().ok()? })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_opens_only_in_its_place() {
        let key = Key::generate().unwrap();
        let seal = Seal::new(&key, [1; 16]);
        let (first, second) = (Place { seq: 1, at_ms: 10, version: 1 }, Place { seq: 2, at_ms: 20, version: 1 });
        let start = End::default();
        let (one, end) = seal.close_event(&first, &start, "पहला").unwrap();
        let (two, _) = seal.close_event(&second, &end, "दूसरा").unwrap();
        assert_eq!(seal.open_event(&first, &start, &one).map(|(t, e)| (t.to_string(), e)).unwrap(), ("पहला".into(), end));
        assert_eq!(seal.open_event(&second, &end, &two).unwrap().0.as_str(), "दूसरा");
        for place in [Place { seq: 3, ..second }, Place { at_ms: 21, ..second }, Place { version: 2, ..second }] {
            assert!(seal.open_event(&place, &end, &two).is_err(), "{place:?}");
        }
        assert!(seal.open_event(&second, &start, &two).is_err(), "without the one before it");
        assert!(Seal::new(&key, [2; 16]).open_event(&first, &start, &one).is_err(), "in another ledger");
        assert!(Seal::new(&Key::generate().unwrap(), [1; 16]).open_event(&first, &start, &one).is_err(), "with another key");
        for at in 0..two.len() {
            let mut changed = two.clone();
            changed[at] ^= 1;
            assert!(seal.open_event(&second, &end, &changed).is_err(), "byte {at}");
            assert!(seal.open_event(&second, &end, &two[..at]).is_err(), "cut to {at}");
        }
    }

    #[test]
    fn a_secret_opens_only_for_its_model_and_address() {
        let key = Key::generate().unwrap();
        let seal = Seal::new(&key, [1; 16]);
        let kept = seal.close_secret("own-1", "https://a.example", "sk-4711").unwrap();
        assert_eq!(**seal.open_secret("own-1", "https://a.example", &kept).unwrap(), *b"sk-4711");
        assert!(!kept.windows(4).any(|w| w == b"4711"));
        for (model, address) in [("own-1", "https://b.example"), ("own-2", "https://a.example"), ("own-1h", "ttps://a.example"), ("", "own-1https://a.example")] {
            assert!(seal.open_secret(model, address, &kept).is_none(), "{model} {address}");
        }
        assert!(Seal::new(&key, [2; 16]).open_secret("own-1", "https://a.example", &kept).is_none(), "in another ledger");
        assert!(Seal::new(&Key::generate().unwrap(), [1; 16]).open_secret("own-1", "https://a.example", &kept).is_none(), "with another key");
        assert!(seal.open_head(&kept).is_none(), "it is no record of the ledger");
        for at in 0..kept.len() {
            let mut changed = kept.clone();
            changed[at] ^= 1;
            assert!(seal.open_secret("own-1", "https://a.example", &changed).is_none() && seal.open_secret("own-1", "https://a.example", &kept[..at]).is_none(), "byte {at}");
        }
    }

    #[test]
    fn leases_and_the_keys_of_replicas_open_only_in_their_place() {
        let key = Key::generate().unwrap();
        let (seal, other) = (Seal::new(&key, [1; 16]), Seal::new(&key, [2; 16]));
        let (mac, pc) = (Bytes32([3; 32]), Bytes32([4; 32]));
        let replica = Key::generate().unwrap();
        let (leases, kept) = (seal.close_leases(b"{}").unwrap(), seal.close_replica_key(&mac, &replica).unwrap());
        assert_eq!(**seal.open_leases(&leases).unwrap(), *b"{}");
        let back = seal.open_replica_key(&mac, &kept).unwrap();
        assert_eq!((back.id(), back.secret()), (replica.id(), replica.secret()));
        assert!(other.open_leases(&leases).is_none() && other.open_replica_key(&mac, &kept).is_none(), "in another ledger");
        assert!(seal.open_replica_key(&pc, &kept).is_none(), "for another computer");
        assert!(seal.open_leases(&kept).is_none() && seal.open_head(&leases).is_none() && seal.open_replica_key(&mac, &leases).is_none(), "one for another");
        for at in 0..leases.len() {
            let mut changed = leases.clone();
            changed[at] ^= 1;
            assert!(seal.open_leases(&changed).is_none() && seal.open_leases(&leases[..at]).is_none(), "byte {at}");
        }
    }

    #[test]
    fn the_dictionary_is_nothing_else_and_nothing_else_is_the_dictionary() {
        let key = Key::generate().unwrap();
        let seal = Seal::new(&key, [1; 16]);
        let kept = seal.close_words(b"words").unwrap();
        assert_eq!(**seal.open_words(&kept).unwrap(), *b"words");
        assert!(seal.open_secret("", "", &kept).is_none() && seal.open_head(&kept).is_none());
        assert!(seal.open_words(&seal.close_secret("", "", "sk-4711").unwrap()).is_none());
        assert!(seal.open_words(&seal.close_head(&End::default()).unwrap()).is_none());
        assert!(Seal::new(&key, [2; 16]).open_words(&kept).is_none(), "in another ledger");
        assert!(Seal::new(&Key::generate().unwrap(), [1; 16]).open_words(&kept).is_none(), "with another key");
    }

    // issue: CD-143
    #[test]
    fn the_paired_computers_are_nothing_else_and_nothing_else_is_them() {
        let key = Key::generate().unwrap();
        let seal = Seal::new(&key, [1; 16]);
        let kept = seal.close_computers(b"computers").unwrap();
        assert_eq!(**seal.open_computers(&kept).unwrap(), *b"computers");
        assert!(seal.open_words(&kept).is_none() && seal.open_leases(&kept).is_none() && seal.open_secret("", "", &kept).is_none() && seal.open_head(&kept).is_none());
        assert!(seal.open_computers(&seal.close_words(b"computers").unwrap()).is_none() && seal.open_computers(&seal.close_leases(b"computers").unwrap()).is_none());
        assert!(Seal::new(&key, [2; 16]).open_computers(&kept).is_none(), "in another ledger");
        assert!(Seal::new(&Key::generate().unwrap(), [1; 16]).open_computers(&kept).is_none(), "with another key");
        for at in 0..kept.len() {
            let mut changed = kept.clone();
            changed[at] ^= 1;
            assert!(seal.open_computers(&changed).is_none() && seal.open_computers(&kept[..at]).is_none(), "byte {at}");
        }
    }

    #[test]
    fn helpers_open_only_for_their_thread_and_ledger() {
        let key = Key::generate().unwrap();
        let seal = Seal::new(&key, [1; 16]);
        let kept = seal.close_helpers("thread-a", b"helpers").unwrap();
        assert_eq!(**seal.open_helpers("thread-a", &kept).unwrap(), *b"helpers");
        assert!(seal.open_helpers("thread-b", &kept).is_none(), "in another thread");
        assert!(seal.open_computers(&kept).is_none() && seal.open_words(&kept).is_none() && seal.open_leases(&kept).is_none() && seal.open_head(&kept).is_none());
        assert!(seal.open_helpers("thread-a", &seal.close_computers(b"helpers").unwrap()).is_none());
        assert!(Seal::new(&key, [2; 16]).open_helpers("thread-a", &kept).is_none(), "in another ledger");
        assert!(Seal::new(&Key::generate().unwrap(), [1; 16]).open_helpers("thread-a", &kept).is_none(), "with another key");
        for at in 0..kept.len() {
            let mut changed = kept.clone();
            changed[at] ^= 1;
            assert!(seal.open_helpers("thread-a", &changed).is_none() && seal.open_helpers("thread-a", &kept[..at]).is_none(), "byte {at}");
        }
    }

    #[test]
    fn project_opens_only_for_its_project_and_ledger() {
        let key = Key::generate().unwrap();
        let seal = Seal::new(&key, [1; 16]);
        let kept = seal.close_project("proj-a", b"project").unwrap();
        assert_eq!(**seal.open_project("proj-a", &kept).unwrap(), *b"project");
        assert!(seal.open_project("proj-b", &kept).is_none(), "in another project");
        assert!(seal.open_helpers("proj-a", &kept).is_none() && seal.open_attention(&kept).is_none() && seal.open_head(&kept).is_none());
        assert!(seal.open_project("proj-a", &seal.close_helpers("proj-a", b"project").unwrap()).is_none());
        assert!(Seal::new(&key, [2; 16]).open_project("proj-a", &kept).is_none(), "in another ledger");
        assert!(Seal::new(&Key::generate().unwrap(), [1; 16]).open_project("proj-a", &kept).is_none(), "with another key");
        for at in 0..kept.len() {
            let mut changed = kept.clone();
            changed[at] ^= 1;
            assert!(seal.open_project("proj-a", &changed).is_none() && seal.open_project("proj-a", &kept[..at]).is_none(), "byte {at}");
        }
    }

    #[test]
    fn chain_opens_only_for_its_project_and_ledger() {
        let key = Key::generate().unwrap();
        let seal = Seal::new(&key, [1; 16]);
        let kept = seal.close_chain("proj-a", b"chain").unwrap();
        assert_eq!(**seal.open_chain("proj-a", &kept).unwrap(), *b"chain");
        assert!(seal.open_chain("proj-b", &kept).is_none(), "in another project");
        assert!(seal.open_project("proj-a", &kept).is_none() && seal.open_helpers("proj-a", &kept).is_none() && seal.open_head(&kept).is_none());
        assert!(seal.open_chain("proj-a", &seal.close_project("proj-a", b"chain").unwrap()).is_none());
        assert!(Seal::new(&key, [2; 16]).open_chain("proj-a", &kept).is_none(), "in another ledger");
        assert!(Seal::new(&Key::generate().unwrap(), [1; 16]).open_chain("proj-a", &kept).is_none(), "with another key");
        for at in 0..kept.len() {
            let mut changed = kept.clone();
            changed[at] ^= 1;
            assert!(seal.open_chain("proj-a", &changed).is_none() && seal.open_chain("proj-a", &kept[..at]).is_none(), "byte {at}");
        }
    }

    #[test]
    fn rules_consent_opens_only_in_its_own_ledger() {
        let key = Key::generate().unwrap();
        let seal = Seal::new(&key, [1; 16]);
        let kept = seal.close_rules(b"rules").unwrap();
        assert_eq!(**seal.open_rules(&kept).unwrap(), *b"rules");
        assert!(seal.open_deleted(&kept).is_none() && seal.open_computers(&kept).is_none() && seal.open_words(&kept).is_none() && seal.open_head(&kept).is_none());
        assert!(seal.open_rules(&seal.close_deleted(b"rules").unwrap()).is_none());
        assert!(Seal::new(&key, [2; 16]).open_rules(&kept).is_none(), "in another ledger");
        assert!(Seal::new(&Key::generate().unwrap(), [1; 16]).open_rules(&kept).is_none(), "with another key");
        for at in 0..kept.len() {
            let mut changed = kept.clone();
            changed[at] ^= 1;
            assert!(seal.open_rules(&changed).is_none() && seal.open_rules(&kept[..at]).is_none(), "byte {at}");
        }
    }

    #[test]
    fn mail_opens_only_in_its_own_ledger() {
        let key = Key::generate().unwrap();
        let seal = Seal::new(&key, [1; 16]);
        let kept = seal.close_mail(b"mail").unwrap();
        assert_eq!(**seal.open_mail(&kept).unwrap(), *b"mail");
        assert!(seal.open_attention(&kept).is_none() && seal.open_rules(&kept).is_none() && seal.open_words(&kept).is_none() && seal.open_head(&kept).is_none());
        assert!(seal.open_mail(&seal.close_attention(b"mail").unwrap()).is_none());
        assert!(Seal::new(&key, [2; 16]).open_mail(&kept).is_none(), "in another ledger");
        assert!(Seal::new(&Key::generate().unwrap(), [1; 16]).open_mail(&kept).is_none(), "with another key");
        for at in 0..kept.len() {
            let mut changed = kept.clone();
            changed[at] ^= 1;
            assert!(seal.open_mail(&changed).is_none() && seal.open_mail(&kept[..at]).is_none(), "byte {at}");
        }
    }

    #[test]
    fn the_same_text_never_looks_the_same() {
        let seal = Seal::new(&Key::generate().unwrap(), [0; 16]);
        let place = Place { seq: 1, at_ms: 0, version: 1 };
        let records: std::collections::HashSet<Vec<u8>> = (0..1000).map(|_| seal.close_event(&place, &End::default(), "x").unwrap().0[..NONCE].to_vec()).collect();
        assert_eq!(records.len(), 1000);
    }

    #[test]
    fn a_key_never_shows_its_secret_and_has_one_length() {
        let key = Key::new("id", &[0xAB; 32]).unwrap();
        assert_eq!(format!("{key:?}"), "Key(id)");
        assert!(Key::new("id", &[0; 31]).is_none() && Key::new("id", &[]).is_none());
        assert_ne!(Key::generate().unwrap().secret(), Key::generate().unwrap().secret());
    }
}
