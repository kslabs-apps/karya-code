//! Two computers for tests and measuring: each has its own ledger, its own [`Connected`] and a real
//! `karya-connected` program; between them stands a small relay on 127.0.0.1 that counts every byte. All chats are
//! made up. `KARYA_CONNECTED_A` and `KARYA_CONNECTED_B` name other programs, such as the one of an older version.
#![allow(dead_code)]

use std::collections::{BTreeSet, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use ks_code_connected_wire::{Bytes32, Computer, FromProgram, MOST_WAITING, PROTOCOL, ToProgram};
use ks_code_core::connected::Connected;
use ks_code_core::ledger::{Key, Ledger, Mode, ModelRef, ProjectId, ThreadId, ToolStatus, TurnOutcome};

/// A folder of this test alone, removed at the end.
pub struct Folder(pub PathBuf);

impl Folder {
    pub fn new(name: &str) -> Folder {
        let dir = std::env::temp_dir().join("aiDevTest").join(format!("connected-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Folder(dir)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// ---- The relay ----

struct Counted {
    /// From the side that connects, and to it.
    up: AtomicU64,
    down: AtomicU64,
    open: AtomicBool,
    streams: Mutex<Vec<TcpStream>>,
}

/// Carries connections to `to` and counts what goes through.
#[derive(Clone)]
pub struct Relay {
    pub at: SocketAddr,
    counted: Arc<Counted>,
}

impl Relay {
    pub fn new(listen: &str, to: SocketAddr) -> Relay {
        let listener = TcpListener::bind(listen).unwrap();
        let at = listener.local_addr().unwrap();
        let counted = Arc::new(Counted { up: AtomicU64::new(0), down: AtomicU64::new(0), open: AtomicBool::new(true), streams: Mutex::default() });
        let all = counted.clone();
        thread::spawn(move || {
            for from in listener.incoming().flatten() {
                if !all.open.load(Ordering::SeqCst) {
                    continue; // closed at once: nobody is there
                }
                let Ok(there) = TcpStream::connect(to) else { continue };
                let _ = (from.set_nodelay(true), there.set_nodelay(true));
                all.streams.lock().unwrap().extend([from.try_clone().unwrap(), there.try_clone().unwrap()]);
                for (mut a, mut b, up) in [(from.try_clone().unwrap(), there.try_clone().unwrap(), true), (there, from, false)] {
                    let all = all.clone();
                    thread::spawn(move || {
                        let mut bytes = vec![0; 64 << 10];
                        while let Ok(n @ 1..) = a.read(&mut bytes) {
                            if b.write_all(&bytes[..n]).is_err() {
                                break;
                            }
                            (if up { &all.up } else { &all.down }).fetch_add(n as u64, Ordering::SeqCst);
                        }
                        let _ = (a.shutdown(Shutdown::Both), b.shutdown(Shutdown::Both));
                    });
                }
            }
        });
        Relay { at, counted }
    }

    /// Bytes from the side that connects, and to it.
    pub fn bytes(&self) -> (u64, u64) {
        (self.counted.up.load(Ordering::SeqCst), self.counted.down.load(Ordering::SeqCst))
    }

    /// Both directions together.
    pub fn all(&self) -> u64 {
        let (up, down) = self.bytes();
        up + down
    }

    /// Ends every connection; while it is not open, no other begins.
    pub fn open(&self, open: bool) {
        self.counted.open.store(open, Ordering::SeqCst);
        if !open {
            for stream in self.counted.streams.lock().unwrap().drain(..) {
                let _ = stream.shutdown(Shutdown::Both);
            }
        }
    }
}

// ---- One computer ----

pub struct App {
    pub ledger: Ledger,
    pub sync: Option<Connected>,
    pub key: Bytes32,
    pub listens: Option<SocketAddr>,
    pub shared: BTreeSet<ProjectId>,
    pub peer: Option<Computer>,
    pub online: bool,
    /// When it was connected last.
    pub since: Option<Instant>,
    pub pid: u32,
    /// Everything the program said that is no message, sent or not sent.
    pub said: Vec<FromProgram>,
    folder: PathBuf,
    child: Child,
    input: ChildStdin,
    waiting: HashMap<u64, usize>,
    number: u64,
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl App {
    fn start(folder: PathBuf, which: usize, name: &str, listen: bool, to: Sender<(usize, FromProgram)>) -> App {
        std::fs::create_dir_all(&folder).unwrap();
        let program = std::env::var_os(["KARYA_CONNECTED_A", "KARYA_CONNECTED_B"][which]).unwrap_or_else(|| env!("CARGO_BIN_EXE_karya-connected").into());
        let mut child = Command::new(program).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let output = child.stdout.take().unwrap();
        thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                let Ok(said) = serde_json::from_str(&line) else { continue };
                if to.send((which, said)).is_err() {
                    break;
                }
            }
        });
        let mut ledger = Ledger::open(&folder, &Key::generate().unwrap()).unwrap();
        ledger.take_over().unwrap();
        let (input, pid) = (child.stdin.take().unwrap(), child.id());
        let mut app = App {
            ledger, sync: None, key: Bytes32([0; 32]), listens: None, shared: BTreeSet::new(), peer: None, online: false, since: None, pid, said: Vec::new(), folder, child, input,
            waiting: HashMap::new(), number: 0,
        };
        let listen = listen.then(|| "127.0.0.1:0".parse().unwrap());
        app.tell(&ToProgram::Start { protocol: PROTOCOL, name: name.into(), key: None, listen, computers: vec![] });
        app
    }

    pub fn tell(&mut self, line: &ToProgram) {
        let mut json = serde_json::to_vec(line).unwrap();
        json.push(b'\n');
        let _ = self.input.write_all(&json);
    }

    pub fn pump(&mut self) {
        let (Some(sync), Some(peer), true) = (&mut self.sync, &self.peer, self.online) else { return };
        let peer = peer.key;
        let room = (MOST_WAITING / 2).saturating_sub(self.waiting.values().sum());
        if room == 0 {
            return;
        }
        let (messages, _) = sync.poll(&mut self.ledger, peer, room, Instant::now()).unwrap();
        for message in messages {
            self.number += 1;
            self.waiting.insert(self.number, message.write().unwrap().len());
            self.tell(&ToProgram::Send { to: peer, number: self.number, message });
        }
    }

    fn heard(&mut self, said: FromProgram) {
        match said {
            FromProgram::Ready { key, listens, .. } => {
                (self.key, self.listens) = (key, listens);
                self.sync = Some(Connected::new(&self.folder, key));
            }
            FromProgram::Agree { number, .. } => self.tell(&ToProgram::Agreed { number, yes: true }),
            FromProgram::Paired { computer } => {
                self.sync.as_mut().unwrap().add(&self.ledger, computer.key, self.shared.clone()).unwrap();
                self.peer = Some(computer);
            }
            FromProgram::Connected { key, .. } => {
                self.waiting.clear();
                (self.online, self.since) = (true, Some(Instant::now()));
                self.sync.as_mut().unwrap().connected(key).unwrap();
                self.pump();
            }
            FromProgram::Disconnected { key, .. } => {
                self.online = false;
                self.sync.as_mut().unwrap().disconnected(key);
            }
            FromProgram::Got { from, message } => {
                self.sync.as_mut().unwrap().got(&mut self.ledger, from, message).unwrap();
                self.pump();
            }
            FromProgram::Sent { number, .. } | FromProgram::NotSent { number, .. } => {
                self.waiting.remove(&number);
                self.pump();
            }
            other => self.said.push(other),
        }
    }

    pub fn share(&mut self, project: &ProjectId) {
        self.shared.insert(project.clone());
        let peer = self.peer.as_ref().unwrap().key;
        self.sync.as_mut().unwrap().share(peer, self.shared.clone()).unwrap();
        self.pump();
    }

    /// Whether the copy here has as many entries of the thread as there are.
    pub fn has(&self, thread: &ThreadId, entries: usize) -> bool {
        let (Some(sync), Some(peer)) = (&self.sync, &self.peer) else { return false };
        sync.copy_of(peer.key).is_some_and(|l| l.entries(thread).is_ok_and(|e| e.len() >= entries))
    }
}

/// `a` listens and `b` connects to it through `relay`.
pub struct Two {
    pub a: App,
    pub b: App,
    pub relay: Relay,
    said: Receiver<(usize, FromProgram)>,
    pub folder: Folder,
}

impl Two {
    pub fn paired(name: &str) -> Two {
        let folder = Folder::new(name);
        let (to, said) = channel();
        let a = App::start(folder.0.join("a"), 0, "Mac A", true, to.clone());
        let b = App::start(folder.0.join("b"), 1, "PC B", false, to);
        // The relay needs the port first.
        let nowhere = Relay { at: "127.0.0.1:1".parse().unwrap(), counted: Arc::new(Counted { up: AtomicU64::new(0), down: AtomicU64::new(0), open: AtomicBool::new(false), streams: Mutex::default() }) };
        let mut two = Two { a, b, relay: nowhere, said, folder };
        two.until(20, "both ready", |t| t.a.sync.is_some() && t.b.sync.is_some());
        two.relay = Relay::new("127.0.0.1:0", two.a.listens.unwrap());
        two.a.tell(&ToProgram::OpenPairing);
        let pin = |t: &Two| t.a.said.iter().find_map(|s| if let FromProgram::PairingOpen { pin, .. } = s { Some(pin.clone()) } else { None });
        two.until(20, "a PIN", |t| pin(t).is_some());
        let line = ToProgram::JoinPairing { address: two.relay.at.to_string(), pin: pin(&two).unwrap() };
        two.b.tell(&line);
        two.until(20, "connected", |t| t.a.online && t.b.online);
        two.quiet();
        two
    }

    /// Takes one line, if one comes within `time`.
    pub fn turn(&mut self, time: Duration) -> bool {
        let Ok((which, said)) = self.said.recv_timeout(time) else { return false };
        if which == 0 { self.a.heard(said) } else { self.b.heard(said) }
        true
    }

    pub fn until(&mut self, seconds: u64, what: &str, done: impl Fn(&Two) -> bool) -> Duration {
        let begun = Instant::now();
        while !done(self) {
            assert!(begun.elapsed() < Duration::from_secs(seconds), "not within {seconds} s: {what}");
            self.turn(Duration::from_millis(5));
        }
        begun.elapsed()
    }

    /// Until nothing is said for a moment.
    pub fn quiet(&mut self) {
        while self.turn(Duration::from_millis(300)) {}
    }

    pub fn wait(&mut self, time: Duration) {
        let end = Instant::now() + time;
        while let Some(rest) = end.checked_duration_since(Instant::now()) {
            self.turn(rest.min(Duration::from_millis(50)));
        }
    }
}

// ---- Chats ----

pub fn model() -> ModelRef {
    ModelRef::new("one", "large")
}

/// The same numbers in each run.
pub struct Dice(pub u64);

impl Dice {
    pub fn next(&mut self, below: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % below
    }

    /// Text as a build or a search prints it.
    pub fn output(&mut self, bytes: usize) -> String {
        const WORDS: [&str; 24] = [
            "connected", "ledger", "thread", "Compiling", "warning", "unused", "variable", "fn", "let", "mut", "self", "Result", "crates", "window", "settings", "return", "match", "test", "passed", "ok", "in",
            "पाठ", "with", "error",
        ];
        let mut text = String::with_capacity(bytes + 100);
        while text.len() < bytes {
            text.push_str(&format!("crates/part-{}/src/{}.rs:{}:", self.next(9), WORDS[self.next(24) as usize], self.next(2000)));
            for _ in 0..3 + self.next(9) {
                text.push(' ');
                text.push_str(WORDS[self.next(24) as usize]);
            }
            text.push_str(&format!(" {:08x}\n", self.next(1 << 32)));
        }
        text
    }
}

/// A project with chats: a question, tool calls with their outputs, an answer, `turns` times. The oldest first.
pub fn chats(ledger: &mut Ledger, name: &str, count: usize, turns: usize, output: usize) -> (ProjectId, Vec<ThreadId>) {
    let mut dice = Dice(7);
    let project = ledger.add_project(name, None).unwrap();
    let threads = (0..count)
        .map(|_| {
            let thread = ledger.start_thread(&project, Some(model())).unwrap();
            for _ in 0..turns {
                let question = dice.output(200);
                let turn = ledger.begin_turn(&thread, &question, &model(), Mode::Quick).unwrap();
                let call = ledger.call_tool(&thread, &model(), "I look.", "read_lines", "{\"path\":\"a\"}").unwrap();
                let size = output / 2 + dice.next(output as u64) as usize;
                let output = dice.output(size);
                ledger.finish_tool(&thread, &call, ToolStatus::Done, &output).unwrap();
                let answer = dice.output(1500);
                ledger.end_turn(&thread, &turn, &model(), &answer, TurnOutcome::Done, "").unwrap();
            }
            thread
        })
        .collect();
    (project, threads)
}
