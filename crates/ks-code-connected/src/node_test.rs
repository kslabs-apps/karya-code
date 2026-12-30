//! Two whole programs' insides, talking over 127.0.0.1.

use std::sync::mpsc::Receiver;

use ks_code_connected_wire::{Id, hex};

use super::*;

const SOON: Duration = Duration::from_secs(10);

fn quick() -> Pace {
    Pace {
        beat: Beat { every: Duration::from_millis(100), gone: Duration::from_millis(1500) },
        greeting: Duration::from_secs(5),
        pin: Duration::from_secs(60),
        agree: Duration::from_secs(5),
        again: Duration::from_millis(30),
        again_most: Duration::from_millis(200),
        race_delay: Duration::from_millis(100),
        watch: Duration::from_millis(100),
    }
}

/// A program and its app.
struct Side {
    node: Node,
    says: Receiver<FromProgram>,
    key: Bytes32,
    secret: Option<Secret>,
    at: Option<SocketAddr>,
}

impl Side {
    fn with(name: &str, pace: Pace, key: Option<Secret>, listen: Option<&str>, computers: Vec<Computer>) -> Side {
        let (send, says) = channel();
        let start = ToProgram::Start { protocol: PROTOCOL, name: name.into(), key: key.clone(), listen: listen.map(|a| a.parse().unwrap()), computers };
        let node = Node::start(start, pace, Box::new(move |said| drop(send.send(said)))).unwrap();
        let Ok(FromProgram::Ready { key: public, new_key, listens }) = says.recv() else { panic!("not ready") };
        Side { node, says, key: public, secret: key.or(new_key), at: listens }
    }

    fn mac() -> Side {
        Side::with("Mac", quick(), None, Some("127.0.0.1:0"), vec![])
    }

    fn windows() -> Side {
        Side::with("Windows", quick(), None, None, vec![])
    }

    fn next(&self) -> FromProgram {
        self.says.recv_timeout(SOON).expect("it says something")
    }

    /// The next that fits, whatever comes before it.
    fn until<T>(&self, fits: impl Fn(FromProgram) -> Option<T>) -> T {
        std::iter::repeat_with(|| self.next()).find_map(fits).unwrap()
    }

    fn pin(&self) -> Secret {
        self.node.hear(ToProgram::OpenPairing).unwrap();
        self.until(|s| if let FromProgram::PairingOpen { pin, .. } = s { Some(pin) } else { None })
    }

    fn join(&self, at: SocketAddr, pin: &str) {
        self.node.hear(ToProgram::JoinPairing { address: at.to_string(), pin: Secret::new(pin.into()) }).unwrap();
    }

    fn failed(&self) -> (PairingTrouble, bool) {
        self.until(|s| if let FromProgram::PairingFailed { why, open, .. } = s { Some((why, open)) } else { None })
    }

    fn paired(&self) -> Computer {
        self.until(|s| if let FromProgram::Paired { computer } = s { Some(computer) } else { None })
    }

    fn connected(&self) -> Bytes32 {
        self.until(|s| if let FromProgram::Connected { key, .. } = s { Some(key) } else { None })
    }

    fn lost(&self) -> Trouble {
        self.until(|s| if let FromProgram::Disconnected { why, .. } = s { Some(why) } else { None })
    }

    fn agree(&self, yes: bool) -> (String, String) {
        let shown = self.until(|s| if let FromProgram::Agree { number, name, signs } = s { Some((number, name, signs)) } else { None });
        self.node.hear(ToProgram::Agreed { number: shown.0, yes }).unwrap();
        (shown.1, shown.2)
    }
}

impl Drop for Side {
    fn drop(&mut self) {
        self.node.end();
        // A next one may want the same port.
        let until = Instant::now() + SOON;
        while self.at.is_some_and(|at| TcpListener::bind(at).is_err()) && Instant::now() < until {
            thread::sleep(Duration::from_millis(5));
        }
    }
}

fn another(pin: &Secret) -> String {
    format!("{:06}", (pin.reveal().parse::<u32>().unwrap() + 1) % 1_000_000)
}

/// Paired and connected, with what each app keeps of the other.
fn pair() -> (Side, Side, Computer, Computer) {
    let (mac, windows) = (Side::mac(), Side::windows());
    let pin = mac.pin();
    windows.join(mac.at.unwrap(), pin.reveal());
    let (one, two) = (mac.agree(true), windows.agree(true));
    assert_eq!((one.0.as_str(), two.0.as_str(), &one.1), ("Windows", "Mac", &two.1));
    let (of_windows, of_mac) = (mac.paired(), windows.paired());
    assert_eq!((of_windows.key, of_mac.key), (windows.key, mac.key));
    assert_eq!((mac.connected(), windows.connected()), (windows.key, mac.key));
    (mac, windows, of_windows, of_mac)
}

fn live(from: u64, text: String) -> Message {
    let id = |t: &str| Id::try_from(t.to_owned()).unwrap();
    Message::Live { thread: id("t"), turn: id("r"), from, text }
}

fn send(side: &Side, to: Bytes32, number: u64, message: Message) {
    side.node.hear(ToProgram::Send { to, number, message }).unwrap();
}

fn got(side: &Side) -> Message {
    side.until(|s| if let FromProgram::Got { message, .. } = s { Some(message) } else { None })
}

#[test]
fn two_pair_by_pin_and_talk_in_both_directions_at_once() {
    let (mac, windows, ..) = pair();
    // Larger than one frame, and many at the same time.
    let big = |n: u64| live(n, format!("{n}").repeat(if n.is_multiple_of(10) { 1_500_000 } else { 10 }));
    thread::scope(|s| {
        for (from, to) in [(&mac.node, windows.key), (&windows.node, mac.key)] {
            s.spawn(move || {
                for n in 0..30 {
                    from.hear(ToProgram::Send { to, number: n, message: big(n) }).unwrap();
                    if n.is_multiple_of(10) {
                        thread::sleep(Duration::from_millis(50));
                    }
                }
            });
        }
    });
    for side in [&mac, &windows] {
        let (mut come, mut sent) = (0, 0);
        while come < 30 || sent < 30 {
            match side.next() {
                FromProgram::Got { message, .. } => {
                    assert!(message == big(come), "{come}");
                    come += 1;
                }
                FromProgram::Sent { number, .. } => {
                    assert_eq!(number, sent);
                    sent += 1;
                }
                other => panic!("{other:?}"),
            }
        }
    }
}

#[test]
fn they_know_each_other_again_after_a_new_start() {
    let (mac, windows, of_windows, of_mac) = pair();
    let (mac_key, windows_key, at) = (mac.secret.clone(), windows.secret.clone(), mac.at.unwrap());
    drop(mac);
    assert_eq!(windows.lost(), Trouble::Lost);
    let mac = Side::with("Mac", quick(), mac_key, Some(&at.to_string()), vec![of_windows]);
    assert_eq!((mac.connected(), windows.connected()), (windows.key, mac.key), "it comes back by itself");
    let key = windows.key;
    drop(windows);
    mac.lost();
    let windows = Side::with("Windows", quick(), windows_key, None, vec![of_mac]);
    assert_eq!((mac.connected(), windows.connected()), (key, mac.key));
}

#[test]
fn a_wrong_pin_three_times_ends_it() {
    let (mac, windows) = (Side::mac(), Side::windows());
    let pin = mac.pin();
    for left in [2, 1, 0] {
        windows.join(mac.at.unwrap(), &another(&pin));
        let why = if left > 0 { PairingTrouble::WrongPin } else { PairingTrouble::TooManyTries };
        assert_eq!(mac.failed(), (why, left > 0), "{left}");
        assert_eq!(windows.failed(), (why, left > 0), "{left}");
    }
    windows.join(mac.at.unwrap(), pin.reveal());
    assert_eq!(windows.failed(), (PairingTrouble::NotOpen, false), "the right one comes too late");
    assert!(mac.node.0.state().computers.is_empty() && windows.node.0.state().computers.is_empty());
}

#[test]
fn a_right_pin_after_two_wrong_ones_is_right() {
    let (mac, windows) = (Side::mac(), Side::windows());
    let pin = mac.pin();
    for _ in 0..2 {
        windows.join(mac.at.unwrap(), &another(&pin));
        assert_eq!((mac.failed().1, windows.failed().1), (true, true));
    }
    windows.join(mac.at.unwrap(), pin.reveal());
    mac.agree(true);
    windows.agree(true);
    assert_eq!(mac.paired().key, windows.key);
    assert_eq!(mac.node.0.state().wrong.len(), 2, "the right one is no wrong one");
}

#[test]
fn ten_wrong_ones_close_it_for_an_hour() {
    let (mac, windows) = (Side::mac(), Side::windows());
    for n in 1..=10 {
        if n % 3 == 1 {
            mac.pin();
        }
        let wrong = another(&mac.node.0.state().shown.as_ref().unwrap().pin);
        windows.join(mac.at.unwrap(), &wrong);
        assert_eq!((mac.failed().1, windows.failed().1), (n % 3 != 0 && n < 10, n % 3 != 0 && n < 10), "{n}");
    }
    mac.node.hear(ToProgram::OpenPairing).unwrap();
    assert_eq!(mac.failed(), (PairingTrouble::ClosedForAnHour, false));
    for at in &mut mac.node.0.state().wrong {
        *at = at.checked_sub(HOUR).expect("the computer runs longer than that");
    }
    mac.pin();
}

#[test]
fn nobody_is_paired_when_one_person_says_no() {
    for (one, two) in [(true, false), (false, true), (false, false)] {
        let (mac, windows) = (Side::mac(), Side::windows());
        let pin = mac.pin();
        windows.join(mac.at.unwrap(), pin.reveal());
        mac.agree(one);
        windows.agree(two);
        assert_eq!((mac.failed(), windows.failed()), ((PairingTrouble::NotAgreed, false), (PairingTrouble::NotAgreed, false)), "{one} {two}");
        assert!(mac.node.0.state().computers.is_empty() && windows.node.0.state().computers.is_empty());
    }
}

#[test]
fn closing_the_window_ends_it_at_any_moment() {
    let (mac, windows) = (Side::mac(), Side::windows());
    let pin = mac.pin();
    mac.node.hear(ToProgram::ClosePairing).unwrap();
    windows.join(mac.at.unwrap(), pin.reveal());
    assert_eq!(windows.failed().0, PairingTrouble::NotOpen);
    // While the person is asked.
    let pin = mac.pin();
    windows.join(mac.at.unwrap(), pin.reveal());
    mac.until(|s| matches!(s, FromProgram::Agree { .. }).then_some(()));
    mac.node.hear(ToProgram::ClosePairing).unwrap();
    assert_eq!(mac.failed().0, PairingTrouble::NotAgreed);
    windows.agree(true);
    assert_eq!(windows.failed().0, PairingTrouble::NotAgreed);
    assert!(mac.node.0.state().computers.is_empty() && windows.node.0.state().computers.is_empty());
}

/// The one that ended it waits a second for the other to go. A person may take longer than that.
#[test]
fn who_answers_late_still_hears_why_it_ended() {
    let (mac, windows) = (Side::mac(), Side::windows());
    let pin = mac.pin();
    windows.join(mac.at.unwrap(), pin.reveal());
    mac.agree(false);
    assert_eq!(mac.failed().0, PairingTrouble::NotAgreed);
    thread::sleep(Duration::from_millis(1500));
    windows.agree(true);
    assert_eq!(windows.failed().0, PairingTrouble::NotAgreed);
}

#[test]
fn closing_the_window_after_ones_own_yes_still_counts() {
    let (mac, windows) = (Side::mac(), Side::windows());
    let pin = mac.pin();
    windows.join(mac.at.unwrap(), pin.reveal());
    mac.agree(true);
    while mac.node.0.state().question.is_some() {
        thread::sleep(Duration::from_millis(1));
    }
    mac.node.hear(ToProgram::ClosePairing).unwrap();
    mac.failed();
    windows.agree(true);
    windows.failed();
    assert!(mac.node.0.state().computers.is_empty() && windows.node.0.state().computers.is_empty());
    // A try with a PIN that was replaced meanwhile does not count for the new one.
    mac.pin();
    let pin = mac.pin();
    windows.join(mac.at.unwrap(), pin.reveal());
    mac.agree(true);
    windows.agree(true);
    assert_eq!(mac.paired().key, windows.key);
}

#[test]
fn a_pin_has_its_time() {
    let mac = Side::with("Mac", Pace { pin: Duration::from_millis(100), ..quick() }, None, Some("127.0.0.1:0"), vec![]);
    let windows = Side::windows();
    let pin = mac.pin();
    assert_eq!(mac.failed(), (PairingTrouble::TimeOver, false));
    windows.join(mac.at.unwrap(), pin.reveal());
    assert_eq!(windows.failed().0, PairingTrouble::NotOpen);
}

#[test]
fn a_revoked_computer_is_out_at_once_and_stays_out() {
    let (mac, windows, _, of_mac) = pair();
    mac.node.hear(ToProgram::Revoke { key: windows.key }).unwrap();
    assert_eq!(mac.lost(), Trouble::Revoked);
    assert_eq!(windows.lost(), Trouble::Lost);
    assert_eq!(windows.lost(), Trouble::Revoked, "it is told when it comes again");
    send(&mac, windows.key, 7, live(0, "x".into()));
    assert_eq!(mac.next(), FromProgram::NotSent { to: windows.key, number: 7 });
    // Also when a PIN is shown, which lets new keys as far as pairing: its old token is worth nothing.
    mac.pin();
    let again = Side::with("Windows", quick(), windows.secret.clone(), None, vec![of_mac]);
    assert_eq!(again.lost(), Trouble::Revoked);
    thread::sleep(Duration::from_millis(300));
    assert!(mac.node.0.state().live.is_empty());
    assert_eq!(mac.says.try_iter().count(), 0, "nothing of it reaches the app");
}

#[test]
fn the_side_that_connects_can_revoke_too() {
    let (mac, windows, ..) = pair();
    windows.node.hear(ToProgram::Revoke { key: mac.key }).unwrap();
    assert_eq!((windows.lost(), mac.lost()), (Trouble::Revoked, Trouble::Lost));
    thread::sleep(Duration::from_millis(300));
    assert!(mac.node.0.state().live.is_empty() && windows.node.0.state().live.is_empty());
}

#[test]
fn the_right_key_with_a_wrong_token_stays_out() {
    let (mac, windows, _, of_mac) = pair();
    let secret = windows.secret.clone();
    drop(windows);
    mac.lost();
    let Way::Connects { address, .. } = of_mac.way.clone() else { panic!() };
    let way = Way::Connects { address, token: Secret::new("0".repeat(64)) };
    let thief = Side::with("Windows", quick(), secret, None, vec![Computer { way, ..of_mac }]);
    assert_eq!(thief.lost(), Trouble::Revoked);
    assert!(mac.node.0.state().live.is_empty());
}

#[test]
fn another_computer_at_the_same_address_is_noticed() {
    let (mac, windows, ..) = pair();
    let at = mac.at.unwrap().to_string();
    drop(mac);
    assert_eq!(windows.lost(), Trouble::Lost);
    let _other = Side::with("Mac", quick(), None, Some(&at), vec![]);
    assert_eq!(windows.until(|s| matches!(s, FromProgram::Disconnected { why: Trouble::OtherKey, .. }).then_some(Trouble::OtherKey)), Trouble::OtherKey);
}

#[test]
fn one_that_says_nothing_any_more_is_gone() {
    let mac = Side::mac();
    let own = Own::read(&Own::generate()).unwrap();
    let token = Secret::new("1".repeat(64));
    mac.node.0.state().computers.insert(own.key, Computer { key: own.key, name: "x".into(), way: Way::Waits { token_hash: token_hash(&token) } });
    let enter = || {
        let mut session = Session::connect(TcpStream::connect(mac.at.unwrap()).unwrap(), &own, Purpose::Link, Arc::new(|_| true), SOON).unwrap();
        session.send(&Greeting::Hello { protocol: PROTOCOL, name: "x".into(), token: Some(token.clone()), can: vec![], at: vec![] }).unwrap();
        session.receive::<serde_json::Value>().unwrap();
        session
    };
    let first = enter();
    mac.connected();
    assert_eq!(mac.lost(), Trouble::Lost, "it was silent");
    drop(first);
    // A newer connection takes the place of an older one that still looks alive, and the app hears it in order.
    let _first = enter();
    mac.connected();
    let mut second = enter();
    assert!(matches!(mac.next(), FromProgram::Disconnected { .. }));
    assert!(matches!(mac.next(), FromProgram::Connected { .. }));
    // A message that makes no sense ends it, and the app never sees it.
    second.send(&serde_json::json!({"say": "run", "command": "x"})).unwrap();
    assert_eq!(mac.next(), FromProgram::Disconnected { key: own.key, why: Trouble::Broken });
}

#[test]
fn another_version_says_so() {
    let mac = Side::mac();
    let own = Own::read(&Own::generate()).unwrap();
    mac.node.0.state().computers.insert(own.key, Computer { key: own.key, name: "x".into(), way: Way::Waits { token_hash: own.key } });
    let mut session = Session::connect(TcpStream::connect(mac.at.unwrap()).unwrap(), &own, Purpose::Link, Arc::new(|_| true), SOON).unwrap();
    session.send(&serde_json::json!({"say": "good-day", "protocol": PROTOCOL + 1, "new": true})).unwrap();
    assert!(matches!(session.receive(), Ok(Greeting::No { why: Trouble::OtherVersion })));
    let start = ToProgram::Start { protocol: PROTOCOL + 1, name: "x".into(), key: None, listen: None, computers: vec![] };
    assert_eq!(Node::start(start, quick(), Box::new(|_| ())).err(), Some(Trouble::OtherVersion));
}

#[test]
fn strangers_cannot_take_all_the_room() {
    let (mac, windows, ..) = pair();
    let at = mac.at.unwrap();
    let silent: Vec<TcpStream> = (0..40).map(|_| TcpStream::connect(at).unwrap()).collect();
    // The link that runs goes on as before.
    send(&windows, mac.key, 1, live(0, "still here".into()));
    assert_eq!(got(&mac), live(0, "still here".into()));
    assert!(mac.node.0.state().unknown <= MOST_UNKNOWN);
    drop(silent);
    let left = Instant::now() + SOON;
    while mac.node.0.state().unknown > 0 {
        assert!(Instant::now() < left, "their room is free again");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn too_much_that_waits_ends_the_link_and_is_told() {
    let mac = Side::with("Mac", Pace { beat: Beat { every: Duration::from_millis(100), gone: Duration::from_secs(60) }, ..quick() }, None, Some("127.0.0.1:0"), vec![]);
    let own = Own::read(&Own::generate()).unwrap();
    let token = Secret::new("1".repeat(64));
    mac.node.0.state().computers.insert(own.key, Computer { key: own.key, name: "x".into(), way: Way::Waits { token_hash: token_hash(&token) } });
    let mut session = Session::connect(TcpStream::connect(mac.at.unwrap()).unwrap(), &own, Purpose::Link, Arc::new(|_| true), SOON).unwrap();
    session.send(&Greeting::Hello { protocol: PROTOCOL, name: "x".into(), token: Some(token), can: vec![], at: vec![] }).unwrap();
    mac.connected();
    // The other side reads nothing.
    for number in 0..6 {
        send(&mac, own.key, number, live(0, "x".repeat(7_000_000)));
    }
    let mut told: Vec<u64> = Vec::new();
    let mut why = None;
    while told.len() < 6 || why.is_none() {
        match mac.next() {
            FromProgram::Sent { number, .. } | FromProgram::NotSent { number, .. } => told.push(number),
            FromProgram::Disconnected { why: w, .. } => why = Some(w),
            other => panic!("{other:?}"),
        }
    }
    told.sort_unstable();
    assert_eq!((told, why), ((0..6).collect(), Some(Trouble::TooMuchWaiting)), "each is answered once");
}

#[test]
fn an_address_outside_is_not_even_tried() {
    let windows = Side::windows();
    for (address, why) in [("8.8.8.8:1", PairingTrouble::NotPrivate), ("127.0.0.1:1", PairingTrouble::NotReached), ("no address", PairingTrouble::NotReached)] {
        windows.node.hear(ToProgram::JoinPairing { address: address.into(), pin: Secret::new("1".into()) }).unwrap();
        assert_eq!(windows.failed(), (why, false), "{address}");
    }
}

// ---- What the review of 2026-12-20 found ----

/// A computer that `mac` knows, without a program behind it.
struct Peer {
    own: Own,
    token: Secret,
}

impl Peer {
    fn known() -> (Peer, Computer) {
        let peer = Peer { own: Own::read(&Own::generate()).unwrap(), token: Secret::new(hex(&*random::<32>())) };
        let computer = Computer { key: peer.own.key, name: "peer".into(), way: Way::Waits { token_hash: token_hash(&peer.token) } };
        (peer, computer)
    }

    fn reach(&self, at: SocketAddr, purpose: Purpose) -> Option<Session> {
        Session::connect(TcpStream::connect(at).ok()?, &self.own, purpose, Arc::new(|_| true), SOON).ok()
    }

    /// With the token it had first.
    fn enter(&self, at: SocketAddr) -> Option<Session> {
        let mut session = self.reach(at, Purpose::Link)?;
        session.send(&Greeting::Hello { protocol: PROTOCOL, name: "peer".into(), token: Some(self.token.clone()), can: vec![], at: vec![] }).ok()?;
        matches!(session.receive(), Ok(Greeting::Hello { .. })).then_some(session)
    }

    /// Pairs with `mac` until it has a new token, which it does not say.
    fn pair_until_token(&self, mac: &Side) -> (Session, Secret) {
        use crate::jpake::{First, Place};
        use serde_json::{Value, json};
        let pin = mac.pin();
        let mut session = self.reach(mac.at.unwrap(), Purpose::Pairing).unwrap();
        let mut numbers = |bytes: &mut [u8; 64]| *bytes = *random();
        let who = |role: &[u8], key: &Bytes32| [role, &key.0].concat();
        let place = Place { me: who(b"connects", &self.own.key), other: who(b"listens", &mac.key), session: session.binding().unwrap() };
        let mut ask = |word: Value, answer: &str| {
            session.send(&word).unwrap();
            let heard: Value = session.receive().unwrap();
            assert_eq!(heard["say"], answer);
            heard
        };
        let (first, round) = First::new(pin.reveal(), place, &mut numbers).unwrap();
        let heard = ask(json!({"say": "begin", "protocol": PROTOCOL, "round": round}), "round1");
        let (second, round) = first.hear(&serde_json::from_value(heard["round"].clone()).unwrap(), &mut numbers).unwrap();
        let heard = ask(json!({"say": "round2", "round": round}), "round2");
        let code = second.hear(&serde_json::from_value(heard["round"].clone()).unwrap()).unwrap().mine;
        ask(json!({"say": "confirm", "code": code}), "confirm");
        ask(json!({"say": "name", "name": "peer"}), "name");
        mac.agree(true);
        ask(json!({"say": "agree", "yes": true}), "agree");
        let token: Value = session.receive().unwrap();
        assert_eq!(token["say"], "token");
        (session, Secret::new(token["token"].as_str().unwrap().into()))
    }
}

#[test]
fn revoking_holds_while_the_same_computer_pairs_anew() {
    let (peer, computer) = Peer::known();
    let mac = Side::with("Mac", quick(), None, Some("127.0.0.1:0"), vec![computer.clone()]);
    let at = mac.at.unwrap();
    // It goes away instead of saying that it has the token: what was known before counts on.
    drop(peer.pair_until_token(&mac));
    mac.failed();
    assert_eq!(mac.node.0.state().computers.get(&peer.own.key), Some(&computer));
    // The same, but the person takes it out before that.
    let (session, _) = peer.pair_until_token(&mac);
    mac.node.hear(ToProgram::Revoke { key: peer.own.key }).unwrap();
    assert!(peer.enter(at).is_none());
    drop(session);
    mac.failed();
    assert!(mac.node.0.state().computers.is_empty(), "the old one is not put back");
    assert!(peer.enter(at).is_none());
}

#[test]
fn revoking_ends_a_pairing_that_runs_on_either_side() {
    // Who revokes, and whether that person has agreed to the new pairing before.
    for (mac_revokes, agreed) in [(true, false), (true, true), (false, false), (false, true)] {
        let (mac, windows, ..) = pair();
        let pin = mac.pin();
        windows.join(mac.at.unwrap(), pin.reveal());
        let (one, two) = if mac_revokes { (&mac, &windows) } else { (&windows, &mac) };
        if agreed {
            one.agree(true);
            while one.node.0.state().question.is_some() {
                thread::sleep(Duration::from_millis(1));
            }
        } else {
            one.until(|s| matches!(s, FromProgram::Agree { .. }).then_some(()));
        }
        one.node.hear(ToProgram::Revoke { key: two.key }).unwrap();
        two.agree(true);
        one.failed();
        two.failed();
        assert!(one.node.0.state().computers.is_empty(), "{mac_revokes} {agreed}");
    }
}

#[test]
fn a_slow_app_stops_nothing_for_ever() {
    for replace in [false, true] {
        let ((p, of_p), (q, of_q)) = (Peer::known(), Peer::known());
        let (send, says) = channel();
        let slow = of_q.key;
        let start = ToProgram::Start { protocol: PROTOCOL, name: "Mac".into(), key: None, listen: Some("127.0.0.1:0".parse().unwrap()), computers: vec![of_p, of_q] };
        let say = move |said: FromProgram| {
            let wait = matches!(&said, FromProgram::Connected { key, .. } if *key == slow);
            let _ = send.send(said);
            if wait {
                thread::sleep(Duration::from_millis(600));
            }
        };
        let node = Node::start(start, quick(), Box::new(say)).unwrap();
        let connected = |key: Bytes32| {
            let until = Instant::now() + SOON;
            while let Ok(said) = says.recv_timeout(until.saturating_duration_since(Instant::now())) {
                match said {
                    FromProgram::Connected { key: k, .. } if k == key => return true,
                    _ => {}
                }
            }
            false
        };
        let at = node.0.listens.unwrap();
        let first = p.enter(at).unwrap();
        assert!(connected(p.own.key));
        // The app is busy with q while p's connection ends, and while another one of p comes or all ends.
        let _q = q.enter(at).unwrap();
        assert!(connected(q.own.key));
        if replace {
            let _second = p.enter(at).unwrap();
            thread::sleep(Duration::from_millis(50));
            drop(first);
            assert!(connected(p.own.key));
            let _third = p.enter(at).unwrap();
            assert!(connected(p.own.key), "later ones are still told");
        } else {
            drop(first);
            thread::sleep(Duration::from_millis(50));
        }
        let (done, ended) = channel();
        thread::spawn(move || {
            node.end();
            let _ = done.send(());
        });
        assert!(ended.recv_timeout(SOON).is_ok(), "the end comes: {replace}");
    }
}

#[test]
fn a_join_that_fails_leaves_the_pairing_of_the_listening_side_alone() {
    let (mac, windows) = (Side::mac(), Side::windows());
    let pin = mac.pin();
    windows.join(mac.at.unwrap(), pin.reveal());
    mac.agree(true);
    while mac.node.0.state().question.is_some() {
        thread::sleep(Duration::from_millis(1));
    }
    mac.join("127.0.0.1:1".parse().unwrap(), "000000");
    assert_eq!(mac.failed().0, PairingTrouble::NotReached);
    let begun = Instant::now();
    mac.node.hear(ToProgram::ClosePairing).unwrap();
    mac.failed();
    assert!(begun.elapsed() < quick().agree / 2, "at once, and not when the other person was asked for too long");
}

#[test]
fn a_pin_is_not_typed_at_strange_computers_for_ever() {
    let (mac, windows) = (Side::mac(), Side::windows());
    for n in 0..10 {
        let pin = mac.pin();
        windows.join(mac.at.unwrap(), &another(&pin));
        assert_eq!((mac.failed().0, windows.failed().0), (PairingTrouble::WrongPin, PairingTrouble::WrongPin), "{n}");
        mac.node.0.state().wrong.clear();
    }
    let pin = mac.pin();
    windows.join(mac.at.unwrap(), pin.reveal());
    assert_eq!(windows.failed(), (PairingTrouble::ClosedForAnHour, false), "also the right one: each is a guess for whoever answers");
}

#[test]
fn who_breaks_the_rules_before_a_guess_is_told_that_the_pin_still_counts() {
    let mac = Side::mac();
    mac.pin();
    let (peer, _) = Peer::known();
    let mut session = peer.reach(mac.at.unwrap(), Purpose::Pairing).unwrap();
    let place = crate::jpake::Place { me: vec![1], other: vec![2], session: [0; 32] };
    let (_, round) = crate::jpake::First::new("1", place, &mut |bytes| *bytes = *random()).unwrap();
    session.send(&serde_json::json!({"say": "begin", "protocol": PROTOCOL, "round": round})).unwrap();
    let answer: serde_json::Value = session.receive().unwrap();
    assert_eq!((&answer["why"], &answer["open"]), (&"broken".into(), &true.into()));
}

#[test]
fn the_signs_are_too_many_to_be_made_to_fit() {
    let (mac, windows) = (Side::mac(), Side::windows());
    let mut seen = Vec::new();
    for _ in 0..2 {
        let pin = mac.pin();
        windows.join(mac.at.unwrap(), pin.reveal());
        let (one, two) = (mac.agree(false).1, windows.agree(false).1);
        assert_eq!(one, two);
        assert!(one.bytes().filter(u8::is_ascii_hexdigit).count() >= 20, "{one}");
        mac.failed();
        windows.failed();
        seen.push(one);
    }
    assert_ne!(seen[0], seen[1], "made from the session too, so nobody can look for fitting keys before");
}

#[test]
fn a_late_yes_does_not_answer_the_next_question() {
    let (mac, windows) = (Side::mac(), Side::windows());
    let ask = || {
        let pin = mac.pin();
        windows.join(mac.at.unwrap(), pin.reveal());
        mac.until(|s| if let FromProgram::Agree { number, .. } = s { Some(number) } else { None })
    };
    let old = ask();
    mac.node.hear(ToProgram::ClosePairing).unwrap();
    windows.agree(true);
    mac.failed();
    windows.failed();
    let new = ask();
    mac.node.hear(ToProgram::Agreed { number: old, yes: true }).unwrap();
    assert!(mac.node.0.state().question.is_some());
    mac.node.hear(ToProgram::Agreed { number: new, yes: true }).unwrap();
    windows.agree(true);
    assert_eq!(mac.paired().key, windows.key);
}

#[test]
fn what_a_stranger_claims_is_marked() {
    let claimed = |side: &Side| side.until(|s| if let FromProgram::PairingFailed { claimed, .. } = s { Some(claimed) } else { None });
    let (mac, windows) = (Side::mac(), Side::windows());
    windows.join(mac.at.unwrap(), "000000");
    assert!(claimed(&windows), "that no PIN is shown there");
    let pin = mac.pin();
    windows.join(mac.at.unwrap(), &another(&pin));
    assert_eq!((claimed(&mac), claimed(&windows)), (false, true), "who counts the PIN knows; the other one is told");
    windows.join(mac.at.unwrap(), pin.reveal());
    mac.agree(false);
    windows.agree(true);
    assert_eq!((claimed(&mac), claimed(&windows)), (false, false), "it has shown that it knows the PIN");
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum End {
    Leaves,
    PersonCloses,
    PersonRevokes,
    /// It has said that it has the token, but holds the connection; then the person closes the window.
    KeptThenPersonCloses,
}

/// After the app heard that pairing failed, there is no link with that computer and none can be opened, unless
/// it was paired before; then only as before.
#[test]
fn a_pairing_that_failed_lets_nobody_in() {
    for known in [false, true] {
        for end in [End::Leaves, End::PersonCloses, End::PersonRevokes, End::KeptThenPersonCloses] {
            let (mut peer, computer) = Peer::known();
            let mac = Side::with("Mac", quick(), None, Some("127.0.0.1:0"), if known { vec![computer] } else { vec![] });
            let (at, key) = (mac.at.unwrap(), peer.own.key);
            let (mut session, token) = peer.pair_until_token(&mac);
            let old = std::mem::replace(&mut peer.token, token);
            // It tries its token before it says that it has it.
            let early = peer.enter(at);
            match end {
                End::Leaves => drop(session),
                End::PersonCloses => mac.node.hear(ToProgram::ClosePairing).unwrap(),
                End::PersonRevokes => mac.node.hear(ToProgram::Revoke { key }).unwrap(),
                End::KeptThenPersonCloses => {
                    session.send(&serde_json::json!({"say": "kept"})).unwrap();
                    thread::sleep(Duration::from_millis(200));
                    mac.node.hear(ToProgram::ClosePairing).unwrap();
                }
            }
            let paired = mac.until(|s| match s {
                FromProgram::Paired { .. } => Some(true),
                FromProgram::PairingFailed { .. } => Some(false),
                _ => None,
            });
            assert_eq!(paired, end == End::KeptThenPersonCloses, "{known} {end:?}");
            assert_eq!(peer.enter(at).is_some(), paired, "{known} {end:?}: with the new token");
            if !paired {
                assert!(early.is_none() && mac.node.0.state().live.is_empty(), "{known} {end:?}: a link from before");
            }
            peer.token = old;
            assert_eq!(peer.enter(at).is_some(), known && !paired && end != End::PersonRevokes, "{known} {end:?}: with the old token");
        }
    }
}

#[test]
fn the_app_hears_of_the_pairing_before_the_first_link() {
    let (mut peer, _) = Peer::known();
    let mac = Side::mac();
    let (mut session, token) = peer.pair_until_token(&mac);
    peer.token = token;
    session.send(&serde_json::json!({"say": "kept"})).unwrap();
    let until = Instant::now() + SOON;
    let _link = std::iter::repeat_with(|| peer.enter(mac.at.unwrap())).take_while(|_| Instant::now() < until).flatten().next().expect("it gets in");
    assert!(matches!(mac.next(), FromProgram::Paired { .. }));
    assert!(matches!(mac.next(), FromProgram::Connected { .. }));
}

// ---- The promises of 1.3.0, each with a test of its own (CD-140) ----

// issue: CD-140
#[test]
fn a_pin_is_shown_for_two_minutes() {
    assert_eq!((Pace::default().pin, Pace::default().agree), (Duration::from_secs(120), Duration::from_secs(120)));
    let mac = Side::with("Mac", Pace { pin: Pace::default().pin, ..quick() }, None, Some("127.0.0.1:0"), vec![]);
    mac.node.hear(ToProgram::OpenPairing).unwrap();
    let (pin, seconds) = mac.until(|s| if let FromProgram::PairingOpen { pin, seconds } = s { Some((pin, seconds)) } else { None });
    assert_eq!((pin.reveal().len(), seconds), (6, 120));
}

#[test]
fn the_token_has_256_random_bits_and_the_listener_keeps_only_its_hash() {
    let (mut peer, _) = Peer::known();
    let mac = Side::mac();
    let (mut session, token) = peer.pair_until_token(&mac);
    assert!(token.reveal().len() == 64 && token.reveal().bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
    peer.token = token.clone();
    session.send(&serde_json::json!({"say": "kept"})).unwrap();
    let computer = mac.paired();
    assert_eq!(computer.way, Way::Waits { token_hash: token_hash(&token) });
    assert!(!format!("{computer:?}").contains(token.reveal()), "the token itself is not kept");
}

#[test]
fn at_most_eight_computers_are_paired() {
    let known = |n: usize| (0..n).map(|_| Peer::known().1).collect::<Vec<_>>();
    let start = |computers| ToProgram::Start { protocol: PROTOCOL, name: "Mac".into(), key: None, listen: None, computers };
    assert_eq!(Node::start(start(known(MOST_COMPUTERS + 1)), quick(), Box::new(|_| ())).err(), Some(Trouble::BadStart));
    assert_eq!(MOST_COMPUTERS, 8);

    // The eighth is paired; then no PIN is shown, and none is typed.
    let mac = Side::with("Mac", quick(), None, Some("127.0.0.1:0"), known(MOST_COMPUTERS - 1));
    let (mut peer, _) = Peer::known();
    let (mut session, token) = peer.pair_until_token(&mac);
    peer.token = token;
    session.send(&serde_json::json!({"say": "kept"})).unwrap();
    assert_eq!(mac.paired().key, peer.own.key);
    mac.node.hear(ToProgram::OpenPairing).unwrap();
    assert_eq!(mac.failed().0, PairingTrouble::TooManyComputers);
    let windows = Side::with("Windows", quick(), None, None, known(MOST_COMPUTERS));
    windows.join(mac.at.unwrap(), "123456");
    assert_eq!(windows.failed().0, PairingTrouble::TooManyComputers);
}

#[test]
fn tailscale_addresses_are_refused_with_switch_off_and_report_tailscale_off_in_v2() {
    let (send, says) = channel();
    let start = ToProgram::Start { protocol: PROTOCOL, name: "Win".into(), key: None, listen: None, computers: vec![] };
    let node = Node::start_app(start, quick(), true, Box::new(move |said| drop(send.send(said)))).unwrap();
    let _ = says.recv_timeout(SOON).unwrap(); // Ready
    for addr in ["100.64.0.1:47531", "[fd7a:115c:a1e0::1]:47531", "[::ffff:100.64.0.1]:47531"] {
        node.hear(ToProgram::JoinPairing { address: addr.into(), pin: Secret::new("123456".into()) }).unwrap();
        let failed = std::iter::repeat_with(|| says.recv_timeout(SOON).unwrap())
            .find_map(|s| if let FromProgram::PairingFailed { why, .. } = s { Some(why) } else { None })
            .unwrap();
        assert_eq!(failed, PairingTrouble::TailscaleOff, "{addr}");
    }
    // Non-Tailscale home IPv6 ULA is NOT blocked as TailscaleOff.
    node.hear(ToProgram::JoinPairing { address: "[fd00::1]:47531".into(), pin: Secret::new("123456".into()) }).unwrap();
    let failed = std::iter::repeat_with(|| says.recv_timeout(SOON).unwrap())
        .find_map(|s| if let FromProgram::PairingFailed { why, .. } = s { Some(why) } else { None })
        .unwrap();
    assert_eq!(failed, PairingTrouble::NotReached, "home LAN IPv6 ULA stays allowed");
    node.end();
}

#[test]
fn v2_app_gets_peer_capabilities_and_races_to_a_good_address() {
    let (send_a, says_a) = channel();
    let (send_b, says_b) = channel();
    let mac = Node::start_app(
        ToProgram::Start { protocol: PROTOCOL, name: "Mac".into(), key: None, listen: Some("127.0.0.1:0".parse().unwrap()), computers: vec![] },
        quick(),
        true,
        Box::new(move |s| drop(send_a.send(s))),
    )
    .unwrap();
    let FromProgram::Ready { key: mac_key, listens: Some(mac_at), .. } = says_a.recv_timeout(SOON).unwrap() else { panic!() };
    let own_b_secret = Own::generate();
    let own_b = Own::read(&own_b_secret).unwrap();
    let token = Secret::new("2".repeat(64));
    mac.0.state().computers.insert(own_b.key, Computer { key: own_b.key, name: "Win".into(), way: Way::Waits { token_hash: token_hash(&token) } });
    let of_mac = Computer { key: mac_key, name: "Mac".into(), way: Way::Connects { address: "127.0.0.1:1".into(), token } };
    let win = Node::start_app(
        ToProgram::Start { protocol: PROTOCOL, name: "Win".into(), key: Some(own_b_secret), listen: None, computers: vec![] },
        quick(),
        true,
        Box::new(move |s| drop(send_b.send(s))),
    )
    .unwrap();
    let _ = says_b.recv_timeout(SOON).unwrap();
    // Register peer with a dead typed address, then provide a dead candidate before the working one via ToProgram::Addresses.
    win.0.state().computers.insert(mac_key, of_mac.clone());
    win.hear(ToProgram::Addresses { key: mac_key, at: vec!["127.0.0.1:47539".into(), mac_at.to_string()] }).unwrap();
    win.0.clone().keep_connected(of_mac);
    let mut got_peer = false;
    let mut got_addr = false;
    let deadline = Instant::now() + SOON;
    while Instant::now() < deadline && !(got_peer && got_addr) {
        if let Ok(said) = says_b.recv_timeout(Duration::from_millis(100)) {
            match said {
                FromProgram::Peer { key, commands } if key == mac_key && commands => got_peer = true,
                FromProgram::Addresses { key, at } if key == mac_key && at.first().map(String::as_str) == Some(&mac_at.to_string()) => got_addr = true,
                _ => {}
            }
        }
    }
    assert!(got_peer, "expected Peer with commands=true on karya-link-2");
    assert!(got_addr, "expected Addresses promoted with winning address first");
    win.end();
    mac.end();
}

#[test]
fn v1_link_refuses_can_and_at_fields_in_greeting() {
    let mac = Side::mac();
    let own = Own::read(&Own::generate()).unwrap();
    let token = Secret::new("3".repeat(64));
    mac.node.0.state().computers.insert(own.key, Computer { key: own.key, name: "x".into(), way: Way::Waits { token_hash: token_hash(&token) } });
    let mut session = Session::connect(TcpStream::connect(mac.at.unwrap()).unwrap(), &own, Purpose::Link, Arc::new(|_| true), SOON).unwrap();
    session.send(&Greeting::Hello { protocol: PROTOCOL, name: "x".into(), token: Some(token), can: vec!["pack".into()], at: vec![] }).unwrap();
    assert!(matches!(session.receive(), Ok(Greeting::No { why: Trouble::Broken })));
}

#[test]
fn race_connect_does_not_wait_for_blackhole_loser() {
    // Unresponsive listener: accepts TCP and never speaks TLS, forcing the loser to block up to `greeting` (10 s).
    let blackhole = TcpListener::bind("127.0.0.1:0").unwrap();
    let blackhole_at = blackhole.local_addr().unwrap();
    let stop_hole = Arc::new(AtomicBool::new(false));
    let stop_hole_t = stop_hole.clone();
    let hole_thread = thread::spawn(move || {
        if let Ok((stream, _)) = blackhole.accept() {
            let until = Instant::now() + Duration::from_secs(12);
            while !stop_hole_t.load(Ordering::SeqCst) && Instant::now() < until {
                thread::sleep(Duration::from_millis(20));
            }
            drop(stream);
        }
    });

    let (send_a, says_a) = channel();
    let (send_b, says_b) = channel();
    let pace = Pace {
        greeting: Duration::from_secs(10),
        race_delay: Duration::from_millis(500),
        ..quick()
    };
    let mac = Node::start_app(
        ToProgram::Start { protocol: PROTOCOL, name: "Mac".into(), key: None, listen: Some("127.0.0.1:0".parse().unwrap()), computers: vec![] },
        pace,
        true,
        Box::new(move |s| drop(send_a.send(s))),
    )
    .unwrap();
    let FromProgram::Ready { key: mac_key, listens: Some(mac_at), .. } = says_a.recv_timeout(SOON).unwrap() else { panic!() };
    let own_b_secret = Own::generate();
    let own_b = Own::read(&own_b_secret).unwrap();
    let token = Secret::new("4".repeat(64));
    mac.0.state().computers.insert(own_b.key, Computer { key: own_b.key, name: "Win".into(), way: Way::Waits { token_hash: token_hash(&token) } });
    let of_mac = Computer { key: mac_key, name: "Mac".into(), way: Way::Connects { address: blackhole_at.to_string(), token } };
    let win = Node::start_app(
        ToProgram::Start { protocol: PROTOCOL, name: "Win".into(), key: Some(own_b_secret), listen: None, computers: vec![] },
        pace,
        true,
        Box::new(move |s| drop(send_b.send(s))),
    )
    .unwrap();
    let _ = says_b.recv_timeout(SOON).unwrap();
    win.0.state().computers.insert(mac_key, of_mac.clone());
    win.hear(ToProgram::Addresses { key: mac_key, at: vec![blackhole_at.to_string(), mac_at.to_string()] }).unwrap();

    let begun = Instant::now();
    win.0.clone().keep_connected(of_mac);
    let connected = std::iter::repeat_with(|| says_b.recv_timeout(Duration::from_secs(5)).expect("connected promptly"))
        .find(|s| matches!(s, FromProgram::Connected { key, .. } if *key == mac_key));
    let elapsed = begun.elapsed();
    assert!(connected.is_some());
    eprintln!("race_connect_does_not_wait_for_blackhole_loser: connected in {:.1} ms", elapsed.as_secs_f64() * 1000.0);
    assert!(elapsed < Duration::from_secs(2), "winner waited on blackhole loser: {elapsed:?}");

    stop_hole.store(true, Ordering::SeqCst);
    let _ = TcpStream::connect_timeout(&blackhole_at, Duration::from_millis(200));
    win.end();
    mac.end();
    let _ = hole_thread.join();
}
