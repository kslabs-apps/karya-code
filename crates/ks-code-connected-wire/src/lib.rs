//! What is said in Connected Computers (`specs/connected-computers.md`): between two computers
//! ([`Message`]), and between the app and its network program `karya-connected` ([`ToProgram`],
//! [`FromProgram`]; one JSON text a line). Only the words and their limits: no network and no cryptography,
//! since the app has this crate too.
//!
//! Everything that comes from the other computer is checked while it is read: an unknown word, field or a
//! value that cannot be is an error, never a guess.
#![forbid(unsafe_code)]

use std::fmt;
use std::marker::PhantomData;

use serde::de::value::{MapAccessDeserializer, StrDeserializer};
use serde::de::{Error, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use zeroize::Zeroize;

/// Two computers with another number do not talk; both say which one needs an update.
pub const PROTOCOL: u32 = 1;
/// The most that one [`Message`] may take as JSON. An event that does not fit stops its thread, and the app
/// says so; nothing is cut.
pub const LARGEST_MESSAGE: usize = 8 << 20;
/// What a sender aims at when it puts events together into one message.
pub const USUAL_MESSAGE: usize = 1 << 20;
/// Events in one message.
pub const MOST_EVENTS: usize = 1000;
/// Projects or threads in one message.
pub const MOST_ENTRIES: usize = 5000;
/// How many bytes may wait to be sent to one computer. The app counts with [`FromProgram::Sent`]; the program
/// ends the connection when there is more.
pub const MOST_WAITING: usize = 16 << 20;
/// How much one computer keeps of another's threads: the payloads of all events, and [`EVENT_COSTS`] for each.
/// What goes beyond is not added, and the app says so; the sender need not count.
pub const MOST_KEPT: usize = 256 << 20;
pub const EVENT_COSTS: usize = 200;
pub const MOST_COMPUTERS: usize = 8;
/// Signs (`char`s) of a computer's or project's name and of a title.
pub const LONGEST_NAME: usize = 400;
/// Entries of the dictionary of dictation in one [`Message::Words`], words and those taken out together. The
/// dictionary keeps at most 500 of each.
pub const MOST_WORDS: usize = 1000;
/// Signs of one entry of the dictionary. It keeps at most 40.
pub const LONGEST_WORD: usize = 100;

/// Why a value was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Invalid(pub &'static str);

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Invalid {}

/// The id of a project, thread or turn, as the ledger makes them: 1 to 64 of `0-9 a-z -`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Id(String);

impl Id {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Id {
    type Error = Invalid;

    fn try_from(id: String) -> Result<Id, Invalid> {
        let fits = (1..=64).contains(&id.len()) && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'z' | b'-'));
        if fits { Ok(Id(id)) } else { Err(Invalid("no id")) }
    }
}

impl From<Id> for String {
    fn from(id: Id) -> String {
        id.0
    }
}

/// 32 bytes, written as 64 small hex digits: a public key, or a SHA-256.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Bytes32(pub [u8; 32]);

impl fmt::Display for Bytes32 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex(&self.0))
    }
}

impl fmt::Debug for Bytes32 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl TryFrom<String> for Bytes32 {
    type Error = Invalid;

    fn try_from(text: String) -> Result<Bytes32, Invalid> {
        unhex(&text).and_then(|b| b.try_into().ok()).map(Bytes32).ok_or(Invalid("not 64 hex digits"))
    }
}

impl From<Bytes32> for String {
    fn from(bytes: Bytes32) -> String {
        hex(&bytes.0)
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Only small digits, so that a value has one way to be written.
pub fn unhex(text: &str) -> Option<Vec<u8>> {
    let digit = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    };
    let (pairs, rest) = text.as_bytes().as_chunks::<2>();
    rest.is_empty().then(|| pairs.iter().map(|[a, b]| Some(digit(*a)? << 4 | digit(*b)?)).collect())?
}

/// A private key, a token or a PIN. It is wiped when it is let go of and never shows itself in a message.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(text: String) -> Secret {
        Secret(text)
    }

    pub fn reveal(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(…)")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

// ---- Between two computers ----

/// How far a thread is known: the number of its events and the hash over them.
///
/// The hash of no event is 32 zero bytes. Each event goes on from the one before it:
/// `SHA-256("karya thread 1\0" ‖ hash before ‖ at_ms ‖ version ‖ length of payload ‖ payload)`, the three
/// numbers as 8 bytes, the lowest first. `payload` is exactly the text of [`ThreadEvent::payload`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mark {
    pub count: u64,
    pub hash: Bytes32,
}

impl Mark {
    pub const START: Mark = Mark { count: 0, hash: Bytes32([0; 32]) };
}

/// The last entry that a branch shares with the thread it was made from.
///
/// For a branch of a branch `thread` is the one that this event was written in, which may be further back than
/// the one it was branched from. That one is not said here on purpose: the branch's first event names it as
/// `from`, and the hash covers it. Nobody needs it earlier, since a branch is offered only together with every
/// thread it comes from, and after them; said twice, the two could differ.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Origin {
    pub thread: Id,
    /// The number of that event in `thread`, from 1.
    pub at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    pub id: Id,
    pub name: String,
}

/// One thread that the sender shares, as it is now. One that is not in an [`Message::Offer`] any more is
/// shared no longer: its copy goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Offered {
    pub thread: Id,
    pub project: Id,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Origin>,
    pub end: Mark,
    pub lease: Lease,
}

/// Who may write in a thread. `number` grows by 1 each time it is passed on; a smaller one is old.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lease {
    pub number: u64,
    /// The computer that has it, by its public key.
    pub holder: Bytes32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThreadEvent {
    pub at_ms: i64,
    /// `EVENT_VERSION` of the ledger it comes from.
    pub version: i64,
    /// The event as the JSON text that the ledger writes for it, sign for sign: no spaces, the fields in their
    /// order, `event` first, nothing said that is the default. Another text is refused, since the hash is of it.
    ///
    /// Three things are not as in the ledger:
    ///
    /// - The first event of a thread names no project: `{"event":"thread-started","thread":…,"title":…}`, and
    ///   `"model"` when there is one. [`Offered::project`] says it.
    /// - That of a branch has `origin` in the place of `at`, which is a `seq` and means nothing elsewhere:
    ///   `{"event":"thread-branched","thread":…,"from":…,"origin":{"thread":…,"at":…},"title":…}`. It has to be
    ///   the one in [`Offered::origin`].
    /// - A title has at most [`LONGEST_NAME`] signs. The sender cuts a longer one, also for the hash, so both
    ///   have the same; the receiver refuses it.
    ///
    /// The first event is one of these two, and no other is. Events of a project (added, renamed, a provider
    /// agreed) are never sent.
    pub payload: String,
}

/// One entry of the dictionary of dictation: what the engine wrote (empty for a word that the person added) and
/// what it should be. `stamp` orders the changes of an entry on all computers: the newest change of it counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WordEntry {
    pub heard: String,
    pub word: String,
    pub times: u32,
    pub stamp: u64,
}

/// An entry that the person took out, or that a newer correction replaced, so that a computer that still has it
/// takes it out too and never brings it back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WordGone {
    pub heard: String,
    pub word: String,
    pub stamp: u64,
}

/// Why a thread was not given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Refusal {
    /// It is not shared, or not there.
    Unknown,
    /// The one that was asked does not hold it.
    NotHolder,
    /// An answer runs; it has to be stopped first.
    Running,
    /// What the other one knows of the thread is not the beginning of this one.
    Different,
    /// Not now, and not because of this thread: another app there is writing. Later it may work.
    Busy,
}

/// A remote command with a receipt number (C9, page 75). Only `Stop` exists today; future remote commands
/// share the same durable receipt book.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Command {
    /// Stops `turn` in `thread`, so a late request never stops a later answer.
    Stop { thread: Id, turn: Id },
}

/// Result recorded for a [`Command`] in the receipt book.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    Done,
    NotFound,
    Running,
    /// Started before a crash or lost connection, with no recorded outcome. Never re-run automatically.
    Unknown,
}

/// What two apps say to each other over a connection whose both ends are known. The program carries it and
/// looks only at its form and size. In JSON `say` comes first: so the rest is read as what it has to be, and
/// nothing is kept that a large message has in it and may not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "say", rename_all = "kebab-case")]
pub enum Message {
    /// Everything that is shared: sent after connecting and whenever something of it changes except the
    /// number of events. When it does not fit into one message, `more` is set on all but the last part.
    Offer { projects: Vec<Project>, threads: Vec<Offered>, more: bool },
    /// Asks for the events after `known`, and for all later ones as they come.
    Want { thread: Id, known: Mark },
    /// The events after `after`; `end` is the mark behind the last of them.
    Events { thread: Id, after: Mark, events: Vec<ThreadEvent>, end: Mark },
    /// `known` is not the beginning of this thread: the copy has to be made anew from [`Mark::START`].
    Restart { thread: Id },
    /// The text of the running answer that no event has yet: `text` stands at the byte `from`.
    /// Another `turn`, or `from` = 0, begins anew.
    Live { thread: Id, turn: Id, from: u64, text: String },
    /// No answer runs in the thread any more.
    Quiet { thread: Id },
    /// Asks the holder to stop the running answer (kept for 1.8.0 peers without `commands`).
    Stop { thread: Id },
    /// Runs a numbered remote command once (only sent when the peer advertised `commands`).
    Do { number: u64, what: Command },
    /// Asks how an earlier numbered command ended after a reconnect. Never runs it again.
    How { number: u64 },
    /// Answer for a numbered command from the durable receipt book.
    Done { number: u64, how: Outcome },
    /// "Continue here". `known` is what the asker has; `number` is the lease it saw. Without an answer it is
    /// asked again after a while, on the same connection too.
    Ask { thread: Id, number: u64, known: Mark },
    /// The answer, after the giver has written it down: from now on it does not write in the thread. Asked
    /// again for the same `lease.number - 1`, it says the same again.
    Given { thread: Id, lease: Lease, end: Mark },
    /// The asker has written down that it holds the thread.
    Taken { thread: Id, number: u64 },
    Refused { thread: Id, why: Refusal },
    /// The whole dictionary of dictation, as it is now: sent after connecting and whenever it changes. The
    /// receiver merges it into its own and keeps that encrypted with its own key.
    Words { entries: Vec<WordEntry>, gone: Vec<WordGone> },
}

/// The first field of a [`Message`] and what stands there.
#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum First {
    Say,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Word {
    Offer,
    Want,
    Events,
    Restart,
    Live,
    Quiet,
    Stop,
    Do,
    How,
    Done,
    Ask,
    Given,
    Taken,
    Refused,
    Words,
}

/// One of the words that a `T` can be, written as a text. `serde_json` alone also takes `{"word":null}`.
pub fn word<'de, T: Deserialize<'de>, D: Deserializer<'de>>(from: D) -> Result<T, D::Error> {
    struct Text<T>(PhantomData<T>);
    impl<'de, T: Deserialize<'de>> Visitor<'de> for Text<T> {
        type Value = T;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a word")
        }

        fn visit_str<E: Error>(self, text: &str) -> Result<T, E> {
            T::deserialize(StrDeserializer::new(text))
        }
    }
    from.deserialize_str(Text(PhantomData))
}

/// The word after `say`.
#[derive(Deserialize)]
#[serde(transparent)]
struct Said(#[serde(deserialize_with = "word")] Word);

/// Reads no more entries than there may be.
fn at_most<'de, const MOST: usize, T: Deserialize<'de>, D: Deserializer<'de>>(list: D) -> Result<Vec<T>, D::Error> {
    struct List<const MOST: usize, T>(Vec<T>);
    impl<'de, const MOST: usize, T: Deserialize<'de>> Visitor<'de> for List<MOST, T> {
        type Value = Vec<T>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "a list of at most {MOST}")
        }

        fn visit_seq<A: SeqAccess<'de>>(mut self, mut list: A) -> Result<Vec<T>, A::Error> {
            while let Some(one) = list.next_element()? {
                if self.0.len() == MOST {
                    return Err(A::Error::custom("too many entries"));
                }
                self.0.push(one);
            }
            Ok(self.0)
        }
    }
    list.deserialize_seq(List::<MOST, T>(Vec::new()))
}

impl<'de> Deserialize<'de> for Message {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Message, D::Error> {
        struct Body;
        impl<'de> Visitor<'de> for Body {
            type Value = Message;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a message that begins with `say`")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Message, A::Error> {
                /// The other fields, each once and no more than these.
                macro_rules! body {
                    ($name:ident { $($(#[$how:meta])* $field:ident: $kind:ty),* }) => {{
                        #[derive(Deserialize)]
                        #[serde(deny_unknown_fields)]
                        struct Fields { $($(#[$how])* $field: $kind),* }
                        let Fields { $($field),* } = Fields::deserialize(MapAccessDeserializer::new(map))?;
                        Message::$name { $($field),* }
                    }};
                }
                let Some(First::Say) = map.next_key()? else { return Err(A::Error::missing_field("say")) };
                Ok(match map.next_value::<Said>()?.0 {
                    Word::Offer => body!(Offer {
                        #[serde(deserialize_with = "at_most::<MOST_ENTRIES, _, _>")]
                        projects: Vec<Project>,
                        #[serde(deserialize_with = "at_most::<MOST_ENTRIES, _, _>")]
                        threads: Vec<Offered>,
                        more: bool
                    }),
                    Word::Want => body!(Want { thread: Id, known: Mark }),
                    Word::Events => body!(Events {
                        thread: Id,
                        after: Mark,
                        #[serde(deserialize_with = "at_most::<MOST_EVENTS, _, _>")]
                        events: Vec<ThreadEvent>,
                        end: Mark
                    }),
                    Word::Restart => body!(Restart { thread: Id }),
                    Word::Live => body!(Live { thread: Id, turn: Id, from: u64, text: String }),
                    Word::Quiet => body!(Quiet { thread: Id }),
                    Word::Stop => body!(Stop { thread: Id }),
                    Word::Do => body!(Do { number: u64, what: Command }),
                    Word::How => body!(How { number: u64 }),
                    Word::Done => body!(Done {
                        number: u64,
                        #[serde(deserialize_with = "word")]
                        how: Outcome
                    }),
                    Word::Ask => body!(Ask { thread: Id, number: u64, known: Mark }),
                    Word::Given => body!(Given { thread: Id, lease: Lease, end: Mark }),
                    Word::Taken => body!(Taken { thread: Id, number: u64 }),
                    Word::Refused => body!(Refused {
                        thread: Id,
                        #[serde(deserialize_with = "word")]
                        why: Refusal
                    }),
                    Word::Words => body!(Words {
                        #[serde(deserialize_with = "at_most::<MOST_WORDS, _, _>")]
                        entries: Vec<WordEntry>,
                        #[serde(deserialize_with = "at_most::<MOST_WORDS, _, _>")]
                        gone: Vec<WordGone>
                    }),
                })
            }
        }
        from.deserialize_map(Body)
    }
}

impl Message {
    /// Reads a message of the other computer and checks what its form alone does not say.
    pub fn read(json: &[u8]) -> Result<Message, Invalid> {
        if json.len() > LARGEST_MESSAGE {
            return Err(Invalid("a message is too large"));
        }
        let message: Message = serde_json::from_slice(json).map_err(|_| Invalid("a message makes no sense"))?;
        message.check()?;
        Ok(message)
    }

    /// The message as JSON, or an error when the other computer would refuse it.
    pub fn write(&self) -> Result<Vec<u8>, Invalid> {
        self.check()?;
        let json = serde_json::to_vec(self).map_err(|_| Invalid("a message cannot be written"))?;
        if json.len() > LARGEST_MESSAGE { Err(Invalid("a message is too large")) } else { Ok(json) }
    }

    fn check(&self) -> Result<(), Invalid> {
        match self {
            Message::Offer { projects, threads, .. } => {
                if projects.len() > MOST_ENTRIES || threads.len() > MOST_ENTRIES {
                    return Err(Invalid("too many entries"));
                }
                if projects.iter().any(|p| !is_name(&p.name)) {
                    return Err(Invalid("a name is too long"));
                }
                if threads.iter().any(|t| t.origin.as_ref().is_some_and(|o| o.at == 0 || o.thread == t.thread)) {
                    return Err(Invalid("a branch of nothing"));
                }
            }
            Message::Events { after, events, end, .. } => {
                if events.is_empty() || events.len() > MOST_EVENTS {
                    return Err(Invalid("no events, or too many"));
                }
                if after.count.checked_add(events.len() as u64) != Some(end.count) {
                    return Err(Invalid("the events are miscounted"));
                }
            }
            Message::Words { entries, gone } => {
                if entries.len() + gone.len() > MOST_WORDS {
                    return Err(Invalid("too many words"));
                }
                let pairs = entries.iter().map(|e| (&e.heard, &e.word)).chain(gone.iter().map(|g| (&g.heard, &g.word)));
                if pairs.into_iter().any(|(heard, word)| !is_word(heard, true) || !is_word(word, false)) {
                    return Err(Invalid("not a word"));
                }
                // A stamp past half of all numbers is no count of changes but an attempt to stop the clock (CD-163).
                if entries.iter().map(|e| e.stamp).chain(gone.iter().map(|g| g.stamp)).any(|s| s > u64::MAX / 2) {
                    return Err(Invalid("a stamp out of reach"));
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// Whether it can be an entry of the dictionary: short, one line, nothing that turns the direction of text.
fn is_word(text: &str, may_be_empty: bool) -> bool {
    (may_be_empty || !text.trim().is_empty()) && text.chars().count() <= LONGEST_WORD && (text.is_empty() || is_computer_name(text))
}

/// Whether a project's name is short enough.
pub fn is_name(name: &str) -> bool {
    name.chars().count() <= LONGEST_NAME
}

/// Whether a computer may call itself so: something to see, and no sign that ends the line or turns the
/// direction of what stands around it, since the person decides by this name whom to let in.
pub fn is_computer_name(name: &str) -> bool {
    let turns = |c| matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    is_name(name) && !name.trim().is_empty() && !name.chars().any(|c| c.is_control() || turns(c))
}

// ---- Between the app and its program ----

/// A paired computer, as the app keeps it, encrypted with the ledger's key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Computer {
    pub key: Bytes32,
    pub name: String,
    pub way: Way,
}

/// Who opens the connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Way {
    /// The other computer comes to this one. Of its token only the SHA-256 is kept.
    Waits { token_hash: Bytes32 },
    /// This one connects to `address` (`host:port`) and shows the token.
    Connects { address: String, token: Secret },
}

/// What the app says to its program, one JSON text a line. The end of the input ends the program.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "kebab-case", deny_unknown_fields)]
pub enum ToProgram {
    /// Always the first line.
    Start {
        /// [`PROTOCOL`] of the app.
        protocol: u32,
        /// How this computer calls itself on the other one ([`is_computer_name`]).
        name: String,
        /// The private key as it was given in [`FromProgram::Ready`]; none at the very first start.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<Secret>,
        /// Where to listen; none: nowhere. Port 0: any free one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        listen: Option<std::net::SocketAddr>,
        computers: Vec<Computer>,
    },
    /// Shows a PIN and lets one computer in with it.
    OpenPairing,
    /// The other computer shows a PIN: connects to it.
    JoinPairing { address: String, pin: Secret },
    /// The person's answer to [`FromProgram::Agree`].
    Agreed { number: u64, yes: bool },
    ClosePairing,
    /// `number` comes back in [`FromProgram::Sent`].
    Send { to: Bytes32, number: u64, message: Message },
    /// At once, without the other one: its connection ends, a pairing with it that runs ends too, and it does
    /// not get in again. A [`FromProgram::Paired`] with this key that was on its way before is void.
    Revoke { key: Bytes32 },
    /// Local host names (e.g. `my-mac.local`) and whether Tailscale addresses (`100.64.0.0/10` and
    /// `fd7a:115c:a1e0::/48`) are allowed. Only sent to helpers that answered [`FromProgram::Talks`].
    Here { names: Vec<String>, tailscale: bool },
    /// Known addresses for a paired computer (last good first). Only sent to helpers that answered `Talks`.
    Addresses { key: Bytes32, at: Vec<String> },
    /// App came to the front or network may have changed: reset reconnect backoff and drop dead links.
    Nudge,
}

/// What the program says to the app, one JSON text a line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "kebab-case", deny_unknown_fields)]
pub enum FromProgram {
    /// Sent first only when the app started the program with `--app=2`.
    Talks { version: u32 },
    /// `new_key`: to be kept before anything is paired. `listens`: where, when it does.
    Ready {
        key: Bytes32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        new_key: Option<Secret>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        listens: Option<std::net::SocketAddr>,
    },
    PairingOpen { pin: Secret, seconds: u64 },
    /// The PIN was right. The person has to agree on both computers: `signs` are the same on both, and other
    /// ones in each pairing. `number` comes back in [`ToProgram::Agreed`].
    Agree { number: u64, name: String, signs: String },
    /// Both agreed; to be kept.
    ///
    /// On the side that typed the PIN this is not certain yet: when the window was closed there, or the
    /// connection was lost, in the moment after its last word, the other side kept nothing. Then this one gets
    /// [`Trouble::Revoked`], also when the two were paired before, since its new token took the old one's
    /// place here. Pairing once more helps.
    Paired { computer: Computer },
    /// `open`: the same PIN still counts. `claimed`: both are only what the other side says, before it showed
    /// that it knows the PIN, so anybody at that address may have said it.
    PairingFailed { why: PairingTrouble, open: bool, claimed: bool },
    Connected { key: Bytes32, name: String },
    /// Capabilities negotiated for this peer on `karya-link-2`. Only sent when `--app=2`.
    Peer { key: Bytes32, commands: bool },
    /// Updated address list for a paired computer (last good first). Only sent when `--app=2`.
    Addresses { key: Bytes32, at: Vec<String> },
    /// The program tries again by itself when it is the one that connects.
    Disconnected { key: Bytes32, why: Trouble },
    Got { from: Bytes32, message: Message },
    /// It went out to the network, which does not say that the other one has it.
    Sent { to: Bytes32, number: u64 },
    /// It did not, as there is no connection.
    NotSent { to: Bytes32, number: u64 },
    /// The program ends after this.
    Failed { why: Trouble },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PairingTrouble {
    WrongPin,
    /// Three wrong ones: this PIN is gone.
    TooManyTries,
    /// Ten wrong ones within an hour, shown here or typed here.
    ClosedForAnHour,
    TimeOver,
    /// One of the two persons said no, or closed the window.
    NotAgreed,
    /// The other computer shows no PIN now.
    NotOpen,
    /// Another computer is pairing at this moment.
    Busy,
    /// [`MOST_COMPUTERS`] are paired already.
    TooManyComputers,
    NotReached,
    /// The address is not in a private network.
    NotPrivate,
    /// A Tailscale address (`100.64.0.0/10` or `fd7a:115c:a1e0::/48`) while the Tailscale switch is off or
    /// this computer has no Tailscale address itself.
    TailscaleOff,
    OtherVersion,
    /// The other side did something that is not allowed.
    Broken,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Trouble {
    NotReached,
    /// A Tailscale address while the Tailscale switch is off or this computer has no Tailscale address itself.
    TailscaleOff,
    /// The computer there has another key than the one that was paired.
    OtherKey,
    /// It does not know this computer, or not its token. Not the last word: just after a pairing it is also
    /// said while the other app is slow to take in its [`FromProgram::Paired`]. The program goes on trying, and
    /// the app must not forget the computer because of it, or call it removed before it has lasted a while.
    Revoked,
    OtherVersion,
    /// Nothing was heard for too long, or the connection ended.
    Lost,
    /// A message made no sense or was too large.
    Broken,
    /// The app sent more than [`MOST_WAITING`].
    TooMuchWaiting,
    /// The address is in use, or the system does not allow it.
    CannotListen,
    /// The private key cannot be read, or the app said something that makes no sense.
    BadStart,
}

pub mod receipts;

#[cfg(test)]
mod tests;
