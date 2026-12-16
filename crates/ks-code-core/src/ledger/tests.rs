use super::*;
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

/// A folder of this test alone, removed at the end.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let dir = std::env::temp_dir().join(format!("ks-code-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Folder(dir)
    }

    fn file(&self) -> PathBuf {
        self.0.join("ledger.db")
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A small generator with a fixed start, so a failure can be repeated (xorshift64*).
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % sides
    }
}

fn a() -> ModelRef {
    ModelRef::new("one", "large")
}

fn b() -> ModelRef {
    ModelRef::new("two", "small")
}

fn texts(ledger: &Ledger, thread: &ThreadId) -> Vec<String> {
    let message = |e: Entry| match e.body {
        Body::Message { text, .. } => Some(text),
        _ => None,
    };
    ledger.entries(thread).unwrap().into_iter().filter_map(message).collect()
}

fn ask(ledger: &mut Ledger, thread: &ThreadId, question: &str, answer: &str) {
    let turn = ledger.begin_turn(thread, question, &a()).unwrap();
    ledger.end_turn(thread, &turn, &a(), answer, TurnOutcome::Done, "").unwrap();
}

fn seq_of(ledger: &Ledger, thread: &ThreadId, wanted: &str) -> Seq {
    let found = ledger.entries(thread).unwrap().into_iter().find(|e| matches!(&e.body, Body::Message { text, .. } if text == wanted));
    found.unwrap().seq
}

#[test]
fn a_conversation_reads_back_in_order_after_reopening() {
    let dir = Folder::new("reads-back");
    let (project, thread);
    {
        let mut l = Ledger::open(&dir.file()).unwrap();
        project = l.add_project("काम", Some("/tmp/a b")).unwrap();
        thread = l.start_thread(&project, Some(a())).unwrap();
        let turn = l.begin_turn(&thread, "\n  पहला सवाल\nmore", &a()).unwrap();
        let call = l.call_tool(&thread, &a(), "Let me look.", "read", "{\"path\":\"x\"}").unwrap();
        l.finish_tool(&thread, &call, ToolStatus::Failed, "no such file").unwrap();
        l.end_turn(&thread, &turn, &a(), "It is not there.", TurnOutcome::Done, "").unwrap();
        l.switch_model(&thread, &b()).unwrap();
        l.switch_model(&thread, &b()).unwrap();
    }
    let l = Ledger::open(&dir.file()).unwrap();
    assert_eq!(l.recovered(), 0);
    assert_eq!(l.projects().unwrap(), [Project { id: project.clone(), name: "काम".into(), folder: Some("/tmp/a b".into()) }]);
    let t = l.thread(&thread).unwrap().unwrap();
    assert_eq!((t.title.as_str(), t.model, t.branch), ("पहला सवाल", Some(b()), None));
    let bodies: Vec<Body> = l.entries(&thread).unwrap().into_iter().map(|e| e.body).collect();
    assert_eq!(bodies.len(), 5, "switching to the same model twice is one switch: {bodies:?}");
    assert!(matches!(&bodies[0], Body::Message { role: Role::User, text, model: None, .. } if text == "\n  पहला सवाल\nmore"));
    assert!(matches!(&bodies[1], Body::Message { role: Role::Assistant, text, model: Some(m), .. } if text == "Let me look." && *m == a()));
    assert!(matches!(&bodies[2], Body::Tool { name, result: Some((ToolStatus::Failed, out)), .. } if name == "read" && out == "no such file"));
    assert!(matches!(&bodies[3], Body::Message { text, .. } if text == "It is not there."));
    assert!(matches!(&bodies[4], Body::ModelSwitched { to } if *to == b()));
}

#[test]
fn ids_and_order_do_not_need_a_working_clock() {
    // A clock that stands still, and then one that is an hour behind.
    for clock in [(|| 1_000) as fn() -> i64, || -3_600_000] {
        let dir = Folder::new("clock");
        let mut l = Ledger::open_with(&dir.file(), clock, schema::STEPS).unwrap();
        let p = l.add_project("p", None).unwrap();
        let threads: Vec<ThreadId> = (0..50).map(|_| l.start_thread(&p, None).unwrap()).collect();
        assert_eq!(threads.iter().collect::<HashSet<_>>().len(), 50);
        assert!(threads.iter().all(|t| t.0.len() == 32));
        let listed: Vec<ThreadId> = l.threads(&p, false).unwrap().into_iter().map(|t| t.id).collect();
        assert!(listed.iter().eq(threads.iter().rev()), "the newest is first");
        ask(&mut l, &threads[0], "q", "a");
        assert_eq!(l.threads(&p, false).unwrap()[0].id, threads[0], "the one used last is first");
    }
    let dir = Folder::new("clock-back");
    drop(Ledger::open_with(&dir.file(), || 9_000_000_000_000, schema::STEPS).map(|mut l| l.add_project("later", None).unwrap()));
    let mut l = Ledger::open_with(&dir.file(), || 5, schema::STEPS).unwrap();
    l.add_project("earlier", None).unwrap();
    assert_eq!(l.projects().unwrap()[0].name, "earlier", "written last, whatever the clock said");
}

#[test]
fn a_branch_shares_the_past_and_nothing_after_it() {
    let mut l = Ledger::in_memory().unwrap();
    let p = l.add_project("p", None).unwrap();
    let main = l.start_thread(&p, Some(a())).unwrap();
    ask(&mut l, &main, "q1", "a1");
    ask(&mut l, &main, "q2", "a2");
    let at = seq_of(&l, &main, "a1");
    let side = l.branch(&main, at).unwrap();
    ask(&mut l, &side, "q2 other", "a2 other");
    ask(&mut l, &main, "q3", "a3");
    assert_eq!(texts(&l, &side), ["q1", "a1", "q2 other", "a2 other"]);
    assert_eq!(texts(&l, &main), ["q1", "a1", "q2", "a2", "q3", "a3"], "the first thread is untouched");
    assert_eq!(l.entries(&side).unwrap().iter().filter(|e| e.inherited).count(), 2);

    // A branch of the branch that starts before the branch did.
    let q1 = seq_of(&l, &main, "q1");
    let deep = l.branch(&side, q1).unwrap();
    ask(&mut l, &deep, "deep", "answer");
    assert_eq!(texts(&l, &deep), ["q1", "deep", "answer"]);
    assert_eq!(l.thread(&deep).unwrap().unwrap().branch, Some((side.clone(), q1)));

    // Entries of a thread it does not share cannot be a start.
    let foreign = seq_of(&l, &main, "a3");
    assert!(matches!(l.branch(&side, foreign), Err(LedgerError::Refused(_))));
    assert!(matches!(l.branch(&side, 1), Err(LedgerError::Refused(_))), "the project's event is no entry");
}

#[test]
fn a_branch_in_the_middle_of_a_tool_call_does_not_know_its_result() {
    let mut l = Ledger::in_memory().unwrap();
    let p = l.add_project("p", None).unwrap();
    let main = l.start_thread(&p, Some(a())).unwrap();
    let turn = l.begin_turn(&main, "q", &a()).unwrap();
    let call = l.call_tool(&main, &a(), "", "read", "{}").unwrap();
    l.finish_tool(&main, &call, ToolStatus::Done, "secret of later").unwrap();
    l.end_turn(&main, &turn, &a(), "done", TurnOutcome::Done, "").unwrap();
    let at = l.entries(&main).unwrap()[1].seq;
    let side = l.branch(&main, at).unwrap();
    assert!(matches!(&l.entries(&side).unwrap()[1].body, Body::Tool { result: None, .. }));
    assert!(matches!(&l.entries(&main).unwrap()[1].body, Body::Tool { result: Some(_), .. }));
}

#[test]
fn a_branch_keeps_the_model_of_its_start() {
    let mut l = Ledger::in_memory().unwrap();
    let p = l.add_project("p", None).unwrap();
    let main = l.start_thread(&p, Some(a())).unwrap();
    ask(&mut l, &main, "q1", "a1");
    let early = seq_of(&l, &main, "a1");
    l.switch_model(&main, &b()).unwrap();
    let switched = l.entries(&main).unwrap().last().unwrap().seq;
    let (before, after) = (l.branch(&main, early).unwrap(), l.branch(&main, switched).unwrap());
    assert_eq!(l.thread(&before).unwrap().unwrap().model, Some(a()));
    assert_eq!(l.thread(&after).unwrap().unwrap().model, Some(b()));
}

#[test]
fn what_makes_no_sense_is_refused_as_a_whole() {
    let mut l = Ledger::in_memory().unwrap();
    let p = l.add_project("p", None).unwrap();
    let t = l.start_thread(&p, Some(a())).unwrap();
    let turn = l.begin_turn(&t, "q", &a()).unwrap();
    let call = l.call_tool(&t, &a(), "", "read", "{}").unwrap();
    l.finish_tool(&t, &call, ToolStatus::Done, "").unwrap();
    let before = (views::dump(&l.conn), count(&l));

    let nobody = ThreadId("nobody".into());
    assert!(matches!(l.begin_turn(&t, "second", &a()), Err(LedgerError::Refused(_))), "one turn at a time");
    assert!(matches!(l.begin_turn(&nobody, "q", &a()), Err(LedgerError::Refused(_))));
    assert!(matches!(l.finish_tool(&t, &call, ToolStatus::Done, ""), Err(LedgerError::Refused(_))), "ended already");
    assert!(matches!(l.start_thread(&ProjectId("none".into()), None), Err(LedgerError::Refused(_))));
    assert!(matches!(l.end_turn(&nobody, &turn, &a(), "x", TurnOutcome::Done, ""), Err(LedgerError::Refused(_))));
    let twice = Event::ProjectAdded { project: p, name: "again".into(), folder: None };
    assert!(matches!(l.append(&[twice]), Err(LedgerError::Refused(_))));
    assert_eq!((views::dump(&l.conn), count(&l)), before, "nothing of a refused command stays");
}

fn count(l: &Ledger) -> i64 {
    l.conn.query_row("SELECT count(*) FROM events", [], |r| r.get(0)).unwrap()
}

#[test]
fn events_cannot_be_changed_or_deleted() {
    let mut l = Ledger::in_memory().unwrap();
    l.add_project("p", None).unwrap();
    for sql in ["UPDATE events SET payload = ''", "DELETE FROM events", "UPDATE events SET at_ms = 0 WHERE seq = 1"] {
        assert!(l.conn.execute(sql, []).unwrap_err().to_string().contains("append-only"), "{sql}");
    }
}

/// Random but sensible use. Returns the threads.
fn use_at_random(l: &mut Ledger, dice: &mut Dice, steps: usize) -> Vec<ThreadId> {
    let mut projects = vec![l.add_project("first", None).unwrap()];
    let mut threads = vec![l.start_thread(&projects[0], Some(a())).unwrap()];
    for n in 0..steps {
        let t = threads[dice.roll(threads.len())].clone();
        match dice.roll(9) {
            0 => projects.push(l.add_project(&format!("project {n}"), None).unwrap()),
            1 => threads.push(l.start_thread(&projects[dice.roll(projects.len())], None).unwrap()),
            2 => {
                let entries = l.entries(&t).unwrap();
                if !entries.is_empty() {
                    threads.push(l.branch(&t, entries[dice.roll(entries.len())].seq).unwrap());
                }
            }
            3 => l.switch_model(&t, &[a(), b()][dice.roll(2)]).unwrap(),
            4 => {
                l.append(&[Event::ThreadRenamed { thread: t, title: format!("नाम {n}") }]).unwrap();
            }
            5 => {
                l.append(&[Event::ThreadArchived { thread: t, archived: dice.roll(2) == 0 }]).unwrap();
            }
            _ => {
                let turn = l.begin_turn(&t, &format!("सवाल question {n}"), &a()).unwrap();
                for _ in 0..dice.roll(3) {
                    let call = l.call_tool(&t, &a(), "looking", "read", "{}").unwrap();
                    l.finish_tool(&t, &call, ToolStatus::Done, "output").unwrap();
                }
                let outcome = [TurnOutcome::Done, TurnOutcome::Failed, TurnOutcome::Cancelled][dice.roll(3)];
                l.end_turn(&t, &turn, &a(), &format!("answer {n}"), outcome, "").unwrap();
            }
        }
    }
    threads
}

#[test]
fn the_views_are_always_what_the_events_say() {
    for seed in 1..=12 {
        let mut l = Ledger::in_memory().unwrap();
        let threads = use_at_random(&mut l, &mut Dice(seed), 120);
        let before = views::dump(&l.conn);
        l.rebuild_views().unwrap();
        assert_eq!(views::dump(&l.conn), before, "seed {seed}");
        for t in &threads {
            let entries = l.entries(t).unwrap();
            assert!(entries.windows(2).all(|w| w[0].seq < w[1].seq), "seed {seed}: in order, each once");
            let first_own = entries.iter().position(|e| !e.inherited).unwrap_or(entries.len());
            assert!(entries[first_own..].iter().all(|e| !e.inherited), "seed {seed}: the shared part comes first");
        }
    }
}

#[test]
fn search_finds_titles_and_messages_in_both_languages() {
    let mut l = Ledger::in_memory().unwrap();
    let p = l.add_project("p", None).unwrap();
    let hindi = l.start_thread(&p, Some(a())).unwrap();
    ask(&mut l, &hindi, "फ़ाइल कैसे खोलें?", "मेन्यू में जाएं और ‘खोलें’ चुनें।");
    let english = l.start_thread(&p, Some(a())).unwrap();
    ask(&mut l, &english, "Why does parse_config() fail?", "The path holds a Café accent.");
    let find = |l: &Ledger, q: &str| l.search(q, 10).unwrap().into_iter().map(|h| h.thread).collect::<Vec<_>>();
    for (typed, wanted) in [
        ("फ़ाइल", &hindi),
        ("फाइल", &hindi),
        ("\u{095E}ाइल", &hindi),
        ("खोल", &hindi),
        ("मेन्यू चुनें", &hindi),
        ("PARSE", &english),
        ("parse_config()", &english),
        ("cafe", &english),
        ("config accen", &english),
    ] {
        let expected: &[ThreadId] = if typed == "config accen" { &[] } else { std::slice::from_ref(wanted) };
        assert_eq!(find(&l, typed), expected, "{typed}: all words in one message or title");
    }
    for nothing in ["", "  ", "\"", "*", "zebra", "ाइल", "body:parse AND"] {
        assert_eq!(find(&l, nothing), [], "{nothing}");
    }
    let hit = &l.search("चुनें", 10).unwrap()[0];
    assert_eq!((hit.title.as_str(), hit.message.is_some()), ("फ़ाइल कैसे खोलें?", true));
    assert!(hit.excerpt.contains("चुनें"));

    l.append(&[Event::ThreadRenamed { thread: english.clone(), title: "Zebra".into() }]).unwrap();
    assert_eq!(l.search("zebra", 10).unwrap(), [Hit { thread: english.clone(), title: "Zebra".into(), message: None, excerpt: String::new() }]);
    ask(&mut l, &hindi, "zebra too", "yes");
    assert_eq!(find(&l, "zebra"), [hindi, english], "the newest match first");
    assert_eq!(l.search("zebra", 1).unwrap().len(), 1);
}

// ---- The schema ----

/// A ledger as version 1 wrote it, kept as text so today's code cannot change it. Two projects would
/// add nothing: what counts is that old events open and give the same conversation for ever. Texts in it
/// go over several lines, so the line endings of the checkout must not count.
const VERSION_1: &str = include_str!("../../tests/ledger-v1.sql");

#[test]
fn a_ledger_of_version_1_opens_with_everything_in_it() {
    let dir = Folder::new("v1");
    Connection::open(dir.file()).unwrap().execute_batch(&VERSION_1.replace("\r\n", "\n")).unwrap();
    let mut l = Ledger::open(&dir.file()).unwrap();
    let project = l.projects().unwrap().remove(0);
    assert_eq!((project.name.as_str(), project.folder.as_deref()), ("पुराना काम", Some("/work/old")));
    let threads = l.threads(&project.id, false).unwrap();
    assert_eq!(threads.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), ["Second way", "Old question"]);
    assert_eq!(texts(&l, &threads[1].id), ["Old question\nwith two lines", "Let me look.", "Old answer"]);
    assert_eq!(texts(&l, &threads[0].id), ["Old question\nwith two lines", "other way"]);
    assert_eq!(l.recovered(), 1, "its last turn was cut off");
    assert_eq!(threads[1].model, Some(b()));
    ask(&mut l, &threads[1].id, "new", "answer");
    assert_eq!(l.search("two lines", 5).unwrap().len(), 1);
}

#[test]
fn views_of_another_version_are_worked_out_again() {
    let dir = Folder::new("views");
    let before = {
        let mut l = Ledger::open(&dir.file()).unwrap();
        use_at_random(&mut l, &mut Dice(7), 60);
        views::dump(&l.conn)
    };
    {
        let raw = Connection::open(dir.file()).unwrap();
        raw.execute_batch("UPDATE ledger_meta SET value = 0 WHERE key = 'views'; DROP TABLE messages; DELETE FROM search; ALTER TABLE threads ADD COLUMN old TEXT;").unwrap();
    }
    assert_eq!(views::dump(&Ledger::open(&dir.file()).unwrap().conn), before);
}

#[test]
fn a_step_is_taken_once_and_a_failing_one_changes_nothing() {
    let dir = Folder::new("steps");
    let before = {
        let mut l = Ledger::open(&dir.file()).unwrap();
        use_at_random(&mut l, &mut Dice(3), 30);
        views::dump(&l.conn)
    };
    let fine: schema::Step = |tx| tx.execute_batch("CREATE TABLE second (x INTEGER) STRICT");
    let broken: schema::Step = |tx| tx.execute_batch("CREATE TABLE third (x INTEGER) STRICT; INSERT INTO nowhere VALUES (1)");
    let version = |dir: &Folder| -> (i64, i64) {
        let raw = Connection::open(dir.file()).unwrap();
        let v = raw.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        (v, raw.query_row("SELECT count(*) FROM sqlite_schema WHERE name IN ('second', 'third')", [], |r| r.get(0)).unwrap())
    };
    let first = schema::STEPS[0];
    assert!(Ledger::open_with(&dir.file(), system_clock, &[first, fine, broken]).is_err());
    assert_eq!(version(&dir), (1, 0), "the good step before the broken one is undone too");
    for _ in 0..2 {
        assert_eq!(views::dump(&Ledger::open_with(&dir.file(), system_clock, &[first, fine]).unwrap().conn), before);
        assert_eq!(version(&dir), (2, 1));
    }
    let newer = fs::read(dir.file()).unwrap();
    assert!(matches!(Ledger::open(&dir.file()), Err(LedgerError::TooNew { found: 2, newest: 1 })));
    assert!(fs::read(dir.file()).unwrap() == newer, "a newer ledger is left as it is");
}

#[test]
fn files_of_others_are_refused_and_left_alone() {
    let dir = Folder::new("others");
    Connection::open(dir.file()).unwrap().execute_batch("CREATE TABLE events (x)").unwrap();
    let before = fs::read(dir.file()).unwrap();
    assert!(matches!(Ledger::open(&dir.file()), Err(LedgerError::NotALedger)));
    assert!(fs::read(dir.file()).unwrap() == before);
    let text = dir.0.join("text.db");
    fs::write(&text, "not a database, but long enough to look at: ".repeat(40)).unwrap();
    assert!(matches!(Ledger::open(&text), Err(LedgerError::NotALedger)));
}

#[test]
fn an_event_that_cannot_be_read_is_named_not_skipped() {
    let dir = Folder::new("bad-event");
    drop(Ledger::open(&dir.file()).unwrap());
    let raw = Connection::open(dir.file()).unwrap();
    raw.execute_batch("INSERT INTO events(at_ms, version, payload) VALUES (0, 99, ''); DELETE FROM ledger_meta;").unwrap();
    drop(raw);
    assert!(matches!(Ledger::open(&dir.file()), Err(LedgerError::BadEvent { seq: 1, .. })));
}

#[test]
fn a_second_app_is_told_that_the_ledger_is_in_use() {
    let dir = Folder::new("in-use");
    let first = Ledger::open(&dir.file()).unwrap();
    assert!(matches!(Ledger::open(&dir.file()), Err(LedgerError::InUse)));
    drop(first);
    assert!(Ledger::open(&dir.file()).is_ok());
}

#[cfg(unix)]
#[test]
fn only_this_user_can_read_the_files() {
    use std::os::unix::fs::PermissionsExt;
    let dir = Folder::new("mode");
    let mut l = Ledger::open(&dir.file()).unwrap();
    l.add_project("p", None).unwrap();
    for file in fs::read_dir(&dir.0).unwrap() {
        let file = file.unwrap();
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o077, 0, "{:?}", file.path());
    }
}

#[test]
fn titles_are_short_and_whole() {
    assert_eq!(title_from("  \n\n  क्षत्रिय  \nx"), "क्षत्रिय");
    let long = title_from(&"त्रि".repeat(100));
    assert_eq!(long, format!("{}…", "त्रि".repeat(TITLE_LENGTH)));
    assert_eq!(title_from("   "), "");
}

// ---- Crashes ----

/// The other half of the crash test: started again as its own process, it writes turns until it is
/// killed and says after each command which one is safe.
#[test]
#[ignore = "started by a_killed_app_loses_nothing_it_said_was_saved"]
fn crash_writer() {
    let Some(path) = std::env::var_os("KS_CODE_CRASH_LEDGER") else { return };
    use std::io::Write;
    let mut l = Ledger::open(Path::new(&path)).unwrap();
    let project = match l.projects().unwrap().pop() {
        Some(p) => p.id,
        None => l.add_project("p", None).unwrap(),
    };
    let thread = match l.threads(&project, false).unwrap().pop() {
        Some(t) => t.id,
        None => l.start_thread(&project, Some(a())).unwrap(),
    };
    let start = l.entries(&thread).unwrap().len();
    for n in start..start + 1_000_000 {
        let turn = l.begin_turn(&thread, &format!("q{n} {}", "लंबा ".repeat(400)), &a()).unwrap();
        writeln!(std::io::stdout(), "saved q{n} ").unwrap();
        l.end_turn(&thread, &turn, &a(), &format!("a{n} {}", "x".repeat(3000)), TurnOutcome::Done, "").unwrap();
        writeln!(std::io::stdout(), "saved a{n} ").unwrap();
    }
}

#[test]
fn a_killed_app_loses_nothing_it_said_was_saved() {
    use std::io::{BufRead, BufReader};
    let dir = Folder::new("crash");
    let mut saved: Vec<String> = Vec::new();
    for round in 0..6usize {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["ledger::tests::crash_writer", "--exact", "--ignored", "--nocapture"])
            .env("KS_CODE_CRASH_LEDGER", dir.file())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let heard = |line: std::io::Result<String>| line.ok().and_then(|l| l.split_once("saved ").map(|(_, w)| w.to_owned()));
        let stop = saved.len() + 15 + round * 7;
        while saved.len() < stop {
            let line = lines.next().expect("the writer stopped by itself");
            saved.extend(heard(line));
        }
        child.kill().unwrap(); // SIGKILL: no cleanup of any kind, in the middle of the next write
        child.wait().unwrap();
        saved.extend(lines.filter_map(heard));

        let mut l = Ledger::open(&dir.file()).unwrap();
        let sound: String = l.conn.query_row("PRAGMA integrity_check", [], |r| r.get(0)).unwrap();
        assert_eq!(sound, "ok");
        let project = l.projects().unwrap().remove(0);
        let thread = l.threads(&project.id, false).unwrap().remove(0);
        let there = texts(&l, &thread.id);
        for s in &saved {
            assert_eq!(there.iter().filter(|t| t.starts_with(s.as_str())).count(), 1, "{s} in round {round}");
        }
        assert!(there.len() <= saved.len() + 2, "at most the command that was running is more");
        let open: i64 = l.conn.query_row("SELECT count(*) FROM turns WHERE outcome IS NULL", [], |r| r.get(0)).unwrap();
        assert_eq!(open, 0, "a cut off turn is marked as interrupted");
        let before = views::dump(&l.conn);
        l.rebuild_views().unwrap();
        assert_eq!(views::dump(&l.conn), before);
        // What was written but not said counts from now on.
        saved = there.iter().map(|t| format!("{} ", t.split(' ').next().unwrap())).collect();
    }
}
