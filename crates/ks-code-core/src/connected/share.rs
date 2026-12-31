//! What is shared: which threads, in which form they are sent, and how far each one is. Nothing of this is
//! stored; it is worked out from the events when a connection starts.

use std::collections::{BTreeSet, HashMap};

use ks_code_connected_wire::{Bytes32, EVENT_COSTS, Id, LARGEST_MESSAGE, LONGEST_NAME, Lease, Mark, Offered, Origin, Project, ThreadEvent, is_name};
use ks_utility::sha256::Sha256;
use serde::{Deserialize, Serialize};

use crate::ledger::{End, Event, FIRST_LEASE, LeaseEntry, Ledger, ModelRef, NoteId, ProjectId, Result, Seq, Stored, Thread, ThreadId, TurnId};

/// What a message needs beside the text of its events.
const FRAME: usize = 4096;

/// The two events that are sent in another form: they name no project, and a branch names the place in its
/// thread where it starts instead of a `seq`.
#[derive(Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "kebab-case", deny_unknown_fields)]
enum First {
    ThreadStarted {
        thread: ThreadId,
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<ModelRef>,
    },
    ThreadBranched {
        thread: ThreadId,
        from: ThreadId,
        origin: Origin,
        title: String,
    },
}

/// A title as it is sent: cut where the other computer would refuse it. Cut again it stays the same.
fn short(title: &str) -> String {
    title.chars().take(LONGEST_NAME).collect()
}

/// An event as it is sent. `origin` is for a branch only. None: it is never sent.
fn to_payload(event: &Event, origin: Option<&Origin>) -> Option<String> {
    match event {
        Event::ProjectAdded { .. } | Event::ProjectRenamed { .. } | Event::ProviderAgreed { .. } => None,
        Event::ThreadStarted { thread, title, model, .. } => {
            serde_json::to_string(&First::ThreadStarted { thread: thread.clone(), title: short(title), model: model.clone() }).ok()
        }
        Event::ThreadBranched { thread, from, title, .. } => {
            let first = First::ThreadBranched { thread: thread.clone(), from: from.clone(), origin: origin?.clone(), title: short(title) };
            serde_json::to_string(&first).ok()
        }
        Event::ThreadRenamed { thread, title } => serde_json::to_string(&Event::ThreadRenamed { thread: thread.clone(), title: short(title) }).ok(),
        event => serde_json::to_string(event).ok(),
    }
}

/// The version of an event as it goes to another computer: JSON, and the marks are worked out from it ([`step`]). It is
/// not the version in the file (`EVENT_VERSION`), which no other computer sees. Karya Code 1.8.0 knows only this one.
const SENT_VERSION: i64 = 1;

/// An event that came from the other computer, read and checked by itself. The project and the `seq` of a
/// branch have to be put in: they are empty.
pub(super) struct Came {
    pub at_ms: i64,
    pub event: Event,
    pub origin: Option<Origin>,
}

/// Reads an event for the place `number` (from 1) of `thread`.
pub(super) fn read(sent: &ThreadEvent, thread: &ThreadId, number: u64) -> std::result::Result<Came, &'static str> {
    if sent.version != SENT_VERSION {
        return Err("an event has a version that is not known");
    }
    let nonsense = "an event makes no sense";
    let (event, origin) = if number == 1 {
        match serde_json::from_str(&sent.payload).map_err(|_| nonsense)? {
            First::ThreadStarted { thread, title, model } => (Event::ThreadStarted { thread, project: ProjectId(String::new()), title, model }, None),
            First::ThreadBranched { thread, from, origin, title } => (Event::ThreadBranched { thread, from, at: 0, title }, Some(origin)),
        }
    } else {
        (serde_json::from_str(&sent.payload).map_err(|_| nonsense)?, None)
    };
    let is_first = matches!(event, Event::ThreadStarted { .. } | Event::ThreadBranched { .. });
    if is_first != (number == 1) {
        return Err("a thread begins once");
    }
    if !matches!(event, Event::NoteRemoved { .. }) && event.thread() != Some(thread) {
        return Err("an event belongs to another thread");
    }
    if !ids_fit(&event) {
        return Err("an event has an id that cannot be");
    }
    if let Event::ThreadStarted { title, .. } | Event::ThreadBranched { title, .. } | Event::ThreadRenamed { title, .. } = &event
        && !is_name(title)
    {
        return Err("a title is too long");
    }
    // One event has one text. Otherwise the hash here would be another one than there.
    if to_payload(&event, origin.as_ref()).as_deref() != Some(&sent.payload) {
        return Err("an event is written in another way");
    }
    Ok(Came { at_ms: sent.at_ms, event, origin })
}

fn ids_fit(event: &Event) -> bool {
    let fits = |id: &str| Id::try_from(id.to_owned()).is_ok();
    let own = match event {
        Event::MessageAdded { message, .. } => fits(message.as_str()),
        Event::ToolCalled { call, .. } | Event::ToolFinished { call, .. } => fits(call.as_str()),
        Event::TurnStarted { turn, .. } | Event::TurnEnded { turn, .. } => fits(turn.as_str()),
        Event::NoteAdded { note, .. } | Event::NoteRemoved { note } => fits(note.as_str()),
        Event::ThreadBranched { from, .. } => fits(from.as_str()),
        _ => true,
    };
    own && event.thread().is_none_or(|t| fits(t.as_str()))
}

/// The mark behind one more event ([`Mark`]).
pub(super) fn step(before: Mark, event: &ThreadEvent) -> Mark {
    let mut hash = Sha256::new();
    hash.update(b"karya thread 1\0");
    hash.update(&before.hash.0);
    hash.update(&event.at_ms.to_le_bytes());
    hash.update(&event.version.to_le_bytes());
    hash.update(&(event.payload.len() as u64).to_le_bytes());
    hash.update(event.payload.as_bytes());
    Mark { count: before.count + 1, hash: Bytes32(hash.finish()) }
}

/// How many bytes an event takes in a message: its payload is a JSON text inside a JSON text.
pub(super) fn size(event: &ThreadEvent) -> usize {
    event.payload.len() + event.payload.bytes().filter(|b| matches!(b, b'"' | b'\\')).count() + 100
}

/// One thread of a ledger.
#[derive(Debug, Clone)]
pub(super) struct Line {
    pub project: ProjectId,
    pub from: Option<ThreadId>,
    pub origin: Option<Origin>,
    /// Where each event lies in the ledger, and the hash behind it.
    places: Vec<(Seq, [u8; 32])>,
    /// A turn is open, with its id so a late `Stop` never stops the next answer (C9).
    open: Option<TurnId>,
    /// The most events from the beginning after which no turn is open.
    quiet: u64,
    /// Why it cannot be sent.
    pub unfit: Option<&'static str>,
}

impl Line {
    pub fn count(&self) -> u64 {
        self.places.len() as u64
    }

    pub fn mark(&self) -> Mark {
        self.mark_at(self.count()).unwrap_or(Mark::START)
    }

    pub fn mark_at(&self, count: u64) -> Option<Mark> {
        match count.checked_sub(1) {
            None => Some(Mark::START),
            Some(i) => self.places.get(usize::try_from(i).ok()?).map(|(_, hash)| Mark { count, hash: Bytes32(*hash) }),
        }
    }

    pub fn seq(&self, number: u64) -> Option<Seq> {
        self.places.get(usize::try_from(number.checked_sub(1)?).ok()?).map(|(seq, _)| *seq)
    }

    pub fn is_quiet(&self) -> bool {
        self.open.is_none()
    }

    pub fn open_turn(&self) -> Option<&TurnId> {
        self.open.as_ref()
    }

    pub fn quiet(&self) -> u64 {
        self.quiet
    }

    /// Whether this is the beginning of `other`, or all of it.
    pub fn begins(&self, other: &Line) -> bool {
        other.mark_at(self.count()) == Some(self.mark())
    }
}

/// All threads of a ledger by their own numbers, up to the last event that was looked at.
#[derive(Default)]
pub(super) struct Book {
    end: End,
    threads: HashMap<ThreadId, Line>,
    /// The thread each note was made in.
    notes: HashMap<NoteId, ThreadId>,
    /// How much all events take, as [`MOST_KEPT`](ks_code_connected_wire::MOST_KEPT) counts.
    size: usize,
}

impl Book {
    /// Reads on up to what the ledger shows now.
    pub fn follow(&mut self, ledger: &Ledger) -> Result<()> {
        match ledger.each_after(self.end, |stored| {
            self.add(&stored);
            Ok(())
        }) {
            Ok(end) => {
                self.end = end;
                Ok(())
            }
            Err(e) => {
                *self = Book::default(); // half of it would be there twice the next time
                Err(e)
            }
        }
    }

    pub fn get(&self, thread: &ThreadId) -> Option<&Line> {
        self.threads.get(thread)
    }

    pub fn size(&self) -> usize {
        self.size
    }

    pub fn threads(&self) -> impl Iterator<Item = (&ThreadId, &Line)> {
        self.threads.iter()
    }

    pub fn mark(&self, thread: &ThreadId) -> Mark {
        self.get(thread).map_or(Mark::START, Line::mark)
    }

    pub fn thread_of_note(&self, note: &NoteId) -> Option<&ThreadId> {
        self.notes.get(note)
    }

    /// The place in this ledger that an origin means.
    pub fn seq_of(&self, origin: &Origin) -> Option<Seq> {
        self.get(&ThreadId(origin.thread.as_str().into()))?.seq(origin.at)
    }

    /// The threads a branch comes from and itself, the oldest first. None when one is not here.
    pub fn lineage(&self, thread: &ThreadId) -> Option<Vec<ThreadId>> {
        let mut all = vec![thread.clone()];
        let mut line = self.get(thread)?;
        while let Some(from) = &line.from {
            all.push(from.clone());
            line = self.get(from)?;
        }
        all.reverse();
        Some(all)
    }

    /// An event as it is sent.
    pub fn sent(&self, thread: &ThreadId, stored: &Stored) -> Option<ThreadEvent> {
        let payload = to_payload(&stored.event, self.get(thread)?.origin.as_ref())?;
        Some(ThreadEvent { at_ms: stored.at_ms, version: SENT_VERSION, payload })
    }

    /// The thread and the number in it of the event `at`, which a branch of `from` starts after.
    fn origin(&self, from: &ThreadId, at: Seq) -> Option<Origin> {
        self.lineage(from)?.iter().find_map(|thread| {
            let i = self.get(thread)?.places.binary_search_by_key(&at, |(seq, _)| *seq).ok()?;
            Some(Origin { thread: Id::try_from(thread.0.clone()).ok()?, at: i as u64 + 1 })
        })
    }

    fn add(&mut self, stored: &Stored) {
        let event = &stored.event;
        let new = |project, from, origin| Line { project, from, origin, places: Vec::new(), open: None, quiet: 0, unfit: None };
        match event {
            Event::ThreadStarted { thread, project, .. } => {
                self.threads.insert(thread.clone(), new(project.clone(), None, None));
            }
            Event::ThreadBranched { thread, from, at, .. } => {
                let Some(project) = self.get(from).map(|l| l.project.clone()) else { return };
                let origin = self.origin(from, *at);
                self.threads.insert(thread.clone(), new(project, Some(from.clone()), origin));
            }
            Event::NoteAdded { note, thread, .. } => {
                self.notes.insert(note.clone(), thread.clone());
            }
            Event::ProjectAdded { name, .. } | Event::ProjectRenamed { name, .. } => self.size += name.len() + EVENT_COSTS,
            _ => {}
        }
        let thread = match event {
            Event::NoteRemoved { note } => self.notes.get(note),
            event => event.thread(),
        };
        let Some(thread) = thread.cloned() else { return };
        let sent = self.sent(&thread, stored);
        self.size += sent.as_ref().map_or(0, |s| s.payload.len()) + EVENT_COSTS;
        let Some(line) = self.threads.get_mut(&thread) else { return };
        let mark = match &sent {
            Some(sent) if ids_fit(event) => {
                if size(sent) + FRAME > LARGEST_MESSAGE {
                    line.unfit.get_or_insert("an event is too large");
                }
                step(line.mark(), sent)
            }
            _ => {
                line.unfit.get_or_insert("an event cannot be sent");
                Mark::START
            }
        };
        line.places.push((stored.seq, mark.hash.0));
        match event {
            Event::TurnStarted { turn, .. } => line.open = Some(turn.clone()),
            Event::TurnEnded { .. } => line.open = None,
            _ => {}
        }
        if line.open.is_none() {
            line.quiet = line.count();
        }
    }
}

/// What a computer is offered.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct Offers {
    pub projects: Vec<Project>,
    /// Parents before their branches.
    pub threads: Vec<Offered>,
    /// Shared, but they cannot be sent.
    pub unfit: Vec<(ThreadId, &'static str)>,
}

/// Who has a thread, as it is told to others.
pub(super) fn lease(entry: Option<LeaseEntry>, me: Bytes32) -> Lease {
    match entry {
        None => Lease { number: FIRST_LEASE, holder: me },
        Some(LeaseEntry::Here { number }) => Lease { number, holder: me },
        Some(LeaseEntry::Given { number, to: holder, .. } | LeaseEntry::There { number, holder }) => Lease { number, holder },
    }
}

/// Everything in the shared projects that is not private and does not come from a private thread. `book` has
/// to be up to date. Lists the newest chats first while keeping every parent strictly before its branches (C6).
pub(super) fn offers(ledger: &Ledger, book: &Book, shared: &BTreeSet<ProjectId>, me: Bytes32) -> Result<Offers> {
    let mut out = Offers::default();
    let leases = ledger.leases()?;
    let last_times = ledger.thread_last_times()?;
    struct Item {
        root: ThreadId,
        depth: usize,
        last_ms: i64,
        first_seq: Seq,
        offered: Offered,
    }
    let mut found: Vec<Item> = Vec::new();
    for project in ledger.projects()? {
        let Some(id) = shared.contains(&project.id).then(|| Id::try_from(project.id.0.clone()).ok()).flatten() else { continue };
        out.projects.push(Project { id: id.clone(), name: project.name.chars().take(LONGEST_NAME).collect() });
        let mut threads = ledger.threads(&project.id, false)?;
        threads.extend(ledger.threads(&project.id, true)?);
        let by_id: HashMap<&ThreadId, &Thread> = threads.iter().map(|t| (&t.id, t)).collect();
        for thread in &threads {
            let Some(lineage) = book.lineage(&thread.id) else { continue };
            // A thread that is not in this project's list is none that may be known.
            if lineage.iter().any(|t| by_id.get(t).is_none_or(|t| t.private)) {
                continue;
            }
            if let Some(why) = lineage.iter().find_map(|t| book.get(t).and_then(|l| l.unfit)) {
                out.unfit.push((thread.id.clone(), why));
                continue;
            }
            let (Some(line), Ok(name)) = (book.get(&thread.id), Id::try_from(thread.id.0.clone())) else { continue };
            let root = lineage[0].clone();
            let depth = lineage.len() - 1;
            let last_ms = last_times.get(&thread.id.0).copied().unwrap_or(0);
            let offered = Offered { thread: name, project: id.clone(), origin: line.origin.clone(), end: line.mark(), lease: lease(leases.get(&thread.id), me) };
            found.push(Item { root, depth, last_ms, first_seq: line.seq(1).unwrap_or(0), offered });
        }
    }
    // Group by lineage root ordered by most recent activity in the group, then parent before branch inside each group.
    let mut group_key: HashMap<ThreadId, (i64, Seq)> = HashMap::new();
    for item in &found {
        let entry = group_key.entry(item.root.clone()).or_insert((item.last_ms, item.first_seq));
        if (item.last_ms, item.first_seq) > *entry {
            *entry = (item.last_ms, item.first_seq);
        }
    }
    found.sort_by(|a, b| {
        let ga = group_key[&a.root];
        let gb = group_key[&b.root];
        gb.cmp(&ga)
            .then_with(|| b.root.cmp(&a.root))
            .then_with(|| a.depth.cmp(&b.depth))
            .then_with(|| b.last_ms.cmp(&a.last_ms))
            .then_with(|| b.first_seq.cmp(&a.first_seq))
    });
    out.threads = found.into_iter().map(|i| i.offered).collect();
    out.projects.sort_by(|a, b| a.id.cmp(&b.id));
    out.unfit.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}
