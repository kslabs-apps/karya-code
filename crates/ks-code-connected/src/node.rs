//! Everything the program does for its app: who may come in, the running links, pairing, connecting again,
//! racing addresses, watching for sleep/address changes, and enforcing the Tailscale switch.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io;
use std::net::{IpAddr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use ks_code_connected_wire::{Bytes32, Computer, FromProgram, MOST_COMPUTERS, Message, PROTOCOL, PairingTrouble, Secret, ToProgram, Trouble, Way, is_computer_name, word};
use rustls::ServerConfig;
use serde::{Deserialize, Serialize};

use crate::around::{self, Around, AroundEvent, Detector, SystemAround};
use crate::link::{Beat, Hears, Link, Ready};
use crate::pairing::{self, AGREE, Desk, Ended, Guard, token_hash};
use crate::tls::{KeyTrouble, Own, Purpose, Session, Stopper, key_trouble, random, read};
use crate::ways::{self, AddressRule};

/// Wrong PINs before it is gone.
const TRIES: u32 = 3;
/// Wrong ones within [`HOUR`] before there is no pairing for the rest of it: as many typed on the other
/// computer as typed here, whatever the address.
const MOST_WRONG: usize = 10;
const HOUR: Duration = Duration::from_secs(3600);
/// Connections that nobody is known to be behind.
const MOST_UNKNOWN: usize = 4;

/// Capabilities advertised on `karya-link-2`.
const CAN_PACK: &str = "pack";
const CAN_COMMANDS: &str = "commands";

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
    /// Delay before trying the next address alongside an earlier attempt.
    pub race_delay: Duration,
    /// How often sleep/address changes are checked.
    pub watch: Duration,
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
            race_delay: ways::RACE_DELAY,
            watch: around::WATCH_EVERY,
        }
    }
}

pub type Say = Box<dyn Fn(FromProgram) + Send + Sync>;

/// The first message of both sides on a link.
/// On `karya-link` (v1), `can` and `at` are never sent and refused if received.
#[derive(Serialize, Deserialize)]
#[serde(tag = "say", rename_all = "kebab-case", deny_unknown_fields)]
enum Greeting {
    Hello {
        protocol: u32,
        name: String,
        /// Only from the side that connects.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<Secret>,
        /// Capabilities on `karya-link-2` only. Unknown words are ignored.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        can: Vec<String>,
        /// Reachable addresses of the sender on `karya-link-2` only.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        at: Vec<String>,
    },
    No {
        #[serde(deserialize_with = "word")]
        why: Trouble,
    },
}

struct HelloMeta {
    name: String,
    can: Vec<String>,
    at: Vec<String>,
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
    /// The other computer and the stopper for the connection, once there is one.
    with: Option<(Bytes32, Stopper)>,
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
    /// Tailscale switch (`100.64.0.0/10` and `fd7a:115c:a1e0::/48`). Off by default.
    tailscale: bool,
    /// Own normalized `.local` names from `ToProgram::Here`.
    own_names: Vec<String>,
    /// Known addresses per paired computer, last good first.
    addresses: HashMap<Bytes32, Vec<String>>,
    /// Last address that connected cleanly per paired computer.
    last_good: HashMap<Bytes32, String>,
    /// Whether the sleep/address watcher thread is currently running.
    watching: bool,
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
            && let Some((_, stopper)) = talk.with
        {
            stopper.stop();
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
    app_v2: bool,
    around: Arc<dyn Around>,
    listens: Option<SocketAddr>,
    listens_v6: Option<SocketAddr>,
    state: Mutex<State>,
    changed: Condvar,
    /// Bumped on sleep wake, own-address change, or app `Nudge`: resets retry waits and cancels stale races.
    epoch: AtomicU64,
    /// Held while a link takes the place of another, so that the app hears of both in their order.
    order: Mutex<()>,
}

/// The running program. Letting go of it does not end it; [`Node::end`] does.
#[derive(Clone)]
pub struct Node(Arc<Inner>);

impl Node {
    /// The first line of the app, in v1 mode (compatible with 1.8.0 apps).
    pub fn start(first: ToProgram, pace: Pace, say: Say) -> Result<Node, Trouble> {
        Node::start_app_with_around(first, pace, false, Arc::new(SystemAround), say)
    }

    /// The first line of the app, with `app_v2` enabling `Peer`, `Addresses` and `TailscaleOff` messages.
    pub fn start_app(first: ToProgram, pace: Pace, app_v2: bool, say: Say) -> Result<Node, Trouble> {
        Node::start_app_with_around(first, pace, app_v2, Arc::new(SystemAround), say)
    }

    /// Like [`Node::start_app`], with a caller-supplied [`Around`] for deterministic sleep/address tests.
    pub fn start_app_with_around(first: ToProgram, pace: Pace, app_v2: bool, around: Arc<dyn Around>, say: Say) -> Result<Node, Trouble> {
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
        // When listening on 0.0.0.0:<fixed port>, also try binding [::]:<port> best-effort so IPv6 home-LAN
        // ULAs and Tailscale IPv6 peers can connect too.
        let listener_v6 = listens.and_then(|addr| {
            if addr.ip().is_unspecified() && addr.is_ipv4() && addr.port() != 0 {
                TcpListener::bind(SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), addr.port())).ok()
            } else {
                None
            }
        });
        let listens_v6 = listener_v6.as_ref().and_then(|l| l.local_addr().ok());
        let key = own.key;
        let state = State { computers: computers.into_iter().map(|c| (c.key, c)).collect(), ..State::default() };
        let node = Node(Arc::new(Inner {
            own,
            name,
            say,
            pace,
            app_v2,
            around,
            listens,
            listens_v6,
            state: Mutex::new(state),
            changed: Condvar::new(),
            epoch: AtomicU64::new(0),
            order: Mutex::new(()),
        }));
        (node.0.say)(FromProgram::Ready { key, new_key, listens });
        if let Some(listener) = listener {
            let inner = node.0.clone();
            thread::spawn(move || inner.accept_all(&listener));
        }
        if let Some(listener_v6) = listener_v6 {
            let inner = node.0.clone();
            thread::spawn(move || inner.accept_all(&listener_v6));
        }
        let all: Vec<Computer> = node.0.state().computers.values().cloned().collect();
        if !all.is_empty() {
            node.0.clone().ensure_watcher();
        }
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
                    state.addresses.remove(&key);
                    state.last_good.remove(&key);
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
            ToProgram::Here { names, tailscale } => {
                let clean: Vec<String> = names.into_iter().filter_map(|n| ways::clean_own_name(&n)).collect();
                let (changed_ts, turned_off) = {
                    let mut state = inner.state();
                    state.own_names = clean;
                    let before = std::mem::replace(&mut state.tailscale, tailscale);
                    (before != tailscale, before && !tailscale)
                };
                if turned_off {
                    // Drop any active links when Tailscale is turned off so connections re-verify under the new rule.
                    let links: Vec<Link> = inner.state().live.values().map(|l| l.link.clone()).collect();
                    for link in links {
                        link.end(Trouble::Lost);
                    }
                }
                if changed_ts {
                    inner.epoch.fetch_add(1, Ordering::SeqCst);
                    inner.changed.notify_all();
                }
            }
            ToProgram::Addresses { key, at } => {
                let mut state = inner.state();
                if let Some(computer) = state.computers.get(&key) {
                    let typed = match &computer.way {
                        Way::Connects { address, .. } => address.clone(),
                        Way::Waits { .. } => String::new(),
                    };
                    let last = state.last_good.get(&key).cloned();
                    let cleaned: Vec<String> = at.into_iter().filter_map(|a| ways::clean_peer_address(&a, true, state.tailscale)).collect();
                    let merged = ways::merge_addresses(last.as_deref(), &cleaned, &typed);
                    state.addresses.insert(key, merged);
                }
            }
            ToProgram::Nudge => {
                inner.epoch.fetch_add(1, Ordering::SeqCst);
                inner.changed.notify_all();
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
        self.0.epoch.fetch_add(1, Ordering::SeqCst);
        for link in links {
            link.end(Trouble::Lost);
        }
        self.0.changed.notify_all();
        // Wakes the thread(s) waiting for somebody to come.
        for at in [self.0.listens, self.0.listens_v6].into_iter().flatten() {
            let _ = TcpStream::connect_timeout(&at, Duration::from_millis(200));
        }
    }
}

impl Inner {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn failed(&self, Ended { why, open, claimed }: Ended) {
        let why = if !self.app_v2 && why == PairingTrouble::TailscaleOff { PairingTrouble::NotPrivate } else { why };
        (self.say)(FromProgram::PairingFailed { why, open, claimed });
    }

    fn map_trouble(&self, why: Trouble) -> Trouble {
        if !self.app_v2 && why == Trouble::TailscaleOff { Trouble::NotReached } else { why }
    }

    fn can_words(&self) -> Vec<String> {
        let mut can = vec![CAN_PACK.to_owned()];
        if self.app_v2 {
            can.push(CAN_COMMANDS.to_owned());
        }
        can
    }

    /// Addresses this computer may announce in a `karya-link-2` greeting toward `peer_ip`.
    fn own_addresses(&self, peer_ip: IpAddr) -> Vec<String> {
        let Some(port) = self.listens.map(|a| a.port()).filter(|&p| p >= ways::MIN_PORT) else { return Vec::new() };
        let (tailscale, names) = {
            let state = self.state();
            (state.tailscale, state.own_names.clone())
        };
        let mut out = Vec::new();
        let push = |list: &mut Vec<String>, s: String| {
            if !list.iter().any(|x| x.eq_ignore_ascii_case(&s)) {
                list.push(s);
            }
        };
        if let Some(local) = ways::local_ip_for(peer_ip.to_canonical()) {
            let allow_loopback = peer_ip.to_canonical().is_loopback();
            if (!local.is_loopback() || allow_loopback) && ways::is_allowed(local, tailscale, tailscale) {
                push(&mut out, SocketAddr::new(local, port).to_string());
            }
        }
        for name in names {
            push(&mut out, format!("{name}:{port}"));
        }
        if tailscale && let Some(ts) = ways::own_tailscale_ip() {
            push(&mut out, SocketAddr::new(ts, port).to_string());
        }
        out.truncate(ways::MOST_ADDRESSES);
        out
    }

    /// Records peer-announced addresses (sanitized) and notifies `--app=2` when the list changed.
    fn record_addresses(&self, key: Bytes32, peer_ip: IpAddr, good: Option<&str>, announced: &[String]) {
        let updated = {
            let mut state = self.state();
            let Some(computer) = state.computers.get(&key) else { return };
            let typed = match &computer.way {
                Way::Connects { address, .. } => address.clone(),
                Way::Waits { .. } => String::new(),
            };
            let peer_loopback = peer_ip.to_canonical().is_loopback();
            let cleaned: Vec<String> = announced.iter().filter_map(|a| ways::clean_peer_address(a, peer_loopback, state.tailscale)).collect();
            let existing = state.addresses.get(&key).cloned().unwrap_or_default();
            if let Some(g) = good {
                state.last_good.insert(key, g.to_owned());
            }
            let last = state.last_good.get(&key).cloned();
            let mut merged_in = cleaned;
            merged_in.extend(existing.iter().cloned());
            let next = ways::merge_addresses(last.as_deref(), &merged_in, &typed);
            if next == existing {
                None
            } else {
                state.addresses.insert(key, next.clone());
                Some(next)
            }
        };
        if self.app_v2 && let Some(at) = updated {
            (self.say)(FromProgram::Addresses { key, at });
        }
    }

    fn ensure_watcher(self: Arc<Self>) {
        {
            let mut state = self.state();
            if state.over || state.watching || state.computers.is_empty() {
                return;
            }
            state.watching = true;
        }
        thread::spawn(move || {
            let mut detector = Detector::new(&*self.around);
            loop {
                let targets = {
                    let mut state = self.state();
                    if state.over || state.computers.is_empty() {
                        state.watching = false;
                        return;
                    }
                    let (mut state, _) = self.changed.wait_timeout(state, self.pace.watch).unwrap();
                    if state.over || state.computers.is_empty() {
                        state.watching = false;
                        return;
                    }
                    let mut targets = Vec::new();
                    for c in state.computers.values() {
                        if let Way::Connects { address, .. } = &c.way
                            && let Ok(addr) = address.parse::<SocketAddr>()
                        {
                            targets.push(addr);
                        }
                    }
                    if targets.is_empty() {
                        targets.push("10.255.255.255:9".parse().unwrap());
                    }
                    targets
                };
                match detector.check(&*self.around, &targets) {
                    AroundEvent::None => {}
                    AroundEvent::WakeShort => {
                        self.epoch.fetch_add(1, Ordering::SeqCst);
                        self.changed.notify_all();
                    }
                    AroundEvent::WakeLong | AroundEvent::AddressChanged => {
                        self.epoch.fetch_add(1, Ordering::SeqCst);
                        let links: Vec<Link> = self.state().live.values().map(|l| l.link.clone()).collect();
                        for link in links {
                            link.end(Trouble::Lost);
                        }
                        self.changed.notify_all();
                    }
                }
            }
        });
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
                let local_is_tailscale = stream.local_addr().ok().is_some_and(|a| ways::is_tailscale(a.ip()));
                if ways::check_ip(from.ip(), state.tailscale, local_is_tailscale) != AddressRule::Allowed || state.unknown >= MOST_UNKNOWN {
                    continue;
                }
                state.unknown += 1;
            }
            let (inner, config) = (self.clone(), config.clone());
            thread::spawn(move || inner.came_in(stream, config));
        }
    }

    fn came_in(self: Arc<Self>, stream: TcpStream, config: Arc<ServerConfig>) {
        let peer_ip = stream.peer_addr().ok().map(|a| a.ip().to_canonical());
        let known = match Session::accept(stream, config, self.pace.greeting) {
            Ok(session) if matches!(session.purpose, Purpose::Link | Purpose::Link2) => self.greet(session, peer_ip),
            Ok(session) => {
                self.pair(session);
                None
            }
            Err(_) => None, // whoever it was
        };
        self.state().unknown -= 1;
        if let Some((session, meta)) = known {
            self.run(session, meta, peer_ip);
        }
    }

    /// Looks at the token, and greets back.
    fn greet(&self, mut session: Session, peer_ip: Option<IpAddr>) -> Option<(Session, HelloMeta)> {
        /// The number first: another version may say hello in another way.
        #[derive(Deserialize)]
        struct Version {
            protocol: Option<u32>,
        }
        let is_v2 = session.purpose == Purpose::Link2;
        let hello = session.receive_bytes().ok()?;
        let why = if !matches!(read(&hello), Ok(Version { protocol: Some(PROTOCOL) })) {
            Trouble::OtherVersion
        } else {
            match read(&hello) {
                Ok(Greeting::Hello { name, token: Some(token), can, at, .. }) if is_computer_name(&name) => {
                    if !is_v2 && (!can.is_empty() || !at.is_empty()) {
                        Trouble::Broken
                    } else {
                        let hash = token_hash(&token);
                        let known = matches!(self.state().computers.get(&session.other), Some(Computer { way: Way::Waits { token_hash }, .. }) if *token_hash == hash);
                        let reply = if is_v2 {
                            Greeting::Hello {
                                protocol: PROTOCOL,
                                name: self.name.clone(),
                                token: None,
                                can: self.can_words(),
                                at: peer_ip.map_or_else(Vec::new, |ip| self.own_addresses(ip)),
                            }
                        } else {
                            Greeting::Hello { protocol: PROTOCOL, name: self.name.clone(), token: None, can: Vec::new(), at: Vec::new() }
                        };
                        if known && session.send(&reply).is_ok() {
                            return Some((session, HelloMeta { name, can, at }));
                        }
                        Trouble::Revoked
                    }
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
                let epoch = self.epoch.load(Ordering::SeqCst);
                let begun = Instant::now();
                let candidates = {
                    let state = self.state();
                    let last = state.last_good.get(&computer.key).map(String::as_str);
                    let stored = state.addresses.get(&computer.key).map(Vec::as_slice).unwrap_or(&[]);
                    ways::merge_addresses(last, stored, &address)
                };
                match self.race_connect(&computer.key, &candidates, &token, epoch) {
                    Ok((session, meta, winning_addr, peer_ip)) => {
                        told = None;
                        self.record_addresses(computer.key, peer_ip, Some(&winning_addr), &meta.at);
                        self.run(session, meta, Some(peer_ip));
                        // One that ends at once is no reason to hurry.
                        if begun.elapsed() > self.pace.beat.every {
                            wait = self.pace.again;
                        }
                    }
                    Err(why) => {
                        let shown = self.map_trouble(why);
                        if told != Some(shown) && self.still(&computer) && self.epoch.load(Ordering::SeqCst) == epoch {
                            told = Some(shown);
                            (self.say)(FromProgram::Disconnected { key: computer.key, why: shown });
                        }
                    }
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
                    if self.epoch.load(Ordering::SeqCst) != epoch {
                        wait = self.pace.again;
                        break;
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

    /// Races candidate addresses: starts the first immediately, and the next after `race_delay` or immediately
    /// when an earlier attempt fails. Uses ordinary spawned threads (`Arc<Self>`) instead of `thread::scope`
    /// so the winner returns immediately without waiting for dead/slow losers (up to `pace.greeting`), and
    /// `epoch` changes cancel promptly. Only the first attempt to complete TLS with the pinned key sends `Hello`.
    fn race_connect(self: &Arc<Self>, key: &Bytes32, candidates: &[String], token: &Secret, epoch: u64) -> Result<(Session, HelloMeta, String, IpAddr), Trouble> {
        if candidates.is_empty() {
            return Err(Trouble::NotReached);
        }
        let won = Arc::new(AtomicBool::new(false));
        let done_pair: Arc<(Mutex<RaceState>, Condvar)> = Arc::new((Mutex::new(RaceState::default()), Condvar::new()));
        let mut started = 0usize;
        let mut best_err: Option<Trouble> = None;

        loop {
            if self.epoch.load(Ordering::SeqCst) != epoch {
                won.store(true, Ordering::SeqCst);
                return Err(Trouble::Lost);
            }
            if started < candidates.len() {
                let addr = candidates[started].clone();
                let (inner, won, done_pair, key) = (self.clone(), won.clone(), done_pair.clone(), *key);
                started += 1;
                thread::spawn(move || {
                    let outcome = inner.try_tls(&key, &addr, &won, epoch);
                    let mut st = done_pair.0.lock().unwrap();
                    match outcome {
                        Ok((session, peer_ip)) => {
                            if !won.swap(true, Ordering::SeqCst) {
                                st.winner = Some((session, addr, peer_ip));
                            }
                            // Otherwise drop `session` immediately without sending Hello.
                        }
                        Err(why) => {
                            st.failures += 1;
                            st.errors.push(why);
                        }
                    }
                    done_pair.1.notify_all();
                });
            }

            let deadline = Instant::now() + self.pace.race_delay;
            let mut st = done_pair.0.lock().unwrap();
            loop {
                if let Some((mut session, addr, peer_ip)) = st.winner.take() {
                    drop(st);
                    return self.finish_hello(&mut session, token, peer_ip).map(|meta| (session, meta, addr, peer_ip));
                }
                for err in st.errors.drain(..) {
                    best_err = Some(prefer_trouble(best_err, err));
                }
                if st.failures >= candidates.len() {
                    return Err(best_err.unwrap_or(Trouble::NotReached));
                }
                if started < candidates.len() && st.failures >= started {
                    break; // previous attempt(s) failed: launch next immediately
                }
                let rest = if started < candidates.len() {
                    let Some(r) = deadline.checked_duration_since(Instant::now()) else { break };
                    r
                } else {
                    Duration::from_millis(200)
                };
                if self.epoch.load(Ordering::SeqCst) != epoch {
                    won.store(true, Ordering::SeqCst);
                    return Err(Trouble::Lost);
                }
                st = done_pair.1.wait_timeout(st, rest).unwrap().0;
            }
        }
    }

    fn try_tls(&self, key: &Bytes32, address: &str, won: &AtomicBool, epoch: u64) -> Result<(Session, IpAddr), Trouble> {
        if won.load(Ordering::SeqCst) || self.epoch.load(Ordering::SeqCst) != epoch {
            return Err(Trouble::Lost);
        }
        let (stream, peer_ip) = self.reach(address).map_err(|why| match why {
            PairingTrouble::TailscaleOff => Trouble::TailscaleOff,
            _ => Trouble::NotReached,
        })?;
        if won.load(Ordering::SeqCst) || self.epoch.load(Ordering::SeqCst) != epoch {
            return Err(Trouble::Lost);
        }
        let key = *key;
        let session = Session::connect(stream, &self.own, Purpose::Link2, Arc::new(move |k| *k == key), self.pace.greeting).map_err(map_io_trouble)?;
        Ok((session, peer_ip))
    }

    fn finish_hello(&self, session: &mut Session, token: &Secret, peer_ip: IpAddr) -> Result<HelloMeta, Trouble> {
        let is_v2 = session.purpose == Purpose::Link2;
        let hello = Greeting::Hello {
            protocol: PROTOCOL,
            name: self.name.clone(),
            token: Some(token.clone()),
            can: if is_v2 { self.can_words() } else { Vec::new() },
            at: if is_v2 { self.own_addresses(peer_ip) } else { Vec::new() },
        };
        // When this fails, the other side may have said why.
        let sent = session.send(&hello);
        let answer = session.receive::<serde_json::Value>().map_err(|e| map_io_trouble(match sent { Err(first) if key_trouble(&e).is_none() => first, _ => e }))?;
        match serde_json::from_value(answer) {
            Ok(Greeting::Hello { protocol: PROTOCOL, name, token: None, can, at }) if is_computer_name(&name) => {
                if !is_v2 && (!can.is_empty() || !at.is_empty()) {
                    Err(Trouble::Broken)
                } else {
                    Ok(HelloMeta { name, can, at })
                }
            }
            Ok(Greeting::Hello { .. }) => Err(Trouble::OtherVersion),
            Ok(Greeting::No { why }) => Err(why),
            Err(_) => Err(Trouble::Broken),
        }
    }

    fn reach(&self, address: &str) -> Result<(TcpStream, IpAddr), PairingTrouble> {
        let tailscale_on = self.state().tailscale;
        let found: Vec<SocketAddr> = address.to_socket_addrs().map_err(|_| PairingTrouble::NotReached)?.collect();
        let mut allowed = Vec::new();
        let mut saw_tailscale_off = false;
        let mut saw_not_private = false;
        for addr in found {
            let ip = addr.ip().to_canonical();
            let local_ts = if ways::is_tailscale(ip) { ways::local_has_tailscale_for(ip) } else { false };
            match ways::check_ip(ip, tailscale_on, local_ts) {
                AddressRule::Allowed => allowed.push(addr),
                AddressRule::TailscaleOff => saw_tailscale_off = true,
                AddressRule::NotPrivate => saw_not_private = true,
            }
        }
        if allowed.is_empty() {
            if saw_tailscale_off {
                return Err(PairingTrouble::TailscaleOff);
            }
            if saw_not_private {
                return Err(PairingTrouble::NotPrivate);
            }
            return Err(PairingTrouble::NotReached);
        }
        let mut saw_toctou_ts = false;
        let connected = allowed.into_iter().find_map(|a| {
            let stream = TcpStream::connect_timeout(&a, self.pace.greeting).ok()?;
            let ip = a.ip().to_canonical();
            // Defense-in-depth against route changes between route lookup and connect().
            if ways::is_tailscale(ip) && !stream.local_addr().ok().is_some_and(|l| ways::is_tailscale(l.ip())) {
                saw_toctou_ts = true;
                return None;
            }
            Some((stream, ip))
        });
        connected.ok_or(if saw_toctou_ts { PairingTrouble::TailscaleOff } else { PairingTrouble::NotReached })
    }

    // ---- A running link ----

    fn run(&self, session: Session, meta: HelloMeta, peer_ip: Option<IpAddr>) {
        let key = session.other;
        let is_v2 = session.purpose == Purpose::Link2;
        let pack = is_v2 && meta.can.iter().any(|c| c == CAN_PACK);
        let commands = is_v2 && meta.can.iter().any(|c| c == CAN_COMMANDS);
        if is_v2 && let Some(ip) = peer_ip {
            self.record_addresses(key, ip, None, &meta.at);
        }
        let Ok(ready) = Ready::with_pack(session, pack) else { return };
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
            (self.say)(FromProgram::Connected { key, name: meta.name });
            if self.app_v2 {
                (self.say)(FromProgram::Peer { key, commands });
            }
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
        let Ok(stopper) = session.stopper() else { return };
        let talk = self.state().next();
        let desk = Counter { inner: self, talk, with: Mutex::new(Some((session.other, stopper))), spent: Mutex::default() };
        let ended = pairing::listen(&mut session, &self.own.key, &self.name, &desk);
        self.paired(ended, desk);
        session.close();
    }

    /// Tells how it went, unless [`Guard::keep`] has.
    fn paired(&self, ended: Result<Bytes32, Ended>, desk: Counter<'_>) {
        let talk = desk.talk;
        let spent = desk.spent.into_inner().unwrap();
        let mut state = self.state();
        state.coming.take_if(|t| t.number == talk);
        // It never got the PIN's turn.
        let Some(number) = spent.number else { return };
        let open = state.open(Some(number));
        if let Some(shown) = state.shown.as_mut().filter(|s| s.number == number) {
            shown.busy = false;
            if !open {
                state.shown = None;
            }
        }
        drop(state);
        match ended {
            Ok(_) => {}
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
                self.clone().ensure_watcher();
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
        let (stream, _) = self.reach(&address)?;
        // Any key: which one is the right one, the PIN shows.
        let session = Session::connect(stream, &self.own, Purpose::Pairing, Arc::new(|_| true), self.pace.greeting);
        let mut session = session.map_err(|_| PairingTrouble::NotReached)?;
        let (key, stopper) = (session.other, session.stopper().map_err(|_| PairingTrouble::NotReached)?);
        match self.state().going.as_mut().filter(|t| t.number == talk) {
            Some(talk) => talk.with = Some((key, stopper)),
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

#[derive(Default)]
struct RaceState {
    winner: Option<(Session, String, IpAddr)>,
    failures: usize,
    errors: Vec<Trouble>,
}

fn map_io_trouble(e: io::Error) -> Trouble {
    match (key_trouble(&e), e.kind()) {
        (Some(KeyTrouble::Other), _) => Trouble::OtherKey,
        (Some(KeyTrouble::NotTaken), _) => Trouble::Revoked,
        (_, io::ErrorKind::InvalidData) => Trouble::Broken,
        _ => Trouble::Lost,
    }
}

fn prefer_trouble(current: Option<Trouble>, next: Trouble) -> Trouble {
    match (current, next) {
        (Some(Trouble::TailscaleOff), _) | (_, Trouble::TailscaleOff) => Trouble::TailscaleOff,
        (Some(Trouble::OtherKey), _) | (_, Trouble::OtherKey) => Trouble::OtherKey,
        (Some(Trouble::Revoked), _) | (_, Trouble::Revoked) => Trouble::Revoked,
        (Some(Trouble::OtherVersion), _) | (_, Trouble::OtherVersion) => Trouble::OtherVersion,
        (_, n) => n,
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
}

/// The listening side's PIN and its tries.
struct Counter<'a> {
    inner: &'a Arc<Inner>,
    talk: u64,
    with: Mutex<Option<(Bytes32, Stopper)>>,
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

    fn room(&self, key: Bytes32) -> Result<(), PairingTrouble> {
        self.may_keep(&self.inner.state(), key)
    }

    fn keep(&self, key: Bytes32, name: &str, token_hash: Bytes32) -> Result<(), PairingTrouble> {
        let computer = Computer { key, name: name.into(), way: Way::Waits { token_hash } };
        // So that the app hears of no link before this.
        let _order = self.inner.order.lock().unwrap();
        let had_none = {
            let mut state = self.inner.state();
            self.may_keep(&state, key)?;
            let had_none = state.computers.is_empty();
            state.coming = None;
            state.computers.insert(key, computer.clone());
            had_none
        };
        if had_none {
            self.inner.clone().ensure_watcher();
        }
        (self.inner.say)(FromProgram::Paired { computer });
        Ok(())
    }
}

impl Counter<'_> {
    fn may_keep(&self, state: &State, key: Bytes32) -> Result<(), PairingTrouble> {
        // Revoked, or the window was closed.
        if !is_talk(&state.coming, self.talk) {
            return Err(PairingTrouble::NotAgreed);
        }
        if state.computers.len() >= MOST_COMPUTERS && !state.computers.contains_key(&key) {
            return Err(PairingTrouble::TooManyComputers);
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "node_test.rs"]
mod tests;
