//! Two computers in one process, with made-up threads in temporary folders. Nothing here touches a network or
//! the system's key store.

use std::collections::BTreeSet;
use std::path::PathBuf;

use ks_code_connected_wire::ThreadEvent;

use super::*;
use crate::ledger::{BEFORE_FIRST, Body, Event, FILE, Key, LeaseEntry, Mode, ModelRef, Role, ToolStatus, TurnOutcome, crash};

mod handover;
mod old;
mod random;
mod sharing;
mod words;

const A: Bytes32 = Bytes32([0xaa; 32]);
const B: Bytes32 = Bytes32([0xbb; 32]);
const ROOM: usize = 16 << 20;

/// A folder of this test alone, removed at the end.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let dir = std::env::temp_dir().join(format!("ks-code-connected-{name}-{}", std::process::id()));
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

fn model() -> ModelRef {
    ModelRef::new("one", "large")
}

/// One computer. `None` while it is off.
struct Side {
    folder: PathBuf,
    key: Key,
    me: Bytes32,
    peer: Bytes32,
    shared: BTreeSet<ProjectId>,
    on: Option<(Ledger, Connected)>,
    notices: Vec<Notice>,
    now: Instant,
}

impl Side {
    fn new(folder: PathBuf, me: Bytes32, peer: Bytes32) -> Side {
        std::fs::create_dir_all(&folder).unwrap();
        let mut side = Side { folder, key: Key::generate().unwrap(), me, peer, shared: BTreeSet::new(), on: None, notices: Vec::new(), now: Instant::now() };
        side.start();
        side
    }

    fn start(&mut self) {
        self.on = None; // the old one first lets go of the files
        let mut own = Ledger::open(&self.folder, &self.key).unwrap();
        // Other tests of this process start programs. Such a one holds every open lock for a moment, until it has
        // begun, so that one which was let go of just now still looks taken.
        own.take_over().unwrap();
        let mut connected = Connected::new(&self.folder, self.me);
        let patience = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while let Err(e) = connected.add(&own, self.peer, self.shared.clone()) {
            assert!(matches!(e, Trouble::Ledger(LedgerError::InUse)) && std::time::Instant::now() < patience, "{e:?}");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        self.on = Some((own, connected));
    }

    fn own(&mut self) -> &mut Ledger {
        &mut self.on.as_mut().unwrap().0
    }

    fn con(&mut self) -> &mut Connected {
        &mut self.on.as_mut().unwrap().1
    }

    fn poll(&mut self, room: usize) -> Result<Vec<Message>> {
        let (own, con) = self.on.as_mut().unwrap();
        let (messages, notices) = con.poll(own, self.peer, room, self.now)?;
        self.notices.extend(notices);
        // What is sent can be read there.
        for m in &messages {
            assert_eq!(Message::read(&m.write().unwrap()).as_ref(), Ok(m));
        }
        Ok(messages)
    }

    fn got(&mut self, message: Message) -> Result<()> {
        let (own, con) = self.on.as_mut().unwrap();
        let notices = con.got(own, self.peer, message)?;
        self.notices.extend(notices);
        Ok(())
    }

    fn share(&mut self, projects: &[&ProjectId]) {
        self.shared = projects.iter().map(|p| (*p).clone()).collect();
        let (shared, peer) = (self.shared.clone(), self.peer);
        self.con().share(peer, shared).unwrap();
    }

    fn continue_here(&mut self, thread: &ThreadId, place: Option<&ProjectId>) -> Result<()> {
        let (own, con) = self.on.as_mut().unwrap();
        con.continue_here(own, self.peer, thread, place.cloned())
    }

    fn copy_here(&mut self, from_peer: bool, thread: &ThreadId, place: &ProjectId) -> Result<ThreadId> {
        let (own, con) = self.on.as_mut().unwrap();
        con.copy_here(own, from_peer.then_some(self.peer), thread, place)
    }

    fn ask(&mut self, thread: &ThreadId, question: &str, answer: &str) {
        let l = self.own();
        let turn = l.begin_turn(thread, question, &model(), Mode::Quick).unwrap();
        l.end_turn(thread, &turn, &model(), answer, TurnOutcome::Done, "").unwrap();
    }

    /// Every event of a thread here as it would be sent.
    fn log(&mut self, thread: &ThreadId) -> Vec<ThreadEvent> {
        log(self.own(), thread)
    }

    fn copied(&mut self, thread: &ThreadId) -> Vec<ThreadEvent> {
        let peer = self.peer;
        log(self.con().copy_of(peer).unwrap(), thread)
    }

    fn noticed(&mut self, wanted: &Notice) -> bool {
        let there = self.notices.contains(wanted);
        self.notices.clear();
        there
    }
}

fn log(ledger: &Ledger, thread: &ThreadId) -> Vec<ThreadEvent> {
    let mut book = Book::default();
    book.follow(ledger).unwrap();
    let count = book.get(thread).map_or(0, |l| l.count());
    (1..=count).map(|n| book.sent(thread, &ledger.event_at(book.get(thread).unwrap().seq(n).unwrap()).unwrap()).unwrap()).collect()
}

/// What a person sees of a conversation, without the places.
fn seen(ledger: &Ledger, thread: &ThreadId) -> Vec<(i64, Body)> {
    ledger.entries(thread).unwrap().into_iter().map(|e| (e.at_ms, e.body)).collect()
}

struct Two {
    _folder: Folder,
    a: Side,
    b: Side,
}

/// Two computers, the first with a project that it shares, the second with one to continue in.
fn two(name: &str) -> (Two, ProjectId, ProjectId) {
    let folder = Folder::new(name);
    let mut a = Side::new(folder.0.join("a"), A, B);
    let mut b = Side::new(folder.0.join("b"), B, A);
    let on_a = a.own().add_project("काम", Some("/secret/folder/a")).unwrap();
    let on_b = b.own().add_project("work", Some("/secret/folder/b")).unwrap();
    a.share(&[&on_a]);
    b.share(&[&on_b]);
    (Two { _folder: folder, a, b }, on_a, on_b)
}

impl Two {
    fn connect(&mut self) {
        self.a.con().connected(B).unwrap();
        self.b.con().connected(A).unwrap();
    }

    /// Carries everything there is, in order, until nobody says anything more. Returns it.
    fn run(&mut self) -> Vec<Message> {
        let mut all = Vec::new();
        for round in 0.. {
            assert!(round < 10_000, "they never stop talking");
            let (to_b, to_a) = (self.a.poll(ROOM).unwrap(), self.b.poll(ROOM).unwrap());
            if to_a.is_empty() && to_b.is_empty() {
                break;
            }
            for m in to_b {
                all.push(m.clone());
                self.b.got(m).unwrap();
            }
            for m in to_a {
                all.push(m.clone());
                self.a.got(m).unwrap();
            }
        }
        all
    }

    /// Both connect anew and talk until they are done.
    fn meet(&mut self) -> Vec<Message> {
        self.connect();
        self.run()
    }
}
