//! Everything the program does for its app: who may come in, the running links, pairing, connecting again.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io;
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use ks_code_connected_wire::{Bytes32, Computer, FromProgram, MOST_COMPUTERS, Message, PROTOCOL, PairingTrouble, Secret, ToProgram, Trouble, Way, is_computer_name};
use rustls::ServerConfig;
use serde::{Deserialize, Serialize};

use crate::link::{Beat, Hears, Link, Ready};
use crate::pairing::{self, AGREE, Desk, Ended, Guard, token_hash};
use crate::tls::{KeyTrouble, Own, Purpose, Session, is_private, key_trouble, random, read};

/// Wrong PINs before it is gone.
const TRIES: u32 = 3;
/// Wrong ones within [`HOUR`] before there is no pairing for the rest of it: as many typed on the other
/// computer as typed here, whatever the address.
const MOST_WRONG: usize = 10;
const HOUR: Duration = Duration::from_secs(3600);
/// Connections that nobody is known to be behind.
const MOST_UNKNOWN: usize = 4;

/// All times, so that tests need not wait.
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    pub beat: Beat,
    /// For TLS and the greeting.
    pub greeting: Duration,
    /// How long a PIN is shown.
    pub pin: Duration,
    pub agree: Duration,
    /// Before connecting again; it doubles up to the second.
    pub again: Duration,
    pub again_most: Duration,
}

impl Default for Pace {
    fn default() -> Pace {
        Pace {
            beat: Beat { every: Duration::from_secs(15), gone: Duration::from_secs(45) },
            greeting: Duration::from_secs(10),
            pin: Duration::from_secs(120),
            agree: AGREE,
            again: Duration::from_secs(1),
            again_most: Duration::from_secs(60),
        }
    }
}

pub type Say = Box<dyn Fn(FromProgram) + Send + Sync>;

/// The first message of both sides on a link.
#[derive(Serialize, Deserialize)]
#[serde(tag = "say", rename_all = "kebab-case", deny_unknown_fields)]
enum Greeting {
    Hello {
        protocol: u32,
        name: String,
        /// Only from the side that connects.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<Secret>,
    },
    No { why: Trouble },
}

struct Live {
    number: u64,
    link: Link,
}

/// A PIN that is shown.
struct Shown {
    number: u64,
    pin: Secret,
    until: Instant,
    tries: u32,
    /// Somebody tries it now.
    busy: bool,
}

/// A pairing that runs. Who pairs may go on only while it is still in [`State`].
struct Talk {
    number: u64,
    /// The other computer and the connection, once there is one.
    with: Option<(Bytes32, TcpStream)>,
}

/// What the person is asked.
struct Question {
    number: u64,
    /// The number of its [`Talk`].
    talk: u64,
    answer: Sender<bool>,
}

#[derive(Default)]
struct State {
    computers: BTreeMap<Bytes32, Computer>,
    live: HashMap<Bytes32, Live>,
    /// Each link, shown PIN, pairing and question has its own.
    numbers: u64,
    shown: Option<Shown>,
    wrong: VecDeque<Instant>,
    /// Wrong PINs that were typed here.
    typed: VecDeque<Instant>,
    /// The other computer types this one's PIN.
    coming: Option<Talk>,
    /// This one typed the other one's. `joining` ends later, with its thread.
    going: Option<Talk>,
    joining: bool,
    question: Option<Question>,
    unknown: usize,
    over: bool,
}

impl State {
    fn next(&mut self) -> u64 {
        self.numbers += 1;
        self.numbers
    }

    /// The person wants no more of it. While they are asked this counts as a no, and the other side is told so.
    /// Otherwise the two programs are talking, and the connection is cut.
    fn cancel(&mut self, talk: Option<Talk>) {
        let Some(talk) = talk else { return };
        if self.question.take_if(|q| q.talk == talk.number).is_none()
            && let Some((_, socket)) = talk.with
        {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }

    /// Whether the PIN `number` still counts; none: whichever is shown.
    fn open(&self, number: Option<u64>) -> bool {
        let shown = self.shown.as_ref().filter(|s| number.is_none_or(|n| n == s.number));
        self.wrong.len() < MOST_WRONG && shown.is_some_and(|s| s.tries > 0 && s.until > Instant::now())
    }
}

/// Forgets what is older than an hour.
fn within_hour(wrong: &mut VecDeque<Instant>) {
    let now = Instant::now();
    wrong.retain(|at| now.duration_since(*at) < HOUR);
}

fn is_talk(talk: &Option<Talk>, number: u64) -> bool {
    talk.as_ref().is_some_and(|t| t.number == number)
}

struct Inner {
    own: Own,
    name: String,
    say: Say,
    pace: Pace,
    listens: Option<SocketAddr>,
    state: Mutex<State>,
    changed: Condvar,
    /// Held while a link takes the place of another, so that the app hears of both in their order.
    order: Mutex<()>,
}

/// The running program. Letting go of it does not end it; [`Node::end`] does.
#[derive(Clone)]
pub struct Node(Arc<Inner>);

impl Node {
    /// The first line of the app. Everything from then on goes to [`Node::hear`].
    pub fn start(first: ToProgram, pace: Pace, say: Say) -> Result<Node, Trouble> {
        let ToProgram::Start { protocol, name, key, listen, computers } = first else { return Err(Trouble::BadStart) };
        if protocol != PROTOCOL {
            return Err(Trouble::OtherVersion);
        }
        if !is_computer_name(&name) || computers.len() > MOST_COMPUTERS {
            return Err(Trouble::BadStart);
        }
        let new_key = key.is_none().then(Own::generate);
        let own = key.as_ref().or(new_key.as_ref()).and_then(Own::read).ok_or(Trouble::BadStart)?;
        let listener = listen.map(TcpListener::bind).transpose().map_err(|_| Trouble::CannotListen)?;
        let listens = listener.as_ref().map(TcpListener::local_addr).transpose().map_err(|_| Trouble::CannotListen)?;
        let key = own.key;
        let state = State { computers: computers.into_iter().map(|c| (c.key, c)).collect(), ..State::default() };
        let node = Node(Arc::new(Inner { own, name, say, pace, listens, state: Mutex::new(state), changed: Condvar::new(), order: Mutex::new(()) }));
        (node.0.say)(FromProgram::Ready { key, new_key, listens });
        if let Some(listener) = listener {
            let inner = node.0.clone();
            thread::spawn(move || inner.accept_all(&listener));
        }
        let all: Vec<Computer> = node.0.state().computers.values().cloned().collect();
        for computer in all {
            node.0.clone().keep_connected(computer);
        }
        Ok(node)
    }

    pub fn hear(&self, said: ToProgram) -> Result<(), Trouble> {
        let inner = &self.0;
        match said {
            ToProgram::Start { .. } => return Err(Trouble::BadStart),
            ToProgram::OpenPairing => inner.clone().show_pin(),
            ToProgram::JoinPairing { address, pin } => {
                let talk = {
                    let mut state = inner.state();
                    if state.joining {
                        None
                    } else {
                        state.joining = true;
                        let number = state.next();
                        state.going = Some(Talk { number, with: None });
                        Some(number)
                    }
                };
                let Some(talk) = talk else {
                    inner.failed(PairingTrouble::Busy.into());
                    return Ok(());
                };
                let inner = inner.clone();
                thread::spawn(move || inner.join(talk, address, &pin));
            }
            ToProgram::Agreed { number, yes } => {
                if let Some(question) = inner.state().question.take_if(|q| q.number == number) {
                    let _ = question.answer.send(yes);
                }
            }
            ToProgram::ClosePairing => {
                let mut state = inner.state();
                state.shown = None;
                let (coming, going) = (state.coming.take(), state.going.take());
                state.cancel(coming);
                state.cancel(going);
            }
            ToProgram::Send { to, number, message } => {
                let link = inner.state().live.get(&to).map(|l| l.link.clone());
                // One that the other side would refuse is not sent either.
                if !link.zip(message.write().ok()).is_some_and(|(l, json)| l.send(number, json)) {
                    (inner.say)(FromProgram::NotSent { to, number });
                }
            }
            ToProgram::Revoke { key } => {
                let link = {
                    let mut state = inner.state();
                    state.computers.remove(&key);
                    // It must not come back by a pairing that runs.
                    let with = |talk: &mut Talk| talk.with.as_ref().is_some_and(|(k, _)| *k == key);
                    let (coming, going) = (state.coming.take_if(with), state.going.take_if(with));
                    state.cancel(coming);
                    state.cancel(going);
                    state.live.get(&key).map(|l| l.link.clone())
                };
                inner.changed.notify_all();
                if let Some(link) = link {
                    link.end(Trouble::Revoked);
                }
            }
        }
        Ok(())
    }

    pub fn end(&self) {
        let links: Vec<Link> = {
            let mut state = self.0.state();
            state.over = true;
            state.live.values().map(|l| l.link.clone()).collect()
        };
        for link in links {
            link.end(Trouble::Lost);
        }
        self.0.changed.notify_all();
        // Wakes the thread that waits for somebody to come.
        if let Some(at) = self.0.listens {
            let _ = TcpStream::connect_timeout(&at, Duration::from_millis(200));
        }
    }
}

impl Inner {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn failed(&self, Ended { why, open, claimed }: Ended) {
        (self.say)(FromProgram::PairingFailed { why, open, claimed });
    }

    // ---- Coming in ----

    fn accept_all(self: Arc<Self>, listener: &TcpListener) {
        let door = {
            let inner = self.clone();
            // Somebody new only while a PIN is shown; what for, the session says afterwards.
            Arc::new(move |key: &Bytes32| {
                let state = inner.state();
                state.computers.get(key).is_some_and(|c| matches!(c.way, Way::Waits { .. })) || state.shown.is_some()
            })
        };
        let config = self.own.listening(door);
        loop {
            let Ok((stream, from)) = listener.accept() else {
                thread::sleep(Duration::from_millis(100)); // such as too many open files
                continue;
            };
            {
                let mut state = self.state();
                if state.over {
                    return;
                }
                if !is_private(from.ip()) || state.unknown >= MOST_UNKNOWN {
                    continue;
                }
                state.unknown += 1;
            }
            let (inner, config) = (self.clone(), config.clone());
            thread::spawn(move || inner.came_in(stream, config));
        }
    }

    fn came_in(self: Arc<Self>, stream: TcpStream, config: Arc<ServerConfig>) {
        let known = match Session::accept(stream, config, self.pace.greeting) {
            Ok(session) if session.purpose == Purpose::Link => self.greet(session),
            Ok(session) => {
                self.pair(session);
                None
            }
            Err(_) => None, // whoever it was
        };
        self.state().unknown -= 1;
        if let Some((session, name)) = known {
            self.run(session, name);
        }
    }

    /// Looks at the token, and greets back.
    fn greet(&self, mut session: Session) -> Option<(Session, String)> {
        /// The number first: another version may say hello in another way.
        #[derive(Deserialize)]
        struct Version {
            protocol: Option<u32>,
        }
        let hello = session.receive_bytes().ok()?;
        let why = if !matches!(read(&hello), Ok(Version { protocol: Some(PROTOCOL) })) {
            Trouble::OtherVersion
        } else {
            match read(&hello) {
                Ok(Greeting::Hello { name, token: Some(token), .. }) if is_computer_name(&name) => {
                    let hash = token_hash(&token);
                    let known = matches!(self.state().computers.get(&session.other), Some(Computer { way: Way::Waits { token_hash }, .. }) if *token_hash == hash);
                    if known && session.send(&Greeting::Hello { protocol: PROTOCOL, name: self.name.clone(), token: None }).is_ok() {
                        return Some((session, name));
                    }
                    Trouble::Revoked
                }
                _ => Trouble::Broken,
            }
        };
        let _ = session.send(&Greeting::No { why });
        session.close();
        None
    }

    // ---- Going out ----

    fn keep_connected(self: Arc<Self>, computer: Computer) {
        let Way::Connects { address, token } = computer.way.clone() else { return };
        thread::spawn(move || {
            let (mut wait, mut told) = (self.pace.again, None);
            loop {
                let begun = Instant::now();
                match self.connect(&computer.key, &address, &token) {
                    Ok((session, name)) => {
                        told = None;
                        self.run(session, name);
                        // One that ends at once is no reason to hurry.
                        if begun.elapsed() > self.pace.beat.every {
                            wait = self.pace.again;
                        }
                    }
                    Err(why) if told != Some(why) && self.still(&computer) => {
                        told = Some(why);
                        (self.say)(FromProgram::Disconnected { key: computer.key, why });
                    }
                    Err(_) => {}
                }
                // Between once and one and a half times, so that two do not meet again and again.
                let part = f64::from(u16::from_be_bytes(*random())) / f64::from(u16::MAX) / 2.0;
                let until = Instant::now() + wait.mul_f64(1.0 + part);
                wait = (wait * 2).min(self.pace.again_most);
                let mut state = self.state();
                loop {
                    if state.over || state.computers.get(&computer.key) != Some(&computer) {
                        return;
                    }
                    let Some(rest) = until.checked_duration_since(Instant::now()) else { break };
                    state = self.changed.wait_timeout(state, rest).unwrap().0;
                }
            }
        });
    }

    fn still(&self, computer: &Computer) -> bool {
        self.state().computers.get(&computer.key) == Some(computer)
    }

    fn connect(&self, key: &Bytes32, address: &str, token: &Secret) -> Result<(Session, String), Trouble> {
        let stream = self.reach(address).map_err(|_| Trouble::NotReached)?;
        let key = *key;
        let trouble = |e: io::Error| match (key_trouble(&e), e.kind()) {
            (Some(KeyTrouble::Other), _) => Trouble::OtherKey,
            (Some(KeyTrouble::NotTaken), _) => Trouble::Revoked,
            (_, io::ErrorKind::InvalidData) => Trouble::Broken,
            _ => Trouble::Lost,
        };
        let mut session = Session::connect(stream, &self.own, Purpose::Link, Arc::new(move |k| *k == key), self.pace.greeting).map_err(trouble)?;
        let hello = Greeting::Hello { protocol: PROTOCOL, name: self.name.clone(), token: Some(token.clone()) };
        // When this fails, the other side may have said why.
        let sent = session.send(&hello);
        let answer = session.receive::<serde_json::Value>().map_err(|e| trouble(match sent { Err(first) if key_trouble(&e).is_none() => first, _ => e }))?;
        match serde_json::from_value(answer) {
            Ok(Greeting::Hello { protocol: PROTOCOL, name, token: None }) if is_computer_name(&name) => Ok((session, name)),
            Ok(Greeting::Hello { .. }) => Err(Trouble::OtherVersion),
            Ok(Greeting::No { why }) => Err(why),
            Err(_) => Err(Trouble::Broken),
        }
    }

    fn reach(&self, address: &str) -> Result<TcpStream, PairingTrouble> {
        let found: Vec<SocketAddr> = address.to_socket_addrs().map_err(|_| PairingTrouble::NotReached)?.collect();
        let private: Vec<SocketAddr> = found.iter().copied().filter(|a| is_private(a.ip())).collect();
        if private.is_empty() && !found.is_empty() {
            return Err(PairingTrouble::NotPrivate);
        }
        private.iter().find_map(|a| TcpStream::connect_timeout(a, self.pace.greeting).ok()).ok_or(PairingTrouble::NotReached)
    }

    // ---- A running link ----

    fn run(&self, session: Session, name: String) {
        let key = session.other;
        let Ok(ready) = Ready::new(session) else { return };
        let number = {
            let _order = self.order.lock().unwrap();
            let link = ready.link();
            let (number, before) = {
                let mut state = self.state();
                // It may have been revoked since it greeted.
                if state.over || !state.computers.contains_key(&key) {
                    return;
                }
                let number = state.next();
                (number, state.live.insert(key, Live { number, link }))
            };
            // The newer one counts: the older may have been dead for a while without anyone noticing.
            if let Some(before) = before {
                before.link.end(Trouble::Lost);
                (self.say)(FromProgram::Disconnected { key, why: Trouble::Lost });
            }
            (self.say)(FromProgram::Connected { key, name });
            number
        };
        ready.run(self.pace.beat, &Heard { inner: self, key }, |why| {
            let _order = self.order.lock().unwrap();
            let mine = {
                let mut state = self.state();
                let mine = state.live.get(&key).is_some_and(|l| l.number == number);
                if mine {
                    state.live.remove(&key);
                }
                mine
            };
            if mine {
                (self.say)(FromProgram::Disconnected { key, why });
            }
        });
    }

    // ---- Pairing ----

    fn show_pin(self: Arc<Self>) {
        let (pin, number) = {
            let mut state = self.state();
            within_hour(&mut state.wrong);
            if state.wrong.len() >= MOST_WRONG {
                drop(state);
                return self.failed(PairingTrouble::ClosedForAnHour.into());
            }
            if state.computers.len() >= MOST_COMPUTERS {
                drop(state);
                return self.failed(PairingTrouble::TooManyComputers.into());
            }
            let (pin, number) = (pairing::new_pin(), state.next());
            state.shown = Some(Shown { number, pin: pin.clone(), until: Instant::now() + self.pace.pin, tries: TRIES, busy: false });
            (pin, number)
        };
        (self.say)(FromProgram::PairingOpen { pin, seconds: self.pace.pin.as_secs() });
        thread::spawn(move || {
            thread::sleep(self.pace.pin);
            let mut state = self.state();
            // While somebody tries it, what comes of that is told instead.
            if state.shown.as_ref().is_some_and(|s| s.number == number && !s.busy) {
                state.shown = None;
                drop(state);
                self.failed(PairingTrouble::TimeOver.into());
            }
        });
    }

    /// Somebody new came in.
    fn pair(self: &Arc<Self>, mut session: Session) {
        let Ok(socket) = session.socket() else { return };
        let talk = self.state().next();
        let desk = Counter { inner: self, talk, with: Mutex::new(Some((session.other, socket))), spent: Mutex::default() };
        let ended = pairing::listen(&mut session, &self.own.key, &self.name, &desk);
        session.close();
        let spent = desk.spent.into_inner().unwrap();
        let mut state = self.state();
        // Gone when the person ended it.
        let ours = state.coming.take_if(|t| t.number == talk).is_some();
        // It never got the PIN's turn.
        let Some(number) = spent.number else { return };
        let open = state.open(Some(number));
        if let Some(shown) = state.shown.as_mut().filter(|s| s.number == number) {
            shown.busy = false;
            if !open {
                state.shown = None;
            }
        }
        let paired = ended.and_then(|key| state.computers.get(&key).filter(|_| ours).cloned().ok_or(PairingTrouble::NotAgreed.into()));
        drop(state);
        match paired {
            Ok(computer) => (self.say)(FromProgram::Paired { computer }),
            // A wrong one that was not even a try is nothing to show.
            Err(_) if !spent.counted && open => {}
            Err(ended) => self.failed(Ended { open, ..ended }),
        }
    }

    /// The other computer shows a PIN.
    fn join(self: Arc<Self>, talk: u64, address: String, pin: &Secret) {
        let joined = self.try_join(talk, address, pin);
        {
            let mut state = self.state();
            state.joining = false;
            state.going.take_if(|t| t.number == talk);
        }
        match joined {
            Ok(computer) => {
                (self.say)(FromProgram::Paired { computer: computer.clone() });
                self.keep_connected(computer);
            }
            Err(ended) => self.failed(ended),
        }
    }

    fn try_join(&self, talk: u64, address: String, pin: &Secret) -> Result<Computer, Ended> {
        {
            let mut state = self.state();
            within_hour(&mut state.typed);
            if state.typed.len() >= MOST_WRONG {
                return Err(PairingTrouble::ClosedForAnHour.into());
            }
            if state.computers.len() >= MOST_COMPUTERS {
                return Err(PairingTrouble::TooManyComputers.into());
            }
        }
        let stream = self.reach(&address)?;
        // Any key: which one is the right one, the PIN shows.
        let session = Session::connect(stream, &self.own, Purpose::Pairing, Arc::new(|_| true), self.pace.greeting);
        let mut session = session.map_err(|_| PairingTrouble::NotReached)?;
        let (key, socket) = (session.other, session.socket().map_err(|_| PairingTrouble::NotReached)?);
        match self.state().going.as_mut().filter(|t| t.number == talk) {
            Some(talk) => talk.with = Some((key, socket)),
            None => return Err(PairingTrouble::NotAgreed.into()),
        }
        let joined = pairing::join(&mut session, &self.own.key, &self.name, pin, &Types { inner: self, talk });
        session.close();
        let (name, token) = joined?;
        let computer = Computer { key, name, way: Way::Connects { address, token } };
        let old = {
            let mut state = self.state();
            if !is_talk(&state.going, talk) {
                return Err(PairingTrouble::NotAgreed.into());
            }
            state.computers.insert(key, computer.clone());
            state.live.get(&key).map(|l| l.link.clone())
        };
        self.changed.notify_all();
        if let Some(old) = old {
            old.end(Trouble::Lost);
        }
        Ok(computer)
    }

    /// Asks the person, and waits.
    fn ask(&self, talk: u64, name: &str, signs: &str) -> Result<(), PairingTrouble> {
        let (send, answer) = channel();
        let number = {
            let mut state = self.state();
            if state.question.is_some() {
                return Err(PairingTrouble::Busy); // the person is asked about another one
            }
            if !is_talk(&state.coming, talk) && !is_talk(&state.going, talk) {
                return Err(PairingTrouble::NotAgreed);
            }
            let number = state.next();
            state.question = Some(Question { number, talk, answer: send });
            number
        };
        (self.say)(FromProgram::Agree { number, name: name.into(), signs: signs.into() });
        let answer = answer.recv_timeout(self.pace.agree);
        self.state().question.take_if(|q| q.number == number);
        match answer {
            Ok(true) => Ok(()),
            Ok(false) | Err(RecvTimeoutError::Disconnected) => Err(PairingTrouble::NotAgreed),
            Err(RecvTimeoutError::Timeout) => Err(PairingTrouble::TimeOver),
        }
    }
}

struct Heard<'a> {
    inner: &'a Inner,
    key: Bytes32,
}

impl Hears for Heard<'_> {
    fn got(&self, message: Message) {
        (self.inner.say)(FromProgram::Got { from: self.key, message });
    }

    fn sent(&self, number: u64, out: bool) {
        let to = self.key;
        (self.inner.say)(if out { FromProgram::Sent { to, number } } else { FromProgram::NotSent { to, number } });
    }
}

/// The side where the PIN was typed.
struct Types<'a> {
    inner: &'a Inner,
    talk: u64,
}

impl Desk for Types<'_> {
    fn agree(&self, name: &str, signs: &str) -> Result<(), PairingTrouble> {
        self.inner.ask(self.talk, name, signs)
    }

    fn spend(&self) -> bool {
        let mut state = self.inner.state();
        let few = state.typed.len() < MOST_WRONG;
        state.typed.push_back(Instant::now());
        few
    }

    fn right(&self) -> Result<(), PairingTrouble> {
        let mut state = self.inner.state();
        state.typed.pop_back();
        if is_talk(&state.going, self.talk) { Ok(()) } else { Err(PairingTrouble::NotAgreed) }
    }
}

#[derive(Default)]
struct Spent {
    /// The PIN that was this connection's for a while.
    number: Option<u64>,
    counted: bool,
    /// What [`Guard::keep`] wrote, and what was known of the computer before.
    kept: Option<(Computer, Option<Computer>)>,
}

/// The listening side's PIN and its tries.
struct Counter<'a> {
    inner: &'a Inner,
    talk: u64,
    with: Mutex<Option<(Bytes32, TcpStream)>>,
    spent: Mutex<Spent>,
}

impl Desk for Counter<'_> {
    fn agree(&self, name: &str, signs: &str) -> Result<(), PairingTrouble> {
        self.inner.ask(self.talk, name, signs)
    }

    fn spend(&self) -> bool {
        let number = {
            let mut spent = self.spent.lock().unwrap();
            spent.counted = true;
            spent.number
        };
        let mut state = self.inner.state();
        state.wrong.push_back(Instant::now());
        let few = state.wrong.len() < MOST_WRONG;
        state.shown.as_mut().filter(|s| Some(s.number) == number).is_some_and(|shown| {
            shown.tries = shown.tries.saturating_sub(1);
            shown.tries > 0 && few
        })
    }

    fn right(&self) -> Result<(), PairingTrouble> {
        let number = self.spent.lock().unwrap().number;
        let mut state = self.inner.state();
        state.wrong.pop_back();
        state.shown.take_if(|s| Some(s.number) == number).map(|_| ()).ok_or(PairingTrouble::NotOpen)
    }
}

impl Guard for Counter<'_> {
    fn pin(&self) -> Result<Secret, PairingTrouble> {
        let mut state = self.inner.state();
        let shown = state.shown.as_mut().filter(|s| s.until > Instant::now()).ok_or(PairingTrouble::NotOpen)?;
        if std::mem::replace(&mut shown.busy, true) {
            return Err(PairingTrouble::Busy);
        }
        let (number, pin) = (shown.number, shown.pin.clone());
        self.spent.lock().unwrap().number = Some(number);
        // One with an older PIN may still be there; nobody could end it any more.
        let before = state.coming.replace(Talk { number: self.talk, with: self.with.lock().unwrap().take() });
        state.cancel(before);
        Ok(pin)
    }

    fn open(&self) -> bool {
        self.inner.state().open(self.spent.lock().unwrap().number)
    }

    fn keep(&self, key: Bytes32, name: &str, token_hash: Bytes32) -> Result<(), PairingTrouble> {
        let mut state = self.inner.state();
        if state.computers.len() >= MOST_COMPUTERS && !state.computers.contains_key(&key) {
            return Err(PairingTrouble::TooManyComputers);
        }
        // Revoked, or the window was closed.
        if !is_talk(&state.coming, self.talk) {
            return Err(PairingTrouble::NotAgreed);
        }
        let computer = Computer { key, name: name.into(), way: Way::Waits { token_hash } };
        let before = state.computers.insert(key, computer.clone());
        self.spent.lock().unwrap().kept = Some((computer, before));
        Ok(())
    }

    fn forget(&self, key: Bytes32) {
        let mut state = self.inner.state();
        let Some((kept, before)) = self.spent.lock().unwrap().kept.take() else { return };
        // Not when it was revoked since.
        if state.computers.get(&key) != Some(&kept) {
            return;
        }
        match before {
            Some(before) => state.computers.insert(key, before),
            None => state.computers.remove(&key),
        };
    }
}

#[cfg(test)]
#[path = "node_test.rs"]
mod tests;
