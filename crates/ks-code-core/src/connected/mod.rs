//! Connected Computers, the app's side (`specs/connected-computers.md`): what is shared, the copies of the
//! other computer's threads, and who may write in a thread. The network is another program's
//! (`karya-connected`); what is said is in `ks-code-connected-wire`.
//!
//! [`Connected`] takes every message that came ([`Connected::got`]) and says what is to be sent
//! ([`Connected::poll`]). It has no thread, timer or file of its own beside the copies; when it wants to be asked
//! again although nothing happened, [`Connected::next_look`] says so. Only
//! [`Connected::continue_here`] and [`Connected::copy_here`], which a person asks for, lead to anything being
//! written into this computer's own threads; an [`Message::Ask`] of the other computer only takes the right to
//! write away.

mod lease;
mod replica;
mod share;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ks_code_connected_wire::{Bytes32, Command, Id, LARGEST_MESSAGE, Lease, MOST_ENTRIES, MOST_EVENTS, Mark, Message, Offered, Origin, Outcome, Project, Refusal, USUAL_MESSAGE};
pub use ks_code_connected_wire::{WordEntry, WordGone};

use crate::ledger::{End, Ledger, LedgerError, ProjectId, ThreadId, TurnId};
use lease::Taking;
use replica::{Came, Replica};
use share::{Book, Offers};

/// Entries of one offer over all its parts. More than a person makes.
const MOST_OFFERED: usize = 20 * MOST_ENTRIES;
/// Answers that wait to be sent. The other computer asks for more than it reads.
const MOST_ANSWERS: usize = 10_000;
/// "Continue here" without an answer, and nothing new of the thread: the question or the answer was lost.
const ASK_AGAIN: Duration = Duration::from_secs(20);

/// Why something did not work.
#[derive(Debug)]
pub enum Trouble {
    Ledger(LedgerError),
    /// The other computer did what it must not. The connection has to be ended.
    Peer(&'static str),
    /// What the person asked for is not possible now.
    Not(&'static str),
}

impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Trouble::Ledger(e) => e.fmt(f),
            Trouble::Peer(why) | Trouble::Not(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for Trouble {}

impl From<LedgerError> for Trouble {
    fn from(e: LedgerError) -> Trouble {
        Trouble::Ledger(e)
    }
}

type Result<T> = std::result::Result<T, Trouble>;

/// What the window has to know.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    /// Other threads are offered, or with another holder.
    Offers,
    /// The copy of a thread has something new.
    Thread(ThreadId),
    /// The text of a running answer changed, or there is none any more.
    Live(ThreadId),
    /// The other computer asks to stop the answer that runs here (legacy v1 without turn id or receipt number).
    StopAsked(ThreadId),
    /// The other computer asks to stop a specific turn with a durable receipt number (C9).
    DoStop { number: u64, thread: ThreadId, turn: TurnId },
    /// The other computer asks for the recorded outcome of a numbered command after reconnect (C9).
    HowAsked { number: u64 },
    /// Outcome of a numbered command sent from this computer (C9).
    CommandDone { number: u64, thread: Option<ThreadId>, how: Outcome },
    /// The other computer continues the thread: here it can only be read from now on.
    Given(ThreadId),
    /// The other computer has the thread now and said so.
    Arrived(ThreadId),
    /// This computer has the thread now.
    Here(ThreadId),
    /// "Continue here" did not work. With [`Refusal::Different`] a copy is all that is left.
    Refused(ThreadId, Refusal),
    /// The thread is not synced any further: something of it cannot be.
    Bad(ThreadId, &'static str),
    /// This ledger believes that it has the thread, but the other computer got it later: a backup was put
    /// back here. What is written here now is not in the other one.
    Overtaken(ThreadId),
    /// The other computer's dictionary of dictation. The app merges it into its own ([`Connected::tell_words`]).
    Words { entries: Vec<WordEntry>, gone: Vec<WordGone> },
}

/// What the other computer offers, as far as it is needed again.
#[derive(Default)]
struct Theirs {
    threads: Vec<Offered>,
    by_id: HashMap<ThreadId, usize>,
}

impl Theirs {
    fn get(&self, thread: &ThreadId) -> Option<&Offered> {
        self.threads.get(*self.by_id.get(thread)?)
    }
}

/// "Continue here" on its way.
struct Asked {
    place: Option<ProjectId>,
    /// The lease it was asked for with, once it was asked.
    number: Option<u64>,
    given: Option<(u64, Mark)>,
    /// Since when nothing came of it.
    since: Option<Instant>,
}

/// One computer that this one is paired with.
struct Link {
    shared: BTreeSet<ProjectId>,
    replica: Replica,
    connected: bool,

    // ---- What it gets ----
    /// For which state of the ledger `offers` was worked out.
    stamp: Option<(End, u64)>,
    offers: Offers,
    offered: HashSet<ThreadId>,
    told: Option<Offers>,
    /// How many events of each thread it asked for went out.
    sent: HashMap<ThreadId, u64>,
    /// Order in which the peer sent `Want` (sender begins with the first asked for, C6).
    sent_order: VecDeque<ThreadId>,
    restart: BTreeSet<ThreadId>,
    giving: BTreeMap<ThreadId, (Lease, Mark)>,
    live_sent: HashMap<ThreadId, (TurnId, String)>,
    out: VecDeque<Message>,

    // ---- What comes from it ----
    parts: (Vec<Project>, Vec<Offered>),
    theirs: Option<Theirs>,
    /// `theirs` is of this connection; before that it is what was offered the last time.
    heard: bool,
    wanted: HashSet<ThreadId>,
    /// Thread currently open in the UI for this peer: asked for first (C6).
    preferred: Option<ThreadId>,
    /// Branches that came before their thread.
    waiting: HashSet<ThreadId>,
    bad: HashSet<ThreadId>,
    asked: BTreeMap<ThreadId, Asked>,
    live: HashMap<ThreadId, (TurnId, String)>,
    /// Which [`Connected::words`] this connection has.
    words_told: Option<u64>,
    /// Peer advertised `commands` on `karya-link-2` (C9).
    commands: bool,
    /// Numbered `Do` commands awaiting `Done`; queried with `How` after reconnect, never re-sent as `Do`.
    pending_commands: BTreeMap<u64, ThreadId>,
    /// Whether `How` messages for `pending_commands` still need to be queued on this connection.
    need_how: bool,
}

/// All paired computers.
pub struct Connected {
    folder: PathBuf,
    me: Bytes32,
    book: Book,
    links: BTreeMap<Bytes32, Link>,
    /// Counts what changed beside the events: who may write, and what is shared.
    changes: u64,
    /// The dictionary of dictation as [`Message::Words`], with a number that grows with each change. None: this
    /// computer has no dictation, and sends none.
    words: Option<(u64, Message)>,
}

fn id_of(id: &Id) -> ThreadId {
    ThreadId(id.as_str().into())
}

fn wire_id(id: &str) -> Result<Id> {
    Id::try_from(id.to_owned()).map_err(|_| Trouble::Not("an id that cannot be sent"))
}

impl Connected {
    /// `folder` is the one of the ledger, `me` this computer's public key.
    pub fn new(folder: &Path, me: Bytes32) -> Connected {
        Connected { folder: folder.into(), me, book: Book::default(), links: BTreeMap::new(), changes: 0, words: None }
    }

    /// Opens the copy of a paired computer's threads. `shared`: the projects it may have.
    pub fn add(&mut self, own: &Ledger, peer: Bytes32, shared: BTreeSet<ProjectId>) -> Result<()> {
        if peer == self.me {
            return Err(Trouble::Not("this is the same computer"));
        }
        if self.links.contains_key(&peer) {
            return self.share(peer, shared);
        }
        let replica = Replica::open(&self.folder, own, peer)?;
        self.links.insert(peer, Link {
            shared, replica, connected: false, stamp: None, offers: Offers::default(), offered: HashSet::new(), told: None, sent: HashMap::new(),
            sent_order: VecDeque::new(), restart: BTreeSet::new(), giving: BTreeMap::new(), live_sent: HashMap::new(), out: VecDeque::new(), parts: Default::default(), theirs: None, heard: false,
            wanted: HashSet::new(), preferred: None, waiting: HashSet::new(), bad: HashSet::new(), asked: BTreeMap::new(), live: HashMap::new(),
            words_told: None, commands: false, pending_commands: BTreeMap::new(), need_how: false,
        });
        Ok(())
    }

    /// Closes the copy and forgets the computer until [`Self::add`]. The copy stays on the disk.
    pub fn close(&mut self, peer: Bytes32) {
        self.links.remove(&peer);
    }

    /// Closes the copy and deletes it.
    pub fn remove(&mut self, peer: Bytes32) -> Result<()> {
        self.close(peer);
        Ok(Replica::remove(&self.folder, &peer)?)
    }

    /// Sets the projects that a computer may have. What it may not have any more is not in the next offer,
    /// and nothing of it is sent from now on.
    pub fn share(&mut self, peer: Bytes32, shared: BTreeSet<ProjectId>) -> Result<()> {
        self.link(peer)?.shared = shared;
        self.changes += 1;
        Ok(())
    }

    fn link(&mut self, peer: Bytes32) -> Result<&mut Link> {
        self.links.get_mut(&peer).ok_or(Trouble::Not("no such computer"))
    }

    /// The copy of a computer's threads, for reading.
    pub fn copy_of(&self, peer: Bytes32) -> Option<&Ledger> {
        self.links.get(&peer).map(|l| l.replica.ledger())
    }

    /// Who has a thread, as that computer said last. None when it does not offer it.
    pub fn lease_of(&self, peer: Bytes32, thread: &ThreadId) -> Option<Lease> {
        self.links.get(&peer)?.theirs.as_ref()?.get(thread).map(|o| o.lease)
    }

    /// The running answer of a thread there that is in no event yet.
    pub fn live_of(&self, peer: Bytes32, thread: &ThreadId) -> Option<&str> {
        self.links.get(&peer)?.live.get(thread).map(|(_, text)| text.as_str())
    }

    /// Whether an answer runs there now in a thread that it offers: its text arrives, or a turn is open in the copy.
    pub fn is_answering(&self, peer: Bytes32, thread: &ThreadId) -> bool {
        self.links.get(&peer).is_some_and(|l| l.is_offered_there(thread) && (l.live.contains_key(thread) || l.replica.book.get(thread).is_some_and(|line| !line.is_quiet())))
    }

    /// Who writes where, for the page: threads that the computer offers and this one writes in, and threads of
    /// this ledger that are written there now.
    pub fn writers(&self, own: &Ledger, peer: Bytes32) -> Result<(usize, usize)> {
        let here = self.links.get(&peer).and_then(|l| l.theirs.as_ref()).map_or(0, |t| t.threads.iter().filter(|o| o.lease.holder == self.me).count());
        Ok((here, own.leases()?.given_to(&peer)))
    }

    /// Threads of shared projects that cannot be sent, with the reason.
    pub fn cannot_be_sent(&self, peer: Bytes32) -> &[(ThreadId, &'static str)] {
        self.links.get(&peer).map_or(&[], |l| &l.offers.unfit)
    }

    /// The connection is there, or there anew. Everything that is only true for one connection begins anew.
    pub fn connected(&mut self, peer: Bytes32) -> Result<()> {
        let link = self.link(peer)?;
        link.reset();
        link.connected = true;
        Ok(())
    }

    pub fn disconnected(&mut self, peer: Bytes32) {
        if let Some(link) = self.links.get_mut(&peer) {
            link.reset();
        }
    }

    /// Takes a message. `own` should be up to date ([`Ledger::refresh`]).
    pub fn got(&mut self, own: &mut Ledger, peer: Bytes32, message: Message) -> Result<Vec<Notice>> {
        self.book.follow(own)?;
        let (me, changes) = (self.me, self.changes);
        let Connected { book, links, .. } = self;
        let link = links.get_mut(&peer).ok_or(Trouble::Not("no such computer"))?;
        if !link.connected {
            return Ok(Vec::new());
        }
        // A question is answered by what is shared now, not by what was when the offer went out.
        link.work_out(own, book, me, changes)?;
        let mut out = Vec::new();
        match message {
            Message::Offer { projects, threads, more } => link.offer(own, book, me, projects, threads, more, &mut out)?,
            Message::Want { thread, known } => link.want(book, &id_of(&thread), known),
            Message::Events { thread, after, events, end } => {
                let thread = id_of(&thread);
                link.events(own, &thread, after, &events, end, &mut out)?;
            }
            Message::Restart { thread } => {
                let thread = id_of(&thread);
                link.wanted.remove(&thread);
                if link.is_offered_there(&thread) && link.replica.book.get(&thread).is_some() {
                    link.drop_threads(own, HashSet::from([thread.clone()]))?;
                    out.push(Notice::Thread(thread));
                }
            }
            Message::Live { thread, turn, from, text } => {
                let thread = id_of(&thread);
                if link.is_offered_there(&thread) && link.live(&thread, TurnId(turn.as_str().into()), from, &text) {
                    out.push(Notice::Live(thread));
                }
            }
            Message::Quiet { thread } => {
                let thread = id_of(&thread);
                if link.live.remove(&thread).is_some() {
                    out.push(Notice::Live(thread));
                }
            }
            Message::Stop { thread } => {
                let thread = id_of(&thread);
                if link.offered.contains(&thread) && own.holds(&thread)? && book.get(&thread).is_some_and(|l| !l.is_quiet()) {
                    out.push(Notice::StopAsked(thread));
                }
            }
            Message::Do { number, what: Command::Stop { thread, turn } } => {
                let thread = id_of(&thread);
                if link.offered.contains(&thread) && own.holds(&thread)? {
                    out.push(Notice::DoStop { number, thread, turn: TurnId(turn.as_str().into()) });
                } else {
                    link.out.push_back(Message::Done { number, how: Outcome::NotFound });
                }
            }
            Message::How { number } => {
                out.push(Notice::HowAsked { number });
            }
            Message::Done { number, how } => {
                let thread = link.pending_commands.remove(&number);
                out.push(Notice::CommandDone { number, thread, how });
            }
            Message::Ask { thread, number, known } => {
                let name = id_of(&thread);
                let answer = if !link.offered.contains(&name) {
                    Err(Refusal::Unknown)
                } else if !own.take_over_if_idle()? {
                    Err(Refusal::Busy) // another app of this computer is in the middle of an answer
                } else {
                    lease::give(own, book, peer, &name, number, known)?
                };
                match answer {
                    Ok(given) => {
                        link.sent.entry(name.clone()).or_insert(known.count);
                        link.giving.insert(name.clone(), given);
                        out.push(Notice::Given(name));
                        self.changes += 1;
                    }
                    Err(why) => link.out.push_back(Message::Refused { thread, why }),
                }
            }
            Message::Given { thread, lease, end } => {
                let thread = id_of(&thread);
                if let Some(asked) = link.asked.get_mut(&thread)
                    && lease.holder == me
                    && asked.number.and_then(|n| n.checked_add(1)) == Some(lease.number)
                {
                    asked.given = Some((lease.number, end));
                }
            }
            Message::Taken { thread, number } => {
                let thread = id_of(&thread);
                if matches!(own.leases()?.get(&thread), Some(crate::ledger::LeaseEntry::Given { number: n, to, .. }) if n == number && to == peer) {
                    out.push(Notice::Arrived(thread));
                }
            }
            Message::Refused { thread, why } => {
                let thread = id_of(&thread);
                if link.asked.get(&thread).is_some_and(|a| a.number.is_some() && a.given.is_none()) {
                    link.asked.remove(&thread);
                    out.push(Notice::Refused(thread, why));
                }
            }
            Message::Words { entries, gone } => out.push(Notice::Words { entries, gone }),
        }
        if link.out.len() > MOST_ANSWERS {
            return Err(Trouble::Peer("too many questions at once"));
        }
        let book = &mut self.book;
        let link = self.links.get_mut(&peer).ok_or(Trouble::Not("no such computer"))?;
        if link.take(own, book, self.me, peer, &mut out)? {
            self.changes += 1;
        }
        Ok(out)
    }

    /// What is to be sent to a computer now, about `room` bytes of it. Called after everything that changes
    /// something, and again whenever some of it went out. Nothing at all while it is not connected.
    ///
    /// Also here a thread that was given may arrive, when the ledger was busy before. `now` is only for asking
    /// again ([`Self::next_look`]); who may write never depends on it.
    pub fn poll(&mut self, own: &mut Ledger, peer: Bytes32, room: usize, now: Instant) -> Result<(Vec<Message>, Vec<Notice>)> {
        self.book.follow(own)?;
        let mut notices = Vec::new();
        let book = &mut self.book;
        let link = self.links.get_mut(&peer).ok_or(Trouble::Not("no such computer"))?;
        if !link.connected {
            return Ok((Vec::new(), notices));
        }
        if link.take(own, book, self.me, peer, &mut notices)? {
            self.changes += 1;
        }
        link.work_out(own, book, self.me, self.changes)?;
        link.ask_again(now);
        let mut messages = link.next(own, book, self.me, peer, room, &mut notices)?;
        // The dictionary last: it is small, and threads matter more.
        if let Some((number, words)) = &self.words
            && link.words_told != Some(*number)
        {
            messages.push(words.clone());
            link.words_told = Some(*number);
        }
        Ok((messages, notices))
    }

    /// The dictionary of dictation as it is now, after it was read or changed here, or after one of the other
    /// computer was merged into it. Every connected computer gets it at the next [`Self::poll`], a computer that
    /// connects later at its first; the same one is not sent twice on one connection. Nothing goes out while
    /// nothing is connected.
    pub fn tell_words(&mut self, entries: Vec<WordEntry>, gone: Vec<WordGone>) -> Result<()> {
        let message = Message::Words { entries, gone };
        message.write().map_err(|_| Trouble::Not("the dictionary cannot be sent"))?;
        let number = self.words.as_ref().map_or(0, |(n, _)| n + 1);
        self.words = Some((number, message));
        Ok(())
    }

    /// Dictation was removed here: no dictionary is sent any more.
    pub fn forget_words(&mut self) {
        self.words = None;
    }

    /// When to call [`Self::poll`] again although nothing happened: while "Continue here" waits for an answer.
    pub fn next_look(&self, peer: Bytes32) -> Option<Instant> {
        let link = self.links.get(&peer).filter(|l| l.connected)?;
        link.asked.values().filter_map(|a| a.since).min().map(|since| since + ASK_AGAIN)
    }

    /// "Continue here": asks the computer that has the thread for it. `place` is the project here for a thread
    /// that is not here yet. [`Notice::Here`] or [`Notice::Refused`] says what came of it.
    pub fn continue_here(&mut self, own: &Ledger, peer: Bytes32, thread: &ThreadId, place: Option<ProjectId>) -> Result<()> {
        self.book.follow(own)?;
        let me = self.me;
        let book = &self.book;
        let link = self.links.get_mut(&peer).ok_or(Trouble::Not("no such computer"))?;
        let offered = link.theirs.as_ref().and_then(|t| t.get(thread));
        let offered = offered.filter(|_| link.heard).ok_or(Trouble::Not("the computer does not offer this thread now"))?;
        asks_with(offered, me, peer).ok_or(Trouble::Not("another computer has this thread"))?;
        if link.bad.contains(thread) {
            return Err(Trouble::Not("the thread cannot be synced"));
        }
        // A branch goes to the project of the thread it comes from.
        let first = link.replica.book.lineage(thread).and_then(|l| l.into_iter().next());
        if first.as_ref().and_then(|f| book.get(f)).is_none() {
            let place = place.as_ref().ok_or(Trouble::Not("no project for the thread"))?;
            if !own.projects()?.iter().any(|p| p.id == *place) {
                return Err(Trouble::Not("no such project"));
            }
        }
        link.asked.insert(thread.clone(), Asked { place, number: None, given: None, since: None });
        Ok(())
    }

    /// The person does not want to wait any longer. If the other computer gave the thread already, it stays
    /// given, and asking again brings it here.
    pub fn no_longer_continue(&mut self, peer: Bytes32, thread: &ThreadId) {
        if let Some(link) = self.links.get_mut(&peer) {
            link.asked.remove(thread);
        }
    }

    /// "Continue a copy here": a new thread in `place` with what is known of `thread`, from the copy of `peer` or,
    /// without one, from a thread of this ledger that was given away. Needs no connection.
    pub fn copy_here(&mut self, own: &mut Ledger, peer: Option<Bytes32>, thread: &ThreadId, place: &ProjectId) -> Result<ThreadId> {
        self.book.follow(own)?;
        let from = match peer {
            Some(peer) => Some(&self.links.get(&peer).ok_or(Trouble::Not("no such computer"))?.replica),
            None => None,
        };
        Ok(lease::copy(own, &self.book, from, thread, place)?)
    }

    /// Asks the computer that has the thread to stop its answer.
    /// Uses legacy `Message::Stop` (for peers without `commands` or when no turn id is known).
    pub fn stop(&mut self, peer: Bytes32, thread: &ThreadId) -> Result<()> {
        let id = wire_id(thread.as_str())?;
        let link = self.link(peer)?;
        if link.connected && link.is_offered_there(thread) {
            link.out.push_back(Message::Stop { thread: id });
        }
        Ok(())
    }

    /// Asks the computer that has the thread to stop its running turn with a durable receipt number (C9).
    /// Falls back to legacy `Message::Stop` when the peer did not advertise `commands` or no turn id is known.
    pub fn stop_numbered(&mut self, peer: Bytes32, thread: &ThreadId, number: u64) -> Result<()> {
        let id = wire_id(thread.as_str())?;
        let link = self.link(peer)?;
        if !link.connected || !link.is_offered_there(thread) {
            return Ok(());
        }
        let turn = link
            .live
            .get(thread)
            .map(|(t, _)| t.clone())
            .or_else(|| link.replica.book.get(thread).and_then(|l| l.open_turn().cloned()));
        if link.commands
            && let Some(turn) = turn
            && let Ok(turn_id) = wire_id(turn.as_str())
        {
            if link.pending_commands.len() < 128 {
                link.pending_commands.insert(number, thread.clone());
            }
            link.out.push_back(Message::Do { number, what: Command::Stop { thread: id, turn: turn_id } });
        } else {
            link.out.push_back(Message::Stop { thread: id });
        }
        Ok(())
    }

    /// Records whether `peer` advertised `commands` on `karya-link-2`.
    /// When enabled with pending commands from an earlier connection, queues `Message::How` to ask their outcomes.
    pub fn set_peer_commands(&mut self, peer: Bytes32, commands: bool) -> Result<()> {
        let link = self.link(peer)?;
        link.commands = commands;
        if commands && link.need_how && !link.pending_commands.is_empty() {
            link.need_how = false;
            let pending: Vec<u64> = link.pending_commands.keys().copied().collect();
            for number in pending {
                link.out.push_back(Message::How { number });
            }
        }
        Ok(())
    }

    /// Replies to a peer's `Do` or `How` with the recorded receipt outcome.
    pub fn answer_done(&mut self, peer: Bytes32, number: u64, how: Outcome) -> Result<()> {
        let link = self.link(peer)?;
        if link.connected {
            link.out.push_back(Message::Done { number, how });
        }
        Ok(())
    }

    /// Marks the thread open in the UI so it is requested ahead of other threads on this peer (C6).
    pub fn prefer_thread(&mut self, peer: Bytes32, thread: Option<ThreadId>) {
        if let Some(link) = self.links.get_mut(&peer) {
            link.preferred = thread;
        }
    }

    /// The text of the answer that runs here and that no event has yet; none when no answer runs any more.
    /// The app calls it at most 10 times a second.
    pub fn live(&mut self, own: &Ledger, peer: Bytes32, thread: &ThreadId, now: Option<(&TurnId, &str)>) -> Result<()> {
        self.book.follow(own)?;
        let (me, changes) = (self.me, self.changes);
        let link = self.links.get_mut(&peer).ok_or(Trouble::Not("no such computer"))?;
        if !link.connected {
            return Ok(());
        }
        link.work_out(own, &self.book, me, changes)?;
        if !link.offered.contains(thread) || !link.sent.contains_key(thread) {
            return Ok(());
        }
        let id = wire_id(thread.as_str())?;
        let Some((turn, text)) = now else {
            if link.live_sent.remove(thread).is_some() {
                link.out.push_back(Message::Quiet { thread: id });
            }
            return Ok(());
        };
        let from = match link.live_sent.get(thread) {
            Some((t, before)) if t == turn && text.starts_with(before.as_str()) => before.len(),
            _ => 0,
        };
        if from < text.len() || from == 0 {
            let message = Message::Live { thread: id, turn: wire_id(turn.as_str())?, from: from as u64, text: text[from..].into() };
            if message.write().is_err() {
                return Ok(()); // the finished event says everything
            }
            link.out.push_back(message);
            link.live_sent.insert(thread.clone(), (turn.clone(), text.into()));
        }
        Ok(())
    }
}

/// The number of the lease to ask with: the one the other computer has, or the one before when it gave the
/// thread to this one already and the answer was lost. None: it can give nothing.
fn asks_with(offered: &Offered, me: Bytes32, peer: Bytes32) -> Option<u64> {
    let Lease { number, holder } = offered.lease;
    if holder == peer {
        Some(number)
    } else if holder == me {
        number.checked_sub(1)
    } else {
        None
    }
}

/// What makes a new offer necessary: everything of it except the number of events and the sort order (C6).
fn without_ends(offers: &Offers) -> Offers {
    let mut offers = offers.clone();
    offers.unfit.clear();
    for t in &mut offers.threads {
        t.end = Mark::START;
    }
    offers.threads.sort_by(|a, b| a.thread.cmp(&b.thread));
    offers
}

impl Link {
    fn reset(&mut self) {
        self.connected = false;
        self.told = None;
        self.sent.clear();
        self.sent_order.clear();
        self.restart.clear();
        self.giving.clear();
        self.live_sent.clear();
        self.out.clear();
        self.parts = Default::default();
        self.heard = false;
        self.wanted.clear();
        self.waiting.clear();
        self.bad.clear();
        self.live.clear();
        self.words_told = None;
        self.commands = false;
        self.need_how = !self.pending_commands.is_empty();
        // What it offered is still shown, but nothing is asked for before it offers again.
        for asked in self.asked.values_mut() {
            (asked.number, asked.given, asked.since) = (None, None, None);
        }
    }

    /// Begins a "Continue here" again from which nothing was heard for long: what is missing of the thread, then
    /// the question. Whoever gave it already says the same once more.
    fn ask_again(&mut self, now: Instant) {
        for (id, asked) in &mut self.asked {
            if now.saturating_duration_since(*asked.since.get_or_insert(now)) < ASK_AGAIN {
                continue;
            }
            (asked.number, asked.given, asked.since) = (None, None, Some(now));
            self.wanted.remove(id);
            for before in self.replica.book.lineage(id).unwrap_or_default() {
                self.wanted.remove(&before);
            }
        }
    }

    fn is_offered_there(&self, thread: &ThreadId) -> bool {
        self.theirs.as_ref().is_some_and(|t| t.by_id.contains_key(thread))
    }

    /// Works out what the other computer may have now. What it may not have any more is forgotten at once.
    fn work_out(&mut self, own: &Ledger, book: &Book, me: Bytes32, changes: u64) -> Result<()> {
        let stamp = Some((own.last(), changes));
        if self.stamp == stamp {
            return Ok(());
        }
        self.offers = share::offers(own, book, &self.shared, me)?;
        let before = std::mem::replace(&mut self.offered, self.offers.threads.iter().map(|t| id_of(&t.thread)).collect());
        // Shared no longer and then again, and no offer went out in between: the other computer believes that it
        // gets everything still.
        for thread in self.told.iter().flat_map(|t| &t.threads).map(|t| id_of(&t.thread)) {
            if self.offered.contains(&thread) && !before.contains(&thread) {
                self.restart.insert(thread);
            }
        }
        let offered = &self.offered;
        self.sent.retain(|t, _| offered.contains(t));
        self.sent_order.retain(|t| offered.contains(t));
        self.restart.retain(|t| offered.contains(t));
        self.giving.retain(|t, _| offered.contains(t));
        self.live_sent.retain(|t, _| offered.contains(t));
        self.out.retain(|m| match m {
            Message::Live { thread, .. } => offered.contains(&id_of(thread)),
            _ => true,
        });
        self.stamp = stamp;
        Ok(())
    }

    fn want(&mut self, book: &Book, thread: &ThreadId, known: Mark) {
        if !self.offered.contains(thread) {
            return; // it crossed an offer without this thread
        }
        if book.get(thread).is_some_and(|l| l.mark_at(known.count) == Some(known)) {
            self.sent.insert(thread.clone(), known.count);
            if !self.sent_order.iter().any(|t| t == thread) {
                self.sent_order.push_back(thread.clone());
            }
        } else {
            self.sent.remove(thread);
            self.sent_order.retain(|t| t != thread);
            self.restart.insert(thread.clone());
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn offer(&mut self, own: &mut Ledger, book: &Book, me: Bytes32, projects: Vec<Project>, threads: Vec<Offered>, more: bool, out: &mut Vec<Notice>) -> Result<()> {
        self.parts.0.extend(projects);
        self.parts.1.extend(threads);
        if self.parts.0.len() + self.parts.1.len() > MOST_OFFERED {
            return Err(Trouble::Peer("too much is offered"));
        }
        if more {
            return Ok(());
        }
        let (projects, threads) = std::mem::take(&mut self.parts);
        let ids: HashSet<ProjectId> = projects.iter().map(|p| ProjectId(p.id.as_str().into())).collect();
        let by_id: HashMap<ThreadId, usize> = threads.iter().enumerate().map(|(i, t)| (id_of(&t.thread), i)).collect();
        if ids.len() != projects.len() || by_id.len() != threads.len() || threads.iter().any(|t| !ids.contains(&ProjectId(t.project.as_str().into()))) {
            return Err(Trouble::Peer("the offer makes no sense"));
        }
        let theirs = Theirs { threads, by_id };
        // What is shared no longer, or is another thread now, goes from the copy.
        let gone = |(id, line): &(&ThreadId, &share::Line)| theirs.get(id).is_none_or(|o| o.project.as_str() != line.project.as_str() || o.origin != line.origin);
        let gone: HashSet<ThreadId> = self.replica.book.threads().filter(gone).map(|(id, _)| id.clone()).collect();
        let gone_project = self.replica.ledger().projects()?.iter().any(|p| !ids.contains(&p.id));
        self.live.retain(|t, _| theirs.by_id.contains_key(t));
        self.wanted.retain(|t| theirs.by_id.contains_key(t));
        self.bad.retain(|t| theirs.by_id.contains_key(t));
        (self.theirs, self.heard) = (Some(theirs), true);
        if !gone.is_empty() || gone_project {
            self.drop_threads(own, gone)?;
        }
        if !self.replica.name_projects(&projects)? {
            return Err(Trouble::Peer("more is shared than is kept here"));
        }
        out.push(Notice::Offers);

        let leases = own.leases()?;
        let Some(theirs) = &self.theirs else { return Ok(()) };
        for offered in &theirs.threads {
            let id = id_of(&offered.thread);
            let number = leases.get(&id).map_or(crate::ledger::FIRST_LEASE, |e| e.number());
            if book.get(&id).is_some() && leases.held(&id) && offered.lease.number > number {
                out.push(Notice::Overtaken(id));
            }
        }
        // Whoever waits for a thread asks again, since an answer may have been lost; or it is not to be had.
        let peer = self.replica.peer();
        self.asked.retain(|id, asked| {
            let offered = theirs.get(id);
            match offered.and_then(|o| asks_with(o, me, peer)) {
                Some(number) => {
                    if asked.number != Some(number) {
                        (asked.number, asked.given) = (None, None);
                    }
                    true
                }
                None => {
                    out.push(Notice::Refused(id.clone(), if offered.is_some() { Refusal::NotHolder } else { Refusal::Unknown }));
                    false
                }
            }
        });
        Ok(())
    }

    /// Takes threads and their branches out of the copy; those that are still offered are asked for anew.
    fn drop_threads(&mut self, own: &Ledger, threads: HashSet<ThreadId>) -> Result<()> {
        let all = self.replica.with_branches(threads);
        let projects = match &self.theirs {
            Some(theirs) => theirs.threads.iter().map(|t| ProjectId(t.project.as_str().into())).collect(),
            None => HashSet::new(),
        };
        self.replica.without(own, &all, &projects)?;
        for thread in all {
            self.wanted.remove(&thread);
            self.live.remove(&thread);
        }
        Ok(())
    }

    fn events(&mut self, own: &Ledger, thread: &ThreadId, after: Mark, events: &[ks_code_connected_wire::ThreadEvent], end: Mark, out: &mut Vec<Notice>) -> Result<()> {
        let Some(offered) = self.theirs.as_ref().and_then(|t| t.get(thread)) else { return Ok(()) };
        if self.bad.contains(thread) {
            return Ok(());
        }
        let project = ProjectId(offered.project.as_str().into());
        let origin: Option<Origin> = offered.origin.clone();
        let came = self.replica.add(thread, (&project, origin.as_ref()), after, events, end)?;
        match came {
            Came::Kept { new: false } => {}
            Came::Kept { new: true } => {
                for waiting in self.waiting.drain() {
                    self.wanted.remove(&waiting);
                }
                for asked in self.asked.values_mut() {
                    asked.since = None; // it comes, only slowly
                }
                out.push(Notice::Thread(thread.clone()));
            }
            // Asked for again, with what is here.
            Came::Gap => {
                self.wanted.remove(thread);
            }
            // Not before something else came: it would be the same again.
            Came::NoParent => {
                self.waiting.insert(thread.clone());
            }
            Came::Other => {
                self.drop_threads(own, HashSet::from([thread.clone()]))?;
                self.wanted.remove(thread);
                out.push(Notice::Thread(thread.clone()));
            }
            Came::Bad(why) => {
                self.bad.insert(thread.clone());
                self.asked.remove(thread); // it would wait for ever
                out.push(Notice::Bad(thread.clone(), why));
            }
        }
        Ok(())
    }

    fn live(&mut self, thread: &ThreadId, turn: TurnId, from: u64, text: &str) -> bool {
        let Ok(from) = usize::try_from(from) else { return false };
        // All of it together is in memory only, however many threads there are.
        let others: usize = self.live.iter().filter(|(t, _)| *t != thread).map(|(_, (_, text))| text.len()).sum();
        if others.saturating_add(from).saturating_add(text.len()) > LARGEST_MESSAGE {
            return false;
        }
        if from == 0 {
            self.live.insert(thread.clone(), (turn, text.into()));
            return true;
        }
        match self.live.get_mut(thread) {
            // Anything else is a piece after one that is not here.
            Some((t, before)) if *t == turn && before.is_char_boundary(from) => {
                before.truncate(from);
                before.push_str(text);
                true
            }
            _ => false,
        }
    }

    /// Takes every thread that was given and is here whole. True when one was taken.
    fn take(&mut self, own: &mut Ledger, book: &mut Book, me: Bytes32, peer: Bytes32, out: &mut Vec<Notice>) -> Result<bool> {
        let ready: Vec<(ThreadId, (u64, Mark), Option<ProjectId>)> =
            self.asked.iter().filter_map(|(id, a)| Some((id.clone(), a.given?, a.place.clone()))).collect();
        let mut any = false;
        for (thread, given, place) in ready {
            if !own.take_over_if_idle()? {
                break; // another app of this computer writes an answer: later
            }
            let theirs = self.theirs.as_ref();
            let lease_of = |id: &ThreadId| match theirs.and_then(|t| t.get(id)).map(|o| o.lease) {
                // Given to this computer too, but not taken: this ledger does not have it.
                Some(Lease { number, holder }) if holder == me => Lease { number: number.saturating_sub(1), holder: peer },
                Some(lease) => lease,
                None => Lease { number: crate::ledger::FIRST_LEASE, holder: peer },
            };
            let notice = match lease::take(own, book, &self.replica, &thread, given, place.as_ref(), lease_of) {
                Ok(Taking::NotYet) => continue,
                Ok(Taking::Done) => {
                    any = true;
                    self.out.push_back(Message::Taken { thread: wire_id(thread.as_str())?, number: given.0 });
                    Notice::Here(thread.clone())
                }
                Ok(Taking::Old) => Notice::Refused(thread.clone(), Refusal::NotHolder),
                Ok(Taking::Different) => Notice::Refused(thread.clone(), Refusal::Different),
                Err(LedgerError::Refused(why)) => Notice::Bad(thread.clone(), why),
                Err(e) => return Err(e.into()),
            };
            self.asked.remove(&thread);
            out.push(notice);
        }
        Ok(any)
    }

    /// The next messages, about `room` bytes: first what is offered now, so that nothing is sent after it was
    /// taken back, and "given" only behind the last event.
    fn next(&mut self, own: &Ledger, book: &Book, me: Bytes32, peer: Bytes32, room: usize, notices: &mut Vec<Notice>) -> Result<Vec<Message>> {
        let mut out = Vec::new();
        let mut used = 0;
        let now = without_ends(&self.offers);
        if self.told.as_ref() != Some(&now) {
            used += self.offer_parts(&mut out);
            self.told = Some(now);
        }
        while used < room
            && let Some(message) = self.out.pop_front()
        {
            used += if let Message::Live { text, .. } = &message { text.len() + 200 } else { 200 };
            out.push(message);
        }
        self.wants(&mut out);
        self.asks(own, book, me, peer, &mut out, notices)?;
        while let Some(thread) = self.restart.pop_first() {
            out.push(Message::Restart { thread: wire_id(thread.as_str())? });
        }
        // Send in the order the peer asked for first, then any remaining offered threads (C6).
        let mut order: Vec<ThreadId> = self.sent_order.iter().cloned().collect();
        for offered in &self.offers.threads {
            let id = id_of(&offered.thread);
            if !order.iter().any(|t| t == &id) {
                order.push(id);
            }
        }
        for id in order {
            let Some(offered) = self.offers.threads.iter().find(|o| id_of(&o.thread) == id) else { continue };
            let Some(line) = book.get(&id) else { continue };
            while used < room
                && let Some(sent) = self.sent.get_mut(&id).filter(|sent| **sent < line.count())
            {
                let after = line.mark_at(*sent).ok_or(LedgerError::Refused("no such event"))?;
                let (mut events, mut size) = (Vec::new(), 1000);
                for number in *sent + 1..=line.count() {
                    let seq = line.seq(number).ok_or(LedgerError::Refused("no such event"))?;
                    let event = book.sent(&id, &own.event_at(seq)?).ok_or(LedgerError::Refused("an event cannot be sent"))?;
                    let more = share::size(&event);
                    if !events.is_empty() && size + more > USUAL_MESSAGE {
                        break;
                    }
                    size += more;
                    events.push(event);
                    if events.len() == MOST_EVENTS {
                        break;
                    }
                }
                *sent += events.len() as u64;
                let end = line.mark_at(*sent).ok_or(LedgerError::Refused("no such event"))?;
                out.push(Message::Events { thread: offered.thread.clone(), after, events, end });
                used += size;
            }
            if let Some((lease, end)) = self.giving.get(&id).copied()
                && self.sent.get(&id).is_some_and(|sent| *sent >= end.count)
            {
                self.giving.remove(&id);
                out.push(Message::Given { thread: offered.thread.clone(), lease, end });
            }
        }
        Ok(out)
    }

    /// Everything that is offered, in as many messages as it takes. Returns about how large they are.
    fn offer_parts(&self, out: &mut Vec<Message>) -> usize {
        // A name of 400 signs takes 2.4 KB at most, a thread less than 1 KB: a part is well below the limit.
        const PART: usize = 1000;
        let Offers { projects, threads, .. } = &self.offers;
        let parts = projects.len().max(threads.len()).div_ceil(PART).max(1);
        for n in 0..parts {
            let part = |len: usize| (n * PART).min(len)..((n + 1) * PART).min(len);
            out.push(Message::Offer { projects: projects[part(projects.len())].to_vec(), threads: threads[part(threads.len())].to_vec(), more: n + 1 < parts });
        }
        (projects.len() + threads.len()) * 600 + parts * 100
    }

    /// Asks once for each thread and all that follows in it, a branch after the thread it comes from.
    /// Requests the currently preferred (open) thread and its ancestors first (C6).
    fn wants(&mut self, out: &mut Vec<Message>) {
        let Some(theirs) = self.theirs.as_ref().filter(|_| self.heard) else { return };
        let mut order: Vec<usize> = Vec::with_capacity(theirs.threads.len());
        if let Some(pref) = &self.preferred
            && let Some(&idx) = theirs.by_id.get(pref)
        {
            order.push(idx);
        }
        for idx in 0..theirs.threads.len() {
            if !order.contains(&idx) {
                order.push(idx);
            }
        }
        for idx in order {
            let offered = &theirs.threads[idx];
            let id = id_of(&offered.thread);
            let ready = offered.origin.as_ref().is_none_or(|o| self.replica.book.seq_of(o).is_some());
            if ready && !self.bad.contains(&id) && self.wanted.insert(id.clone()) {
                out.push(Message::Want { thread: offered.thread.clone(), known: self.replica.book.mark(&id) });
            }
        }
    }

    /// "Continue here", once the copy has everything that was offered. Before that nobody could say whether the
    /// thread here is the beginning of the one there, and after a yes it is too late to find out.
    fn asks(&mut self, own: &Ledger, book: &Book, me: Bytes32, peer: Bytes32, out: &mut Vec<Message>, notices: &mut Vec<Notice>) -> Result<()> {
        let Some(theirs) = self.theirs.as_ref().filter(|_| self.heard) else { return Ok(()) };
        if self.asked.values().all(|a| a.number.is_some()) {
            return Ok(());
        }
        let leases = own.leases()?;
        let replica = &self.replica;
        self.asked.retain(|id, asked| {
            let Some(offered) = theirs.get(id).filter(|_| asked.number.is_none()) else { return true };
            let there = replica.book.get(id);
            if there.is_none_or(|l| l.mark_at(offered.end.count) != Some(offered.end)) {
                return true;
            }
            let Some(number) = asks_with(offered, me, peer) else { return true };
            // The number first: what the other one has of a thread that is on its way to it may be a mere beginning.
            let why = if book.get(id).is_some() && leases.get(id).map_or(crate::ledger::FIRST_LEASE, |e| e.number()) > number {
                Refusal::NotHolder
            } else if !lease::fits(book, &replica.book, id) {
                Refusal::Different
            } else if book.get(id).is_some_and(|l| !l.is_quiet()) {
                Refusal::Running
            } else {
                out.push(Message::Ask { thread: offered.thread.clone(), number, known: replica.book.mark(id) });
                asked.number = Some(number);
                return true;
            };
            notices.push(Notice::Refused(id.clone(), why));
            false
        });
        Ok(())
    }
}
