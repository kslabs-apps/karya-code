//! Two computers that are used, cut off and killed at random, with fixed seeds. After each step: at most one
//! may write in a thread, the one that may has everything that was ever written in it, and what anybody has is
//! the beginning of that.

use super::*;

/// The same small generator as the ledger's tests have (xorshift64*).
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % sides
    }
}

#[derive(Default, Debug)]
struct Count {
    taken: usize,
    /// In the last round, where nothing disturbs.
    settled: usize,
    killed: usize,
    lost: usize,
    doubled: usize,
    mixed: usize,
    refused: usize,
    copies: usize,
}

struct World {
    two: Two,
    projects: [ProjectId; 2],
    /// On the way to the first and to the second.
    wires: [Vec<Message>; 2],
    /// All that was ever written in each thread, as marks: the hash stands for the text of everything before it.
    truth: Vec<(ThreadId, Vec<Mark>)>,
    books: [Book; 2],
    open: [Vec<(ThreadId, TurnId)>; 2],
    count: Count,
    /// One message in so many is lost, doubled, or comes before others. 0: none, as on a connection that holds.
    disturbed: usize,
}

fn ended(e: &Trouble) -> bool {
    matches!(e, Trouble::Ledger(LedgerError::File(e)) if e.to_string() == "the app ended here")
}

impl World {
    fn new(seed: u64) -> World {
        let (mut two, on_a, on_b) = two(&format!("random-{seed}"));
        two.a.own().start_thread(&on_a, Some(model())).unwrap();
        two.b.own().start_thread(&on_b, Some(model())).unwrap();
        two.connect();
        World { two, projects: [on_a, on_b], wires: Default::default(), truth: Vec::new(), books: Default::default(), open: Default::default(), count: Count::default(), disturbed: [0, 30, 8, 3][seed as usize % 4] }
    }

    fn side(&mut self, s: usize) -> &mut Side {
        if s == 0 { &mut self.two.a } else { &mut self.two.b }
    }

    fn two_own(&self, s: usize) -> &Ledger {
        let side = if s == 0 { &self.two.a } else { &self.two.b };
        &side.on.as_ref().unwrap().0
    }

    fn check(&mut self, what: &str) {
        let mut holders: HashMap<ThreadId, usize> = HashMap::new();
        for s in 0..2 {
            let side = if s == 0 { &mut self.two.a } else { &mut self.two.b };
            self.books[s].follow(side.own()).unwrap();
            let mut here: Vec<_> = self.books[s].threads().collect();
            here.sort_by_key(|(_, l)| l.seq(1));
            for (id, line) in here {
                let holds = side.own().holds(id).unwrap();
                let at = self.truth.iter().position(|(t, _)| t == id).unwrap_or_else(|| {
                    assert!(holds, "{what}: a thread begins where it can be written in");
                    self.truth.push((id.clone(), vec![Mark::START]));
                    self.truth.len() - 1
                });
                let truth = &mut self.truth[at].1;
                let old = line.count().min(truth.len() as u64 - 1);
                assert_eq!(line.mark_at(old), Some(truth[old as usize]), "{what}: an event of {id} was changed");
                if line.count() > old {
                    assert!(holds, "{what}: {s} wrote in {id} and may not");
                    truth.extend((old + 1..=line.count()).map(|n| line.mark_at(n).unwrap()));
                }
                if holds {
                    assert_eq!(holders.insert(id.clone(), s), None, "{what}: two may write in {id}");
                }
            }
        }
        // After both were looked at, since either may have written the last.
        for (id, truth) in &self.truth {
            let whole = |s: usize| self.books[s].get(id).is_some_and(|l| l.count() == truth.len() as u64 - 1);
            match holders.get(id) {
                Some(s) => assert!(whole(*s), "{what}: the one that may write in {id} has not all of it"),
                None => assert!(whole(0) || whole(1), "{what}: something of {id} is lost"),
            }
        }
        // The copies too are nothing but beginnings.
        for s in 0..2 {
            let side = if s == 0 { &mut self.two.a } else { &mut self.two.b };
            let peer = side.peer;
            let copy = &side.con().links[&peer].replica.book;
            for (id, line) in copy.threads() {
                let truth = &self.truth.iter().find(|(t, _)| t == id).unwrap_or_else(|| panic!("{what}: {id} is nobody's")).1;
                assert_eq!(truth.get(line.count() as usize), Some(&line.mark()), "{what}: a copy of {id} is another");
            }
        }
    }

    /// Starts a side again after it ended, however it ended. The connection goes with it.
    fn restart(&mut self, s: usize) {
        crash::arm(None);
        self.side(s).start();
        self.books[s] = Book::default();
        self.open[s].clear();
        self.count.killed += 1;
        self.cut();
    }

    fn cut(&mut self) {
        self.count.lost += self.wires[0].len() + self.wires[1].len();
        self.wires = Default::default();
        self.two.connect();
    }

    /// Goes on, or starts the side again when it ended in the middle.
    fn after<T>(&mut self, s: usize, result: Result<T>) -> Option<T> {
        match result {
            Ok(t) => Some(t),
            Err(e) if ended(&e) => {
                self.restart(s);
                None
            }
            Err(Trouble::Not(_)) => None,
            // Parts of an offer in another order: the connection ends.
            Err(Trouble::Peer(_)) => {
                self.cut();
                None
            }
            Err(e) => panic!("{e:?}"),
        }
    }

    fn write(&mut self, s: usize, dice: &mut Dice, n: usize) {
        let project = self.projects[s].clone();
        let mut here: Vec<(i64, ThreadId)> = self.books[s].threads().map(|(id, l)| (l.seq(1).unwrap(), id.clone())).collect();
        here.sort();
        let thread = here[dice.roll(here.len())].1.clone();
        let kind = dice.roll(12).max(if here.len() > 5 { 2 } else { 0 });
        let open = self.open[s].iter().position(|(t, _)| *t == thread);
        let mut turn_now = None;
        let l = self.side(s).own();
        let held = l.holds(&thread).unwrap();
        let before = l.last();
        // What begins a thread of its own is not written in this one.
        let mut elsewhere = false;
        let result = match kind {
            0 => {
                elsewhere = true;
                l.start_thread(&project, None).map(|_| ())
            }
            1 => {
                elsewhere = true;
                let entries = l.entries(&thread).unwrap();
                if entries.is_empty() { Ok(()) } else { l.branch(&thread, entries[dice.roll(entries.len())].seq).map(|_| ()) }
            }
            2 => l.append(&[Event::ThreadRenamed { thread: thread.clone(), title: format!("नाम {n}") }]).map(|_| ()),
            3 => l.append(&[Event::ThreadArchived { thread: thread.clone(), archived: dice.roll(2) == 0 }]).map(|_| ()),
            4 => l.add_note(&thread, &format!("note {n}")),
            5 if dice.roll(4) == 0 => l.set_private(&thread, dice.roll(3) == 0),
            6 if open.is_none() => l.begin_turn(&thread, &format!("long {n}"), &model(), Mode::Plan).map(|t| turn_now = Some(t)),
            _ => match open {
                Some(i) => {
                    let turn = self.open[s].remove(i).1;
                    let l = if s == 0 { self.two.a.own() } else { self.two.b.own() };
                    l.end_turn(&thread, &turn, &model(), &format!("late {n}"), TurnOutcome::Done, "")
                }
                None => l.begin_turn(&thread, &format!("सवाल {n}"), &model(), Mode::Quick).and_then(|turn| {
                    if dice.roll(2) == 0 {
                        let call = l.call_tool(&thread, &model(), "looking", "read", "{\"a\": 1}")?;
                        l.finish_tool(&thread, &call, ToolStatus::Done, "output")?;
                    }
                    l.end_turn(&thread, &turn, &model(), &format!("answer {n}"), TurnOutcome::Done, "")
                }),
            },
        };
        if let Some(turn) = turn_now {
            self.open[s].push((thread.clone(), turn));
        }
        match result {
            Ok(()) => assert!(held || elsewhere || self.side(s).own().last() == before, "{n}: written in a thread that was given away"),
            Err(LedgerError::HeldElsewhere) => {
                assert!(!held);
                self.count.refused += 1;
            }
            Err(e) => {
                let e = Trouble::Ledger(e);
                assert!(ended(&e), "{n}: {e:?}");
                self.restart(s);
            }
        }
    }

    fn deliver(&mut self, s: usize, dice: &mut Dice) {
        if self.wires[s].is_empty() {
            return;
        }
        let mut now = |one_in: usize| one_in > 0 && dice.roll(one_in) == 0;
        let (mixed, lost, doubled) = (now(self.disturbed), now(self.disturbed * 2), now(self.disturbed * 2));
        let at = if mixed { dice.roll(self.wires[s].len()) } else { 0 };
        self.count.mixed += usize::from(at > 0);
        if lost {
            self.count.lost += 1;
            self.wires[s].remove(at);
            return;
        }
        let message = if doubled {
            self.count.doubled += 1;
            self.wires[s][at].clone()
        } else {
            self.wires[s].remove(at)
        };
        let result = self.side(s).got(message);
        self.after(s, result);
    }

    fn step(&mut self, dice: &mut Dice, n: usize) -> String {
        let s = dice.roll(2);
        let what = dice.roll(100);
        if dice.roll(16) == 0 {
            crash::arm(Some(dice.roll(6) as u32));
        }
        match what {
            0..22 => self.write(s, dice, n),
            22..48 => {
                let room = if dice.roll(3) == 0 { 1 } else { ROOM };
                self.side(s).now += Duration::from_secs(dice.roll(8) as u64);
                let result = self.side(s).poll(room);
                if let Some(messages) = self.after(s, result) {
                    self.wires[1 - s].extend(messages);
                }
            }
            48..80 => {
                for _ in 0..=dice.roll(5) {
                    self.deliver(s, dice);
                    self.check("between two messages");
                }
            }
            80..93 => {
                let offered: Vec<ThreadId> = {
                    let side = self.side(s);
                    let peer = side.peer;
                    side.con().links[&peer].theirs.as_ref().map(|t| t.threads.iter().map(|o| id_of(&o.thread)).collect()).unwrap_or_default()
                };
                if !offered.is_empty() {
                    let thread = &offered[dice.roll(offered.len())];
                    let place = self.projects[s].clone();
                    let result = self.side(s).continue_here(thread, Some(&place));
                    self.after(s, result);
                }
            }
            93 => self.cut(),
            94 => self.restart(s),
            95 => {
                let place = self.projects[s].clone();
                let side = self.side(s);
                side.share(&[]);
                if dice.roll(2) == 0 {
                    side.share(&[&place]);
                }
            }
            96 => {
                let place = self.projects[s].clone();
                self.side(s).share(&[&place]);
            }
            _ => {
                let place = self.projects[s].clone();
                let few = self.truth.len() < 8;
                let side = self.side(s);
                let peer = side.peer;
                let mut there: Vec<(i64, ThreadId)> = side.con().links[&peer].replica.book.threads().map(|(id, l)| (l.seq(1).unwrap(), id.clone())).collect();
                there.sort();
                if !there.is_empty() && few {
                    let result = side.copy_here(true, &there[dice.roll(there.len())].1, &place);
                    self.count.copies += usize::from(self.after(s, result).is_some());
                }
            }
        }
        crash::arm(None);
        format!("step {n} ({what}, side {s})")
    }

    /// The network is whole again: everything that is shared arrives, and every thread can be continued on the
    /// other computer, and written in there.
    fn settle(&mut self, seed: u64) {
        for s in 0..2 {
            let place = self.projects[s].clone();
            self.side(s).share(&[&place]);
            for (thread, turn) in std::mem::take(&mut self.open[s]) {
                self.side(s).own().end_turn(&thread, &turn, &model(), "end", TurnOutcome::Done, "").unwrap();
            }
        }
        self.wires = Default::default();
        self.check("the last turns"); // before somebody who still waits for a thread gets it
        self.two.meet();
        self.check("settled");
        // The first one again at the end: what was on its way to the second can be asked for only now.
        for s in [0, 1, 0] {
            let threads: Vec<ThreadId> = {
                let side = self.side(s);
                let (me, peer) = (side.me, side.peer);
                let offers = side.con().links[&peer].theirs.as_ref().unwrap();
                // All that the other one has to give, also what was given and never arrived.
                offers.threads.iter().filter(|o| asks_with(o, me, peer).is_some()).map(|o| id_of(&o.thread)).collect()
            };
            for thread in threads {
                let place = self.projects[s].clone();
                let side = self.side(s);
                if side.own().thread(&thread).unwrap().is_some() && side.own().holds(&thread).unwrap() {
                    continue;
                }
                side.continue_here(&thread, Some(&place)).unwrap();
                side.notices.clear();
                self.two.run();
                let there = self.side(1 - s);
                let on_its_way = there.own().thread(&thread).unwrap().is_none() || !there.own().holds(&thread).unwrap();
                let side = self.side(s);
                if on_its_way && side.notices.contains(&Notice::Refused(thread.clone(), Refusal::NotHolder)) {
                    assert!(matches!(side.own().leases().unwrap().get(&thread), Some(LeaseEntry::Given { .. })), "seed {seed}: it waits for the other one");
                    continue;
                }
                assert!(side.notices.contains(&Notice::Here(thread.clone())), "seed {seed}, side {s}, {thread}: {:?}", side.notices);
                side.ask(&thread, "there", "yes");
                self.count.settled += 1;
                self.check("after the last round");
            }
        }
        for (id, _) in self.truth.clone() {
            let held = [0, 1].map(|s| self.side(s).own().thread(&id).unwrap().is_some() && self.side(s).own().holds(&id).unwrap());
            let private = [0, 1].iter().any(|s| {
                let book = &self.books[*s];
                let lineage = book.lineage(&id).unwrap_or_default();
                lineage.iter().any(|t| self.two_own(*s).thread(t).unwrap().unwrap().private)
            });
            // What became private on its way is shared no longer: the person shares it again, or makes a copy.
            assert!(held[0] != held[1] || private, "seed {seed}: nobody can write in {id}");
        }
        // In every thread that both have, the one that has it shows what was written by both.
        for (id, _) in &self.truth {
            let (a, b) = (self.two.a.log(id), self.two.b.log(id));
            let n = a.len().min(b.len());
            assert!(a[..n] == b[..n], "seed {seed}: the words themselves");
        }
    }
}

fn play(seed: u64, steps: usize) -> Count {
    let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut world = World::new(seed);
    world.check("start");
    for n in 0..steps {
        let what = world.step(&mut dice, n);
        world.check(&format!("seed {seed}, {what}"));
        for s in 0..2 {
            let here = std::mem::take(&mut world.side(s).notices);
            world.count.taken += here.iter().filter(|n| matches!(n, Notice::Here(_))).count();
            assert!(!here.iter().any(|n| matches!(n, Notice::Bad(..) | Notice::Overtaken(_))), "seed {seed}, {what}: {here:?}");
        }
    }
    world.settle(seed);
    world.count
}

/// More of it: `KS_CODE_SEEDS=1000..2000 KS_CODE_STEPS=600 cargo test -p ks-code-core never_two`.
#[test]
fn never_two_writers_and_nothing_lost() {
    let seeds = std::env::var("KS_CODE_SEEDS").ok().and_then(|s| s.split_once("..").map(|(a, b)| a.parse().unwrap()..b.parse().unwrap())).unwrap_or(1..13);
    let steps = std::env::var("KS_CODE_STEPS").ok().map_or(400, |s| s.parse().unwrap());
    let next = std::sync::atomic::AtomicU64::new(seeds.start);
    let all = std::sync::Mutex::new(Count::default());
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                loop {
                    let seed = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if seed >= seeds.end {
                        break;
                    }
                    let one = play(seed, steps);
                    let mut all = all.lock().unwrap();
                    all.taken += one.taken;
                    all.settled += one.settled;
                    all.killed += one.killed;
                    all.lost += one.lost;
                    all.doubled += one.doubled;
                    all.mixed += one.mixed;
                    all.refused += one.refused;
                    all.copies += one.copies;
                }
            });
        }
    });
    let all = all.into_inner().unwrap();
    println!("{seeds:?}, {steps} steps each: {all:?}");
    // Otherwise it proves nothing.
    assert!(all.taken > 10 && all.settled > 50 && all.killed > 20 && all.lost > 50 && all.doubled > 10 && all.mixed > 10 && all.refused > 10 && all.copies > 0, "{all:?}");
}
