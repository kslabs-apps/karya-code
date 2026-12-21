//! "Continue here" and "Continue a copy here", step by step.

use super::*;

fn writes(side: &mut Side, thread: &ThreadId) -> bool {
    match side.own().append(&[Event::ThreadRenamed { thread: thread.clone(), title: "new".into() }]) {
        Ok(_) => true,
        Err(LedgerError::HeldElsewhere) => false,
        Err(e) => panic!("{e:?}"),
    }
}

/// A thread with two turns on the first computer, and everything synced.
fn ready(name: &str) -> (Two, ThreadId, ProjectId) {
    let (mut w, on_a, on_b) = two(name);
    let t = w.a.own().start_thread(&on_a, Some(model())).unwrap();
    w.a.ask(&t, "q1", "a1");
    w.a.ask(&t, "q2", "a2");
    w.meet();
    (w, t, on_b)
}

#[test]
fn a_thread_goes_there_and_back() {
    let (mut w, t, on_b) = ready("there-and-back");
    let before = w.a.log(&t);
    w.b.continue_here(&t, Some(&on_b)).unwrap();
    w.run();
    assert!(w.b.noticed(&Notice::Here(t.clone())) && w.a.noticed(&Notice::Arrived(t.clone())));
    assert!(w.b.log(&t) == before, "the same events, with their times");
    assert_eq!(seen(&w.b.on.as_ref().unwrap().0, &t), seen(&w.a.on.as_ref().unwrap().0, &t));
    assert_eq!(w.b.own().thread(&t).unwrap().unwrap().project, on_b, "in the project the person chose");
    assert!(!writes(&mut w.a, &t) && writes(&mut w.b, &t));
    // The page counts it on both (CD-143).
    w.run();
    let (own_a, con_a) = w.a.on.as_ref().unwrap();
    let (own_b, con_b) = w.b.on.as_ref().unwrap();
    assert_eq!((con_a.writers(own_a, B).unwrap(), con_b.writers(own_b, A).unwrap()), ((0, 1), (1, 0)));
    // All that writes in a thread is refused where it is not; a branch is a thread of its own.
    let l = w.a.own();
    let count = l.last();
    assert!(matches!(l.begin_turn(&t, "q", &model(), Mode::Quick), Err(LedgerError::HeldElsewhere)));
    assert!(matches!(l.add_note(&t, "n"), Err(LedgerError::HeldElsewhere)) && matches!(l.set_private(&t, true), Err(LedgerError::HeldElsewhere)));
    assert_eq!(l.last(), count);
    let at = l.entries(&t).unwrap()[0].seq;
    let branch = l.branch(&t, at).unwrap();
    w.a.ask(&branch, "here", "yes");
    w.b.ask(&t, "q3", "a3");
    w.run();
    assert!(w.a.copied(&t) == w.b.log(&t));
    // Both believe the same after a start.
    w.a.start();
    w.b.start();
    assert!(!writes(&mut w.a, &t) && writes(&mut w.b, &t));
    w.meet();
    let events = w.a.own().last().seq;
    let new = w.b.log(&t).len() - before.len();
    w.a.continue_here(&t, None).unwrap();
    w.run();
    assert!(w.a.noticed(&Notice::Here(t.clone())));
    assert_eq!(w.a.own().last().seq as usize, events as usize + new, "only what is new");
    assert!(w.a.log(&t) == w.b.log(&t) && writes(&mut w.a, &t) && !writes(&mut w.b, &t));
    assert_eq!(w.a.own().leases().unwrap().get(&t), Some(LeaseEntry::Here { number: 3 }));
}

#[test]
fn a_spec_of_a_thread_that_was_given_away_touches_no_file() {
    let (mut w, _, on_b) = ready("spec");
    let folder = w.a.folder.join("project");
    std::fs::create_dir(&folder).unwrap();
    let l = w.a.own();
    let project = l.add_project("files", folder.to_str()).unwrap();
    let t = l.start_thread(&project, None).unwrap();
    let draft = |l: &mut Ledger, text: &str| {
        let turn = l.begin_turn(&t, "q", &model(), Mode::Spec).unwrap();
        l.end_turn(&t, &turn, &model(), text, TurnOutcome::Done, "").unwrap();
    };
    draft(l, "# A");
    let file = folder.join(l.lock_spec(&t).unwrap().unwrap());
    draft(l, "# A\n\nmore");
    let change = l.spec_change(&t).unwrap().unwrap();
    w.a.share(&[&project]);
    w.run();
    w.b.continue_here(&t, Some(&on_b)).unwrap();
    w.run();
    assert!(w.b.noticed(&Notice::Here(t.clone())));
    let before = (std::fs::read(&file).unwrap(), std::fs::metadata(&file).unwrap().modified().unwrap());
    assert!(matches!(w.a.own().update_spec(&t, &change), Err(LedgerError::HeldElsewhere)));
    assert!(matches!(w.a.own().lock_spec(&t), Err(LedgerError::HeldElsewhere)));
    assert_eq!((std::fs::read(&file).unwrap(), std::fs::metadata(&file).unwrap().modified().unwrap()), before);
    assert_eq!(std::fs::read_dir(folder.join("specs")).unwrap().count(), 1);
}

#[test]
fn a_running_answer_is_not_given_away() {
    let (mut w, t, on_b) = ready("running");
    let turn = w.a.own().begin_turn(&t, "q", &model(), Mode::Quick).unwrap();
    w.run();
    w.b.continue_here(&t, Some(&on_b)).unwrap();
    w.run();
    assert!(w.b.noticed(&Notice::Refused(t.clone(), Refusal::Running)) && w.a.own().holds(&t).unwrap());
    w.a.own().end_turn(&t, &turn, &model(), "a", TurnOutcome::Cancelled, "").unwrap();
    w.run();
    w.b.continue_here(&t, Some(&on_b)).unwrap();
    w.run();
    assert!(w.b.noticed(&Notice::Here(t.clone())));
}

#[test]
fn an_end_at_every_point_of_every_side_leaves_one_writer() {
    for killed in [A, B] {
        for n in 0.. {
            assert!(n < 200);
            let (mut w, t, on_b) = ready("points");
            let at = w.a.own().entries(&t).unwrap()[1].seq;
            let t = w.a.own().branch(&t, at).unwrap();
            w.a.ask(&t, "in the branch", "ok");
            w.run();
            w.b.continue_here(&t, Some(&on_b)).unwrap();
            // That side ends at its n-th point, wherever it is then.
            let mut left = Some(n);
            let mut step = |w: &mut Two, who: Bytes32, what: &mut dyn FnMut(&mut Side) -> Result<()>| {
                let s = if who == A { &mut w.a } else { &mut w.b };
                if who != killed || left.is_none() {
                    return what(s).unwrap();
                }
                crash::arm(left);
                let result = what(s);
                left = crash::left();
                crash::arm(None);
                assert_eq!(result.is_err(), left.is_none());
                if left.is_none() {
                    s.start();
                    w.connect();
                }
            };
            for _ in 0..20 {
                for (from, to) in [(A, B), (B, A)] {
                    let mut said = Vec::new();
                    step(&mut w, from, &mut |s| {
                        said = s.poll(ROOM)?;
                        Ok(())
                    });
                    for m in said {
                        step(&mut w, to, &mut |s| s.got(m.clone()));
                    }
                }
                let on_b = w.b.own().thread(&t).unwrap().is_some() && w.b.own().holds(&t).unwrap();
                assert!(!on_b || !w.a.own().holds(&t).unwrap(), "{n}");
            }
            let ended = left.is_none();
            let all = w.a.log(&t);
            // Asked again, if the side that asked is the one that ended, the thread arrives.
            if w.b.own().thread(&t).unwrap().is_none() {
                w.b.continue_here(&t, Some(&on_b)).unwrap();
                w.run();
            }
            assert!(w.b.log(&t) == all && writes(&mut w.b, &t) && !writes(&mut w.a, &t), "{n}");
            if !ended {
                assert!(n > 5, "there are some points: {n}");
                break;
            }
        }
    }
}

#[test]
fn a_lost_answer_is_given_again_and_old_messages_change_nothing() {
    let (mut w, t, on_b) = ready("lost");
    w.b.continue_here(&t, Some(&on_b)).unwrap();
    let ask = w.b.poll(ROOM).unwrap();
    assert!(matches!(ask[..], [Message::Ask { number: 1, .. }]));
    w.a.got(ask[0].clone()).unwrap();
    let given = w.a.poll(ROOM).unwrap().pop().unwrap();
    assert!(matches!(given, Message::Given { lease: Lease { number: 2, holder: B }, .. }));
    assert!(!writes(&mut w.a, &t), "nobody writes now");
    // Lost. The same question, the same answer; also after a start.
    w.a.got(ask[0].clone()).unwrap();
    assert_eq!(w.a.poll(ROOM).unwrap().last(), Some(&given));
    w.a.start();
    w.meet();
    assert!(w.b.noticed(&Notice::Here(t.clone())), "it asks again by itself");
    let number = |s: &mut Side| s.own().leases().unwrap().get(&t).unwrap().number();
    // Old ones come late.
    w.b.got(given.clone()).unwrap();
    w.a.got(ask[0].clone()).unwrap();
    w.run();
    assert_eq!((number(&mut w.a), number(&mut w.b)), (2, 2));
    w.a.continue_here(&t, None).unwrap();
    w.run();
    assert!(w.a.noticed(&Notice::Here(t.clone())));
    w.a.got(ask[0].clone()).unwrap();
    assert!(matches!(w.a.poll(ROOM).unwrap()[..], [Message::Refused { why: Refusal::NotHolder, .. }]));
    w.b.got(given).unwrap();
    assert!(writes(&mut w.a, &t) && !writes(&mut w.b, &t));
}

/// Each message between the two may get lost while the connection holds.
#[test]
fn what_gets_lost_is_asked_for_again_after_a_time() {
    for lost in 0.. {
        let (mut w, t, on_b) = ready("again");
        // Something that the second one does not have yet goes before the answer.
        w.b.continue_here(&t, Some(&on_b)).unwrap();
        w.a.ask(&t, "q3", "a3");
        let mut n = 0;
        let mut quiet = 0;
        while !w.b.notices.contains(&Notice::Here(t.clone())) {
            let (to_b, to_a) = (w.a.poll(ROOM).unwrap(), w.b.poll(ROOM).unwrap());
            if to_a.is_empty() && to_b.is_empty() {
                quiet += 1;
                assert!(quiet < 4, "{lost}: it waits for ever");
                assert!(w.b.own().thread(&t).unwrap().is_none());
                // Not before its time.
                let again = w.b.on.as_ref().unwrap().1.next_look(A).unwrap();
                w.b.now = again - Duration::from_millis(1);
                assert!(w.b.poll(ROOM).unwrap().is_empty(), "{lost}");
                w.b.now = again;
            }
            for (to_first, m) in to_b.into_iter().map(|m| (false, m)).chain(to_a.into_iter().map(|m| (true, m))) {
                n += 1;
                if n != lost + 1 {
                    if to_first { w.a.got(m).unwrap() } else { w.b.got(m).unwrap() }
                }
            }
        }
        assert!(w.b.log(&t) == w.a.log(&t) && writes(&mut w.b, &t) && !writes(&mut w.a, &t), "{lost}");
        assert!(w.b.on.as_ref().unwrap().1.next_look(A).is_none(), "nobody waits any more");
        if n <= lost {
            assert!(lost >= 3 && quiet == 0);
            break;
        }
    }
}

#[test]
fn a_thread_that_nobody_asked_for_is_not_taken() {
    let (mut w, t, _) = ready("unasked");
    let before = w.b.own().last();
    let end = w.b.con().links[&A].replica.book.mark(&t);
    for number in [1, 2, u64::MAX] {
        w.b.got(Message::Given { thread: wire_id(t.as_str()).unwrap(), lease: Lease { number, holder: B }, end }).unwrap();
    }
    w.run();
    assert!(w.b.own().last() == before && !w.b.own().has_leases() && w.b.own().thread(&t).unwrap().is_none());
    // And an answer to another question than the one that was asked is none.
    let place = w.b.own().projects().unwrap().remove(0).id;
    w.b.continue_here(&t, Some(&place)).unwrap();
    w.b.poll(ROOM).unwrap();
    for lease in [Lease { number: 3, holder: B }, Lease { number: 1, holder: B }, Lease { number: 2, holder: A }, Lease { number: 2, holder: Bytes32([1; 32]) }] {
        w.b.got(Message::Given { thread: wire_id(t.as_str()).unwrap(), lease, end }).unwrap();
    }
    assert!(w.b.own().last() == before);
    // The end that is said has to be the one that is here.
    w.b.got(Message::Given { thread: wire_id(t.as_str()).unwrap(), lease: Lease { number: 2, holder: B }, end: Mark { hash: Bytes32([9; 32]), ..end } }).unwrap();
    assert!(w.b.own().last() == before && w.b.noticed(&Notice::Refused(t, Refusal::Different)));
}

#[test]
fn two_that_ask_at_once_do_not_both_get_it() {
    let (mut w, t, on_b) = ready("at-once");
    let c = Bytes32([0xcc; 32]);
    let shared = w.a.shared.clone();
    let (own, con) = w.a.on.as_mut().unwrap();
    con.add(own, c, shared).unwrap();
    con.connected(c).unwrap();
    con.poll(own, c, ROOM, Instant::now()).unwrap();
    w.b.continue_here(&t, Some(&on_b)).unwrap();
    let mut ask = w.b.poll(ROOM).unwrap();
    let (own, con) = w.a.on.as_mut().unwrap();
    let ask = ask.remove(0);
    con.got(own, c, ask.clone()).unwrap();
    w.a.got(ask).unwrap();
    let (own, con) = w.a.on.as_mut().unwrap();
    let to_c = con.poll(own, c, ROOM, Instant::now()).unwrap().0;
    assert!(to_c.iter().any(|m| matches!(m, Message::Given { lease, .. } if lease.holder == c)));
    w.run();
    assert!(w.b.noticed(&Notice::Refused(t.clone(), Refusal::NotHolder)));
    assert!(w.b.own().thread(&t).unwrap().is_none());
    assert!(matches!(w.b.continue_here(&t, Some(&on_b)), Err(Trouble::Not(_))), "the third one has it");
}

#[test]
fn both_ask_for_the_other_ones_thread_at_the_same_time() {
    let (mut w, t, on_b) = ready("crossed");
    let u = w.b.own().start_thread(&on_b, None).unwrap();
    w.run();
    let on_a = w.a.own().projects().unwrap().remove(0).id;
    w.b.continue_here(&t, Some(&on_b)).unwrap();
    w.a.continue_here(&u, Some(&on_a)).unwrap();
    w.run();
    assert!(w.b.noticed(&Notice::Here(t.clone())) && w.a.noticed(&Notice::Here(u.clone())));
    assert!(writes(&mut w.a, &u) && writes(&mut w.b, &t) && !writes(&mut w.a, &t) && !writes(&mut w.b, &u));
}

#[test]
fn an_older_app_that_wrote_in_between_leads_to_a_copy_and_nothing_is_lost() {
    let (mut w, t, on_b) = ready("older-app");
    w.b.continue_here(&t, Some(&on_b)).unwrap();
    w.run();
    w.b.ask(&t, "there", "ok");
    w.a.own().append_as_an_older_app(Event::MessageAdded { thread: t.clone(), message: crate::ledger::MessageId("0ld".into()), role: Role::User, text: "written by the older app".into(), model: None }).unwrap();
    let (on_a_before, on_b_before) = (w.a.log(&t), w.b.log(&t));
    w.run();
    w.b.notices.clear();
    w.a.continue_here(&t, None).unwrap();
    w.run();
    assert!(w.a.noticed(&Notice::Refused(t.clone(), Refusal::Different)));
    assert!(w.b.own().holds(&t).unwrap() && !w.a.own().holds(&t).unwrap(), "it was not even asked for");
    assert!(w.a.log(&t) == on_a_before && w.b.log(&t) == on_b_before);
    let place = w.a.own().projects().unwrap().remove(0).id;
    let mine = w.a.copy_here(false, &t, &place).unwrap();
    let theirs = w.a.copy_here(true, &t, &place).unwrap();
    let text = |s: &mut Side, t: &ThreadId| seen(s.own(), t).into_iter().filter_map(|(_, b)| if let Body::Message { text, .. } = b { Some(text) } else { None }).collect::<Vec<_>>();
    assert_eq!(text(&mut w.a, &mine).last().unwrap(), "written by the older app");
    assert_eq!(text(&mut w.a, &theirs), text(&mut w.b, &t));
    assert!(writes(&mut w.a, &mine) && writes(&mut w.a, &theirs));

    // A turn that the older app left open in a thread it may not write in stays as it is.
    w.a.own().append_as_an_older_app(Event::TurnStarted { thread: t.clone(), turn: TurnId("0pen".into()), model: model(), mode: Mode::Quick }).unwrap();
    w.a.start();
    assert_eq!(w.a.own().recovered(), 0);
    let other = w.a.own().start_thread(&place, None).unwrap();
    w.a.ask(&other, "goes on", "yes");
}

/// The older app wrote before the answer arrived: what was given is not what is there any more.
#[test]
fn an_older_app_that_wrote_before_the_answer_arrived() {
    let (mut w, t, on_b) = ready("older-early");
    w.b.continue_here(&t, Some(&on_b)).unwrap();
    for m in w.b.poll(ROOM).unwrap() {
        w.a.got(m).unwrap();
    }
    w.a.own().append_as_an_older_app(Event::ThreadRenamed { thread: t.clone(), title: "older".into() }).unwrap();
    w.run();
    assert!(w.b.noticed(&Notice::Refused(t.clone(), Refusal::Different)) && w.b.own().thread(&t).unwrap().is_none());
    w.meet();
    w.b.continue_here(&t, Some(&on_b)).unwrap();
    w.run();
    assert!(w.b.noticed(&Notice::Refused(t.clone(), Refusal::Different)));
    let copy = w.b.copy_here(true, &t, &on_b).unwrap();
    assert_eq!(w.b.own().thread(&copy).unwrap().unwrap().title, "older");
}

#[test]
fn a_backup_that_was_put_back_is_told_and_heals_or_leads_to_a_copy() {
    for wrote in [false, true] {
        let (mut w, t, on_b) = ready(if wrote { "backup-wrote" } else { "backup" });
        w.b.continue_here(&t, Some(&on_b)).unwrap();
        w.run();
        w.b.ask(&t, "there", "ok");
        // The copy that was made before the first time takes the place of the ledger.
        w.a.on = None;
        for end in ["-wal", "-shm"] {
            let _ = std::fs::remove_file(w.a.folder.join(format!("{FILE}{end}")));
        }
        std::fs::copy(w.a.folder.join(BEFORE_FIRST), w.a.folder.join(FILE)).unwrap();
        w.a.start();
        assert!(w.a.own().holds(&t).unwrap(), "nothing in it says otherwise");
        if wrote {
            w.a.ask(&t, "two worlds", "yes");
        }
        w.meet();
        assert!(w.a.noticed(&Notice::Overtaken(t.clone())));
        w.a.continue_here(&t, None).unwrap();
        w.run();
        if wrote {
            assert!(w.a.noticed(&Notice::Refused(t.clone(), Refusal::Different)) && w.b.own().holds(&t).unwrap());
        } else {
            assert!(w.a.noticed(&Notice::Here(t.clone())) && !w.b.own().holds(&t).unwrap());
            assert!(w.a.log(&t) == w.b.log(&t) && writes(&mut w.a, &t));
        }
    }
}

#[test]
fn a_branch_brings_the_beginning_of_its_thread() {
    let (mut w, main, on_b) = ready("branch");
    let at: Vec<i64> = w.a.own().entries(&main).unwrap().iter().map(|e| e.seq).collect();
    let side = w.a.own().branch(&main, at[2]).unwrap();
    w.a.ask(&side, "side", "ok");
    let deep = w.a.own().branch(&side, at[0]).unwrap();
    w.a.ask(&deep, "deep", "ok");
    // An answer runs in the first thread, after the place where the branches start.
    let turn = w.a.own().begin_turn(&main, "q3", &model(), Mode::Quick).unwrap();
    w.run();
    w.b.continue_here(&deep, Some(&on_b)).unwrap();
    w.run();
    assert!(w.b.noticed(&Notice::Refused(deep.clone(), Refusal::Running)));
    w.a.own().end_turn(&main, &turn, &model(), "a3", TurnOutcome::Done, "").unwrap();
    w.run();
    w.b.continue_here(&deep, Some(&on_b)).unwrap();
    w.run();
    assert!(w.b.noticed(&Notice::Here(deep.clone())));
    assert_eq!(seen(&w.b.on.as_ref().unwrap().0, &deep), seen(&w.a.on.as_ref().unwrap().0, &deep));
    assert!(writes(&mut w.b, &deep) && !writes(&mut w.a, &deep));
    for t in [&main, &side] {
        assert!(!writes(&mut w.b, t) && writes(&mut w.a, t), "only the branch was given");
    }
    // Nothing in the beginnings is taken for a turn that was cut off.
    w.b.start();
    assert_eq!(w.b.own().recovered(), 0);
    // The first thread follows later, with what came since, and then the one in between.
    w.a.ask(&main, "q4", "a4");
    w.meet();
    for t in [&main, &side] {
        w.b.continue_here(t, None).unwrap();
        w.run();
        assert!(w.b.noticed(&Notice::Here(t.clone())));
        assert_eq!(seen(&w.b.on.as_ref().unwrap().0, t), seen(&w.a.on.as_ref().unwrap().0, t));
    }
    w.b.ask(&main, "q5", "a5");
    w.run();
    w.a.continue_here(&deep, None).unwrap();
    w.a.continue_here(&main, None).unwrap();
    w.run();
    assert!(w.a.log(&main) == w.b.log(&main) && writes(&mut w.a, &deep) && writes(&mut w.a, &main) && !writes(&mut w.b, &main));
}

/// The branch begins at something that was written after the thread itself was given away.
#[test]
fn a_branch_of_a_thread_that_was_given_away_brings_what_came_since() {
    let (mut w, main, on_b) = ready("branch-of-given");
    w.b.continue_here(&main, Some(&on_b)).unwrap();
    w.run();
    w.b.ask(&main, "written there", "ok");
    let at = w.b.own().entries(&main).unwrap().last().unwrap().seq;
    let side = w.b.own().branch(&main, at).unwrap();
    w.b.ask(&side, "side", "ok");
    w.run();
    w.a.continue_here(&side, None).unwrap();
    w.run();
    assert!(w.a.noticed(&Notice::Here(side.clone())), "{:?}", w.a.notices);
    assert!(w.a.log(&side) == w.b.log(&side) && w.a.log(&main) == w.b.log(&main));
    assert!(writes(&mut w.a, &side) && !writes(&mut w.a, &main) && writes(&mut w.b, &main) && !writes(&mut w.b, &side));
    w.run();
    w.a.continue_here(&main, None).unwrap();
    w.run();
    assert!(w.a.noticed(&Notice::Here(main.clone())) && writes(&mut w.a, &main) && !writes(&mut w.b, &main));
}

/// What was on its way when the person ended the pairing finds nobody here.
#[test]
fn nothing_is_taken_from_a_computer_that_was_revoked() {
    let (mut w, t, on_b) = ready("revoked");
    w.b.continue_here(&t, Some(&on_b)).unwrap();
    for m in w.b.poll(ROOM).unwrap() {
        w.a.got(m).unwrap();
    }
    let late = w.a.poll(ROOM).unwrap();
    assert!(matches!(late[..], [Message::Offer { .. }, Message::Given { .. }]), "{late:?}");
    let before = w.b.own().last();
    w.b.con().remove(A).unwrap();
    for m in late {
        assert!(matches!(w.b.got(m), Err(Trouble::Not(_))));
    }
    assert!(w.b.own().last() == before && !w.b.own().has_leases());
    assert!(!w.b.folder.join("connected").join(A.to_string()).exists());
    // The other side gives nothing away either, once it has ended it.
    w.a.con().close(B);
    let ask = Message::Ask { thread: wire_id(t.as_str()).unwrap(), number: 1, known: Mark::START };
    assert!(matches!(w.a.got(ask), Err(Trouble::Not(_))));
}

/// An answer begins in the first thread after its branch was given and before that arrives.
#[test]
fn a_turn_that_is_open_in_the_beginning_is_not_taken_along() {
    let (mut w, main, on_b) = ready("open-beginning");
    let at = w.a.own().entries(&main).unwrap()[1].seq;
    let side = w.a.own().branch(&main, at).unwrap();
    w.run();
    let quiet = w.a.log(&main);
    w.b.continue_here(&side, Some(&on_b)).unwrap();
    for m in w.b.poll(ROOM).unwrap() {
        w.a.got(m).unwrap();
    }
    let turn = w.a.own().begin_turn(&main, "runs on", &model(), Mode::Quick).unwrap();
    w.run();
    assert!(w.b.noticed(&Notice::Here(side.clone())));
    // The question is written just before its turn, so it may come along. The turn may not.
    let (here, there) = (w.b.log(&main), w.a.log(&main));
    assert!(w.b.copied(&main) == there && here.len() == quiet.len() + 1 && there.len() == quiet.len() + 2 && here == there[..here.len()]);
    w.b.start();
    assert_eq!(w.b.own().recovered(), 0);
    assert!(w.b.own().take_over_if_idle().unwrap() && !w.b.own().busy_elsewhere().unwrap());
    w.a.own().end_turn(&main, &turn, &model(), "done", TurnOutcome::Done, "").unwrap();
    w.meet();
    w.b.continue_here(&main, None).unwrap();
    w.run();
    assert!(w.b.noticed(&Notice::Here(main.clone())) && w.b.log(&main) == w.a.log(&main));
}

/// The ledger's own look at what it is told, whoever tells it.
#[test]
fn the_ledger_itself_takes_no_smaller_number_and_no_other_threads_events() {
    let mut l = Ledger::in_memory().unwrap();
    let p = l.add_project("p", None).unwrap();
    let (t, u) = (l.start_thread(&p, None).unwrap(), l.start_thread(&p, None).unwrap());
    let refused = |l: &mut Ledger, entry: LeaseEntry, events: &[(i64, Event)]| {
        let before = (l.last(), l.leases().unwrap());
        assert!(matches!(l.pass(&[(t.clone(), entry)], events), Err(LedgerError::Refused(_))), "{entry:?}");
        assert_eq!((l.last(), l.leases().unwrap()), before, "{entry:?}");
    };
    let given = |number| LeaseEntry::Given { number, to: B, end: Mark::START };
    let name = |thread: &ThreadId| (1, Event::ThreadRenamed { thread: thread.clone(), title: "x".into() });
    // It was started here and has the number 1, also without an entry.
    for entry in [LeaseEntry::Here { number: 1 }, given(1), LeaseEntry::There { number: 9, holder: B }] {
        refused(&mut l, entry, &[]);
    }
    refused(&mut l, LeaseEntry::Here { number: 2 }, &[name(&u)]);
    l.pass(&[(t.clone(), given(2))], &[]).unwrap();
    for entry in [given(2), given(3), LeaseEntry::Here { number: 1 }, LeaseEntry::Here { number: 2 }, LeaseEntry::There { number: 1, holder: B }] {
        refused(&mut l, entry, &[]);
    }
    l.pass(&[(t.clone(), LeaseEntry::Here { number: 3 })], &[name(&t)]).unwrap();
    for entry in [LeaseEntry::Here { number: 3 }, LeaseEntry::There { number: 9, holder: B }] {
        refused(&mut l, entry, &[]);
    }
    assert!(l.holds(&t).unwrap() && l.holds(&u).unwrap());
    assert_eq!(l.leases().unwrap().get(&u), None);
}

/// A grant for a thread that this one got in a newer way since.
#[test]
fn an_old_grant_takes_nothing() {
    let (mut w, t, on_b) = ready("old-grant");
    w.b.continue_here(&t, Some(&on_b)).unwrap();
    w.run();
    let before = w.b.own().last();
    let (own, con) = w.b.on.as_mut().unwrap();
    let end = con.links[&A].replica.book.mark(&t);
    for number in [1, 2] {
        let lease = |_: &ThreadId| Lease { number: 1, holder: A };
        assert_eq!(lease::take(own, &mut con.book, &con.links[&A].replica, &t, (number, end), Some(&on_b), lease).unwrap(), Taking::Old);
    }
    assert_eq!(own.last(), before);
}

#[test]
fn a_copy_has_the_whole_conversation_and_new_ids() {
    let (mut w, main, on_b) = ready("copy");
    let l = w.a.own();
    let turn = l.begin_turn(&main, "q3", &model(), Mode::Build).unwrap();
    let call = l.call_tool(&main, &model(), "look", "read", "{}").unwrap();
    let at = l.entries(&main).unwrap().last().unwrap().seq;
    let side = l.branch(&main, at).unwrap();
    l.finish_tool(&main, &call, ToolStatus::Done, "later").unwrap();
    l.end_turn(&main, &turn, &model(), "a3", TurnOutcome::Done, "").unwrap();
    l.switch_model(&side, &ModelRef::new("two", "small")).unwrap();
    l.add_note(&side, "noted").unwrap();
    let turn = l.begin_turn(&side, "runs when the computer goes", &ModelRef::new("two", "small"), Mode::Quick).unwrap();
    w.run();
    w.b.con().disconnected(A);
    let before = w.b.copied(&side);
    let copy = w.b.copy_here(true, &side, &on_b).unwrap();
    assert!(copy != side && w.b.copied(&side) == before);
    let there = w.b.on.as_ref().unwrap().1.copy_of(A).unwrap();
    let own = &w.b.on.as_ref().unwrap().0;
    let plain = |all: Vec<(i64, Body)>| {
        let body = |b| match b {
            Body::Message { role, text, model, .. } => format!("{role:?} {text} {model:?}"),
            Body::Tool { name, input, result, .. } => format!("{name} {input} {result:?}"),
            b => format!("{b:?}"),
        };
        all.into_iter().map(|(at, b)| (at, body(b))).collect::<Vec<_>>()
    };
    let (mut new, old) = (plain(seen(own, &copy)), plain(seen(there, &side)));
    assert!(new.pop().unwrap().1.contains("Interrupted"), "the answer that ran there has ended here");
    assert_eq!(new, old);
    let thread = own.thread(&copy).unwrap().unwrap();
    assert_eq!((thread.project.clone(), thread.model, thread.branch, thread.private), (on_b.clone(), Some(ModelRef::new("two", "small")), None, false));
    assert_eq!(own.notes(&on_b).unwrap().len(), 1);
    assert!(!own.has_leases(), "a copy passes nothing on");
    w.b.ask(&copy, "goes on", "yes");
    w.a.own().end_turn(&side, &turn, &model(), "and there too", TurnOutcome::Done, "").unwrap();

    // A copy of a private thread is private.
    let l = w.a.own();
    l.set_private(&main, true).unwrap();
    let place = l.projects().unwrap().remove(0).id;
    let copy = w.a.copy_here(false, &side, &place).unwrap();
    assert!(w.a.own().thread(&copy).unwrap().unwrap().private);
    assert_eq!(w.a.own().notes(&place).unwrap().len(), 1, "a note is not there twice");
    assert!(w.b.copy_here(true, &ThreadId("nobody".into()), &on_b).is_err());
}

#[test]
fn the_ledger_is_copied_once_before_the_first_time() {
    let (mut w, t, on_b) = ready("before-first");
    let there = |s: &Side| s.folder.join(BEFORE_FIRST);
    assert!(!there(&w.a).exists() && !there(&w.b).exists());
    let (log, last) = (w.a.log(&t), w.b.own().last());
    w.b.continue_here(&t, Some(&on_b)).unwrap();
    w.run();
    let copy = std::fs::read(there(&w.a)).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(there(&w.a)).unwrap().permissions().mode() & 0o777, 0o600);
    }
    assert!(!copy.windows(14).any(|w| w == b"thread-started"), "encrypted as the ledger is");
    w.b.ask(&t, "more", "yes");
    w.run();
    w.a.continue_here(&t, None).unwrap();
    w.run();
    assert!(std::fs::read(there(&w.a)).unwrap() == copy, "once");
    // It opens as a ledger with the same key.
    for (side, wanted) in [(&w.a, None), (&w.b, Some(last))] {
        let old = side.folder.join("old");
        std::fs::create_dir(&old).unwrap();
        std::fs::copy(there(side), old.join(FILE)).unwrap();
        let l = Ledger::open(&old, &side.key).unwrap();
        assert!(!l.has_leases());
        match wanted {
            None => assert!(super::log(&l, &t) == log),
            Some(last) => assert!(l.last() == last && l.thread(&t).unwrap().is_none()),
        }
    }
}

#[test]
fn without_the_copy_nothing_is_given_and_a_copy_of_another_ledger_stays() {
    let (mut w, t, on_b) = ready("no-room");
    // Something that cannot be removed as a file stands where the copy is written first.
    let blocked = w.a.folder.join("conversations.before-connected.new");
    std::fs::create_dir(&blocked).unwrap();
    std::fs::write(w.a.folder.join(BEFORE_FIRST), "somebody else's").unwrap();
    w.b.continue_here(&t, Some(&on_b)).unwrap();
    let ask = w.b.poll(ROOM).unwrap().remove(0);
    assert!(matches!(w.a.got(ask.clone()), Err(Trouble::Ledger(LedgerError::File(_)))));
    assert!(!w.a.own().has_leases() && writes(&mut w.a, &t), "it is still here");
    std::fs::remove_dir(&blocked).unwrap();
    w.meet();
    assert!(w.b.noticed(&Notice::Here(t.clone())));
    assert_eq!(std::fs::read_to_string(w.a.folder.join(BEFORE_FIRST)).unwrap(), "somebody else's");
    assert!(w.a.folder.join("conversations.before-connected-2.db").exists());
}

#[test]
fn leases_that_cannot_be_read_stop_all_writing() {
    let (mut w, t, on_b) = ready("leases");
    w.b.continue_here(&t, Some(&on_b)).unwrap();
    w.run();
    w.a.on = None;
    let raw = rusqlite::Connection::open(w.a.folder.join(FILE)).unwrap();
    raw.execute("UPDATE ledger_meta SET value = zeroblob(80) WHERE key = 'leases'", []).unwrap();
    drop(raw);
    let mut l = Ledger::open(&w.a.folder, &w.a.key).unwrap();
    assert!(l.thread(&t).unwrap().is_some(), "reading goes on");
    let place = l.projects().unwrap().remove(0).id;
    assert!(matches!(l.start_thread(&place, None), Err(LedgerError::Refused(_))) && l.holds(&t).is_err());
}

#[test]
fn another_app_that_writes_an_answer_is_waited_for() {
    let (mut w, t, on_b) = ready("two-apps");
    // The command of the same computer took over and is in the middle of an answer.
    let (folder, key) = (w.a.folder.clone(), w.a.key.clone());
    let mut command = Ledger::open(&folder, &key).unwrap();
    command.take_over().unwrap();
    let place = command.projects().unwrap().remove(0).id;
    let other = command.start_thread(&place, None).unwrap();
    let turn = command.begin_turn(&other, "q", &model(), Mode::Quick).unwrap();
    w.a.own().refresh().unwrap();
    w.b.continue_here(&t, Some(&on_b)).unwrap();
    w.run();
    assert!(w.b.noticed(&Notice::Refused(t.clone(), Refusal::Busy)));
    command.end_turn(&other, &turn, &model(), "a", TurnOutcome::Done, "").unwrap();
    w.a.own().refresh().unwrap();
    w.b.continue_here(&t, Some(&on_b)).unwrap();
    w.run();
    assert!(w.b.noticed(&Notice::Here(t.clone())));
    // The command obeys too.
    command.refresh().unwrap();
    command.take_over().unwrap();
    assert!(matches!(command.begin_turn(&t, "q", &model(), Mode::Quick), Err(LedgerError::HeldElsewhere)));
}
