//! The steps of pairing with a side that does not keep to them.

use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

use super::*;
use crate::tls::{Own, Purpose};

const TIME: Duration = Duration::from_secs(5);
const PIN: &str = "471147";

fn own() -> Own {
    Own::read(&Own::generate()).unwrap()
}

/// The PIN still counts in [`Book`], whatever happened.
fn no(why: PairingTrouble) -> Ended {
    Ended { open: true, ..why.into() }
}

/// What the listening side was told, in order.
#[derive(Default)]
struct Book(Mutex<Vec<&'static str>>);

impl Book {
    fn note(&self, word: &'static str) {
        self.0.lock().unwrap().push(word);
    }

    fn read(&self) -> Vec<&'static str> {
        self.0.lock().unwrap().clone()
    }
}

impl Desk for Book {
    fn agree(&self, _: &str, _: &str) -> Result<(), PairingTrouble> {
        self.note("agree");
        Ok(())
    }
    fn spend(&self) -> bool {
        self.note("spend");
        true
    }
    fn right(&self) -> Result<(), PairingTrouble> {
        self.note("right");
        Ok(())
    }
}

impl Guard for Book {
    fn pin(&self) -> Result<Secret, PairingTrouble> {
        self.note("pin");
        Ok(Secret::new(PIN.into()))
    }
    fn open(&self) -> bool {
        true
    }
    fn room(&self, _: Bytes32) -> Result<(), PairingTrouble> {
        self.note("room");
        Ok(())
    }
    fn keep(&self, _: Bytes32, _: &str, _: Bytes32) -> Result<(), PairingTrouble> {
        self.note("keep");
        Ok(())
    }
}

/// A TLS session between two keys, the listening side first.
fn session(listens: &Own, connects: &Own) -> (Session, Session) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let out = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let inside = listener.accept().unwrap().0;
    thread::scope(|s| {
        let one = s.spawn(|| Session::accept(inside, listens.listening(Arc::new(|_| true)), TIME).unwrap());
        let two = Session::connect(out, connects, Purpose::Pairing, Arc::new(|_| true), TIME).unwrap();
        (one.join().unwrap(), two)
    })
}

/// The listening side against `other`, which plays the connecting one as it likes.
fn against(other: impl FnOnce(&mut Session, &Own)) -> (Result<Bytes32, Ended>, Vec<&'static str>) {
    let (a, b) = (own(), own());
    let (mut inside, mut outside) = session(&a, &b);
    let book = Book::default();
    let ended = thread::scope(|s| {
        let one = s.spawn(|| listen(&mut inside, &a.key, "Mac", &book));
        other(&mut outside, &b);
        drop(outside);
        one.join().unwrap()
    });
    (ended, book.read())
}

/// The connecting side's first two steps, done honestly with `pin`.
fn until_second(session: &mut Session, own: &Own, pin: &str) -> crate::jpake::Confirmations {
    let (first, round) = First::new(pin, place(session, &own.key, false).unwrap(), &mut numbers).unwrap();
    session.send(&Word::Begin { protocol: PROTOCOL, round }).unwrap();
    let Ok(Word::Round1 { round }) = session.receive() else { panic!() };
    let (second, round) = first.hear(&round, &mut numbers).unwrap();
    session.send(&Word::Round2 { round }).unwrap();
    let Ok(Word::Round2 { round }) = session.receive() else { panic!() };
    second.hear(&round).unwrap()
}

#[test]
fn an_honest_pair_gets_through() {
    let (a, b) = (own(), own());
    let (mut inside, mut outside) = session(&a, &b);
    let book = Book::default();
    let (one, two) = thread::scope(|s| {
        let one = s.spawn(|| listen(&mut inside, &a.key, "Mac", &book));
        let two = join(&mut outside, &b.key, "Windows", &Secret::new(PIN.into()), &Book::default());
        (one.join().unwrap(), two)
    });
    assert_eq!(one, Ok(b.key));
    let (name, token) = two.unwrap();
    assert_eq!((name.as_str(), token.reveal().len()), ("Mac", 64));
    assert_eq!(book.read(), ["pin", "spend", "right", "agree", "room", "keep"]);
}

#[test]
fn who_leaves_before_confirming_has_used_a_try() {
    let (ended, book) = against(|session, own| drop(until_second(session, own, "000000")));
    assert!(ended.is_err());
    assert_eq!(book, ["pin", "spend"]);
    // Before the second round nothing could be learned, so nothing is counted.
    let (ended, book) = against(|session, own| {
        let (_, round) = First::new("1", place(session, &own.key, false).unwrap(), &mut numbers).unwrap();
        session.send(&Word::Begin { protocol: PROTOCOL, round }).unwrap();
        let _: Word = session.receive().unwrap();
    });
    assert!(ended.is_err());
    assert_eq!(book, ["pin"]);
}

#[test]
fn a_confirmation_that_is_not_right_gets_nothing_back() {
    for own_words in [true, false] {
        let (ended, book) = against(|session, own| {
            let confirmations = until_second(session, own, "000000");
            let code = if own_words { confirmations.mine } else { Bytes32([0; 32]) };
            session.send(&Word::Confirm { code }).unwrap();
            let answer = session.receive();
            assert!(matches!(answer, Ok(Word::No { why: PairingTrouble::WrongPin, open: true })));
        });
        assert_eq!(ended, Err(no(PairingTrouble::WrongPin)));
        assert_eq!(book, ["pin", "spend"]);
    }
}

#[test]
fn no_step_can_be_left_out() {
    let words: [fn() -> Word; 6] = [
        || Word::Agree { yes: true },
        || Word::Name { name: "x".into() },
        || Word::Kept,
        || Word::Confirm { code: Bytes32([0; 32]) },
        || Word::Token { token: Secret::new("0".repeat(64)) },
        || Word::No { why: PairingTrouble::NotAgreed, open: true },
    ];
    for word in words {
        let (ended, book) = against(|session, _| session.send(&word()).unwrap());
        assert!(ended.is_err() && book.is_empty());
        let (ended, book) = against(|session, own| {
            until_second(session, own, PIN);
            let _ = session.send(&word());
            let _ = session.receive::<Word>();
        });
        assert!(ended.is_err() && !book.contains(&"right"), "{book:?}");
    }
    // The PIN was right, but the person there never said yes.
    let (ended, book) = against(|session, own| {
        let code = until_second(session, own, PIN).mine;
        session.send(&Word::Confirm { code }).unwrap();
        let _: Word = session.receive().unwrap();
        session.send(&Word::Name { name: "x".into() }).unwrap();
        let _: Word = session.receive().unwrap();
        session.send(&Word::Kept).unwrap();
        let _ = session.receive::<Word>();
    });
    assert!(ended.is_err() && !book.contains(&"keep"), "{book:?}");
}

#[test]
fn a_name_that_would_mislead_is_not_shown() {
    let (ended, book) = against(|session, own| {
        let code = until_second(session, own, PIN).mine;
        session.send(&Word::Confirm { code }).unwrap();
        let _: Word = session.receive().unwrap();
        session.send(&Word::Name { name: "\u{202e}caM".into() }).unwrap();
        let _ = session.receive::<Word>();
    });
    assert_eq!((ended, book.contains(&"agree")), (Err(no(PairingTrouble::Broken)), false));
}

#[test]
fn a_reason_is_a_word_and_nothing_else() {
    assert!(serde_json::from_str::<Word>(r#"{"say":"no","why":"busy","open":true}"#).is_ok());
    assert!(serde_json::from_str::<Word>(r#"{"say":"no","why":{"busy":null},"open":true}"#).is_err());
}

#[test]
fn who_does_not_keep_its_token_is_not_let_in() {
    let (ended, book) = against(|session, own| {
        let code = until_second(session, own, PIN).mine;
        session.send(&Word::Confirm { code }).unwrap();
        let _: Word = session.receive().unwrap();
        session.send(&Word::Name { name: "x".into() }).unwrap();
        let _: Word = session.receive().unwrap();
        session.send(&Word::Agree { yes: true }).unwrap();
        let _: Word = session.receive().unwrap();
        assert!(matches!(session.receive(), Ok(Word::Token { .. })));
    });
    assert!(ended.is_err());
    assert_eq!(book.last(), Some(&"room"));
}

#[test]
fn another_version_is_told_so_before_any_try() {
    let (ended, book) = against(|session, own| {
        let (_, round) = First::new("1", place(session, &own.key, false).unwrap(), &mut numbers).unwrap();
        session.send(&Word::Begin { protocol: PROTOCOL + 1, round }).unwrap();
        assert!(matches!(session.receive(), Ok(Word::No { why: PairingTrouble::OtherVersion, .. })));
    });
    assert_eq!((ended, book.len()), (Err(no(PairingTrouble::OtherVersion)), 0));
}

#[test]
fn what_was_heard_in_one_session_is_worth_nothing_in_the_next() {
    let (a, b) = (own(), own());
    let heard = {
        let (_, outside) = session(&a, &b);
        First::new(PIN, place(&outside, &b.key, false).unwrap(), &mut numbers).unwrap().1
    };
    let (mut inside, mut outside) = session(&a, &b);
    let book = Book::default();
    thread::scope(|s| {
        let one = s.spawn(|| listen(&mut inside, &a.key, "Mac", &book));
        outside.send(&Word::Begin { protocol: PROTOCOL, round: heard }).unwrap();
        assert_eq!(one.join().unwrap(), Err(no(PairingTrouble::Broken)));
    });
    assert!(!book.read().contains(&"spend"));
}

#[test]
fn somebody_in_between_who_passes_everything_on_gets_nothing() {
    let (mac, windows, between) = (own(), own(), own());
    let (mut mac_side, mut to_mac) = session(&mac, &between);
    let (mut to_windows, mut windows_side) = session(&between, &windows);
    let book = Book::default();
    thread::scope(|s| {
        let one = s.spawn(|| listen(&mut mac_side, &mac.key, "Mac", &book));
        let two = s.spawn(|| join(&mut windows_side, &windows.key, "Windows", &Secret::new(PIN.into()), &Book::default()).map(|_| ()));
        let begin: Word = to_windows.receive().unwrap();
        to_mac.send(&begin).unwrap();
        let answer: Word = to_mac.receive().unwrap();
        to_windows.send(&answer).unwrap();
        assert_eq!(one.join().unwrap(), Err(no(PairingTrouble::Broken)));
        assert!(two.join().unwrap().is_err());
    });
    assert!(!book.read().contains(&"spend"));
}

#[test]
fn a_computer_does_not_pair_with_itself() {
    let a = own();
    let (mut inside, _outside) = session(&a, &a);
    assert_eq!(listen(&mut inside, &a.key, "Mac", &Book::default()), Err(no(PairingTrouble::Broken)));
}

#[test]
fn pins_have_six_digits_and_all_of_them() {
    let pins: std::collections::HashSet<String> = (0..2000).map(|_| new_pin().reveal().to_owned()).collect();
    assert!(pins.iter().all(|p| p.len() == 6 && p.bytes().all(|b| b.is_ascii_digit())));
    assert!(pins.len() > 1950 && pins.iter().any(|p| p.starts_with('0')));
}
