//! What is shared, how it looks on the way, and what is made of what comes.

use super::*;

fn id(text: &str) -> Id {
    Id::try_from(text.to_owned()).unwrap()
}

fn event(payload: &str) -> ThreadEvent {
    ThreadEvent { at_ms: 1, version: 1, payload: payload.into() }
}

/// The messages that bring these payloads as a thread, with a right hash.
fn events(thread: &str, after: Mark, payloads: &[&str]) -> Message {
    let events: Vec<ThreadEvent> = payloads.iter().map(|p| event(p)).collect();
    let end = events.iter().fold(after, share::step);
    Message::Events { thread: id(thread), after, events, end }
}

fn offer(threads: &[(&str, Option<Origin>)]) -> Message {
    let threads = threads.iter().map(|(t, origin)| Offered { thread: id(t), project: id("p"), origin: origin.clone(), end: Mark::START, lease: Lease { number: 1, holder: A } }).collect();
    Message::Offer { projects: vec![Project { id: id("p"), name: "p".into() }], threads, more: false }
}

const START: &str = r#"{"event":"thread-started","thread":"t","title":""}"#;

/// The numbers were worked out by another program (Python's hashlib) from the words at `Mark`.
#[test]
fn the_hash_is_the_one_of_the_contract() {
    let one = ThreadEvent { at_ms: 5, version: 1, payload: r#"{"event":"thread-started","thread":"t","title":"काम"}"#.into() };
    let two = ThreadEvent { at_ms: -7, version: 1, payload: r#"{"event":"thread-renamed","thread":"t","title":"a\"b"}"#.into() };
    let first = share::step(Mark::START, &one);
    assert_eq!(first.hash.to_string(), "e227736f0f24765789d8249d601f08475696bd0c1d5c281f8ef2bf25d10774fb");
    let second = share::step(first, &two);
    assert_eq!((second.count, second.hash.to_string().as_str()), (2, "21241655472e6ac2dbaf329bfaecca572442580d52ba5b16ff4714b1bbf489bb"));
}

#[test]
fn a_thread_arrives_as_it_is_and_says_nothing_of_the_project() {
    let (mut w, on_a, _) = two("arrives");
    let l = w.a.own();
    l.agree(&on_a, "agreed-provider").unwrap();
    let t = l.start_thread(&on_a, Some(model())).unwrap();
    let every: String = (0u8..=0x20).chain([0x7f]).map(char::from).collect();
    let turn = l.begin_turn(&t, &format!("क्षत्रिय \"quoted\" \\ {every}"), &model(), Mode::Plan).unwrap();
    let call = l.call_tool(&t, &model(), "look", "read", "{\"a\":\"\\u0000\"}").unwrap();
    l.finish_tool(&t, &call, ToolStatus::Failed, "👩‍👩‍👧").unwrap();
    l.end_turn(&t, &turn, &model(), "the plan", TurnOutcome::Done, "").unwrap();
    l.approve_plan(&t).unwrap();
    l.add_note(&t, "note").unwrap();
    let note = l.notes(&on_a).unwrap().remove(0).id;
    l.remove_note(&note).unwrap();
    l.append(&[Event::ThreadArchived { thread: t.clone(), archived: true }, Event::ProjectRenamed { project: on_a.clone(), name: "नया".into() }]).unwrap();
    let said = w.meet();
    let text: String = said.iter().map(|m| String::from_utf8(m.write().unwrap()).unwrap()).collect();
    assert!(!text.contains("secret") && !text.contains("agreed"), "no folder and no permission");
    assert!(w.b.copied(&t) == w.a.log(&t) && w.a.log(&t).len() >= 9);
    // Whatever the version in the file is, Karya Code 1.8.0 gets what it knows: version 1, and that is JSON.
    assert!(w.a.log(&t).iter().all(|e| e.version == 1 && e.payload.starts_with("{\"event\":\"")));
    let (a, b) = (w.a.own().thread(&t).unwrap().unwrap(), w.b.con().copy_of(A).unwrap().thread(&t).unwrap().unwrap());
    assert_eq!(a, b);
    let copy = w.b.con().copy_of(A).unwrap();
    assert_eq!(seen(copy, &t), seen(w.a.own(), &t));
    let project = copy.projects().unwrap().remove(0);
    assert_eq!((project.name.as_str(), project.folder), ("नया", None));
    assert!(copy.agreed(&on_a).unwrap().is_empty());
    // Later events come by themselves, and nothing is sent twice.
    w.run();
    w.a.ask(&t, "more", "yes");
    let said = w.run();
    assert_eq!(said.iter().filter(|m| matches!(m, Message::Events { .. })).count(), 1);
    assert!(w.b.copied(&t) == w.a.log(&t));
    // After a break only what is new.
    w.a.ask(&t, "again", "yes");
    let events = |said: Vec<Message>| said.iter().map(|m| if let Message::Events { events, .. } = m { events.len() } else { 0 }).sum::<usize>();
    assert_eq!(events(w.meet()), 4);
    assert!(w.b.copied(&t) == w.a.log(&t));
    assert_eq!(events(w.meet()), 0);
}

#[test]
fn only_shared_projects_and_never_private_threads_are_offered() {
    let (mut w, on_a, _) = two("private");
    let l = w.a.own();
    let other = l.add_project("unshared", None).unwrap();
    let elsewhere = l.start_thread(&other, None).unwrap();
    let open = l.start_thread(&on_a, Some(model())).unwrap();
    let private = l.start_thread(&on_a, Some(model())).unwrap();
    w.a.ask(&open, "public words", "ok");
    w.a.ask(&private, "hidden words", "ok");
    let l = w.a.own();
    let at = l.entries(&private).unwrap()[0].seq;
    let branch = l.branch(&private, at).unwrap();
    l.set_private(&private, true).unwrap(); // the branch itself is not marked as private
    assert!(!l.thread(&branch).unwrap().unwrap().private);
    let said = w.meet();
    let text: String = said.iter().map(|m| String::from_utf8(m.write().unwrap()).unwrap()).collect();
    for hidden in ["hidden words", "unshared", private.as_str(), branch.as_str(), elsewhere.as_str()] {
        assert!(!text.contains(hidden), "{hidden}");
    }
    assert!(text.contains("public words"));
    // Whoever asks by the id gets nothing either.
    for thread in [&private, &branch, &elsewhere] {
        let thread = id(thread.as_str());
        for m in [Message::Want { thread: thread.clone(), known: Mark::START }, Message::Ask { thread: thread.clone(), number: 1, known: Mark::START }, Message::Stop { thread }] {
            w.a.got(m).unwrap();
        }
    }
    let said = w.a.poll(ROOM).unwrap();
    assert_eq!(said.len(), 3);
    assert!(said.iter().all(|m| matches!(m, Message::Refused { why: Refusal::Unknown, .. })));
    assert!(!w.a.own().has_leases());

    // A thread that becomes private goes from the copy, with the words in the file.
    w.b.con();
    w.a.own().set_private(&open, true).unwrap();
    w.run();
    let copy = w.b.con().copy_of(A).unwrap();
    assert!(copy.thread(&open).unwrap().is_none() && copy.last().seq == 1, "only the project is left");
    w.a.own().set_private(&open, false).unwrap();
    w.run();
    assert!(w.b.copied(&open) == w.a.log(&open));
    w.a.share(&[]);
    w.run();
    let copy = w.b.con().copy_of(A).unwrap();
    assert!(copy.projects().unwrap().is_empty() && copy.last() == End::default());
    // Off and on again, unseen by the other one: it still gets what comes.
    w.a.share(&[&on_a]);
    w.run();
    w.a.share(&[]);
    w.a.got(Message::Stop { thread: id(open.as_str()) }).unwrap();
    w.a.share(&[&on_a]);
    w.a.ask(&open, "later", "ok");
    w.run();
    assert!(w.b.copied(&open) == w.a.log(&open) && !w.b.copied(&open).is_empty());
}

#[test]
fn branches_of_branches_start_at_the_same_place() {
    let (mut w, on_a, _) = two("branches");
    let main = w.a.own().start_thread(&on_a, Some(model())).unwrap();
    w.a.ask(&main, "q1", "a1");
    w.a.ask(&main, "q2", "a2");
    let l = w.a.own();
    let at: Vec<i64> = l.entries(&main).unwrap().iter().map(|e| e.seq).collect();
    let side = l.branch(&main, at[1]).unwrap();
    w.a.ask(&side, "side", "ok");
    // It comes from the branch, but starts at an event of the first thread.
    let deep = w.a.own().branch(&side, at[0]).unwrap();
    w.a.ask(&deep, "deep", "ok");
    w.a.ask(&main, "q3", "a3");
    w.meet();
    for t in [&main, &side, &deep] {
        let copy = w.b.on.as_ref().unwrap().1.copy_of(A).unwrap();
        let own = &w.a.on.as_ref().unwrap().0;
        assert_eq!(seen(copy, t), seen(own, t), "{t}");
        assert_eq!(copy.entries(t).unwrap().iter().filter(|e| e.inherited).count(), own.entries(t).unwrap().iter().filter(|e| e.inherited).count());
    }
    let offers = &w.b.con().links[&A].theirs.as_ref().unwrap();
    assert_eq!(offers.get(&deep).unwrap().origin.as_ref().unwrap().thread.as_str(), main.as_str());
    // Writing the copy anew keeps the places.
    let alone = w.a.own().start_thread(&on_a, None).unwrap();
    w.run();
    w.a.own().set_private(&alone, true).unwrap();
    w.run();
    let copy = w.b.on.as_ref().unwrap().1.copy_of(A).unwrap();
    assert!(copy.thread(&alone).unwrap().is_none());
    assert_eq!(seen(copy, &deep), seen(&w.a.on.as_ref().unwrap().0, &deep));
}

#[test]
fn what_comes_is_checked_and_one_bad_event_stops_its_thread() {
    let msg = r#"{"event":"message-added","thread":"t","message":"m1","role":"user","text":"x"}"#;
    let long = format!(r#"{{"event":"message-added","thread":"t","message":"{}","role":"user","text":"x"}}"#, "a".repeat(65));
    let title = |signs: usize| format!(r#"{{"event":"thread-renamed","thread":"t","title":"{}"}}"#, "क".repeat(signs));
    let (title, fits) = (title(401), title(400));
    let cases: Vec<(&str, Vec<&str>)> = vec![
        ("not the beginning", vec![msg]),
        ("a beginning twice", vec![START, START]),
        ("another thread", vec![START, r#"{"event":"thread-renamed","thread":"u","title":"x"}"#]),
        ("a project is named", vec![r#"{"event":"thread-started","thread":"t","project":"p","title":""}"#]),
        ("an event of a project", vec![START, r#"{"event":"project-renamed","project":"p","name":"x"}"#]),
        ("a permission", vec![START, r#"{"event":"provider-agreed","project":"p","provider":"x"}"#]),
        ("an unknown event", vec![START, r#"{"event":"run","thread":"t"}"#]),
        ("an unknown field", vec![START, r#"{"event":"thread-renamed","thread":"t","title":"x","also":1}"#]),
        ("written in another way", vec![START, r#"{"event":"thread-renamed", "thread":"t","title":"x"}"#]),
        ("another order", vec![START, r#"{"thread":"t","event":"thread-renamed","title":"x"}"#]),
        ("a default said", vec![START, r#"{"event":"turn-started","thread":"t","turn":"r","model":{"provider":"a","model":"b"},"mode":"quick"}"#]),
        ("no such call", vec![START, r#"{"event":"tool-finished","thread":"t","call":"c","status":"done","output":""}"#]),
        ("no such turn", vec![START, r#"{"event":"turn-ended","thread":"t","turn":"r","outcome":"done"}"#]),
        ("the same id twice", vec![START, msg, msg]),
        ("a note of nobody", vec![START, r#"{"event":"note-removed","note":"n"}"#]),
        ("an id that is too long", vec![START, &long]),
        ("an id with other signs", vec![START, r#"{"event":"message-added","thread":"t","message":"../a","role":"user","text":"x"}"#]),
        ("a model's words from a person", vec![START, r#"{"event":"message-added","thread":"t","message":"m","role":"user","text":"x","model":{"provider":"a","model":"b"}}"#]),
        ("a seq", vec![r#"{"event":"thread-branched","thread":"t","from":"f","at":1,"title":""}"#]),
        ("a branch that was not offered as one", vec![r#"{"event":"thread-branched","thread":"t","from":"f","origin":{"thread":"f","at":1},"title":""}"#]),
        ("a title that is too long", vec![START, &title]),
        ("no JSON", vec![""]),
    ];
    for (n, (why, payloads)) in cases.iter().enumerate() {
        let (mut w, ..) = two(&format!("bad-{n}"));
        w.connect();
        w.b.got(offer(&[("t", None)])).unwrap();
        w.b.got(events("t", Mark::START, payloads)).unwrap();
        assert!(w.b.notices.iter().any(|n| matches!(n, Notice::Bad(..))), "{why}: {:?}", w.b.notices);
        assert!(w.b.copied(&ThreadId("t".into())).is_empty(), "{why}: nothing of it is kept");
        // It is not asked for again, and good ones come too late.
        assert!(!w.b.poll(ROOM).unwrap().iter().any(|m| matches!(m, Message::Want { .. })), "{why}");
        w.b.got(events("t", Mark::START, &[START])).unwrap();
        assert!(w.b.copied(&ThreadId("t".into())).is_empty(), "{why}");
    }
    let (mut w, ..) = two("title-fits");
    w.connect();
    w.b.got(offer(&[("t", None)])).unwrap();
    w.b.got(events("t", Mark::START, &[START, &fits])).unwrap();
    assert_eq!(w.b.copied(&ThreadId("t".into())).len(), 2);
}

/// The sender cuts it, and both work out the same hash, there and back.
#[test]
fn a_long_title_is_cut_and_the_thread_goes_on() {
    let (mut w, on_a, on_b) = two("long-title");
    let l = w.a.own();
    let t = l.start_thread(&on_a, None).unwrap();
    l.append(&[Event::ThreadRenamed { thread: t.clone(), title: "काम ".repeat(300) }]).unwrap();
    w.a.ask(&t, "q", "a");
    let at = w.a.own().entries(&t).unwrap()[0].seq;
    let branch = w.a.own().branch(&t, at).unwrap();
    w.meet();
    for t in [&t, &branch] {
        w.b.continue_here(t, Some(&on_b)).unwrap();
        w.run();
        assert!(w.b.noticed(&Notice::Here(t.clone())));
        let titles = (w.a.own().thread(t).unwrap().unwrap().title, w.b.own().thread(t).unwrap().unwrap().title);
        assert_eq!((titles.0.chars().count(), titles.1.chars().count()), (1200, 400));
        assert!(titles.0.starts_with(&titles.1));
        w.b.ask(t, "there", "ok");
        w.run();
        w.a.continue_here(t, None).unwrap();
        w.run();
        assert!(w.a.noticed(&Notice::Here(t.clone())), "{:?}", w.a.notices);
        assert_eq!(w.a.own().thread(t).unwrap().unwrap().title.chars().count(), 1200, "here it is as it was");
    }
}

#[test]
fn a_copy_has_an_end_in_size() {
    let (mut w, on_a, on_b) = two("full");
    let small = w.a.own().start_thread(&on_a, None).unwrap();
    w.a.ask(&small, "q", "a");
    w.meet();
    let most = w.b.con().links[&A].replica.book.size() + 20_000;
    w.b.con().links.get_mut(&A).unwrap().replica.most = most;
    let large = w.a.own().start_thread(&on_a, None).unwrap();
    w.a.ask(&large, "q", &"x".repeat(20_000));
    w.a.ask(&small, "q2", "a2");
    w.run();
    assert!(w.b.notices.iter().any(|n| matches!(n, Notice::Bad(t, _) if *t == large)), "{:?}", w.b.notices);
    assert!(w.b.copied(&large).is_empty() && w.b.copied(&small) == w.a.log(&small), "what is small still comes");
    assert!(matches!(w.b.continue_here(&large, Some(&on_b)), Err(Trouble::Not(_))), "it would never arrive");
    // What counts is there again after a start, and goes with what is shared no longer.
    let size = w.b.con().links[&A].replica.book.size();
    w.b.start();
    assert_eq!(w.b.con().links[&A].replica.book.size(), size);
    w.a.own().set_private(&small, true).unwrap();
    w.meet();
    assert!(w.b.con().links[&A].replica.book.size() > 20_000 && w.b.copied(&large) == w.a.log(&large));
    // Names are counted too: nobody fills the disk by naming a project again and again.
    let named = |n: usize| Message::Offer { projects: vec![Project { id: id(on_a.as_str()), name: n.to_string() }], threads: vec![], more: false };
    w.b.got(named(100)).unwrap();
    let size = w.b.con().links[&A].replica.book.size();
    w.b.con().links.get_mut(&A).unwrap().replica.most = size + 1000;
    let ended = (0..10).map(|n| w.b.got(named(n))).find(|r| r.is_err());
    assert!(matches!(ended, Some(Err(Trouble::Peer(_)))));
}

#[test]
fn a_version_a_hash_and_a_note_of_another_thread_are_checked() {
    let (mut w, ..) = two("bad-more");
    let u = START.replace("\"t\"", "\"u\"");
    let t = ThreadId("t".into());
    let offer = || offer(&[("t", None), ("u", None)]);
    w.connect();
    w.b.got(offer()).unwrap();
    w.b.got(events("u", Mark::START, &[&u, r#"{"event":"note-added","note":"n","thread":"u","text":"mine"}"#])).unwrap();
    assert_eq!(w.b.copied(&ThreadId("u".into())).len(), 2);
    w.b.got(events("t", Mark::START, &[START, r#"{"event":"note-removed","note":"n"}"#])).unwrap();
    assert!(w.b.copied(&t).is_empty(), "a note of another thread");
    for wrong in 0..3 {
        w.connect();
        w.b.got(offer()).unwrap();
        let Message::Events { thread, after, mut events, mut end } = events("t", Mark::START, &[START]) else { unreachable!() };
        match wrong {
            0 => events[0].version = 2,
            1 => end.hash.0[5] ^= 1,
            _ => events[0].at_ms += 1,
        }
        if wrong == 0 {
            end = share::step(after, &events[0]);
        }
        w.b.got(Message::Events { thread, after, events, end }).unwrap();
        assert!(w.b.copied(&t).is_empty() && matches!(w.b.notices.last(), Some(Notice::Bad(..))), "{wrong}");
    }
    // What was never offered is nobody's, and offers that make no sense end the connection.
    w.connect();
    w.b.got(events("v", Mark::START, &[&START.replace("\"t\"", "\"v\"")])).unwrap();
    assert!(w.b.copied(&ThreadId("v".into())).is_empty());
    for (projects, threads) in [(vec![], vec!["t"]), (vec!["p", "p"], vec![]), (vec!["p"], vec!["t", "t"])] {
        let threads = threads.into_iter().map(|t| Offered { thread: id(t), project: id("p"), origin: None, end: Mark::START, lease: Lease { number: 1, holder: A } }).collect();
        let projects = projects.into_iter().map(|p| Project { id: id(p), name: String::new() }).collect();
        assert!(matches!(w.b.got(Message::Offer { projects, threads, more: false }), Err(Trouble::Peer(_))));
        w.connect();
    }
    let many = Message::Offer { projects: (0..MOST_ENTRIES).map(|n| Project { id: id(&n.to_string()), name: String::new() }).collect(), threads: vec![], more: true };
    assert!((0..25).any(|_| matches!(w.b.got(many.clone()), Err(Trouble::Peer(_)))), "an offer has an end");
    w.connect();
    let ask = Message::Ask { thread: id("nothing"), number: 1, known: Mark::START };
    assert!((0..MOST_ANSWERS + 1).any(|_| matches!(w.b.got(ask.clone()), Err(Trouble::Peer(_)))), "and so have questions");
}

/// The events fit to the mark before them, but that mark is not the one of the copy.
#[test]
fn events_after_another_history_are_not_added() {
    let name = |n: &str| format!(r#"{{"event":"thread-renamed","thread":"t","title":"{n}"}}"#);
    let t = ThreadId("t".into());
    let mark = |payloads: &[&str]| payloads.iter().fold(Mark::START, |m, p| share::step(m, &event(p)));
    for after in [mark(&[START, &name("other")]), Mark { count: 1, ..mark(&[START, &name("other")]) }] {
        let (mut w, ..) = two("other-history");
        w.connect();
        w.b.got(offer(&[("t", None)])).unwrap();
        w.b.poll(ROOM).unwrap();
        w.b.got(events("t", Mark::START, &[START, &name("mine")])).unwrap();
        assert_eq!(w.b.copied(&t).len(), 2);
        w.b.got(events("t", after, &[&name("next"), &name("last")])).unwrap();
        assert!(w.b.copied(&t).is_empty(), "the copy is made anew");
        assert!(matches!(w.b.poll(ROOM).unwrap()[..], [Message::Want { known: Mark::START, .. }]));
    }
    // One that overlaps and is the same adds only what is new.
    let (mut w, ..) = two("overlap");
    w.connect();
    w.b.got(offer(&[("t", None)])).unwrap();
    w.b.got(events("t", Mark::START, &[START, &name("a")])).unwrap();
    w.b.got(events("t", mark(&[START]), &[&name("a"), &name("b")])).unwrap();
    w.b.got(events("t", mark(&[START]), &[&name("a")])).unwrap();
    assert_eq!(w.b.copied(&t).len(), 3);
    // One that begins too far on is asked for again.
    w.b.poll(ROOM).unwrap();
    w.b.got(events("t", Mark { count: 9, hash: Bytes32([1; 32]) }, &[&name("z")])).unwrap();
    assert!(matches!(w.b.poll(ROOM).unwrap()[..], [Message::Want { known: Mark { count: 3, .. }, .. }]));
}

#[test]
fn another_history_replaces_the_copy() {
    let (mut w, on_a, _) = two("history");
    let t = w.a.own().start_thread(&on_a, Some(model())).unwrap();
    let keep = w.a.own().start_thread(&on_a, None).unwrap();
    w.a.ask(&t, "one", "1");
    let at = w.a.own().entries(&t).unwrap()[0].seq;
    let side = w.a.own().branch(&t, at).unwrap();
    // A backup is put back on the first computer after the copy was made.
    let files: Vec<_> = { w.a.on = None; std::fs::read(w.a.folder.join(FILE)).into_iter().collect() };
    w.a.start();
    w.a.ask(&t, "two", "2");
    w.meet();
    assert!(w.b.copied(&t) == w.a.log(&t));
    w.a.on = None;
    for end in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(w.a.folder.join(format!("{FILE}{end}")));
    }
    std::fs::write(w.a.folder.join(FILE), &files[0]).unwrap();
    w.a.start();
    w.meet();
    assert!(w.b.copied(&t) == w.a.log(&t) && !w.a.log(&t).is_empty(), "shorter than the copy");
    w.a.ask(&t, "other two", "3");
    w.a.ask(&side, "side", "4");
    w.meet();
    for t in [&t, &keep, &side] {
        assert!(w.b.copied(t) == w.a.log(t));
    }
}

#[test]
fn syncing_never_writes_into_the_conversations() {
    let (mut w, on_a, _) = two("untouched");
    let t = w.a.own().start_thread(&on_a, None).unwrap();
    for n in 0..30 {
        w.a.ask(&t, &format!("q{n}"), "a");
    }
    let state = |s: &Side| {
        let mut all: Vec<_> = std::fs::read_dir(&s.folder).unwrap().map(|f| f.unwrap().path()).filter(|p| p.is_file() && !p.to_string_lossy().ends_with("-shm") && p.extension().is_none_or(|e| e != "lock")).map(|p| (p.clone(), std::fs::read(&p).unwrap())).collect();
        all.sort();
        all
    };
    let before = (state(&w.a), state(&w.b));
    w.meet();
    w.b.con().stop(A, &t).unwrap();
    w.meet();
    assert!(!w.b.copied(&t).is_empty());
    assert!((state(&w.a), state(&w.b)) == before, "not a byte");
}

#[test]
fn a_copy_cannot_be_read_and_a_damaged_one_is_made_anew() {
    let (mut w, on_a, _) = two("damaged");
    let t = w.a.own().start_thread(&on_a, None).unwrap();
    w.a.ask(&t, "निजी words to look for", "ok");
    w.meet();
    let folder = w.b.folder.join("connected").join(A.to_string());
    let holds = |text: &str| std::fs::read_dir(&folder).unwrap().map(|f| f.unwrap().path()).filter(|p| p.is_file()).filter_map(|p| std::fs::read(p).ok()).any(|b| b.windows(text.len()).any(|w| w == text.as_bytes()));
    assert!(!holds("words to look for") && !holds("thread-started"), "while it is open");
    let keys = |folder: &Path| std::fs::read_dir(folder).unwrap().map(|f| f.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "key")).collect::<Vec<_>>();
    let damage: [&dyn Fn(); 5] = [
        &|| std::fs::write(folder.join(FILE), "no database at all, but long enough to be looked at. ".repeat(100)).unwrap(),
        &|| std::fs::write(&keys(&folder)[0], [7; 90]).unwrap(),
        &|| std::fs::remove_file(&keys(&folder)[0]).unwrap(),
        &|| std::fs::remove_file(folder.join(FILE)).unwrap(),
        &|| {
            let raw = rusqlite::Connection::open(folder.join(FILE)).unwrap();
            raw.execute("UPDATE ledger_meta SET value = CAST('../../../x' AS BLOB) WHERE key = 'key'", []).unwrap();
        },
    ];
    for (n, damage) in damage.iter().enumerate() {
        w.b.on = None;
        assert!(!holds("words to look for"), "after closing");
        damage();
        w.b.start();
        assert!(w.b.copied(&t).is_empty(), "{n}");
        w.meet();
        assert!(w.b.copied(&t) == w.a.log(&t), "{n}");
        assert_eq!(keys(&folder).len(), 1, "{n}");
    }
    // One that is whole stays, also with a turn open in it: the answer runs there, and no crash cut it off.
    let turn = w.a.own().begin_turn(&t, "runs", &model(), Mode::Quick).unwrap();
    w.run();
    let before = w.b.copied(&t);
    w.b.start();
    assert!(w.b.copied(&t) == before && before == w.a.log(&t));
    w.a.own().end_turn(&t, &turn, &model(), "done", TurnOutcome::Done, "").unwrap();
    w.meet();
    assert!(w.b.copied(&t) == w.a.log(&t));

    std::fs::write(folder.join("mine.txt"), "not the app's").unwrap();
    w.b.con().remove(A).unwrap();
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1, "only what the app made");
    assert!(w.b.con().copy_of(A).is_none());
}

#[test]
fn a_copy_that_is_written_anew_survives_an_end_at_every_point() {
    for n in 0.. {
        assert!(n < 100);
        let (mut w, on_a, _) = two("anew");
        let t = w.a.own().start_thread(&on_a, None).unwrap();
        let keep = w.a.own().start_thread(&on_a, None).unwrap();
        w.a.ask(&t, "goes", "ok");
        w.a.ask(&keep, "stays", "ok");
        w.meet();
        w.a.own().set_private(&t, true).unwrap();
        let said = w.a.poll(ROOM).unwrap();
        crash::arm(Some(n));
        let ended = said.into_iter().any(|m| w.b.got(m).is_err());
        let not_come = crash::left().is_some();
        crash::arm(None);
        assert_ne!(ended, not_come);
        w.b.start();
        w.meet();
        assert!(w.b.copied(&t).is_empty() && w.b.copied(&keep) == w.a.log(&keep), "point {n}");
        if !ended {
            assert!(n > 5, "there are some points");
            break;
        }
    }
}

#[test]
fn much_is_sent_in_pieces_and_too_much_not_at_all() {
    let (mut w, on_a, _) = two("large");
    let t = w.a.own().start_thread(&on_a, None).unwrap();
    for n in 0..5 {
        w.a.ask(&t, &format!("{n}"), &"\"\\\n".repeat(150_000));
    }
    let huge = w.a.own().start_thread(&on_a, None).unwrap();
    w.a.ask(&huge, "q", &"x".repeat(LARGEST_MESSAGE));
    let many = w.a.own().start_thread(&on_a, None).unwrap();
    let names: Vec<Event> = (0..2500).map(|n| Event::ThreadRenamed { thread: many.clone(), title: n.to_string() }).collect();
    w.a.own().append(&names).unwrap();
    w.connect();
    let mut rounds = 0;
    loop {
        let (to_b, to_a) = (w.a.poll(1).unwrap(), w.b.poll(1).unwrap());
        if to_a.is_empty() && to_b.is_empty() {
            break;
        }
        assert!(to_b.iter().filter(|m| matches!(m, Message::Events { .. })).count() <= 1, "no more than there is room for");
        rounds += 1;
        to_b.into_iter().for_each(|m| w.b.got(m).unwrap());
        to_a.into_iter().for_each(|m| w.a.got(m).unwrap());
    }
    assert!(rounds > 8);
    assert!(w.b.copied(&t) == w.a.log(&t) && w.b.copied(&many) == w.a.log(&many));
    assert!(w.b.copied(&huge).is_empty());
    assert_eq!(w.a.con().cannot_be_sent(B), [(huge, "an event is too large")]);
}

#[test]
fn a_running_answer_is_seen_and_can_be_stopped() {
    let (mut w, on_a, _) = two("live");
    let t = w.a.own().start_thread(&on_a, None).unwrap();
    let turn = w.a.own().begin_turn(&t, "q", &model(), Mode::Quick).unwrap();
    w.meet();
    for text in ["एक", "एक दो", "एक दो", "another", ""] {
        let (own, con) = w.a.on.as_mut().unwrap();
        con.live(own, B, &t, Some((&turn, text))).unwrap();
        w.run();
        assert_eq!(w.b.con().live_of(A, &t), Some(text));
    }
    let live = |from, text: &str| Message::Live { thread: id(t.as_str()), turn: id(turn.as_str()), from, text: text.into() };
    for (m, after) in [(live(0, "कख"), "कख"), (live(9, "x"), "कख"), (live(1, "x"), "कख"), (live(u64::MAX, "x"), "कख"), (live(3, "ग"), "कग")] {
        w.b.got(m).unwrap();
        assert_eq!(w.b.con().live_of(A, &t), Some(after));
    }
    // However many threads there are, what is in memory has one limit.
    let other = w.a.own().start_thread(&on_a, None).unwrap();
    w.run();
    w.b.got(Message::Live { thread: id(other.as_str()), turn: id("r"), from: 0, text: "x".repeat(LARGEST_MESSAGE - 1) }).unwrap();
    assert_eq!(w.b.con().live_of(A, &other), None);
    w.b.con().stop(A, &t).unwrap();
    w.run();
    assert!(w.a.noticed(&Notice::StopAsked(t.clone())));
    w.a.own().end_turn(&t, &turn, &model(), "a", TurnOutcome::Cancelled, "").unwrap();
    let (own, con) = w.a.on.as_mut().unwrap();
    con.live(own, B, &t, None).unwrap();
    w.b.con().stop(A, &t).unwrap();
    w.run();
    assert_eq!(w.b.con().live_of(A, &t), None);
    assert!(!w.a.noticed(&Notice::StopAsked(t.clone())), "nothing runs");
    // Not for a thread that the other one may not know of.
    w.a.own().set_private(&t, true).unwrap();
    let turn = w.a.own().begin_turn(&t, "q", &model(), Mode::Quick).unwrap();
    let (own, con) = w.a.on.as_mut().unwrap();
    con.live(own, B, &t, Some((&turn, "hidden"))).unwrap();
    assert!(!w.run().iter().any(|m| matches!(m, Message::Live { .. })));
}

#[test]
fn offers_list_newest_first_with_parent_before_branch_and_order_alone_does_not_reoffer() {
    let (mut w, on_a, _) = two("order");
    let old_t = w.a.own().start_thread(&on_a, Some(model())).unwrap();
    w.a.ask(&old_t, "old", "ok");
    let new_t = w.a.own().start_thread(&on_a, Some(model())).unwrap();
    w.a.ask(&new_t, "new", "ok");
    let at = w.a.own().entries(&old_t).unwrap()[0].seq;
    let branch_of_old = w.a.own().branch(&old_t, at).unwrap();
    w.a.ask(&branch_of_old, "branch", "ok");
    let said = w.meet();
    let offered: Vec<ThreadId> = said
        .iter()
        .find_map(|m| if let Message::Offer { threads, .. } = m { Some(threads.iter().map(|o| id_of(&o.thread)).collect()) } else { None })
        .unwrap();
    let pos = |t: &ThreadId| offered.iter().position(|x| x == t).unwrap();
    assert!(pos(&old_t) < pos(&branch_of_old), "parent before branch: {offered:?}");
    assert!(pos(&branch_of_old) < pos(&new_t), "most recently active group first: {offered:?}");

    // New message in `new_t` changes order only -> must NOT send another Offer!
    w.a.ask(&new_t, "newer", "ok");
    let after = w.run();
    assert!(!after.iter().any(|m| matches!(m, Message::Offer { .. })), "order alone must not re-offer: {after:?}");
}

#[test]
fn numbered_stop_uses_do_how_done_and_never_resends_do_on_reconnect() {
    let (mut w, on_a, _) = two("receipts");
    let t = w.a.own().start_thread(&on_a, Some(model())).unwrap();
    let turn = w.a.own().begin_turn(&t, "q", &model(), Mode::Quick).unwrap();
    w.meet();
    w.b.con().set_peer_commands(A, true).unwrap();
    w.b.con().stop_numbered(A, &t, 77).unwrap();
    let sent = w.b.poll(ROOM).unwrap();
    assert!(matches!(sent.as_slice(), [Message::Do { number: 77, what: Command::Stop { .. } }]), "{sent:?}");
    w.a.got(sent[0].clone()).unwrap();
    assert!(w.a.notices.contains(&Notice::DoStop { number: 77, thread: t.clone(), turn: turn.clone() }));

    // Reconnect before Done arrived: B sends `How { 77 }`, NEVER `Do { 77 }`.
    w.connect();
    w.b.con().set_peer_commands(A, true).unwrap();
    let after = w.b.poll(ROOM).unwrap();
    assert!(after.iter().any(|m| matches!(m, Message::How { number: 77 })), "{after:?}");
    assert!(!after.iter().any(|m| matches!(m, Message::Do { .. })), "must never re-send Do on reconnect: {after:?}");
    w.a.got(Message::How { number: 77 }).unwrap();
    assert!(w.a.notices.contains(&Notice::HowAsked { number: 77 }));
    w.a.con().answer_done(B, 77, Outcome::Done).unwrap();
    let done = w.a.poll(ROOM).unwrap();
    for m in done {
        w.b.got(m).unwrap();
    }
    assert!(w.b.notices.contains(&Notice::CommandDone { number: 77, thread: Some(t), how: Outcome::Done }));
}
