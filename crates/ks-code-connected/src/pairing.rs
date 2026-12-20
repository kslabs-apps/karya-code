//! How two computers come to know each other: a PIN typed on the other one, J-PAKE over the TLS session
//! with keys that nobody knows yet, then a yes of the person on both, then a token.
//!
//! The listening side counts a try **before** it sends its second round: from then on the other side can
//! find out whether its one guess was right, also if it never answers. The same holds for whoever answers at
//! the address where the PIN was typed, so the joining side counts too.

use std::io;
use std::time::Duration;

use ks_code_connected_wire::{Bytes32, PROTOCOL, PairingTrouble, Secret, hex, is_computer_name, word};
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};

use crate::jpake::{Cheated, First, Place, Round1, Round2};
use crate::tls::{KeyTrouble, Session, key_trouble, random};

/// For each step that needs no person.
const STEP: Duration = Duration::from_secs(10);

#[derive(Serialize, Deserialize)]
#[serde(tag = "say", rename_all = "kebab-case", deny_unknown_fields)]
enum Word {
    /// The connecting side begins.
    Begin { protocol: u32, round: Round1 },
    Round1 { round: Round1 },
    Round2 { round: Round2 },
    Confirm { code: Bytes32 },
    Name { name: String },
    Agree { yes: bool },
    Token { token: Secret },
    Kept,
    /// The last word of a side that goes no further.
    No {
        #[serde(deserialize_with = "word")]
        why: PairingTrouble,
        open: bool,
    },
}

/// Why it ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ended {
    pub why: PairingTrouble,
    /// The same PIN still counts. The joining side knows it only from the other one.
    pub open: bool,
    /// Only the other side says so, and it had not shown yet that it knows the PIN.
    pub claimed: bool,
}

impl From<PairingTrouble> for Ended {
    fn from(why: PairingTrouble) -> Ended {
        Ended { why, open: false, claimed: false }
    }
}

/// What the two sides need of the rest of the program.
pub trait Desk {
    /// Shows the other side's name to the person and waits for the answer.
    fn agree(&self, name: &str, signs: &str) -> Result<(), PairingTrouble>;
    /// The other side can find out from now on whether one guess was right. `false`: not again for a while.
    fn spend(&self) -> bool;
    /// The PIN was right, so the try was none. An error when the pairing was ended meanwhile.
    fn right(&self) -> Result<(), PairingTrouble>;
}

/// What only the listening side does.
pub trait Guard: Desk {
    /// The PIN, when one is shown and nobody else tries it now.
    fn pin(&self) -> Result<Secret, PairingTrouble>;
    /// Whether the PIN that is shown still counts.
    fn open(&self) -> bool;
    /// Whether the computer may be let in. Nothing of it counts yet.
    fn room(&self, key: Bytes32) -> Result<(), PairingTrouble>;
    /// The last word on the pairing: lets the computer in from now on, or not, and what it says holds.
    fn keep(&self, key: Bytes32, name: &str, token_hash: Bytes32) -> Result<(), PairingTrouble>;
}

fn io_trouble(error: &io::Error) -> PairingTrouble {
    match (key_trouble(error), error.kind()) {
        (Some(KeyTrouble::NotTaken), _) => PairingTrouble::NotOpen,
        (_, io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => PairingTrouble::TimeOver,
        (_, io::ErrorKind::InvalidData) => PairingTrouble::Broken,
        _ => PairingTrouble::NotReached,
    }
}

fn gone(error: io::Error) -> Ended {
    // Only TLS's word that the key is not taken comes from the other side.
    Ended { claimed: key_trouble(&error) == Some(KeyTrouble::NotTaken), ..io_trouble(&error).into() }
}

fn cheated(_: Cheated) -> Ended {
    PairingTrouble::Broken.into()
}

fn strange<T>() -> Result<T, Ended> {
    Err(PairingTrouble::Broken.into())
}

/// The next word, or the other side's reason for ending it. `known`: it has shown that it knows the PIN.
fn hear(session: &mut Session, known: bool) -> Result<Word, Ended> {
    goes_on(session.receive().map_err(gone)?, known)
}

fn goes_on(word: Word, known: bool) -> Result<Word, Ended> {
    match word {
        Word::No { why, open } => Err(Ended { why, open, claimed: !known }),
        word => Ok(word),
    }
}

fn say(session: &mut Session, word: &Word) -> Result<(), Ended> {
    session.send(word).map_err(gone)
}

/// Who is who in the proofs: the role and the key that TLS showed.
fn identity(listens: bool, key: &Bytes32) -> Vec<u8> {
    [if listens { b"listens".as_slice() } else { b"connects" }, &key.0].concat()
}

fn place(session: &Session, own: &Bytes32, listens: bool) -> Result<Place, Ended> {
    if session.other == *own {
        return strange();
    }
    Ok(Place { me: identity(listens, own), other: identity(!listens, &session.other), session: session.binding().map_err(gone)? })
}

/// The same 20 hex digits on both computers, in groups of 4. The session is in them: somebody in between, who
/// has one with each side, would have to find 80 fitting bits while both wait, and not at home before.
fn signs(listens: &Bytes32, connects: &Bytes32, session: &[u8; 32]) -> String {
    let hash = digest(&SHA256, &[b"karya-connected signs 1".as_slice(), &listens.0, &connects.0, session].concat());
    hash.as_ref()[..10].chunks(2).map(hex).collect::<Vec<_>>().join(" ")
}

pub fn token_hash(token: &Secret) -> Bytes32 {
    Bytes32(digest(&SHA256, token.reveal().as_bytes()).as_ref().try_into().expect("SHA-256 has 32 bytes"))
}

fn numbers(bytes: &mut [u8; 64]) {
    *bytes = *random();
}

/// A PIN of 6 digits, each as likely as any other.
pub fn new_pin() -> Secret {
    loop {
        let number = u32::from_be_bytes(*random());
        if number < 4_294_000_000 {
            return Secret::new(format!("{:06}", number % 1_000_000));
        }
    }
}

/// The side that shows the PIN. `Ok`: the other computer is kept.
pub fn listen(session: &mut Session, own: &Bytes32, name: &str, desk: &dyn Guard) -> Result<Bytes32, Ended> {
    let ended = listening(session, own, name, desk).map_err(|ended| Ended { open: desk.open(), ..ended });
    if let Err(Ended { why, open, .. }) = ended {
        let _ = session.send(&Word::No { why, open });
    }
    ended
}

fn listening(session: &mut Session, own: &Bytes32, name: &str, desk: &dyn Guard) -> Result<Bytes32, Ended> {
    let place = place(session, own, true)?;
    let binding = place.session;
    let Word::Begin { protocol, round } = hear(session, false)? else { return strange() };
    if protocol != PROTOCOL {
        return Err(PairingTrouble::OtherVersion.into());
    }
    let pin = desk.pin()?;
    let (first, mine) = First::new(pin.reveal(), place, &mut numbers).map_err(cheated)?;
    let (second, round2) = first.hear(&round, &mut numbers).map_err(cheated)?;
    say(session, &Word::Round1 { round: mine })?;
    let Word::Round2 { round } = hear(session, false)? else { return strange() };
    let confirmations = second.hear(&round).map_err(cheated)?;
    let open = desk.spend();
    say(session, &Word::Round2 { round: round2 })?;
    let Word::Confirm { code } = hear(session, false)? else { return strange() };
    if !confirmations.is_theirs(&code) {
        return Err(if open { PairingTrouble::WrongPin } else { PairingTrouble::TooManyTries }.into());
    }
    desk.right()?;
    say(session, &Word::Confirm { code: confirmations.mine })?;

    let other = session.other;
    let their_name = both_agree(session, name, &signs(own, &other, &binding), desk)?;
    let token = Secret::new(hex(&*random::<32>()));
    let hash = token_hash(&token);
    desk.room(other)?;
    say(session, &Word::Token { token })?;
    // Until then the token is worth nothing. The other side comes back when this connection has ended.
    let Word::Kept = hear(session, true)? else { return strange() };
    desk.keep(other, &their_name, hash)?;
    Ok(other)
}

/// The side where the PIN is typed. `Ok`: the other computer's name, and the token to show it.
pub fn join(session: &mut Session, own: &Bytes32, name: &str, pin: &Secret, desk: &dyn Desk) -> Result<(String, Secret), Ended> {
    let ended = joining(session, own, name, pin, desk);
    if let Err(Ended { why, open, .. }) = ended {
        let _ = session.send(&Word::No { why, open });
    }
    ended
}

fn joining(session: &mut Session, own: &Bytes32, name: &str, pin: &Secret, desk: &dyn Desk) -> Result<(String, Secret), Ended> {
    let place = place(session, own, false)?;
    let binding = place.session;
    let (first, mine) = First::new(pin.reveal(), place, &mut numbers).map_err(cheated)?;
    say(session, &Word::Begin { protocol: PROTOCOL, round: mine })?;
    let Word::Round1 { round } = hear(session, false)? else { return strange() };
    let (second, mine) = first.hear(&round, &mut numbers).map_err(cheated)?;
    if !desk.spend() {
        return Err(PairingTrouble::ClosedForAnHour.into());
    }
    say(session, &Word::Round2 { round: mine })?;
    let Word::Round2 { round } = hear(session, false)? else { return strange() };
    let confirmations = second.hear(&round).map_err(cheated)?;
    say(session, &Word::Confirm { code: confirmations.mine })?;
    let Word::Confirm { code } = hear(session, false)? else { return strange() };
    if !confirmations.is_theirs(&code) {
        return Err(PairingTrouble::WrongPin.into());
    }
    desk.right()?;
    let signs = signs(&session.other, own, &binding);
    let their_name = both_agree(session, name, &signs, desk)?;
    let Word::Token { token } = hear(session, true)? else { return strange() };
    if token.reveal().len() != 64 {
        return strange();
    }
    say(session, &Word::Kept)?;
    Ok((their_name, token))
}

/// Both know the PIN. Names, then the persons.
fn both_agree(session: &mut Session, name: &str, signs: &str, desk: &dyn Desk) -> Result<String, Ended> {
    session.extend(STEP);
    say(session, &Word::Name { name: name.into() })?;
    let Word::Name { name } = hear(session, true)? else { return strange() };
    if !is_computer_name(&name) {
        return strange();
    }
    desk.agree(&name, signs)?;
    // The other person may take as long as this one was allowed to.
    session.extend(AGREE + STEP);
    // Who ended it while this person was still looking has closed the connection by now. To write into that
    // would throw away the reason, which waits here.
    let come = session.receive_now().map_err(gone)?.map(|word| goes_on(word, true)).transpose()?;
    say(session, &Word::Agree { yes: true })?;
    match come.map_or_else(|| hear(session, true), Ok)? {
        Word::Agree { yes: true } => {}
        Word::Agree { yes: false } => return Err(PairingTrouble::NotAgreed.into()),
        _ => return strange(),
    }
    session.extend(STEP);
    Ok(name)
}

/// How long a person may look at the other computer's name.
pub const AGREE: Duration = Duration::from_secs(120);

#[cfg(test)]
#[path = "pairing_test.rs"]
mod tests;
