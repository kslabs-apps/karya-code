//! A ledger that Karya Code 1.0.3 itself made (made-up words, the key below; never written anew), and an app
//! that is really killed.

use super::*;

const MADE_BY_1_0_3: &[u8] = include_bytes!("../../../tests/ledger-1.0.3.db");

fn rows(folder: &Path) -> (Vec<String>, i64, i64) {
    let raw = rusqlite::Connection::open(folder.join(FILE)).unwrap();
    let keys = raw.prepare("SELECT key FROM ledger_meta ORDER BY key").unwrap().query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
    (keys, raw.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap(), raw.query_row("SELECT max(version) FROM events", [], |r| r.get(0)).unwrap())
}

/// With `KS_CODE_LEAVE` the ledger stays in that folder, so that 1.0.3 can be given it.
#[test]
fn a_ledger_of_1_0_3_stays_what_it_is_until_a_thread_is_passed_on() {
    let (mut w, _, on_b) = two("made-by-1-0-3");
    w.a.on = None;
    for f in std::fs::read_dir(&w.a.folder).unwrap().map(|f| f.unwrap().path()).filter(|p| p.is_file()) {
        std::fs::remove_file(f).unwrap();
    }
    std::fs::remove_dir_all(w.a.folder.join("connected")).unwrap();
    std::fs::write(w.a.folder.join(FILE), MADE_BY_1_0_3).unwrap();
    w.a.key = Key::new("test", &[7; 32]).unwrap();
    // The app without this feature in use: it writes what it always wrote.
    let mut l = Ledger::open(&w.a.folder, &w.a.key).unwrap();
    let project = l.projects().unwrap().remove(0).id;
    let threads: Vec<ThreadId> = l.threads(&project, false).unwrap().into_iter().map(|t| t.id).collect();
    let (private, branch, main) = (&threads[0], &threads[1], &threads[2]);
    l.add_note(main, "by the new app").unwrap();
    drop(l);
    assert_eq!(rows(&w.a.folder), (vec!["head".into(), "key".into(), "ledger".into(), "owner".into()], 2, 1), "since 1.9.0 lazy user_version=3: stays at 2 until v2 is enabled; no row for this feature");
    let files: Vec<String> = std::fs::read_dir(&w.a.folder).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).filter(|f| !f.ends_with(".lock")).collect();
    assert_eq!(files, [FILE]);

    w.a.start();
    w.a.share(&[&project]);
    w.meet();
    assert!(w.b.copied(private).is_empty(), "it is private");
    for t in [main, branch] {
        assert!(w.b.copied(t) == w.a.log(t));
        w.b.continue_here(t, Some(&on_b)).unwrap();
        w.run();
        w.b.ask(t, "there", "ok");
    }
    w.run();
    w.a.continue_here(main, None).unwrap();
    w.run();
    w.a.ask(main, "and back", "ok");
    assert!(w.a.own().holds(main).unwrap() && !w.a.own().holds(branch).unwrap());
    w.a.on = None;
    assert_eq!(rows(&w.a.folder), (vec!["head".into(), "key".into(), "leases".into(), "ledger".into(), "owner".into()], 2, 1));
    if let Some(to) = std::env::var_os("KS_CODE_LEAVE") {
        std::fs::copy(w.a.folder.join(FILE), Path::new(&to).join(FILE)).unwrap();
    }
}

/// The other half of the next test, a process of its own: passes a thread to and fro until it is killed.
#[test]
#[ignore = "started by a_killed_app_leaves_one_writer"]
fn passes_on_until_it_is_killed() {
    let Some(path) = std::env::var_os("KS_CODE_PASS_ON") else { return };
    let mut w = reopened(Path::new(&path));
    let places = [&w.a, &w.b].map(|s| s.shared.iter().next().unwrap().clone());
    let thread = w.a.own().threads(&places[0], false).unwrap().pop().unwrap().id;
    w.meet();
    let mut n = 0;
    loop {
        n += 1;
        let b_has = w.b.own().thread(&thread).unwrap().is_some() && w.b.own().holds(&thread).unwrap();
        // To the other one. After a start it may be on its way back: then only the one that has it not yet gets it.
        for to_a in [b_has, !b_has] {
            let (to, place) = if to_a { (&mut w.a, &places[0]) } else { (&mut w.b, &places[1]) };
            let _ = to.continue_here(&thread, Some(place));
            w.run();
            let to = if to_a { &mut w.a } else { &mut w.b };
            if to.own().thread(&thread).unwrap().is_some() && to.own().holds(&thread).unwrap() {
                break;
            }
        }
        let a_has = w.a.own().holds(&thread).unwrap();
        let side = if a_has { &mut w.a } else { &mut w.b };
        side.ask(&thread, &format!("q{n}"), &"लंबा ".repeat(300));
        w.run();
        if n == 1 {
            let _ = std::fs::write(Path::new(&path).join("ready"), b"1");
        }
    }
}

fn reopened(folder: &Path) -> Two {
    let side = |name: &str, me, peer| {
        let folder = folder.join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let mut s = Side { folder, key: Key::new("test", &[7; 32]).unwrap(), me, peer, shared: BTreeSet::new(), on: None, notices: Vec::new(), now: Instant::now() };
        s.start();
        let projects = s.own().projects().unwrap();
        let project = match projects.first() {
            Some(p) => p.id.clone(),
            None => s.own().add_project("p", None).unwrap(),
        };
        s.share(&[&project]);
        s
    };
    let (a, b) = (side("a", A, B), side("b", B, A));
    Two { _folder: Folder(folder.join("nothing")), a, b }
}

#[test]
fn a_killed_app_leaves_one_writer() {
    let dir = Folder::new("killed");
    let thread = {
        let mut w = reopened(&dir.0);
        let place = w.a.shared.iter().next().unwrap().clone();
        w.a.own().start_thread(&place, None).unwrap()
    };
    let (mut longest, mut between) = (0, 0);
    for round in 0..12u64 {
        let ready = dir.0.join("ready");
        let _ = std::fs::remove_file(&ready);
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["connected::tests::old::passes_on_until_it_is_killed", "--exact", "--ignored"])
            .env("KS_CODE_PASS_ON", &dir.0)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let wait_until = Instant::now() + std::time::Duration::from_secs(30);
        while !ready.exists() && Instant::now() < wait_until {
            assert!(child.try_wait().unwrap().is_none(), "round {round}: it ended by itself before ready");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(ready.exists(), "round {round}: child did not become ready in time");
        std::thread::sleep(std::time::Duration::from_millis(50 + 37 * round));
        assert!(child.try_wait().unwrap().is_none(), "round {round}: it ended by itself");
        child.kill().unwrap();
        child.wait().unwrap();
        let mut w = reopened(&dir.0);
        let on_a = w.a.own().holds(&thread).unwrap();
        let on_b = w.b.own().thread(&thread).unwrap().is_some() && w.b.own().holds(&thread).unwrap();
        assert!(!(on_a && on_b), "round {round}");
        between += usize::from(!on_a && !on_b);
        let (a, b) = (w.a.log(&thread), w.b.log(&thread));
        let n = a.len().min(b.len());
        assert!(a[..n] == b[..n], "round {round}: one is the beginning of the other");
        assert!(a.len().max(b.len()) >= longest, "round {round}: something is lost");
        assert!(if on_a { a.len() >= b.len() } else if on_b { b.len() >= a.len() } else { true }, "round {round}: the writer has it all");
        longest = a.len().max(b.len());
    }
    println!("{longest} events, {between} times killed while nobody had it");
    assert!(longest > 20);
}
