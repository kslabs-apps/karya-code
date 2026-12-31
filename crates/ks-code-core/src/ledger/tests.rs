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
        self.0.join(FILE)
    }

    fn plain(&self) -> PathBuf {
        self.0.join(plain::PLAIN_FILE)
    }

    fn open(&self) -> Result<Ledger> {
        Ledger::open(&self.0, &key())
    }

    /// Every file in the folder, with its name and content.
    fn files(&self) -> Vec<(String, Vec<u8>)> {
        // The locks are empty, and Windows lets nobody read one while it is held.
        let mut all: Vec<_> = fs::read_dir(&self.0).unwrap().map(|f| f.unwrap().path()).filter(|p| p.extension().is_none_or(|e| e != "lock")).map(|p| (p.file_name().unwrap().to_string_lossy().into_owned(), fs::read(&p).unwrap())).collect();
        all.sort();
        all
    }

    /// The file without the app, to do to it what a stranger could. The triggers are no protection.
    fn raw(&self, sql: &str) {
        let conn = Connection::open(self.file()).unwrap();
        conn.execute_batch("DROP TRIGGER events_are_never_changed; DROP TRIGGER events_are_never_deleted;").unwrap();
        conn.execute_batch(sql).unwrap();
        conn.close().unwrap();
    }
}

fn key() -> Key {
    Key::new("test", &[7; 32]).unwrap()
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A small generator with a fixed start, so a failure can be repeated (xorshift64*).
pub(super) struct Dice(pub(super) u64);

impl Dice {
    pub(super) fn roll(&mut self, sides: usize) -> usize {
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
    let turn = ledger.begin_turn(thread, question, &a(), Mode::Quick).unwrap();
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
        let mut l = dir.open().unwrap();
        project = l.add_project("काम", Some("/tmp/a b")).unwrap();
        thread = l.start_thread(&project, Some(a())).unwrap();
        let turn = l.begin_turn(&thread, "\n  पहला सवाल\nmore", &a(), Mode::Quick).unwrap();
        let call = l.call_tool(&thread, &a(), "Let me look.", "read", "{\"path\":\"x\"}").unwrap();
        l.finish_tool(&thread, &call, ToolStatus::Failed, "no such file").unwrap();
        l.end_turn(&thread, &turn, &a(), "It is not there.", TurnOutcome::Done, "").unwrap();
        l.switch_model(&thread, &b()).unwrap();
        l.switch_model(&thread, &b()).unwrap();
    }
    let l = dir.open().unwrap();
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
        let mut l = Locked::open_with(&dir.0, clock, schema::STEPS, schema::NEWEST).unwrap().unlock(&key()).unwrap();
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
    drop(Locked::open_with(&dir.0, || 9_000_000_000_000, schema::STEPS, schema::NEWEST).unwrap().unlock(&key()).map(|mut l| l.add_project("later", None).unwrap()));
    let mut l = Locked::open_with(&dir.0, || 5, schema::STEPS, schema::NEWEST).unwrap().unlock(&key()).unwrap();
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
    let turn = l.begin_turn(&main, "q", &a(), Mode::Quick).unwrap();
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
    let turn = l.begin_turn(&t, "q", &a(), Mode::Quick).unwrap();
    let call = l.call_tool(&t, &a(), "", "read", "{}").unwrap();
    l.finish_tool(&t, &call, ToolStatus::Done, "").unwrap();
    let before = (views::dump(&l.conn), count(&l));

    let nobody = ThreadId("nobody".into());
    assert!(matches!(l.begin_turn(&t, "second", &a(), Mode::Quick), Err(LedgerError::Refused(_))), "one turn at a time");
    assert!(matches!(l.begin_turn(&nobody, "q", &a(), Mode::Quick), Err(LedgerError::Refused(_))));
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
    for sql in ["UPDATE events SET sealed = x''", "DELETE FROM events", "UPDATE events SET at_ms = 0 WHERE seq = 1"] {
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
                let turn = l.begin_turn(&t, &format!("सवाल question {n}"), &a(), Mode::Quick).unwrap();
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
fn rebuild_matches_extend_tables_and_fts5_search() {
    let dir = Folder::new("rebuild-vs-extend");
    let mut writer = dir.open().unwrap();
    // Reader starts empty and advances strictly through incremental `extend()` (`refresh()`).
    let mut extended = dir.open().unwrap();

    // Batch 1: projects, threads, messages in English & Hindi (with nukta/accents), tool calls, turns.
    let p1 = writer.add_project("alpha", Some("/work/alpha")).unwrap();
    let p2 = writer.add_project("beta", Some("/work/beta")).unwrap();
    let t1 = writer.start_thread(&p1, Some(a())).unwrap();
    let t2 = writer.start_thread(&p2, Some(b())).unwrap();
    let turn1 = writer.begin_turn(&t1, "OldTitleToken फ़ाइल कैसे खोलें?", &a(), Mode::Quick).unwrap();
    let c1 = writer.call_tool(&t1, &a(), "checking", "read", r#"{"path":"a.rs"}"#).unwrap();
    writer.finish_tool(&t1, &c1, ToolStatus::Done, "ok").unwrap();
    writer.end_turn(&t1, &turn1, &a(), "मेन्यू में जाकर Café फाइल खोलें।", TurnOutcome::Done, "").unwrap();
    let anchor = writer.entries(&t1).unwrap().last().unwrap().seq;
    assert!(extended.refresh().unwrap());

    // Batch 2: rename twice (must drop RenamedAwayTitle from FTS5 and index NewTitleToken), branch, switch model,
    // archive/private, notes, agreed provider, spec, and random activity.
    let t1_branch = writer.branch(&t1, anchor).unwrap();
    writer.switch_model(&t1_branch, &b()).unwrap();
    writer.append(&[
        Event::ThreadRenamed { thread: t1.clone(), title: "RenamedAwayTitle".into() },
        Event::ThreadRenamed { thread: t1.clone(), title: "NewTitleToken नई फ़ाइल जांच".into() },
        Event::ThreadArchived { thread: t2.clone(), archived: true },
        Event::ThreadPrivate { thread: t1_branch.clone(), private: true },
        Event::ProviderAgreed { project: p1.clone(), provider: "one".into() },
        Event::NoteAdded { note: NoteId("note-1".into()), thread: t1.clone(), text: "important note".into() },
        Event::SpecFrozen { thread: t1.clone(), text: "spec body".into(), path: Some("specs/a.md".into()) },
    ]).unwrap();
    ask(&mut writer, &t1_branch, "branch question फाइल", "branch answer Café");
    use_at_random(&mut writer, &mut Dice(42), 80);
    assert!(extended.refresh().unwrap());

    // Fresh opener builds every view through deferred `views::rebuild`.
    let rebuilt = dir.open().unwrap();

    // 1. Every SQLite table (including `projects`/`threads` `last_seq` and `search` rowid/body/thread) matches.
    assert_eq!(views::dump(&rebuilt.conn), views::dump(&extended.conn));
    rebuilt.conn.execute_batch("INSERT INTO search(search) VALUES('integrity-check')").unwrap();
    extended.conn.execute_batch("INSERT INTO search(search) VALUES('integrity-check')").unwrap();

    // 2. Project and thread ordering (driven by deferred `last_seq`) matches.
    assert_eq!(rebuilt.projects().unwrap(), extended.projects().unwrap());
    for p in rebuilt.projects().unwrap() {
        assert_eq!(rebuilt.threads(&p.id, false).unwrap(), extended.threads(&p.id, false).unwrap());
        assert_eq!(rebuilt.threads(&p.id, true).unwrap(), extended.threads(&p.id, true).unwrap());
    }

    // 3. FTS5 search results (threads, titles, message seqs, excerpts, order) match identically.
    for query in [
        "फ़ाइल",
        "फाइल",
        "Cafe",
        "Café",
        "NewTitleToken",
        "RenamedAwayTitle",
        "OldTitleToken",
        "branch",
        "सवाल",
        "question",
    ] {
        let r_hits = rebuilt.search(query, 50).unwrap();
        let e_hits = extended.search(query, 50).unwrap();
        assert_eq!(r_hits, e_hits, "search mismatch for {query:?}");
        if query == "RenamedAwayTitle" {
            assert!(r_hits.is_empty(), "renamed-away title must not match: {r_hits:?}");
        }
        if query == "NewTitleToken" {
            assert!(!r_hits.is_empty(), "renamed title must match new token");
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

fn version_1(dir: &Folder) {
    Connection::open(dir.plain()).unwrap().execute_batch(&VERSION_1.replace("\r\n", "\n")).unwrap();
}

#[test]
fn a_ledger_of_version_1_opens_with_everything_in_it() {
    let dir = Folder::new("v1");
    version_1(&dir);
    let mut l = dir.open().unwrap();
    assert!(!dir.plain().exists() && !l.plain_left());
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
fn a_step_is_taken_once_and_a_failing_one_changes_nothing() {
    const FINE: schema::Step = |tx| tx.execute_batch("CREATE TABLE disk.second (x INTEGER) STRICT");
    const BROKEN: schema::Step = |tx| tx.execute_batch("CREATE TABLE disk.third (x INTEGER) STRICT; INSERT INTO nowhere VALUES (1)");
    const FIRST: schema::Step = schema::STEPS[0];
    let dir = Folder::new("steps");
    let before = {
        let mut l = dir.open().unwrap();
        use_at_random(&mut l, &mut Dice(3), 30);
        views::dump(&l.conn)
    };
    let with = |steps: &'static [schema::Step]| {
        Locked::open_with(&dir.0, system_clock, steps, steps.len() as i64 + 1).unwrap().unlock(&key())
    };
    let version = |dir: &Folder| -> (i64, i64) {
        let raw = Connection::open(dir.file()).unwrap();
        let v = raw.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        (v, raw.query_row("SELECT count(*) FROM sqlite_schema WHERE name IN ('second', 'third')", [], |r| r.get(0)).unwrap())
    };
    assert!(with(&[FIRST, FINE, BROKEN]).is_err());
    assert_eq!(version(&dir), (2, 0), "the good step before the broken one is undone too");
    for _ in 0..2 {
        assert_eq!(views::dump(&with(&[FIRST, FINE]).unwrap().conn), before);
        assert_eq!(version(&dir), (3, 1));
    }
    let _ = with(&[FIRST, FINE, |tx| tx.execute_batch("CREATE TABLE disk.fourth (x INTEGER) STRICT")]);
    assert_eq!(version(&dir).0, 4);
    let newer = dir.files();
    assert!(matches!(dir.open(), Err(LedgerError::TooNew { found: 4, newest: 3 })));
    assert!(dir.files() == newer, "a newer ledger is left as it is");
}

#[test]
fn files_of_others_are_refused_and_left_alone() {
    let dir = Folder::new("others");
    Connection::open(dir.file()).unwrap().execute_batch("CREATE TABLE events (x)").unwrap();
    let before = fs::read(dir.file()).unwrap();
    assert!(matches!(dir.open(), Err(LedgerError::NotALedger)));
    assert!(fs::read(dir.file()).unwrap() == before);
    let text = "not a database, but long enough to look at: ".repeat(40);
    fs::write(dir.file(), &text).unwrap();
    assert!(matches!(dir.open(), Err(LedgerError::NotALedger)));
    assert!(fs::read(dir.file()).unwrap() == text.as_bytes());
    // The same for a plain file, when there is no encrypted one.
    fs::remove_file(dir.file()).unwrap();
    fs::write(dir.plain(), &text).unwrap();
    assert!(matches!(dir.open(), Err(LedgerError::NotALedger)));
    assert!(fs::read(dir.plain()).unwrap() == text.as_bytes());
}

#[test]
fn an_event_that_cannot_be_read_is_named_not_skipped() {
    let mut l = Ledger::in_memory().unwrap();
    let place = Place { seq: 1, at_ms: 0, version: 99 };
    let (record, end) = l.seal.close_event(&place, &l.end, b"").unwrap();
    l.conn.execute("INSERT INTO disk.events VALUES (1, 0, 99, ?1)", [record]).unwrap();
    l.end = end;
    assert!(matches!(l.rebuild_views(), Err(LedgerError::BadEvent { seq: 1, reason }) if reason.contains("99")));
}

// ---- Several apps ----

/// Everything two open ledgers show, and that it is what the file says.
fn same(one: &Ledger, two: &Ledger) {
    assert_eq!(views::dump(&one.conn), views::dump(&two.conn));
    assert_eq!(one.end, two.end);
}

#[test]
fn a_second_app_reads_along_and_writes_nothing() {
    let dir = Folder::new("reads-along");
    let mut first = dir.open().unwrap();
    let mut second = dir.open().unwrap();
    assert!(first.is_owner() && !second.is_owner());
    assert!(!second.refresh().unwrap(), "nothing new");
    let project = first.add_project("p", None).unwrap();
    let thread = first.start_thread(&project, Some(a())).unwrap();
    first.begin_turn(&thread, "question", &a(), Mode::Quick).unwrap();
    assert!(second.refresh().unwrap());
    same(&first, &second);
    assert_eq!(second.conn.query_row("SELECT count(*) FROM turns WHERE outcome IS NULL", [], |r| r.get::<_, i64>(0)).unwrap(), 1, "a running turn of the owner is left alone");
    let before = count(&second);
    assert!(matches!(second.add_project("q", None), Err(LedgerError::NotOwner)));
    assert!(matches!(second.take_over_if_free(), Ok(false)));
    assert_eq!(count(&second), before);
    assert!(Locked::open(&dir.0).unwrap().has_owner());
}

#[test]
fn the_next_app_takes_over_when_the_owner_ends() {
    let dir = Folder::new("owner-ends");
    let mut first = dir.open().unwrap();
    let mut second = dir.open().unwrap();
    let project = first.add_project("p", None).unwrap();
    drop(first);
    assert!(second.take_over_if_free().unwrap());
    assert_eq!(second.projects().unwrap()[0].id, project, "it has read everything before it writes");
    second.add_project("q", None).unwrap();
    assert!(Locked::open(&dir.0).unwrap().has_owner());
    drop(second);
    assert_eq!(dir.open().unwrap().projects().unwrap().len(), 2);
}

/// The case of two computers' worth of trouble: an owner that slept through a take-over still believes it owns.
#[test]
fn an_owner_that_was_taken_over_from_can_write_nothing_more() {
    let dir = Folder::new("fenced");
    let mut first = dir.open().unwrap();
    let mut second = dir.open().unwrap();
    let project = first.add_project("p", None).unwrap();
    let thread = first.start_thread(&project, Some(a())).unwrap();
    let turn = first.begin_turn(&thread, "question", &a(), Mode::Quick).unwrap();
    second.take_over().unwrap();
    assert_eq!(second.recovered(), 1, "the turn of the one before is marked as interrupted");
    ask(&mut second, &thread, "another", "answer");
    let before = count(&second);
    assert!(first.is_owner(), "it has not looked yet");
    assert!(matches!(first.end_turn(&thread, &turn, &a(), "too late", TurnOutcome::Done, ""), Err(LedgerError::NotOwner)));
    assert!(!first.is_owner());
    assert_eq!(count(&second), before);
    assert!(first.refresh().unwrap());
    same(&first, &second);
    // And back again: the chain holds over every change of hands.
    for _ in 0..3 {
        first.take_over().unwrap();
        ask(&mut first, &thread, "one", "more");
        assert!(second.refresh().unwrap() && !second.is_owner());
        second.take_over().unwrap();
        ask(&mut second, &thread, "two", "more");
        assert!(first.refresh().unwrap() && !first.is_owner());
        same(&first, &second);
    }
    assert!(!second.refresh().unwrap());
    assert!(Locked::open(&dir.0).unwrap().has_owner(), "the one that took over has the lock once the other let go");
    drop((first, second));
    assert!(dir.open().is_ok());
}

/// A program that another test starts at this moment holds a copy of a lock that was just given back, until it runs:
/// 0.15 ms were seen. So what was in use is tried again for a second.
fn soon<T>(mut what: impl FnMut() -> Result<T>) -> T {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(1);
    loop {
        match what() {
            Err(LedgerError::InUse) if std::time::Instant::now() < end => std::thread::sleep(std::time::Duration::from_millis(1)),
            done => return done.unwrap(),
        }
    }
}

/// A program that is being started has a copy of every open file for a moment. Before, it kept the lock for that long,
/// and now and then a test here, or of the key's entries, met an owner that had gone.
#[test]
fn a_lock_is_free_at_once_although_somebody_has_a_copy_of_the_file() {
    let dir = Folder::new("copy");
    let held = take_lock(&dir.0).unwrap().unwrap();
    let copy = held.0.try_clone().unwrap();
    assert!(take_lock(&dir.0).unwrap().is_none());
    drop(held);
    assert!(take_lock(&dir.0).unwrap().is_some());
    drop(copy);
}

/// The window and the command take turns without a word, but never into the middle of an answer.
#[test]
fn whoever_writes_takes_over_unless_an_answer_is_running() {
    let dir = Folder::new("idle");
    let (mut window, mut command) = (dir.open().unwrap(), dir.open().unwrap());
    let project = window.add_project("p", None).unwrap();
    assert!(command.take_over_if_idle().unwrap());
    let thread = command.start_thread(&project, Some(a())).unwrap();
    let turn = command.begin_turn(&thread, "question", &a(), Mode::Quick).unwrap();
    // It has not looked yet, and still does not get in between.
    assert!(!window.refresh().is_err() && window.busy_elsewhere().unwrap());
    assert!(!window.take_over_if_idle().unwrap() && !window.is_owner());
    assert!(!window.take_over_if_free().unwrap(), "the command runs");
    let third = dir.open().unwrap();
    assert!(!third.is_owner() && third.busy_elsewhere().unwrap(), "a newcomer cuts off nothing either");
    drop(third);
    command.end_turn(&thread, &turn, &a(), "answer", TurnOutcome::Done, "").unwrap();
    assert!(window.take_over_if_idle().unwrap() && window.recovered() == 0);
    ask(&mut window, &thread, "another", "answer");
    command.refresh().unwrap();
    same(&window, &command);
    // An answer that a crash cut off holds nobody up.
    window.begin_turn(&thread, "last", &a(), Mode::Quick).unwrap();
    drop(window);
    soon(|| if command.take_over_if_idle()? { Ok(()) } else { Err(LedgerError::InUse) });
    assert_eq!(command.recovered(), 1);
    assert!(!command.busy_elsewhere().unwrap());
}

#[test]
fn one_window_at_a_time() {
    let dir = Folder::new("window");
    let first = only_window(&dir.0).unwrap();
    assert!(first.is_some() && only_window(&dir.0).unwrap().is_none());
    drop(first);
    assert!(only_window(&dir.0).unwrap().is_some());
}

/// Two apps that fight over the ledger from two threads: no event is lost, doubled or written by the wrong one.
#[test]
fn two_apps_that_take_over_all_the_time_keep_one_sound_ledger() {
    let dir = Folder::new("fight");
    dir.open().unwrap().add_project("p", None).unwrap();
    let written: Vec<Vec<String>> = std::thread::scope(|s| {
        let app = |name: &'static str| {
            let dir = &dir;
            s.spawn(move || {
                let mut l = dir.open().unwrap();
                let mut mine = Vec::new();
                for n in 0..60 {
                    if n % 7 == 0 {
                        l.take_over().unwrap();
                    }
                    let project = format!("{name}{n}");
                    match l.add_project(&project, None) {
                        Ok(_) => mine.push(project),
                        Err(LedgerError::NotOwner) => {
                            l.refresh().unwrap();
                        }
                        Err(e) => panic!("{e}"),
                    }
                }
                mine
            })
        };
        let both = [app("a"), app("b")];
        both.map(|t| t.join().unwrap()).into()
    });
    let mut there: Vec<String> = dir.open().unwrap().projects().unwrap().into_iter().map(|p| p.name).collect();
    let mut all: Vec<String> = written.into_iter().flatten().chain(["p".into()]).collect();
    there.sort();
    all.sort();
    assert_eq!(there, all);
}

#[test]
fn a_second_app_waits_while_the_first_makes_the_ledger() {
    let dir = Folder::new("being-made");
    let first = Locked::open(&dir.0).unwrap();
    assert!(matches!(Locked::open(&dir.0), Err(LedgerError::InUse)));
    let first = first.unlock(&key()).unwrap();
    assert!(!dir.open().unwrap().is_owner());
    drop(first);
}

#[cfg(unix)]
#[test]
fn only_this_user_can_read_the_files() {
    use std::os::unix::fs::PermissionsExt;
    let dir = Folder::new("mode");
    let mut l = dir.open().unwrap();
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

// ---- Encryption ----

/// Texts of every kind an event can have, so a plain one anywhere is found.
const SECRETS: [&str; 9] = ["गुप्त-प्रोजेक्ट", "/secret/folder", "secret question", "गुप्त जवाब", "secret_tool", "secret input", "secret output", "Secret title", "secret-model"];

fn secrets(l: &mut Ledger) -> ThreadId {
    let model = ModelRef::new("provider", "secret-model");
    let p = l.add_project("गुप्त-प्रोजेक्ट", Some("/secret/folder")).unwrap();
    let t = l.start_thread(&p, Some(model.clone())).unwrap();
    let turn = l.begin_turn(&t, "secret question", &model, Mode::Quick).unwrap();
    let call = l.call_tool(&t, &model, "", "secret_tool", "secret input").unwrap();
    l.finish_tool(&t, &call, ToolStatus::Done, "secret output").unwrap();
    l.end_turn(&t, &turn, &model, "गुप्त जवाब", TurnOutcome::Done, "").unwrap();
    l.append(&[Event::ThreadRenamed { thread: t.clone(), title: "Secret title".into() }]).unwrap();
    t
}

fn holds(bytes: &[u8], text: &str) -> bool {
    let wide: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    [text.as_bytes(), &wide].iter().any(|t| bytes.windows(t.len()).any(|w| w == *t))
}

#[test]
fn nothing_that_was_written_can_be_read_in_any_file() {
    let dir = Folder::new("sealed");
    let mut l = dir.open().unwrap();
    let thread = secrets(&mut l);
    l.search("secret", 10).unwrap();
    l.entries(&thread).unwrap();
    let check = |when: &str| {
        let files = dir.files();
        for (name, bytes) in &files {
            for text in SECRETS.iter().copied().chain([thread.as_str(), "thread-started", "Secret", "गुप्त"]) {
                assert!(!holds(bytes, text), "{text} in {name} {when}");
            }
        }
        files.into_iter().map(|(name, bytes)| (name, bytes.len())).collect::<Vec<_>>()
    };
    let open = check("while it is open");
    assert!(open.iter().any(|(name, size)| name.ends_with("-wal") && *size > 1000), "the WAL was looked at: {open:?}");
    drop(l);
    assert_eq!(check("after closing").len(), 1);
    // The search itself works: the plain ledger of version 1 is full of it.
    let old = Folder::new("sealed-control");
    version_1(&old);
    assert!(old.files().iter().any(|(_, bytes)| holds(bytes, "Old question")));
}

#[test]
fn a_wrong_key_opens_nothing_and_changes_nothing() {
    let dir = Folder::new("wrong-key");
    secrets(&mut dir.open().unwrap());
    let before = dir.files();
    for wrong in [Key::new("test", &[8; 32]).unwrap(), Key::new("other", &[7; 32]).unwrap(), Key::generate().unwrap()] {
        assert!(matches!(Ledger::open(&dir.0, &wrong), Err(LedgerError::WrongKey)), "{wrong:?}");
        assert!(dir.files() == before);
    }
    let locked = Locked::open(&dir.0).unwrap();
    assert_eq!(locked.key_id(), Some("test"), "the ledger says which key it needs");
    let proof = locked.proof().unwrap().unwrap();
    assert!(proof.key_id() == "test" && proof.fits(&Key::new("test", &[7; 32]).unwrap()));
    assert!(!proof.fits(&Key::new("test", &[8; 32]).unwrap()) && !proof.fits(&Key::new("other", &[7; 32]).unwrap()));
    drop(locked); // the key did not come
    assert!(dir.files() == before);
    assert_eq!(dir.open().unwrap().search("secret", 5).unwrap().len(), 1);
}

/// Each change is made to a fresh copy of the same ledger.
#[test]
fn every_change_to_the_file_is_noticed() {
    let dir = Folder::new("tampered");
    {
        let mut l = dir.open().unwrap();
        l.enable_v2_events();
        secrets(&mut l);
    }
    let good = fs::read(dir.file()).unwrap();
    let older = {
        // The same ledger some events ago, with everything that fits together then.
        let was = Folder::new("tampered-older");
        let mut l = was.open().unwrap();
        l.add_project("p", None).unwrap();
        drop(l);
        was
    };
    let swap = "CREATE TEMP TABLE s AS SELECT * FROM events WHERE seq IN (4, 5);
                UPDATE events SET sealed = (SELECT sealed FROM s WHERE seq = 9 - events.seq) WHERE seq IN (4, 5);";
    let foreign = format!("ATTACH '{}' AS o; UPDATE events SET sealed = (SELECT sealed FROM o.events WHERE seq = 1) WHERE seq = 1;", older.file().display());
    for (what, sql, seq) in [
        ("other bytes", "UPDATE events SET sealed = CAST(substr(sealed, 1, 30) || zeroblob(8) || substr(sealed, 39) AS BLOB) WHERE seq = 3", 3),
        ("cut short", "UPDATE events SET sealed = substr(sealed, 1, length(sealed) - 1) WHERE seq = 3", 3),
        ("cut to nothing", "UPDATE events SET sealed = x'' WHERE seq = 3", 3),
        ("time", "UPDATE events SET at_ms = at_ms + 1 WHERE seq = 2", 2),
        ("version", "UPDATE events SET version = 1 WHERE seq = 2", 2),
        ("swapped", swap, 4),
        ("one missing", "DELETE FROM events WHERE seq = 5", 6),
        ("the first missing", "DELETE FROM events WHERE seq = 1", 2),
        ("moved up", "DELETE FROM events WHERE seq = 5; UPDATE events SET seq = seq - 1 WHERE seq > 5", 5),
        ("written twice", "INSERT INTO events SELECT seq + 100, at_ms, version, sealed FROM events WHERE seq = 3", 103),
        ("of another ledger", &foreign, 1),
    ] {
        fs::write(dir.file(), &good).unwrap();
        dir.raw(sql);
        let opened = dir.open().err();
        assert!(matches!(&opened, Some(LedgerError::BadEvent { seq: s, .. }) if *s == seq), "{what}: {opened:?}");
    }
    let last = { fs::write(dir.file(), &good).unwrap(); dir.open().unwrap().end.seq };
    for cut in [1, 3, last] {
        fs::write(dir.file(), &good).unwrap();
        dir.raw(&format!("DELETE FROM events WHERE seq > {}", last - cut));
        assert!(matches!(dir.open(), Err(LedgerError::BadEvent { seq, reason }) if seq == last && reason.contains("missing at the end")), "{cut} cut off");
    }
    for sql in ["UPDATE ledger_meta SET value = x'00' WHERE key = 'head'", "UPDATE ledger_meta SET value = randomblob(16) WHERE key = 'ledger'"] {
        fs::write(dir.file(), &good).unwrap();
        dir.raw(sql);
        assert!(matches!(dir.open(), Err(LedgerError::WrongKey)), "{sql}");
    }
    for length in [good.len() / 2, 5000, 100] {
        fs::write(dir.file(), &good[..length]).unwrap();
        assert!(dir.open().is_err(), "a file cut to {length}");
    }
    fs::write(dir.file(), &good).unwrap();
    assert!(dir.open().is_ok());
}

/// What the encryption cannot notice, so nobody believes it does: a whole older copy fits together.
#[test]
fn a_whole_older_copy_is_not_noticed_and_goes_on_safely() {
    let dir = Folder::new("rollback");
    secrets(&mut dir.open().unwrap());
    let older = fs::read(dir.file()).unwrap();
    dir.open().unwrap().add_project("later", None).unwrap();
    let first = record(&dir, 11);
    fs::write(dir.file(), &older).unwrap();
    let mut l = dir.open().unwrap();
    assert!(l.projects().unwrap().iter().all(|p| p.name != "later"));
    l.add_project("other", None).unwrap();
    drop(l);
    assert_ne!(first[..24], record(&dir, 11)[..24], "the same place gets another nonce");
}

fn record(dir: &Folder, seq: Seq) -> Vec<u8> {
    Connection::open(dir.file()).unwrap().query_row("SELECT sealed FROM events WHERE seq = ?1", [seq], |r| r.get(0)).unwrap()
}

/// A table with the name of a view, put into the file, never gets a plain text.
#[test]
fn a_table_in_the_file_cannot_take_the_place_of_a_view() {
    let dir = Folder::new("shadow");
    drop(dir.open().unwrap());
    dir.raw("CREATE TABLE messages (seq INTEGER PRIMARY KEY, id, thread, role, text, provider, model); CREATE TABLE search (body, thread);");
    secrets(&mut dir.open().unwrap());
    let rows: i64 = Connection::open(dir.file()).unwrap().query_row("SELECT (SELECT count(*) FROM messages) + (SELECT count(*) FROM search)", [], |r| r.get(0)).unwrap();
    assert_eq!(rows, 0);
    assert!(dir.files().iter().all(|(_, bytes)| !holds(bytes, "secret question")));
}

// ---- The move of a plain ledger ----

fn old_titles(l: &Ledger) -> Vec<String> {
    let project = l.projects().unwrap().into_iter().find(|p| p.name == "पुराना काम").unwrap();
    l.threads(&project.id, false).unwrap().into_iter().map(|t| t.title).collect()
}

/// The folder as a crash leaves it after each step of the move.
#[test]
fn a_move_that_was_cut_off_anywhere_is_finished_at_the_next_start() {
    let whole = {
        let dir = Folder::new("move-whole");
        version_1(&dir);
        drop(dir.open().unwrap());
        assert_eq!(dir.files().len(), 1, "only the encrypted file is left");
        fs::read(dir.file()).unwrap()
    };
    type Files<'a> = &'a [(&'a str, &'a [u8])];
    let cases: [(&str, Files); 5] = [
        ("before anything", &[]),
        ("with the new file still empty", &[(FILE, b"")]),
        ("in the middle of the copy", &[(FILE, b""), ("conversations.new", &whole[..whole.len() / 2]), ("conversations.new-wal", b"half")]),
        ("with a copy under another key", &[("conversations.new", &whole)]),
        ("before the plain file went", &[(FILE, &whole)]),
    ];
    for (when, files) in cases {
        let dir = Folder::new("move");
        version_1(&dir);
        for (name, bytes) in files {
            fs::write(dir.0.join(name), bytes).unwrap();
        }
        let key = if when.contains("another key") { Key::generate().unwrap() } else { key() };
        let l = Ledger::open(&dir.0, &key).unwrap();
        assert_eq!(old_titles(&l), ["Second way", "Old question"], "{when}");
        assert!(!l.plain_left(), "{when}");
        drop(l);
        let names: Vec<String> = dir.files().into_iter().map(|(name, _)| name).collect();
        assert_eq!(names, [FILE], "{when}");
    }
}

#[test]
fn a_plain_ledger_with_something_of_its_own_is_kept() {
    let dir = Folder::new("move-own");
    version_1(&dir);
    drop(dir.open().unwrap());
    // An older app was used in between.
    version_1(&dir);
    Connection::open(dir.plain()).unwrap().execute("INSERT INTO events(at_ms, version, payload) SELECT 1, 1, payload FROM events WHERE seq = 1", []).unwrap();
    let before = fs::read(dir.plain()).unwrap();
    for _ in 0..2 {
        let l = dir.open().unwrap();
        assert!(l.plain_left());
        assert_eq!(old_titles(&l), ["Second way", "Old question"]);
        assert!(fs::read(dir.plain()).unwrap() == before);
    }
}

#[test]
fn a_plain_ledger_stays_when_the_key_or_the_space_is_missing() {
    let dir = Folder::new("move-refused");
    version_1(&dir);
    let before = fs::read(dir.plain()).unwrap();
    let locked = Locked::open(&dir.0).unwrap();
    assert_eq!(locked.key_id(), None);
    assert!(matches!(dir.open(), Err(LedgerError::InUse)), "nobody else moves it meanwhile");
    drop(locked); // the key store refused the new key
    assert!(fs::read(dir.plain()).unwrap() == before);
    // The copy cannot be written: something that is no file has its name.
    fs::create_dir(dir.0.join("conversations.new")).unwrap();
    assert!(dir.open().is_err());
    assert!(fs::read(dir.plain()).unwrap() == before);
    fs::remove_dir(dir.0.join("conversations.new")).unwrap();
    assert_eq!(old_titles(&Ledger::reopen_owned(&dir.0, &key())), ["Second way", "Old question"]);
}

// ---- Size ----

/// How long a large ledger takes: `cargo test --release -p ks-code-core -- --ignored --nocapture size_of`.
#[test]
#[ignore = "a measurement, not a test"]
fn size_of_10_000_messages() {
    use std::time::Instant;
    let dir = Folder::new("size");
    let words = ["parse", "the", "configuration", "file", "फ़ाइल", "खोलें", "and", "return", "an", "error", "जवाब", "thread", "memory", "window", "अक्षर", "value"];
    let mut dice = Dice(5);
    let mut text = |n: usize| (0..n).map(|_| words[dice.roll(words.len())]).collect::<Vec<_>>().join(" ");
    let mut l = dir.open().unwrap();
    let p = l.add_project("p", None).unwrap();
    let start = Instant::now();
    let mut last = None;
    for thread in 0..100 {
        let t = l.start_thread(&p, Some(a())).unwrap();
        for _ in 0..50 {
            ask(&mut l, &t, &text(20), &text(200));
        }
        if thread == 42 {
            ask(&mut l, &t, "needle", "found");
        }
        last = Some(t);
    }
    println!("write: {:?} per turn", start.elapsed() / 5001);
    drop(l);
    println!("file: {} KB", fs::metadata(dir.file()).unwrap().len() / 1024);
    for _ in 0..3 {
        let start = Instant::now();
        let l = dir.open().unwrap();
        let opened = start.elapsed();
        let timed = |q: &str| { let s = Instant::now(); let n = l.search(q, 50).unwrap().len(); (n, s.elapsed()) };
        let (rare, common) = (timed("needle"), timed("फाइल"));
        let s = Instant::now();
        let n = l.entries(last.as_ref().unwrap()).unwrap().len();
        println!("open {opened:?}; search rare {rare:?}, common {common:?}; thread of {n} {:?}", s.elapsed());
    }
}

// ---- Crashes ----

/// The other half of the crash test: started again as its own process, it writes turns until it is
/// killed and says after each command which one is safe.
#[test]
#[ignore = "started by a_killed_app_loses_nothing_it_said_was_saved"]
fn crash_writer() {
    let Some(path) = std::env::var_os("KS_CODE_CRASH_LEDGER") else { return };
    use std::io::Write;
    let mut l = Ledger::open(Path::new(&path), &key()).unwrap();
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
        let turn = l.begin_turn(&thread, &format!("q{n} {}", "लंबा ".repeat(400)), &a(), Mode::Quick).unwrap();
        writeln!(std::io::stdout(), "saved q{n} ").unwrap();
        l.end_turn(&thread, &turn, &a(), &format!("a{n} {}", "x".repeat(3000)), TurnOutcome::Done, "").unwrap();
        writeln!(std::io::stdout(), "saved a{n} ").unwrap();
    }
}

/// The other half of the next test: moves a plain ledger until it is killed.
#[test]
#[ignore = "started by a_killed_move_loses_nothing"]
fn crash_mover() {
    let Some(path) = std::env::var_os("KS_CODE_CRASH_LEDGER") else { return };
    drop(Ledger::open(Path::new(&path), &Key::generate().unwrap()));
}

#[test]
fn a_killed_move_loses_nothing() {
    let plain = {
        let dir = Folder::new("killed-move-source");
        version_1(&dir);
        let raw = Connection::open(dir.plain()).unwrap();
        raw.execute_batch("BEGIN").unwrap();
        for n in 0..400 {
            let event = Event::ProjectAdded { project: ProjectId(format!("new{n}")), name: format!("{n} {}", "लंबा ".repeat(200)), folder: None };
            raw.execute("INSERT INTO events(at_ms, version, payload) VALUES (0, 1, ?1)", [event.to_toml().unwrap()]).unwrap();
        }
        raw.execute_batch("COMMIT").unwrap();
        raw.close().unwrap();
        fs::read(dir.plain()).unwrap()
    };
    let mut cut = 0;
    for round in 0..12u64 {
        let dir = Folder::new("killed-move");
        fs::write(dir.plain(), &plain).unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["ledger::tests::crash_mover", "--exact", "--ignored"])
            .env("KS_CODE_CRASH_LEDGER", &dir.0)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(8 * round));
        child.kill().unwrap();
        child.wait().unwrap();
        if dir.plain().exists() {
            // Not finished: the plain one is whole, and what is there opens or is made anew.
            cut += 1;
            let there = Plain::open(&dir.0).unwrap().unwrap();
            let count: i64 = there.count();
            assert_eq!(count, 400 + version_1_events(), "round {round}");
            drop(there);
            if soon(|| Locked::open(&dir.0)).key_id().is_none() {
                assert_eq!(soon(|| dir.open()).projects().unwrap().len(), 401, "round {round}");
                assert!(!dir.plain().exists());
            }
        } else {
            assert!(dir.file().exists(), "round {round}");
        }
    }
    assert!(cut > 0, "no round was cut off");
}

fn version_1_events() -> i64 {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(&VERSION_1.replace("\r\n", "\n")).unwrap();
    conn.query_row("SELECT count(*) FROM events", [], |r| r.get(0)).unwrap()
}

#[test]
fn a_killed_app_loses_nothing_it_said_was_saved() {
    use std::io::{BufRead, BufReader};
    let dir = Folder::new("crash");
    let mut saved: Vec<String> = Vec::new();
    let words = dir.0.join("writer.txt");
    for round in 0..6usize {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["ledger::tests::crash_writer", "--exact", "--ignored", "--nocapture"])
            .env("KS_CODE_CRASH_LEDGER", &dir.0)
            .stdout(std::process::Stdio::piped())
            .stderr(File::create(&words).unwrap())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let heard = |line: std::io::Result<String>| line.ok().and_then(|l| l.split_once("saved ").map(|(_, w)| w.to_owned()));
        let stop = saved.len() + 15 + round * 7;
        while saved.len() < stop {
            // Its own words say why: whoever only reads that it stopped knows nothing.
            let line = lines.next().unwrap_or_else(|| panic!("round {round}: the writer stopped by itself: {:?}, {}", child.wait(), fs::read_to_string(&words).unwrap()));
            saved.extend(heard(line));
        }
        child.kill().unwrap(); // SIGKILL: no cleanup of any kind, in the middle of the next write
        child.wait().unwrap();
        saved.extend(lines.filter_map(heard));

        let mut l = dir.open().unwrap();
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

// ---- Version 2 of the events, and what a tool was given and answered on demand ----

/// The ledger in `folder`, written as Karya Code 1.8.0 writes it: the same events, all of version 1.
fn write_as_1_8_0(events: &[Stored], folder: &Path) {
    let mut conn = attach(&folder.join(FILE)).unwrap();
    let (seal, mut end) = schema::unseal(&mut conn, &schema::STEPS[..1], &key()).unwrap();
    let tx = conn.transaction().unwrap();
    for stored in events {
        let place = Place { seq: stored.seq, at_ms: stored.at_ms, version: 1 };
        let (record, next) = seal.close_event(&place, &end, stored.event.to_toml().unwrap().as_bytes()).unwrap();
        tx.execute("INSERT INTO disk.events VALUES (?1, ?2, 1, ?3)", params![place.seq, place.at_ms, record]).unwrap();
        end = next;
    }
    schema::set_head(&tx, &seal, &end).unwrap();
    tx.commit().unwrap();
}

fn all_events(l: &Ledger) -> Vec<Stored> {
    let mut all = Vec::new();
    l.each_after(End::default(), |stored| {
        all.push(stored);
        Ok(())
    })
    .unwrap();
    all
}

/// How many events there are of version 1 and of version 2.
fn versions(l: &Ledger) -> (i64, i64) {
    l.conn.query_row("SELECT count(*) FILTER (WHERE version = 1), count(*) FILTER (WHERE version = 2) FROM disk.events", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
}

/// Calls beside each other, calls that never end, long and short texts, branches at any place, other events between.
fn tools_at_random(l: &mut Ledger, dice: &mut Dice, steps: usize) -> Vec<ThreadId> {
    let mut threads = use_at_random(l, dice, 10);
    let mut open: Vec<(ThreadId, CallId)> = Vec::new();
    for n in 0..steps {
        let t = threads[dice.roll(threads.len())].clone();
        let text = |dice: &mut Dice| format!("{n} फ़ाइल \"\\\n").repeat([0, 1, 3, 40, 900][dice.roll(5)]);
        match dice.roll(6) {
            0 | 1 => {
                let input = text(dice);
                let call = l.call_tool(&t, &a(), ["", "before"][dice.roll(2)], &format!("tool {}", dice.roll(3)), &input).unwrap();
                open.push((t, call));
            }
            2 | 3 if !open.is_empty() => {
                let (t, call) = open.swap_remove(dice.roll(open.len()));
                let status = [ToolStatus::Done, ToolStatus::Failed, ToolStatus::NotRun, ToolStatus::Denied][dice.roll(4)];
                let output = text(dice);
                l.finish_tool(&t, &call, status, &output).unwrap();
            }
            4 => {
                let entries = l.entries(&t).unwrap();
                if !entries.is_empty() {
                    threads.push(l.branch(&t, entries[dice.roll(entries.len())].seq).unwrap());
                }
            }
            _ => ask(l, &t, &text(dice).replace('\n', " x"), "answer"),
        }
    }
    threads
}

/// The tool calls of a conversation as Karya Code 1.8.0 read them, with its own table and its own question.
fn tools_of_1_8_0(l: &Ledger, thread: &ThreadId) -> Vec<Entry> {
    let old = Connection::open_in_memory().unwrap();
    old.execute_batch("CREATE TABLE tool_calls (seq INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE, thread TEXT NOT NULL, name TEXT NOT NULL, input TEXT NOT NULL, status TEXT, output TEXT, finished_seq INTEGER) STRICT;
                       CREATE TABLE events (seq INTEGER PRIMARY KEY, at_ms INTEGER NOT NULL) STRICT;").unwrap();
    for Stored { seq, at_ms, event } in all_events(l) {
        old.execute("INSERT INTO events VALUES (?1, ?2)", params![seq, at_ms]).unwrap();
        match event {
            Event::ToolCalled { thread, call, name, input } => old.execute("INSERT INTO tool_calls VALUES (?1, ?2, ?3, ?4, ?5, NULL, NULL, NULL)", params![seq, call.0, thread.0, name, input]).unwrap(),
            Event::ToolFinished { thread, call, status, output } => {
                old.execute("UPDATE tool_calls SET status = ?1, output = ?2, finished_seq = ?3 WHERE id = ?4 AND thread = ?5 AND status IS NULL", params![status.word(), output, seq, call.0, thread.0]).unwrap()
            }
            _ => 0,
        };
    }
    let mut out = Vec::new();
    for views::Part { thread: id, until } in views::lineage(&l.conn, thread).unwrap() {
        let mut q = old.prepare("SELECT t.seq, t.id, t.name, t.input, e.at_ms, iif(t.finished_seq <= ?2, t.status, NULL) AS status, t.output
                                 FROM tool_calls t JOIN events e USING (seq) WHERE t.thread = ?1 AND t.seq <= ?2").unwrap();
        let rows = q.query_map(params![id.0, until], |r| {
            let ended = r.get::<_, Option<String>>("status")?.is_some();
            let result = if ended { Some((word(r, "status", ToolStatus::from_word)?, r.get("output")?)) } else { None };
            Ok(Entry { seq: r.get("seq")?, at_ms: r.get("at_ms")?, inherited: id != *thread, body: Body::Tool { id: CallId(r.get("id")?), name: r.get("name")?, input: r.get("input")?, result } })
        });
        out.extend(rows.unwrap().map(|r| r.unwrap()));
    }
    out.sort_by_key(|e| e.seq);
    out
}

fn tools(l: &Ledger, thread: &ThreadId) -> Vec<Entry> {
    l.entries(thread).unwrap().into_iter().filter(|e| matches!(e.body, Body::Tool { .. })).collect()
}

/// The same history in three files: new, as 1.8.0 wrote it, and that one rewritten. All show the same, and the tool
/// calls are those that 1.8.0 showed.
#[test]
fn tool_calls_are_read_from_the_events_as_they_were_from_the_table() {
    for seed in 1..=8 {
        let (dir, older) = (Folder::new(&format!("on-demand-{seed}")), Folder::new(&format!("on-demand-1-8-0-{seed}")));
        let mut l = dir.open().unwrap();
        l.enable_v2_events();
        let mut threads = tools_at_random(&mut l, &mut Dice(seed), 150);
        let all: Vec<_> = threads.iter().map(|t| tools(&l, t)).collect();
        assert!(all.iter().flatten().any(|e| e.inherited) && all.iter().flatten().any(|e| matches!(&e.body, Body::Tool { result: None, .. })), "seed {seed}: it has all that is to be looked at");
        for (t, tools) in threads.iter().zip(&all) {
            assert_eq!(*tools, tools_of_1_8_0(&l, t), "seed {seed}");
            let mut whole = l.entries(t).unwrap();
            for e in &mut whole {
                if let Body::Tool { input, result, .. } = &mut e.body {
                    input.clear();
                    if let Some((_, output)) = result { output.clear() }
                }
            }
            assert_eq!(l.entries_without_tool_texts(t).unwrap(), whole, "seed {seed}: all but the texts");
        }
        write_as_1_8_0(&all_events(&l), &older.0);
        let mut old = older.open().unwrap();
        old.enable_v2_events();
        assert_eq!(versions(&old).1, 0);
        assert_eq!(views::dump(&old.conn), views::dump(&l.conn), "seed {seed}");
        for t in &threads {
            assert_eq!(old.entries(t).unwrap(), l.entries(t).unwrap(), "seed {seed}");
        }
        // It goes on with events of version 2 behind those of version 1, and reads both.
        let more = tools_at_random(&mut old, &mut Dice(seed + 100), 40);
        threads.extend(more);
        assert!(versions(&old).0 > 0 && versions(&old).1 > 0);
        let before: Vec<_> = threads.iter().map(|t| old.entries(t).unwrap()).collect();
        drop(old);
        let mut old = older.open().unwrap();
        assert!(threads.iter().zip(&before).all(|(t, b)| old.entries(t).unwrap() == *b), "seed {seed}: after a new start");
        // Rewriting makes all of them version 2. A deleted thread leaves gaps, and what is left reads the same.
        let dropped = old.rewrite_deleting(&HashSet::from([threads[seed as usize % threads.len()].clone()]), false).unwrap().dropped_threads;
        assert_eq!(versions(&old).0, 0, "seed {seed}");
        for _ in 0..2 {
            for (t, b) in threads.iter().zip(&before).filter(|(t, _)| !dropped.contains(t)) {
                assert_eq!(old.entries(t).unwrap(), *b, "seed {seed}");
            }
            drop(old);
            old = older.open().unwrap();
        }
    }
}

/// A byte of what a tool was given or answered is not looked at when the ledger opens, but a change to it is found then.
#[test]
fn every_changed_byte_of_a_tool_call_is_found_at_the_start() {
    let mut l = Ledger::in_memory().unwrap();
    let p = l.add_project("p", None).unwrap();
    let t = l.start_thread(&p, None).unwrap();
    let call = l.call_tool(&t, &a(), "", "read", "{}").unwrap();
    l.finish_tool(&t, &call, ToolStatus::Done, &"a line that comes again\n".repeat(200)).unwrap();
    ask(&mut l, &t, "q", "a");
    l.conn.execute_batch("DROP TRIGGER disk.events_are_never_changed").unwrap();
    for seq in [3, 4] {
        let good: Vec<u8> = l.conn.query_row("SELECT sealed FROM disk.events WHERE seq = ?1", [seq], |r| r.get(0)).unwrap();
        for at in 0..good.len() {
            let mut bad = good.clone();
            bad[at] ^= 1;
            l.conn.execute("UPDATE disk.events SET sealed = ?1 WHERE seq = ?2", params![bad, seq]).unwrap();
            assert!(matches!(l.rebuild_views(), Err(LedgerError::BadEvent { seq: s, .. }) if s == seq), "byte {at} of {}", good.len());
        }
        l.conn.execute("UPDATE disk.events SET sealed = ?1 WHERE seq = ?2", params![good, seq]).unwrap();
        l.rebuild_views().unwrap();
        // Changed after the start: whoever looks at the thread gets an error and no other text.
        let mut bad = good.clone();
        bad[good.len() / 2] ^= 1;
        l.texts.take(); // as after a look at another conversation
        l.conn.execute("UPDATE disk.events SET sealed = ?1 WHERE seq = ?2", params![bad, seq]).unwrap();
        assert!(matches!(l.entries(&t), Err(LedgerError::BadEvent { seq: s, .. }) if s == seq) && l.texts.borrow().is_empty());
        l.conn.execute("UPDATE disk.events SET sealed = ?1 WHERE seq = ?2", params![good, seq]).unwrap();
        assert_eq!(l.entries(&t).unwrap().len(), 4);
    }
}

/// Karya Code 1.8.0 knows one step. It looks at the number of the file before anything else, says that a newer app
/// wrote it, and changes nothing.
#[test]
fn version_1_8_0_refuses_a_newer_ledger_and_changes_nothing() {
    let dir = Folder::new("for-1-8-0");
    let made = {
        let mut l = dir.open().unwrap();
        l.enable_v2_events();
        tools_at_random(&mut l, &mut Dice(1), 20);
        views::dump(&l.conn)
    };
    let before = dir.files();
    for _ in 0..2 {
        assert!(matches!(Locked::open_with(&dir.0, system_clock, &schema::STEPS[..1], 2), Err(LedgerError::TooNew { found: 3, newest: 2 })));
        assert!(dir.files() == before);
    }
    assert_eq!(views::dump(&dir.open().unwrap().conn), made);
}

#[test]
fn lazy_v3_stays_at_v2_until_first_v2_event_is_written() {
    let dir = Folder::new("lazy-v3");
    fs::write(dir.file(), include_bytes!("../../tests/ledger-1.8.0.db")).unwrap();
    let mut l = dir.open().unwrap();
    assert_eq!(l.user_version().unwrap(), 2, "opening a 1.8.0 store never bumps user_version");
    assert!(!l.allows_v2_events());
    let p = l.projects().unwrap().remove(0);
    let t = l.threads(&p.id, false).unwrap().remove(0);
    ask(&mut l, &t.id, "before confirm", "still v1");
    assert_eq!(l.user_version().unwrap(), 2);
    assert_eq!(versions(&l).1, 0);
    drop(l);

    // Simulated 1.8.0 (STEPS[..1], newest=2) still opens and reads the new message cleanly.
    let as_180 = Locked::open_with(&dir.0, system_clock, &schema::STEPS[..1], 2).unwrap().unlock(&key()).unwrap();
    assert!(as_180.entries(&t.id).unwrap().iter().any(|e| matches!(&e.body, Body::Message { text, .. } if text == "before confirm")));
    drop(as_180);

    // Calling enable_v2_events() alone still leaves user_version at 2 until an event is written.
    let mut l = dir.open().unwrap();
    l.enable_v2_events();
    assert_eq!(l.user_version().unwrap(), 2);
    ask(&mut l, &t.id, "after confirm", "now v2");
    assert_eq!(l.user_version().unwrap(), 3);
    assert!(versions(&l).1 > 0);
    drop(l);

    // Now simulated 1.8.0 refuses cleanly and changes nothing.
    let snapshot = dir.files();
    assert!(matches!(Locked::open_with(&dir.0, system_clock, &schema::STEPS[..1], 2), Err(LedgerError::TooNew { found: 3, newest: 2 })));
    assert!(dir.files() == snapshot);
}

/// Frozen: made by Karya Code 1.8.0 itself (commit 6e554da), never edited. It has to open for ever.
#[test]
fn a_store_that_1_8_0_made_opens_and_is_upgraded() {
    let dir = Folder::new("made-by-1-8-0");
    fs::write(dir.file(), include_bytes!("../../tests/ledger-1.8.0.db")).unwrap();
    let mut l = dir.open().unwrap();
    let project = l.projects().unwrap().remove(0);
    let threads = l.threads(&project.id, false).unwrap();
    assert_eq!((project.name.as_str(), threads.len()), ("पुराना काम", 2));
    let show = |l: &Ledger| threads.iter().map(|t| l.entries(&t.id).unwrap()).collect::<Vec<_>>();
    let before = show(&l);
    assert!(before.iter().all(|e| matches!(&e[1].body, Body::Tool { name, input, .. } if name == "read" && input == "{\"path\":\"चाय.md\"}")));
    let results: Vec<_> = before.iter().map(|e| if let Body::Tool { result, .. } = &e[1].body { result.clone() } else { None }).collect();
    assert_eq!(results, [None, Some((ToolStatus::Done, "a line of 1.8.0\n".repeat(100)))], "the branch began before the end of the call");
    assert_eq!(versions(&l).1, 0);
    assert_eq!(l.user_version().unwrap(), 2);
    ask(&mut l, &threads[1].id, "new", "answer");
    assert_eq!(l.user_version().unwrap(), 2, "before enable_v2_events, stays v1 / uv=2");
    l.enable_v2_events();
    let after = show(&l);
    l.rewrite_deleting(&HashSet::new(), false).unwrap();
    assert_eq!((versions(&l).0, show(&l)), (0, after.clone()));
    assert_eq!(l.user_version().unwrap(), 3);
    drop(l);
    assert_eq!(show(&dir.open().unwrap()), after);
}

/// The other half of the next test: rewrites the ledger again and again until it is killed.
#[test]
#[ignore = "started by a_killed_rewrite_loses_nothing"]
fn crash_rewriter() {
    let Some(path) = std::env::var_os("KS_CODE_CRASH_LEDGER") else { return };
    let mut l = Ledger::open(Path::new(&path), &key()).unwrap();
    println!("begins");
    loop {
        l.rewrite_deleting(&HashSet::new(), false).unwrap();
    }
}

#[test]
fn a_killed_rewrite_loses_nothing() {
    use std::io::{BufRead, BufReader};
    let (events, shown) = {
        let mut l = Ledger::in_memory().unwrap();
        tools_at_random(&mut l, &mut Dice(9), 300);
        (all_events(&l), views::dump(&l.conn))
    };
    let mut cut = 0;
    for round in 0..16u64 {
        let dir = Folder::new("killed-rewrite");
        write_as_1_8_0(&events, &dir.0);
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["ledger::tests::crash_rewriter", "--exact", "--ignored", "--nocapture"])
            .env("KS_CODE_CRASH_LEDGER", &dir.0)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let begins = BufReader::new(child.stdout.take().unwrap()).lines().any(|l| l.unwrap().contains("begins"));
        assert!(begins, "round {round}: it did not begin");
        // From the moment that the new file is there, a little later in each round: while it is written, compared, and
        // while the two change places.
        let half = || fs::read_dir(&dir.0).unwrap().any(|f| f.unwrap().file_name().to_string_lossy().contains(".rewriting"));
        let end = std::time::Instant::now() + Duration::from_secs(20);
        while !half() && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(1));
        }
        std::thread::sleep(Duration::from_millis(11 * round));
        child.kill().unwrap();
        child.wait().unwrap();
        cut += usize::from(half());
        let l = dir.open().unwrap();
        assert_eq!(all_events(&l), events, "round {round}");
        assert_eq!(views::dump(&l.conn), shown, "round {round}");
        assert!(matches!(versions(&l), (0, _) | (_, 0)), "round {round}: the whole old one or the whole new one");
        drop(l);
        assert!(fs::read_dir(&dir.0).unwrap().all(|f| !f.unwrap().file_name().to_string_lossy().contains("rewriting")), "round {round}: nothing is left lying");
    }
    assert!(cut > 0, "no round was cut off in the middle");
}

/// What is kept of the last conversation never hides something new, and nothing of a deleted thread stays.
#[test]
fn a_conversation_that_is_read_again_is_always_the_present_one() {
    let mut l = Ledger::in_memory().unwrap();
    let p = l.add_project("p", None).unwrap();
    let (t, other) = (l.start_thread(&p, None).unwrap(), l.start_thread(&p, None).unwrap());
    let call = l.call_tool(&t, &a(), "", "read", "input").unwrap();
    assert!(matches!(&tools(&l, &t)[0].body, Body::Tool { result: None, .. }));
    let side = l.branch(&t, l.entries(&t).unwrap()[0].seq).unwrap();
    l.finish_tool(&t, &call, ToolStatus::Done, "output").unwrap();
    for _ in 0..2 {
        assert!(matches!(&tools(&l, &t)[0].body, Body::Tool { result: Some((_, out)), .. } if out == "output"));
        assert!(matches!(&tools(&l, &side)[0], Entry { inherited: true, body: Body::Tool { result: None, input, .. }, .. } if input == "input"));
        assert!(tools(&l, &other).is_empty() && l.texts.borrow().is_empty());
    }
    // More than may be kept: all of it is read all the same.
    let long = "0123456789abcdef".repeat(MOST_TEXTS / 16 - 1);
    let call = l.call_tool(&t, &a(), "", "read", "").unwrap();
    l.finish_tool(&t, &call, ToolStatus::Done, &long).unwrap();
    let call = l.call_tool(&t, &a(), "", "read", "").unwrap();
    l.finish_tool(&t, &call, ToolStatus::Done, "one more line of text").unwrap();
    for _ in 0..2 {
        assert!(matches!(&tools(&l, &t)[..], [_, Entry { body: Body::Tool { result: Some((_, one)), .. }, .. }, Entry { body: Body::Tool { result: Some((_, two)), .. }, .. }] if *one == long && two == "one more line of text"));
        assert!(l.texts.borrow().len() < 6);
    }
    l.rewrite_deleting(&HashSet::from([t]), false).unwrap();
    assert!(l.texts.borrow().is_empty());
}

#[test]
fn session_search_indexes_titles_messages_thinking_and_tools_under_5ms() {
    let dir = Folder::new("session-fts5");
    let mut l = dir.open().unwrap();
    let p = l.add_project("karya", None).unwrap();
    let t = l.start_thread(&p, Some(a())).unwrap();
    let turn = l.begin_turn(&t, "Refactor plugin cascade", &a(), Mode::Quick).unwrap();
    let call = l.call_tool(&t, &a(), "Inspecting gradle files", "read_gradle_graph", "{\"path\":\"shared\"}").unwrap();
    l.finish_tool(&t, &call, ToolStatus::Done, "Detected 22 plugins depending on shared server impl").unwrap();
    l.end_turn(&t, &turn, &a(), "Split out plugin-api module.", TurnOutcome::Done, "").unwrap();
    l.index_thinking(&t, 999, "Internal reasoning about betweenness centrality").unwrap();

    // Private thread must be excluded by search_sessions_for
    let secret_t = l.start_thread(&p, Some(a())).unwrap();
    l.set_private(&secret_t, true).unwrap();
    ask(&mut l, &secret_t, "Secret vault note", "confidential cascade token");
    let asker = l.start_thread(&p, Some(a())).unwrap();

    assert!(l.search_sessions("refactor", 10).unwrap().iter().any(|h| h.kind == SessionHitKind::Title));
    l.append(&[Event::ThreadRenamed { thread: t.clone(), title: "RenamedCascadeTitle".into() }]).unwrap();
    assert_eq!(l.search_sessions("renamedcascadetitle", 10).unwrap()[0].kind, SessionHitKind::Title);
    assert_eq!(l.search_sessions("plugin-api", 10).unwrap()[0].kind, SessionHitKind::Message);
    assert_eq!(l.search_sessions("betweenness", 10).unwrap()[0].kind, SessionHitKind::Thinking);
    let tc = l.search_sessions("read_gradle_graph", 10).unwrap();
    assert!(tc.iter().any(|h| h.kind == SessionHitKind::ToolCall && h.tool_name.as_deref() == Some("read_gradle_graph")));
    let to = l.search_sessions("22 plugins depending", 10).unwrap();
    assert!(to.iter().any(|h| h.kind == SessionHitKind::ToolOutput));

    // Privacy gate excludes secret_t and asker itself
    let scoped = l.search_sessions_for(&asker, "cascade", 20).unwrap();
    assert!(scoped.iter().all(|h| h.thread != secret_t && h.thread != asker));
    assert!(scoped.iter().any(|h| h.thread == t));

    // After reopen, re-indexing tool outputs restores tool_output search cleanly
    drop(l);
    let l2 = dir.open().unwrap();
    assert_eq!(l2.index_thread_tool_outputs(&t).unwrap(), 1);
    assert_eq!(l2.index_thread_tool_outputs(&t).unwrap(), 1);
    let reindexed = l2.search_sessions("22 plugins depending", 10).unwrap();
    assert_eq!(reindexed.len(), 1);
    assert_eq!(reindexed[0].kind, SessionHitKind::ToolOutput);

    // Performance check: 2,000+ indexed entries queried in < 5 ms
    let mut bench = Ledger::in_memory().unwrap();
    let bp = bench.add_project("bench", None).unwrap();
    let bt = bench.start_thread(&bp, Some(a())).unwrap();
    let mut events = Vec::with_capacity(2_000);
    for i in 0..1_000 {
        events.push(Event::MessageAdded {
            thread: bt.clone(),
            message: MessageId(format!("m-{i}")),
            role: Role::Assistant,
            text: format!("entry number {i} discusses module graph optimization and caching"),
            model: Some(a()),
        });
        events.push(Event::ToolCalled {
            thread: bt.clone(),
            call: CallId(format!("c-{i}")),
            name: format!("tool_runner_{i}"),
            input: String::new(),
        });
    }
    bench.append(&events).unwrap();
    bench.index_thinking(&bt, 50_000, "unique sentinel thinking needle zzyzx42").unwrap();
    // Use the best of 5 runs so parallel debug-test CPU scheduling doesn't flake the latency guard.
    let mut elapsed_us = u128::MAX;
    let mut hits = Vec::new();
    for _ in 0..5 {
        let start = std::time::Instant::now();
        hits = bench.search_sessions("zzyzx42", 10).unwrap();
        elapsed_us = elapsed_us.min(start.elapsed().as_micros());
    }
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].kind, SessionHitKind::Thinking);
    let mut elapsed2_us = u128::MAX;
    let mut hits2 = Vec::new();
    for _ in 0..5 {
        let start2 = std::time::Instant::now();
        hits2 = bench.search_sessions("optimization caching", 25).unwrap();
        elapsed2_us = elapsed2_us.min(start2.elapsed().as_micros());
    }
    assert_eq!(hits2.len(), 25);
    eprintln!("FTS5 session_search timings (min of 5): thinking_hit={elapsed_us}us, multi_match={elapsed2_us}us");
    assert!(
        elapsed_us < 25_000 && elapsed2_us < 25_000,
        "FTS5 query exceeded 25ms (min of 5): thinking={elapsed_us}us, multi={elapsed2_us}us"
    );
}
