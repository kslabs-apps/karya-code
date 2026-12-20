//! One writer for each thread. The one that has it writes down that it gave it away before it says so, and
//! from then on its ledger refuses to write in it; the other one copies the thread into its own ledger and
//! writes down that it has it, both in one transaction. In between nobody writes. No clock is in it.

use std::collections::HashMap;

use ks_code_connected_wire::{Bytes32, Lease, Mark, Refusal};

use super::replica::Replica;
use super::share::{Book, Line};
use crate::ledger::{Event, FIRST_LEASE, LeaseEntry, Ledger, LedgerError, MessageId, CallId, NoteId, ProjectId, Result, Seq, ThreadId, TurnId, TurnOutcome};

/// What the holder answers.
pub(super) type Answer = std::result::Result<(Lease, Mark), Refusal>;

/// Gives a thread to `peer`, or says why not. When it says yes, that is on the disk already. Whether the thread
/// is shared with `peer` is for the caller to know.
pub(super) fn give(own: &mut Ledger, book: &mut Book, peer: Bytes32, thread: &ThreadId, number: u64, known: Mark) -> Result<Answer> {
    book.follow(own)?;
    let entry = own.leases()?.get(thread);
    let Some(line) = book.get(thread) else { return Ok(Err(Refusal::Unknown)) };
    let current = match entry {
        None => FIRST_LEASE,
        Some(LeaseEntry::Here { number }) => number,
        // The answer was lost: the same once more.
        Some(LeaseEntry::Given { number: given, to, end }) if to == peer && number.checked_add(1) == Some(given) => {
            let same = line.mark() == end; // otherwise an older app wrote in it since
            return Ok(if same { Ok((Lease { number: given, holder: to }, end)) } else { Err(Refusal::Different) });
        }
        Some(_) => return Ok(Err(Refusal::NotHolder)),
    };
    let next = match number.checked_add(1) {
        Some(next) if number == current => next,
        _ => return Ok(Err(Refusal::NotHolder)),
    };
    if line.mark_at(known.count) != Some(known) {
        return Ok(Err(Refusal::Different));
    }
    // Also in the threads it comes from: the other one needs their beginning, with no turn open in it.
    let lineage = book.lineage(thread).unwrap_or_default();
    if lineage.iter().any(|t| book.get(t).is_none_or(|l| !l.is_quiet())) {
        return Ok(Err(Refusal::Running));
    }
    let end = line.mark();
    own.pass(&[(thread.clone(), LeaseEntry::Given { number: next, to: peer, end })], &[])?;
    Ok(Ok((Lease { number: next, holder: peer }, end)))
}

/// What came of taking a thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Taking {
    Done,
    /// Something of it is still on its way.
    NotYet,
    /// This ledger has the same or a higher number already.
    Old,
    /// What is here is not the beginning of it.
    Different,
}

/// How a thread here fits to the one in a copy.
pub(super) fn fits(own: &Book, theirs: &Book, thread: &ThreadId) -> bool {
    match (own.get(thread), theirs.get(thread)) {
        (None, _) => true,
        (Some(own), Some(theirs)) => own.begins(theirs),
        (Some(_), None) => false,
    }
}

/// Copies a thread that was given into this ledger and writes down that this one has it. `place` is the
/// project for a thread that is not here yet. `lease_of` says what the giver told of another thread's lease.
#[allow(clippy::too_many_arguments)]
pub(super) fn take(
    own: &mut Ledger,
    book: &mut Book,
    replica: &Replica,
    thread: &ThreadId,
    (number, end): (u64, Mark),
    place: Option<&ProjectId>,
    lease_of: impl Fn(&ThreadId) -> Lease,
) -> Result<Taking> {
    book.follow(own)?;
    let leases = own.leases()?;
    let has = leases.get(thread).map(|e| e.number()).or(book.get(thread).map(|_| FIRST_LEASE));
    if has.is_some_and(|has| has >= number) {
        return Ok(Taking::Old);
    }
    let Some(there) = replica.book.get(thread) else { return Ok(Taking::NotYet) };
    if there.count() < end.count {
        return Ok(Taking::NotYet);
    }
    if there.mark() != end || !there.is_quiet() || !fits(book, &replica.book, thread) || book.get(thread).is_some_and(|l| !l.is_quiet()) {
        return Ok(Taking::Different);
    }
    let Some(lineage) = replica.book.lineage(thread) else { return Ok(Taking::NotYet) };
    let origins: Vec<_> = lineage.iter().filter_map(|t| replica.book.get(t)?.origin.clone()).collect();
    let base = own.last().seq;
    // Where the events will lie that this adds: the first number of each thread, and its places.
    let mut planned: HashMap<&ThreadId, (u64, Vec<Seq>)> = HashMap::new();
    let mut events: Vec<(i64, Event)> = Vec::new();
    let mut entries = vec![(thread.clone(), LeaseEntry::Here { number })];
    for id in &lineage {
        let Some(line) = replica.book.get(id) else { return Ok(Taking::NotYet) };
        let have = book.get(id).map_or(0, Line::count);
        let upto = if id == thread {
            end.count
        } else {
            // Of a thread it comes from only the beginning is needed, up to where no turn is open: a turn that is
            // open here would be taken for one that a crash cut off.
            let needed = origins.iter().filter(|o| o.thread.as_str() == id.as_str()).map(|o| o.at).max().unwrap_or(1);
            let both = have.min(line.count());
            if book.get(id).is_some_and(|l| l.mark_at(both) != line.mark_at(both)) {
                return Ok(Taking::Different);
            }
            if have >= needed {
                continue;
            }
            if have > 0 && leases.held(id) {
                return Ok(Taking::Different);
            }
            if line.quiet() < needed {
                return Ok(Taking::NotYet);
            }
            let Lease { number, holder } = lease_of(id);
            let number = number.max(leases.get(id).map_or(0, |e| e.number()));
            entries.push((id.clone(), LeaseEntry::There { number, holder }));
            line.quiet()
        };
        planned.insert(id, (have, Vec::new()));
        for n in have + 1..=upto {
            let stored = replica.event(id, n)?;
            let mut event = stored.event;
            match &mut event {
                Event::ThreadStarted { project, .. } => *project = place.ok_or(LedgerError::Refused("no project for the thread"))?.clone(),
                Event::ThreadBranched { at, .. } => {
                    let origin = line.origin.as_ref().ok_or(LedgerError::Refused("a branch of nothing"))?;
                    let from = ThreadId(origin.thread.as_str().into());
                    let new = |(have, places): &(u64, Vec<Seq>)| places.get(usize::try_from(origin.at.checked_sub(have + 1)?).ok()?).copied();
                    *at = book.seq_of(origin).or_else(|| planned.get(&from).and_then(new)).ok_or(LedgerError::Refused("a branch of nothing"))?;
                }
                _ => {}
            }
            events.push((stored.at_ms, event));
            if let Some((_, places)) = planned.get_mut(id) {
                places.push(base + events.len() as Seq);
            }
        }
    }
    own.pass(&entries, &events)?;
    book.follow(own)?;
    Ok(Taking::Done)
}

/// "Continue a copy here": a new thread with new ids that holds the conversation of `thread` as `from` has it.
/// `from` is a copy of another computer's threads, or none: this ledger. The other one stays as it is.
pub(super) fn copy(own: &mut Ledger, book: &Book, from: Option<&Replica>, thread: &ThreadId, place: &ProjectId) -> Result<ThreadId> {
    let (ledger, book) = from.map_or((&*own, book), |r| (r.ledger(), &r.book));
    let missing = LedgerError::Refused("no such thread");
    let Some(lineage) = book.lineage(thread) else { return Err(missing) };
    let Some(about) = ledger.thread(thread)? else { return Err(missing) };
    let mut private = false;
    for id in &lineage {
        private |= ledger.thread(id)?.is_some_and(|t| t.private);
    }
    let new = ThreadId(own.new_id()?);
    let now = own.now();
    let mut events = Vec::new();
    // What the thread shares with another one ends where the next branch starts, or earlier.
    let mut until = vec![u64::MAX; lineage.len()];
    let mut limit = Seq::MAX;
    for (i, id) in lineage.iter().enumerate().rev() {
        let line = book.get(id).ok_or(LedgerError::Refused("no such thread"))?;
        until[i] = (1..=line.count()).rev().find(|n| line.seq(*n).is_some_and(|s| s <= limit)).unwrap_or(0);
        if let Some(origin) = &line.origin {
            limit = limit.min(book.seq_of(origin).ok_or(LedgerError::Refused("a branch of nothing"))?);
        }
    }
    let mut calls: HashMap<CallId, CallId> = HashMap::new();
    for (id, until) in lineage.iter().zip(until) {
        let line = book.get(id).ok_or(LedgerError::Refused("no such thread"))?;
        let mut stored = Vec::new();
        for n in 1..=until {
            stored.push(ledger.event_at(line.seq(n).ok_or(LedgerError::Refused("no such event"))?)?);
        }
        let ended: std::collections::HashSet<TurnId> = stored.iter().filter_map(|s| if let Event::TurnEnded { turn, .. } = &s.event { Some(turn.clone()) } else { None }).collect();
        let mut turns: HashMap<TurnId, TurnId> = HashMap::new();
        let mut notes: HashMap<NoteId, NoteId> = HashMap::new();
        for s in stored {
            let thread = new.clone();
            let event = match s.event {
                Event::ThreadStarted { model, .. } => Event::ThreadStarted { thread, project: place.clone(), title: about.title.clone(), model },
                Event::ModelSwitched { model, .. } => Event::ModelSwitched { thread, model },
                Event::MessageAdded { role, text, model, .. } => Event::MessageAdded { thread, message: MessageId(own.new_id()?), role, text, model },
                Event::ToolCalled { call, name, input, .. } => {
                    let mine = CallId(own.new_id()?);
                    calls.insert(call, mine.clone());
                    Event::ToolCalled { thread, call: mine, name, input }
                }
                Event::ToolFinished { call, status, output, .. } => {
                    let call = calls.get(&call).cloned().ok_or(LedgerError::Refused("no such tool call"))?;
                    Event::ToolFinished { thread, call, status, output }
                }
                // A turn that goes on after the branch is no turn of it.
                Event::TurnStarted { turn, .. } if !ended.contains(&turn) && *id != about.id => continue,
                Event::TurnStarted { turn, model, mode, .. } => {
                    let mine = TurnId(own.new_id()?);
                    turns.insert(turn, mine.clone());
                    Event::TurnStarted { thread, turn: mine, model, mode }
                }
                Event::TurnEnded { turn, outcome, detail, .. } => {
                    let turn = turns.remove(&turn).ok_or(LedgerError::Refused("no such turn"))?;
                    Event::TurnEnded { thread, turn, outcome, detail }
                }
                // The file it was written to is in the other computer's folder.
                Event::SpecFrozen { text, path, .. } => Event::SpecFrozen { thread, text, path: path.filter(|_| from.is_none()) },
                // Beside the thread in this ledger its notes would be there twice.
                Event::NoteAdded { note, text, .. } if from.is_some() && *id == about.id => {
                    let mine = NoteId(own.new_id()?);
                    notes.insert(note, mine.clone());
                    Event::NoteAdded { thread, note: mine, text }
                }
                Event::NoteRemoved { note } => match notes.remove(&note) {
                    Some(note) => Event::NoteRemoved { note },
                    None => continue,
                },
                Event::NoteAdded { .. }
                | Event::ThreadBranched { .. }
                | Event::ThreadRenamed { .. }
                | Event::ThreadArchived { .. }
                | Event::ThreadPrivate { .. }
                | Event::ProjectAdded { .. }
                | Event::ProjectRenamed { .. }
                | Event::ProviderAgreed { .. } => continue,
            };
            let first = matches!(event, Event::ThreadStarted { .. });
            events.push((s.at_ms, event));
            if first && private {
                events.push((now, Event::ThreadPrivate { thread: new.clone(), private }));
            }
        }
        // The other computer ended, or is gone, in the middle of an answer.
        for (_, turn) in turns {
            events.push((now, Event::TurnEnded { thread: new.clone(), turn, outcome: TurnOutcome::Interrupted, detail: String::new() }));
        }
    }
    own.append_at(&events)?;
    Ok(new)
}
