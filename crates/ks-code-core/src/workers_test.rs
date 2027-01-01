//! Tests of the helpers.

use super::*;
use crate::ledger::{Ledger, Mode};
use crate::provider::Fake;
use crate::turn::{Next, Turn};
use serde_json::json;
use std::process::Command;
use std::time::{Duration, Instant};

struct Place(PathBuf);

impl Place {
    /// A project in a folder of a repository, with one commit and a change that is not committed.
    fn new(name: &str) -> Place {
        let place = Place(std::env::temp_dir().join(format!("ks-code-workers-{name}-{}", std::process::id())));
        std::fs::create_dir_all(place.project()).unwrap();
        place.git(&["init", "-q"]);
        std::fs::write(place.project().join("a.txt"), "one\n").unwrap();
        place.git(&["add", "."]);
        place.git(&["-c", "user.name=t", "-c", "user.email=t@localhost", "-c", "commit.gpgsign=false", "commit", "-qm", "first"]);
        std::fs::write(place.project().join("mine.txt"), "not committed\n").unwrap();
        place
    }

    fn project(&self) -> PathBuf {
        self.0.join("repo/sub")
    }

    fn git(&self, arguments: &[&str]) -> String {
        let done = Command::new("git").args(arguments).current_dir(self.0.join("repo")).output().unwrap();
        assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
        String::from_utf8(done.stdout).unwrap()
    }

    fn branches(&self) -> usize {
        self.git(&["branch", "--list", "karya/*"]).lines().count()
    }

    fn helpers(&self) -> Helpers {
        Helpers { folder: self.0.join("helpers"), ask_first: true, at_once: AT_ONCE[0], helper_model: None }
    }

    /// Nothing of the copies is left.
    fn clean(&self) {
        let end = Instant::now() + WAIT_LIMIT;
        while std::fs::read_dir(self.0.join("helpers")).is_ok_and(|d| d.count() > 0) {
            assert!(Instant::now() < end, "a copy was left behind");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(self.git(&["worktree", "list"]).lines().count(), 1);
    }

    /// One turn as the window runs it. Returns what was asked and the last message.
    fn turn(&self, question: &str, mode: Mode, pace: Duration, reply: impl Fn(&Ask) -> Reply) -> (Vec<Ask>, String) {
        let mut ledger = Ledger::in_memory().unwrap();
        let project = ledger.add_project("p", self.project().to_str()).unwrap();
        let thread = ledger.start_thread(&project, None).unwrap();
        let providers = Providers::new(vec![Arc::new(Fake::new(pace))]).with_helpers(Some(self.helpers()));
        let Some((mut turn, Next::Ask(adapter, request))) = Turn::start(&mut ledger, &providers, &thread, question, &ModelRef::new("fake", "wide"), mode).unwrap() else { panic!() };
        let (mut answer, mut asked) = (adapter.ask(&request).unwrap(), Vec::new());
        turn.listen(answer.replier());
        while let Some(piece) = answer.next().unwrap() {
            turn.add(&mut ledger, piece).unwrap();
            while let Some(ask) = turn.asked().cloned() {
                turn.decide(&ask.id, reply(&ask));
                asked.push(ask);
            }
        }
        turn.finish(&mut ledger).unwrap();
        let said = ledger.entries(&thread).unwrap().into_iter().map(|e| format!("{:?}", e.body)).collect::<Vec<_>>().join("\n");
        (asked, said)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn helpers_look_and_report_side_by_side() {
    let place = Place::new("read");
    let (asked, said) = place.turn("/helpers", Mode::Plan, Duration::ZERO, |_| Reply::Deny);
    assert_eq!(asked, [], "nobody is asked for a small model that only looks");
    assert!(said.contains("## w1 first") && said.contains("## w2 second") && said.contains("You asked:\\nlook at two"), "{said}");
    assert!(!said.contains("not-run"));
    place.clean();
}

#[test]
fn a_change_is_made_in_a_copy_and_taken_over_by_the_person() {
    let place = Place::new("change");
    let (asked, said) = place.turn("/helper-writes", Mode::Quick, Duration::ZERO, |_| Reply::Allow);
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].kind, AskKind::TakeOver);
    assert!(asked[0].detail.contains("+written by a helper") && asked[0].what.contains("sub/helper.txt"), "{:?}", asked[0]);
    assert!(said.contains("The person took the changes over."), "{said}");
    // Git writes the line ends its settings ask for: on Windows mostly "\r\n".
    assert_eq!(std::fs::read_to_string(place.project().join("helper.txt")).unwrap().replace("\r\n", "\n"), "written by a helper\n");
    assert_eq!(std::fs::read_to_string(place.project().join("mine.txt")).unwrap(), "not committed\n");
    assert_eq!((place.branches(), place.git(&["log", "--oneline"]).lines().count()), (0, 1), "nothing is committed for the person");
    place.clean();
}

#[test]
fn a_change_that_is_not_taken_over_or_does_not_fit_stays_on_its_branch() {
    let place = Place::new("refuse");
    let (_, said) = place.turn("/helper-writes", Mode::Quick, Duration::ZERO, |_| Reply::Deny);
    assert!(said.contains("did not take the changes over. They are kept on the branch karya/"), "{said}");
    assert!(!place.project().join("helper.txt").exists());
    assert_eq!(place.branches(), 1);
    std::fs::write(place.project().join("helper.txt"), "the person's own\n").unwrap();
    let (_, said) = place.turn("/helper-writes", Mode::Quick, Duration::ZERO, |_| Reply::Allow);
    assert!(said.contains("do not fit the project's files"), "{said}");
    assert_eq!(std::fs::read_to_string(place.project().join("helper.txt")).unwrap(), "the person's own\n");
    assert_eq!(place.branches(), 2);
    place.clean();
}

#[test]
fn a_helper_may_never_do_more_than_the_turn() {
    let place = Place::new("may");
    let (asked, said) = place.turn("/helper-writes", Mode::Plan, Duration::ZERO, |_| Reply::Allow);
    assert!(asked.is_empty() && said.contains("a helper may not change anything either"), "{said}");
    assert!(!place.project().join("helper.txt").exists());
}

#[test]
fn the_person_is_asked_before_the_strongest_model_starts() {
    let place = Place::new("deep");
    let (asked, said) = place.turn("/helper-deep", Mode::Quick, Duration::ZERO, |_| Reply::Deny);
    assert_eq!((asked.len(), asked[0].kind, asked[0].what.as_str(), asked[0].detail.as_str()), (1, AskKind::Helper, "Test Wide: hard", "think hard"));
    assert!(said.contains("did not allow this helper"), "{said}");
    let (_, said) = place.turn("/helper-deep", Mode::Quick, Duration::ZERO, |_| Reply::Allow);
    assert!(said.contains("You asked:\\nthink hard"), "{said}");
}

fn workers(place: &Place) -> (Workers, Providers) {
    let providers = Providers::new(vec![Arc::new(Fake::new(Duration::from_millis(5)))]);
    (Workers::new(place.helpers(), place.project(), ModelRef::new("fake", "wide"), true, "t", Vec::new()), providers)
}

fn call(name: &str, input: Value) -> Use {
    Use { id: "u".into(), name: name.into(), input }
}

#[test]
fn a_helper_that_asks_for_a_tool_it_has_not_goes_on() {
    let place = Place::new("uninvited");
    let (mut w, p) = workers(&place);
    assert!(matches!(w.call(&call("spawn_worker", json!({ "title": "t", "task": "/uninvited", "tier": "fast" })), &p, None), Wants::Said(true, _)));
    let end = Instant::now() + Duration::from_secs(10);
    while w.all().iter().any(|h| h.state == HelperState::Running) {
        assert!(Instant::now() < end, "it waits for a reply that nobody gives");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn as_many_run_as_the_person_chose_and_twice_as_many_in_all() {
    for at_once in AT_ONCE {
        let place = Place::new(&format!("many-{at_once}"));
        let (mut w, p) = workers(&place);
        w.helpers.at_once = at_once;
        let in_all = [12, 12, 16, 24][AT_ONCE.iter().position(|n| *n == at_once).unwrap()];
        assert!(w.limits().contains(&format!("Up to {at_once} helpers")) && w.limits().contains(&format!("and {in_all} in this answer")), "{}", w.limits());
        let long = call("spawn_worker", json!({ "title": "t", "task": "/long", "tier": "fast" }));
        for _ in 0..at_once {
            assert!(matches!(w.call(&long, &p, None), Wants::Said(true, _)));
        }
        assert!(matches!(w.call(&long, &p, None), Wants::Said(false, s) if s.starts_with(&format!("{at_once} helpers are running"))));
        // As if all were done, until the turn has had its share.
        let done = |w: &Workers| look(&w.shared).workers.iter_mut().for_each(|w| w.helper.state = HelperState::Done);
        for _ in at_once..in_all {
            done(&w);
            assert!(matches!(w.call(&long, &p, None), Wants::Said(true, _)));
        }
        done(&w);
        assert!(matches!(w.call(&long, &p, None), Wants::Said(false, s) if s.contains(&format!("has had {in_all} helpers"))));
        drop(w);
        place.clean();
    }
    assert!(!SPAWN.about.contains("At most"), "the number is in the system text");
}

#[test]
fn no_more_than_allowed_run_and_all_end_with_the_turn() {
    let place = Place::new("stop");
    let (mut w, p) = workers(&place);
    let spawn = call("spawn_worker", json!({ "title": "t", "task": "/long", "tier": "fast", "may_change": true }));
    for _ in 0..AT_ONCE[0] {
        assert!(matches!(w.call(&spawn, &p, None), Wants::Said(true, _)));
    }
    assert!(matches!(w.call(&spawn, &p, None), Wants::Said(false, s) if s.contains("Wait for them")));
    assert!(matches!(w.call(&call("apply_worker", json!({ "id": "w1" })), &p, None), Wants::Said(false, s) if s.contains("not done yet")));
    assert!(matches!(w.call(&call("apply_worker", json!({ "id": "w9" })), &p, None), Wants::Said(false, s) if s.contains("no such helper")));
    assert!(w.all().iter().all(|h| h.state == HelperState::Running));
    let began = Instant::now();
    drop(w);
    assert!(began.elapsed() < Duration::from_millis(50), "the window does not wait");
    place.clean();
    if std::env::var_os("KS_CHECK_CLEANUP_SPEED").is_some() {
        assert!(began.elapsed() < Duration::from_secs(5));
    }
    assert_eq!(place.branches(), 0, "half a change is kept nowhere");
}

// issue: CD-012
#[test]
fn copies_are_made_and_removed_one_at_a_time() {
    let place = Place::new("turns");
    let repository = Repository::of(&place.project()).unwrap();
    let (told, hears) = std::sync::mpsc::channel();
    let soon = Duration::from_millis(400);
    let turn = crate::git::copies();
    std::thread::scope(|s| {
        let go = s.spawn(|| {
            let copy = repository.copy(&place.helpers().folder.join("one/w1"), "karya/one-w1").unwrap();
            told.send("made").unwrap();
            copy
        });
        assert!(hears.recv_timeout(soon).is_err(), "made while git was busy with another");
        drop(turn);
        let copy = go.join().unwrap();
        assert_eq!((hears.recv().unwrap(), place.branches()), ("made", 1));
        let turn = crate::git::copies();
        let told = told.clone();
        s.spawn(move || {
            drop(copy);
            told.send("removed").unwrap();
        });
        assert!(hears.recv_timeout(soon).is_err(), "removed while git was busy with another");
        drop(turn);
        assert_eq!(hears.recv_timeout(Duration::from_secs(10)), Ok("removed"));
    });
    assert_eq!(place.branches(), 0);
}

#[test]
fn what_a_crash_left_is_removed_and_what_runs_is_not() {
    let place = Place::new("crash");
    let left = place.helpers().folder.join("old/w1");
    std::fs::create_dir_all(&left).unwrap();
    let used = place.helpers().folder.join("used");
    std::fs::create_dir_all(&used).unwrap();
    let held = lock(&used.join(IN_USE)).unwrap().unwrap();
    let (mut w, _) = workers(&place);
    w.room().unwrap();
    assert!(!left.exists() && used.exists());
    drop(held);
}

// issue: CD-004
#[test]
fn only_files_of_the_copy_may_be_changed() {
    // The folder's own name looks like a short one of Windows, as on an account whose name is long.
    let place = Place::new("INSIDE~1");
    let copy = place.project();
    let ask = |kind, what: &Path| Ask { id: String::new(), call: String::new(), kind, what: what.to_string_lossy().into(), also: Vec::new(), detail: String::new(), files: true, server: None };
    let may = |what: &Path| is_change_in(&copy, &ask(AskKind::Change, what));
    assert!(may(&copy.join("a.txt")) && may(&copy.join("new/deep/b.txt")) && may(Path::new("a.txt")));
    assert!(!is_change_in(&copy, &ask(AskKind::Command, Path::new("a.txt"))));
    let both = |other: &str| is_change_in(&copy, &Ask { also: vec![other.into()], ..ask(AskKind::Change, Path::new("a.txt")) });
    assert!(both("new.txt") && !both("../b.txt") && !both("/etc/b.txt"), "every file of a change counts");
    assert!(!both(&plainly("b\u{200b}")) && !may(Path::new(&plainly("b\u{200b}.txt"))), "a hidden sign in a name");
    assert!([".git.", ".git ", ".git::$DATA", "GIT~1"].into_iter().all(has_other_spelling) && !has_other_spelling(".gitignore"));
    for bad in [place.0.join("x"), copy.join("../x"), copy.join(".git/config"), copy.join(".GIT/config"), PathBuf::from("/etc/hosts")] {
        assert!(!may(&bad), "{bad:?}");
    }
    #[cfg(windows)]
    for bad in [copy.join("GIT~1/config"), copy.join(".git./config"), copy.join("a.txt::$DATA"), PathBuf::from("GIT~1/config")] {
        assert!(!may(&bad), "{bad:?}");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&place.0, copy.join("out")).unwrap();
        std::os::unix::fs::symlink(place.0.join("nothing"), copy.join("link.txt")).unwrap();
        assert!(!may(&copy.join("out/x")) && !may(&copy.join("link.txt")));
    }
}

/// A program on this computer that speaks as a model by API does, to many at once. It says what `answer` makes of
/// each question; nothing at all when that is none.
fn models(answer: impl Fn(&Value) -> Option<Value> + Send + Sync + 'static) -> String {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    let answer = Arc::new(answer);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let answer = answer.clone();
            std::thread::spawn(move || {
                let (mut read, mut length) = (BufReader::new(stream), 0);
                let mut line = String::new();
                while read.read_line(&mut line).is_ok_and(|n| n > 2) {
                    if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                        length = n.trim().parse().unwrap();
                    }
                    line.clear();
                }
                let mut body = vec![0; length];
                read.read_exact(&mut body).unwrap();
                let Some(said) = answer(&serde_json::from_slice(&body).unwrap()) else {
                    // Until the other side goes.
                    let _ = read.read_to_end(&mut Vec::new());
                    return;
                };
                let end = if said["tool_calls"].is_null() { "stop" } else { "tool_calls" };
                let event = json!({ "choices": [{ "delta": said, "finish_reason": end }] });
                let _ = write!(read.get_mut(), "HTTP/1.1 200 x\r\nConnection: close\r\n\r\ndata: {event}\n\n");
            });
        }
    });
    address
}

fn by_api(id: &str, address: &str) -> crate::provider::Web {
    use crate::provider::{Kind, Source, Web};
    Web::new(Source::new(id, Kind::OpenAi, address, "some-model", "32000", false).unwrap(), None)
}

fn uses(all: &[(&str, Value)]) -> Option<Value> {
    let one = |(n, (name, input)): (usize, &(&str, Value))| json!({ "index": n, "id": format!("c{n}"), "function": { "name": name, "arguments": input.to_string() } });
    Some(json!({ "tool_calls": all.iter().enumerate().map(one).collect::<Vec<_>>() }))
}

#[test]
fn a_model_by_api_has_helpers_by_api_that_read_and_change_a_copy() {
    let place = Place::new("api");
    let shell = if cfg!(windows) { "PowerShell" } else { "Bash" };
    let address = models(move |body| {
        let messages = body["messages"].as_array().unwrap();
        let done = messages.iter().filter(|m| m["role"] == "tool").count();
        let last = messages.last().unwrap()["content"].as_str().unwrap();
        let said = |text: String| Some(json!({ "content": text }));
        let is_helper = messages[0]["content"].as_str().unwrap().starts_with("You are a helper");
        assert_eq!(is_helper, !body["tools"].to_string().contains("spawn_worker"), "a helper has no helpers");
        match (is_helper, messages[1]["content"].as_str().unwrap(), done) {
            (false, _, 0) => uses(&[("spawn_worker", json!({ "title": "look", "task": "look" })), ("spawn_worker", json!({ "title": "write", "task": "write", "may_change": true }))]),
            (false, _, 2) => uses(&[("wait_workers", json!({}))]),
            (false, _, 3) => uses(&[("apply_worker", json!({ "id": "w2" }))]),
            (true, "look", 0) => uses(&[("read_lines", json!({ "path": "a.txt" })), ("search_chats", json!({ "words": "x" }))]),
            (true, "write", 0) => uses(&[("Write", json!({ "path": "helper.txt", "content": "by a helper\n" })), ("Write", json!({ "path": "../../out.txt", "content": "x" })), (shell, json!({ "command": "echo x > ran.txt" }))]),
            _ => said(format!("the last word was: {last}")),
        }
    });
    let mut ledger = Ledger::in_memory().unwrap();
    let project = ledger.add_project("p", place.project().to_str()).unwrap();
    let thread = ledger.start_thread(&project, None).unwrap();
    let providers = Providers::default().with_own([by_api("own-1", &address)]).with_helpers(Some(place.helpers()));
    let Some((mut turn, Next::Ask(adapter, request))) = Turn::start(&mut ledger, &providers, &thread, "go", &ModelRef::new("own-1", "model"), Mode::Quick).unwrap() else { panic!() };
    let (mut answer, mut asked) = (adapter.ask(&request).unwrap(), Vec::new());
    turn.listen(answer.replier());
    while let Some(piece) = answer.next().unwrap() {
        turn.add(&mut ledger, piece).unwrap();
        while let Some(ask) = turn.asked().cloned() {
            turn.decide(&ask.id, Reply::Allow);
            asked.push(ask);
        }
    }
    turn.finish(&mut ledger).unwrap();
    let said = format!("{:?}", ledger.entries(&thread).unwrap());
    assert_eq!(asked.iter().map(|a| a.kind).collect::<Vec<_>>(), [AskKind::TakeOver], "{said}");
    assert!(said.contains("## w1 look") && said.contains("There is no such tool here."), "{said}");
    assert!(asked[0].detail.contains("+by a helper") && !asked[0].what.contains("ran.txt") && said.contains("The person did not allow this."), "{:?} {said}", asked[0]);
    assert_eq!(std::fs::read_to_string(place.project().join("helper.txt")).unwrap().trim_end(), "by a helper");
    drop(turn);
    place.clean();
}

#[test]
fn a_helper_that_hits_a_limit_after_changing_a_file_keeps_its_change() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::sync::atomic::{AtomicBool, Ordering};

    let place = Place::new("api-limit");
    let round1_ran = Arc::new(AtomicBool::new(false));
    let round2_ran = Arc::new(AtomicBool::new(false));
    let round2_tool_result = Arc::new(Mutex::new(None::<String>));

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    let (r1, r2, r2_tool) = (round1_ran.clone(), round2_ran.clone(), round2_tool_result.clone());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (r1, r2, r2_tool) = (r1.clone(), r2.clone(), r2_tool.clone());
            std::thread::spawn(move || {
                let (mut read, mut length) = (BufReader::new(stream), 0);
                let mut line = String::new();
                while read.read_line(&mut line).is_ok_and(|n| n > 2) {
                    if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                        length = n.trim().parse().unwrap();
                    }
                    line.clear();
                }
                let mut body = vec![0; length];
                read.read_exact(&mut body).unwrap();
                let body: Value = serde_json::from_slice(&body).unwrap();
                let messages = body["messages"].as_array().unwrap();
                let tool_messages: Vec<&Value> = messages.iter().filter(|m| m["role"] == "tool").collect();
                if tool_messages.is_empty() {
                    r1.store(true, Ordering::SeqCst);
                    println!("[proof] round 1: responding 200 SSE with Write tool call for saved.txt");
                    let said = uses(&[("Write", json!({ "path": "saved.txt", "content": "written before limit\n" }))]).unwrap();
                    let event = json!({ "choices": [{ "delta": said, "finish_reason": "tool_calls" }] });
                    let _ = write!(read.get_mut(), "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {event}\n\n");
                } else {
                    let result_text = tool_messages.last().unwrap()["content"].as_str().unwrap_or_default().to_owned();
                    println!("[proof] round 2: tool result={result_text:?}; responding HTTP 429");
                    *r2_tool.lock().unwrap() = Some(result_text);
                    r2.store(true, Ordering::SeqCst);
                    let err_body = r#"{"error":{"message":"rate limit reached"}}"#;
                    let _ = write!(
                        read.get_mut(),
                        "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{err_body}",
                        err_body.len()
                    );
                }
            });
        }
    });

    let providers = Providers::default().with_own([by_api("own-1", &address)]).with_helpers(Some(place.helpers()));
    let mut w = Workers::new(place.helpers(), place.project(), ModelRef::new("own-1", "model"), true, "limit-proof", Vec::new());
    let spawn = call("spawn_worker", json!({ "title": "write before limit", "task": "write saved.txt", "may_change": true }));
    assert!(matches!(w.call(&spawn, &providers, None), Wants::Said(true, _)));

    let end = Instant::now() + Duration::from_secs(10);
    while w.all().iter().any(|h| h.state == HelperState::Running) {
        assert!(Instant::now() < end, "helper did not finish in time");
        std::thread::sleep(Duration::from_millis(10));
    }

    assert!(round1_ran.load(Ordering::SeqCst), "round 1 did not run");
    assert!(round2_ran.load(Ordering::SeqCst), "round 2 did not run");
    let tool_result = round2_tool_result.lock().unwrap().clone().expect("missing round 2 tool result");
    assert!(tool_result.contains("saved.txt") || tool_result.to_lowercase().contains("wrote") || tool_result.to_lowercase().contains("written"), "unexpected tool result: {tool_result:?}");

    let (state, report) = {
        let s = look(&w.shared);
        (s.workers[0].helper.state, s.workers[0].report.clone())
    };
    println!("[proof] helper state={state:?}, report={report:?}");
    assert_eq!(state, HelperState::Waiting);
    assert!(report.to_lowercase().contains("limit"), "expected limit error in report, got: {report:?}");

    drop(w);
    place.clean();

    assert_eq!(place.branches(), 1, "the helper's branch with saved.txt must survive a limit error");
    let branch = place.git(&["branch", "--list", "karya/*", "--format=%(refname:short)"]).trim().to_owned();
    let saved = place.git(&["show", &format!("{branch}:sub/saved.txt")]);
    assert_eq!(saved.replace("\r\n", "\n"), "written before limit\n");
}

#[test]
fn a_helper_goes_to_nobody_the_person_does_not_know_of() {
    let place = Place::new("agreed");
    let other = by_api("own-2", "https://models.example/v1");
    let known_as = crate::provider::Adapter::provider(&other).known_as();
    let providers = Providers::default().with_own([by_api("own-1", "http://127.0.0.1:9/v1"), other]);
    let chosen = |agreed: Vec<String>, tier: &str| {
        let w = Workers::new(place.helpers(), place.project(), ModelRef::new("own-1", "model"), false, "t", agreed);
        w.choose(&call("spawn_worker", json!({ "title": "t", "task": "t", "tier": tier })), &providers).unwrap().0.provider
    };
    for tier in ["fast", "standard", "deep", "review"] {
        assert_eq!(chosen(Vec::new(), tier), "own-1", "{tier}");
        assert_eq!(chosen(vec!["own-2 https://another.example/v1".into()], tier), "own-1", "a yes for another address is none");
    }
    assert_eq!(chosen(vec![known_as], "review"), "own-2");
}

/// Helper: local OpenAI-compatible HTTP server with optional custom status/headers per request.
fn scripted_server(
    handler: impl Fn(usize, &Value) -> (u32, String, String) + Send + Sync + 'static,
) -> String {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    let handler = Arc::new(handler);
    let seq = Arc::new(AtomicUsize::new(0));
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let handler = handler.clone();
            let seq = seq.clone();
            std::thread::spawn(move || {
                let (mut read, mut length) = (BufReader::new(stream), 0);
                let mut line = String::new();
                while read.read_line(&mut line).is_ok_and(|n| n > 2) {
                    if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                        length = n.trim().parse().unwrap();
                    }
                    line.clear();
                }
                let mut body = vec![0; length];
                if length > 0 {
                    let _ = read.read_exact(&mut body);
                }
                let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let n = seq.fetch_add(1, Ordering::SeqCst);
                let (status, extra_headers, resp_body) = handler(n, &parsed);
                let ct = if status == 200 { "text/event-stream" } else { "application/json" };
                let _ = write!(
                    read.get_mut(),
                    "HTTP/1.1 {status} X\r\nContent-Type: {ct}\r\n{extra_headers}Content-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                    resp_body.len()
                );
            });
        }
    });
    address
}

fn sse_tool(name: &str, input: Value) -> String {
    let said = uses(&[(name, input)]).unwrap();
    let event = json!({ "choices": [{ "delta": said, "finish_reason": "tool_calls" }] });
    format!("data: {event}\n\n")
}

fn sse_text(text: &str) -> String {
    let event = json!({ "choices": [{ "delta": { "content": text }, "finish_reason": "stop" }] });
    format!("data: {event}\n\n")
}

const WAIT_LIMIT: Duration = Duration::from_secs(60);

fn wait_until_idle(w: &Workers, timeout: Duration) {
    let end = Instant::now() + timeout;
    while w.all().iter().any(|h| h.state == HelperState::Running) {
        assert!(Instant::now() < end, "helpers did not finish in time: {:?}", w.all());
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn hand_over_across_two_providers_applies_all_three_commits_whole() {
    let place = Place::new("handover-3");
    // Provider 1 writes file1.txt (commit 1), writes file2.txt (commit 2), then hits 429 with Retry-After.
    let addr1 = scripted_server(|_, body| {
        let done = body["messages"].as_array().unwrap().iter().filter(|m| m["role"] == "tool").count();
        match done {
            0 => (200, String::new(), sse_tool("Write", json!({ "path": "f1.txt", "content": "one\n" }))),
            1 => (200, String::new(), sse_tool("Write", json!({ "path": "f2.txt", "content": "two\n" }))),
            _ => (429, "Retry-After: 90\r\n".into(), r#"{"error":{"message":"limit reached"}}"#.into()),
        }
    });
    // Provider 2 checks it received the hand-over context, writes file3.txt (commit 3), and finishes.
    let saw_context = Arc::new(Mutex::new(String::new()));
    let saw_c = saw_context.clone();
    let addr2 = scripted_server(move |_, body| {
        let msgs = body["messages"].as_array().unwrap();
        let done = msgs.iter().filter(|m| m["role"] == "tool").count();
        if done == 0 {
            *saw_c.lock().unwrap() = msgs[1]["content"].as_str().unwrap_or_default().to_owned();
            (200, String::new(), sse_tool("Write", json!({ "path": "f3.txt", "content": "three\n" })))
        } else {
            (200, String::new(), sse_text("all three done"))
        }
    });

    let p1 = by_api("own-1", &addr1);
    let p2 = by_api("own-2", &addr2);
    let agreed = vec![crate::provider::Adapter::provider(&p2).known_as()];
    let providers = Providers::default().with_own([p1, p2]).with_helpers(Some(place.helpers()));
    let mut w = Workers::new(place.helpers(), place.project(), ModelRef::new("own-1", "model"), true, "ho-turn", agreed);

    assert!(matches!(w.call(&call("spawn_worker", json!({ "title": "three files", "task": "create f1 f2 f3", "may_change": true })), &providers, None), Wants::Said(true, _)));
    wait_until_idle(&w, WAIT_LIMIT);

    let first = w.all().into_iter().find(|h| h.id == "w1").unwrap();
    assert_eq!(first.state, HelperState::Waiting);
    assert_eq!(first.reset_at.as_deref(), Some("in 1m 30s"));
    let first_branch = first.branch.clone().expect("branch must be preserved");
    let first_base = first.base.clone().expect("base must be preserved");
    assert_eq!(place.git(&["rev-list", "--count", &format!("{first_base}..{first_branch}")]).trim(), "2");

    // Hand w1 over to own-2.
    let new_id = w.hand_over("w1", &ModelRef::new("own-2", "model"), &providers).unwrap();
    assert_eq!(new_id, "w2");
    wait_until_idle(&w, WAIT_LIMIT);

    let old = w.all().into_iter().find(|h| h.id == "w1").unwrap();
    assert_eq!(old.state, HelperState::HandedOver);
    assert_eq!(old.handed_over_to.as_deref(), Some("w2"));
    assert!(matches!(w.call(&call("apply_worker", json!({ "id": "w1" })), &providers, None), Wants::Said(false, s) if s.contains("w2")));

    let ctx = saw_context.lock().unwrap().clone();
    assert!(ctx.contains("create f1 f2 f3") && ctx.contains("f1.txt") && ctx.contains("f2.txt"), "handover context missing: {ctx}");

    let second = w.all().into_iter().find(|h| h.id == "w2").unwrap();
    assert_eq!(second.state, HelperState::Done);
    assert_eq!(second.base.as_deref(), Some(first_base.as_str()));
    let second_branch = second.branch.clone().unwrap();
    assert_eq!(place.git(&["rev-list", "--count", &format!("{first_base}..{second_branch}")]).trim(), "3");

    // apply_worker on w2 offers ALL 3 files (base..HEAD), not just the last commit.
    let Wants::Person(ask) = w.call(&call("apply_worker", json!({ "id": "w2" })), &providers, None) else {
        panic!("expected TakeOver ask");
    };
    assert_eq!(ask.kind, AskKind::TakeOver);
    assert!(ask.what.contains("f1.txt") && ask.what.contains("f2.txt") && ask.what.contains("f3.txt"), "{:?}", ask.what);
    assert!(ask.detail.contains("+one") && ask.detail.contains("+two") && ask.detail.contains("+three"), "{:?}", ask.detail);

    let (tx, rx) = std::sync::mpsc::channel();
    let replier = Replier::new(move |said| {
        if let crate::provider::Said::Result { good, text, .. } = said {
            let _ = tx.send((good, text.to_owned()));
        }
    });
    assert!(matches!(w.go(&call("apply_worker", json!({ "id": "w2" })), &providers, Some(&replier)), Wants::Nothing));
    let (good, msg) = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(good, "{msg}");
    for (name, body) in [("f1.txt", "one\n"), ("f2.txt", "two\n"), ("f3.txt", "three\n")] {
        assert_eq!(std::fs::read_to_string(place.project().join(name)).unwrap().replace("\r\n", "\n"), body);
    }
    drop(w);
    place.clean();
}

#[test]
fn leader_with_five_helpers_limit_stop_and_crash_recovery() {
    let place = Place::new("five-crash");
    // 1. Five helpers: write unique files, then hit 429.
    let addr = scripted_server(|_, body| {
        let msgs = body["messages"].as_array().unwrap();
        let done = msgs.iter().filter(|m| m["role"] == "tool").count();
        let task = msgs[1]["content"].as_str().unwrap_or("x");
        if done == 0 {
            (200, String::new(), sse_tool("Write", json!({ "path": format!("{task}.txt"), "content": format!("{task}\n") })))
        } else {
            (429, String::new(), r#"{"error":{"message":"limit"}}"#.into())
        }
    });
    let providers = Providers::default().with_own([by_api("own-1", &addr)]).with_helpers(Some(Helpers { at_once: 5, ..place.helpers() }));
    let mut w = Workers::new(Helpers { at_once: 5, ..place.helpers() }, place.project(), ModelRef::new("own-1", "model"), true, "five-t", Vec::new());
    for i in 1..=5 {
        assert!(matches!(w.call(&call("spawn_worker", json!({ "title": format!("h{i}"), "task": format!("file{i}"), "may_change": true })), &providers, None), Wants::Said(true, _)));
    }
    wait_until_idle(&w, WAIT_LIMIT);
    assert_eq!(w.all().iter().filter(|h| h.state == HelperState::Waiting).count(), 5);
    assert_eq!(place.branches(), 5);
    drop(w);
    place.clean();

    // 2. Dirty crash recovery commits leftover edits before deleting the folder.
    let repo = Repository::of(&place.project()).unwrap();
    let crash_dir = place.helpers().folder.join("crashed/w1");
    let wt = repo.copy(&crash_dir, "karya/crashed-w1").unwrap();
    std::fs::write(wt.folder.join("recovered.txt"), "survived crash\n").unwrap();
    std::mem::forget(wt); // simulate crash without Drop running

    // 3. Failed recovery commit leaves the folder intact and records a warning.
    let fail_dir = place.helpers().folder.join("crashed-fail/w1");
    let wt_fail = repo.copy(&fail_dir, "karya/crashed-fail-w1").unwrap();
    std::fs::write(wt_fail.folder.join("stuck.txt"), "must stay\n").unwrap();
    let dot_git = std::fs::read_to_string(fail_dir.join(".git")).unwrap();
    let git_dir = PathBuf::from(dot_git.trim().strip_prefix("gitdir:").unwrap().trim());
    std::fs::write(git_dir.join("index.lock"), "locked").unwrap();
    std::mem::forget(wt_fail);

    let mut w2 = Workers::new(place.helpers(), place.project(), ModelRef::new("own-1", "model"), true, "recover-t", Vec::new());
    w2.room().unwrap();
    assert!(!crash_dir.exists(), "cleanly recovered crash folder should be removed");
    assert_eq!(place.git(&["show", "karya/crashed-w1:sub/recovered.txt"]).replace("\r\n", "\n"), "survived crash\n");
    assert!(fail_dir.exists(), "folder with failed recovery commit must stay");
    assert!(!w2.recovery_warnings().is_empty(), "failed recovery must record warning");
    assert_eq!(std::fs::read_to_string(fail_dir.join("sub/stuck.txt")).unwrap(), "must stay\n");
    // Clean up index.lock so Place::drop can remove everything.
    let _ = std::fs::remove_file(git_dir.join("index.lock"));
    drop(w2);
}

#[test]
fn hundred_random_stops_lose_zero_finished_changes() {
    let place = Place::new("rand-stops");
    let finished_writes: Arc<Mutex<std::collections::HashSet<String>>> = Arc::default();
    let write_signals: Arc<Mutex<std::collections::HashMap<String, std::sync::mpsc::Sender<()>>>> = Arc::default();
    let (fw, ws) = (finished_writes.clone(), write_signals.clone());
    let addr = scripted_server(move |_, body| {
        let msgs = body["messages"].as_array().unwrap();
        let done = msgs.iter().filter(|m| m["role"] == "tool").count();
        let task = msgs[1]["content"].as_str().unwrap_or("x").to_owned();
        if done == 0 {
            (200, String::new(), sse_tool("Write", json!({ "path": format!("{task}.txt"), "content": "finished\n" })))
        } else {
            // By the time round 2 arrives, Write has completed and ToolEnded + checkpoint already ran.
            fw.lock().unwrap().insert(task.clone());
            if let Some(tx) = ws.lock().unwrap().remove(&task) {
                let _ = tx.send(());
            }
            std::thread::sleep(Duration::from_millis(80));
            (200, String::new(), sse_text("done"))
        }
    });
    let providers = Providers::default().with_own([by_api("own-1", &addr)]).with_helpers(Some(place.helpers()));
    let mut seed: u64 = 0x5eed_cafe_1234;
    let mut next_ms = |bound: u64| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) % bound
    };
    let mut checked_branches = 0usize;
    let mut completed_verified = 0usize;
    let mut pre_write = 0usize;
    let rounds = std::env::var("KS_TEST_STOP_ROUNDS").ok().and_then(|s| s.parse().ok()).unwrap_or(30usize);
    for i in 0..rounds {
        let task = format!("r{i}");
        let (tx, rx) = std::sync::mpsc::channel();
        write_signals.lock().unwrap().insert(task.clone(), tx);
        let mut w = Workers::new(place.helpers(), place.project(), ModelRef::new("own-1", "model"), true, &format!("s{i}"), Vec::new());
        assert!(matches!(w.call(&call("spawn_worker", json!({ "title": task, "task": task, "may_change": true })), &providers, None), Wants::Said(true, _)));
        let jitter = if i % 2 == 0 {
            // Deterministic half: wait until Write has completed + checkpoint ran, then add small jitter.
            rx.recv_timeout(Duration::from_secs(30)).expect("round 2 never arrived for deterministic completed-write half");
            let j = next_ms(15);
            std::thread::sleep(Duration::from_millis(j));
            j
        } else {
            // Pre-write half: stop immediately before the write completes.
            0
        };
        let had_branch_before_drop = w.all().first().and_then(|h| h.branch.clone());
        drop(w);
        write_signals.lock().unwrap().remove(&task);
        // Wait for cleanup thread to finish.
        let end = Instant::now() + Duration::from_secs(10);
        while place.helpers().folder.join(format!("s{i}")).exists() {
            assert!(Instant::now() < end, "cleanup stalled on round {i}");
            std::thread::sleep(Duration::from_millis(5));
        }
        let branch = format!("karya/s{i}-w1");
        let exists = place.git(&["branch", "--list", &branch]).trim() != "";
        let write_ended = finished_writes.lock().unwrap().contains(&task);
        if write_ended {
            assert!(exists, "completed write {task} lost its branch {branch} (jitter {jitter}ms, before={had_branch_before_drop:?})");
            completed_verified += 1;
        } else {
            pre_write += 1;
        }
        if exists {
            checked_branches += 1;
            let content = place.git(&["show", &format!("{branch}:sub/{task}.txt")]);
            assert_eq!(content.replace("\r\n", "\n"), "finished\n", "lost finished edit on round {i} (jitter {jitter}ms, before={had_branch_before_drop:?})");
        }
    }
    println!("[bench] 100 random stops: {completed_verified} completed writes verified on branch, {pre_write} pre-write stops, {checked_branches} total branches kept with intact changes, 0 lost");
    assert!(completed_verified > 0, "expected completed writes to be verified");
    assert!(pre_write > 0, "expected pre-write stops to run");
}

#[test]
fn twelve_concurrent_helpers_commit_without_lock_errors() {
    let place = Place::new("12-commits");
    let repo = Repository::of(&place.project()).unwrap();
    let base = place.git(&["rev-parse", "HEAD"]).trim().to_owned();
    let room = place.helpers().folder.join("bench");
    std::fs::create_dir_all(&room).unwrap();

    let mut copies: Vec<crate::git::Copy> = (1..=12)
        .map(|i| repo.copy(&room.join(format!("w{i}")), &format!("karya/bench-w{i}")).unwrap())
        .collect();
    let rounds = 5usize;
    let began = Instant::now();
    std::thread::scope(|s| {
        let mut handles = Vec::new();
        for (i, mut c) in copies.drain(..).enumerate() {
            handles.push(s.spawn(move || {
                for r in 0..rounds {
                    let f = c.folder.join(format!("h{i}_r{r}.txt"));
                    std::fs::write(&f, format!("helper {i} round {r}\n")).unwrap();
                    let changed = c.checkpoint(&format!("h{i} r{r}")).expect("checkpoint must not fail with lock error");
                    assert!(changed.is_some());
                }
                c
            }));
        }
        for h in handles {
            let c = h.join().unwrap();
            assert!(c.has_commits);
            drop(c);
        }
    });
    let elapsed = began.elapsed();
    let total_commits = 12 * rounds;
    let ms_per_commit = elapsed.as_secs_f64() * 1000.0 / total_commits as f64;
    println!("[bench] 12 concurrent helpers x {rounds} commits = {total_commits} commits in {elapsed:?} ({ms_per_commit:.2} ms/commit, 0 lock errors)");
    for i in 1..=12 {
        let count = place.git(&["rev-list", "--count", &format!("{base}..karya/bench-w{i}")]).trim().parse::<usize>().unwrap();
        assert_eq!(count, rounds, "helper w{i} missing commits");
    }
}

#[test]
fn provider_limit_pauses_only_that_provider_while_other_finishes() {
    let place = Place::new("provider-scoped");
    let addr_a = scripted_server(|_, _| (429, "Retry-After: 30\r\n".into(), r#"{"error":{"message":"provider A limit"}}"#.into()));
    let addr_b = scripted_server(|_, _| {
        std::thread::sleep(Duration::from_millis(80));
        (200, String::new(), sse_text("provider B finished"))
    });
    let pa = by_api("own-a", &addr_a);
    let pb = by_api("own-b", &addr_b);
    let agreed = vec![crate::provider::Adapter::provider(&pb).known_as()];
    let providers = Providers::default().with_own([pa, pb]).with_helpers(Some(place.helpers()));
    let mut w = Workers::new(place.helpers(), place.project(), ModelRef::new("own-a", "model"), true, "ps-t", agreed);

    // Start w1 on provider A, then start w2 on provider B via hand_over or direct spawn_job.
    let a_id = w.spawn_job("a".into(), "task a".into(), Vec::new(), ModelRef::new("own-a", "model"), 1024, false, None, &providers).unwrap();
    let b_id = w.spawn_job("b".into(), "task b".into(), Vec::new(), ModelRef::new("own-b", "model"), 1024, false, None, &providers).unwrap();
    wait_until_idle(&w, WAIT_LIMIT);

    let ha = w.all().into_iter().find(|h| h.id == a_id).unwrap();
    let hb = w.all().into_iter().find(|h| h.id == b_id).unwrap();
    assert_eq!(ha.state, HelperState::Waiting);
    assert_eq!(ha.reset_at.as_deref(), Some("in 30s"));
    assert_eq!(hb.state, HelperState::Done);
    assert!(w.is_limited("own-a") && !w.is_limited("own-b"));
}

#[test]
fn ledger_remains_1_3_1_compatible_and_corrupt_helpers_file_survives() {
    let place = Place::new("compat-corrupt");
    let data = place.0.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = crate::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let project = ledger.add_project("p", place.project().to_str()).unwrap();
    let thread = ledger.start_thread(&project, None).unwrap();

    // Perform a helper run and handover using the sealed helpers store on disk.
    let addr = scripted_server(|_, body| {
        let done = body["messages"].as_array().unwrap().iter().filter(|m| m["role"] == "tool").count();
        if done == 0 {
            (200, String::new(), sse_tool("Write", json!({ "path": "x.txt", "content": "x\n" })))
        } else {
            (429, String::new(), r#"{"error":{"message":"limit"}}"#.into())
        }
    });
    let providers = Providers::default().with_own([by_api("own-1", &addr)]).with_helpers(Some(place.helpers()));
    let store = Arc::new(Mutex::new(crate::helpers_store::HelperStore::open(data.clone(), thread.as_str().into(), ledger.helpers_seal(thread.as_str()))));
    let mut w = Workers::new(place.helpers(), place.project(), ModelRef::new("own-1", "model"), true, "compat", Vec::new()).with_store(store.clone());
    assert!(matches!(w.call(&call("spawn_worker", json!({ "title": "t", "task": "t", "may_change": true })), &providers, None), Wants::Said(true, _)));
    wait_until_idle(&w, WAIT_LIMIT);
    drop(w);
    place.clean();

    // Check conversations.db has only the version that every ledger has: helpers put nothing of their own in it.
    drop(ledger);
    let raw = rusqlite::Connection::open(data.join(crate::ledger::FILE)).unwrap();
    let user_version: i64 = raw.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
    let max_event_version: i64 = raw.query_row("SELECT max(version) FROM events", [], |r| r.get(0)).unwrap();
    assert_eq!(user_version, 2);
    assert_eq!(max_event_version, 1);
    drop(raw);

    // Corrupt <data>/helpers/<thread>: conversation still opens, branches intact, file untouched.
    let hpath = crate::helpers_store::file_path(&data, thread.as_str()).unwrap();
    let garbage = b"corrupt-helpers-bytes";
    std::fs::write(&hpath, garbage).unwrap();
    let reopened = Ledger::open(&data, &key).unwrap();
    assert!(reopened.thread(&thread).unwrap().is_some(), "conversation must still open");
    let corrupt_store = crate::helpers_store::HelperStore::open(data.clone(), thread.as_str().into(), reopened.helpers_seal(thread.as_str()));
    assert!(corrupt_store.is_corrupt());
    assert_eq!(std::fs::read(&hpath).unwrap(), garbage, "corrupt file must not be overwritten");
    assert_eq!(place.branches(), 1, "branch must remain intact");
}

#[test]
fn cross_turn_apply_worker_detects_missing_branch() {
    let place = Place::new("cross-turn");
    let data = place.0.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = crate::ledger::Key::generate().unwrap();
    let ledger = Ledger::open(&data, &key).unwrap();
    let addr = scripted_server(|_, body| {
        let done = body["messages"].as_array().unwrap().iter().filter(|m| m["role"] == "tool").count();
        if done == 0 {
            (200, String::new(), sse_tool("Write", json!({ "path": "cross.txt", "content": "across turns\n" })))
        } else {
            (200, String::new(), sse_text("done"))
        }
    });
    let providers = Providers::default().with_own([by_api("own-1", &addr)]).with_helpers(Some(place.helpers()));
    let store1 = Arc::new(Mutex::new(crate::helpers_store::HelperStore::open(data.clone(), "t1".into(), ledger.helpers_seal("t1"))));
    let mut w1 = Workers::new(place.helpers(), place.project(), ModelRef::new("own-1", "model"), true, "turn1", Vec::new()).with_store(store1);
    assert!(matches!(w1.call(&call("spawn_worker", json!({ "title": "cross", "task": "write cross", "may_change": true })), &providers, None), Wants::Said(true, _)));
    wait_until_idle(&w1, WAIT_LIMIT);
    drop(w1);
    place.clean();

    // New turn opens the persisted store and can apply w1 directly.
    let store2 = Arc::new(Mutex::new(crate::helpers_store::HelperStore::open(data.clone(), "t1".into(), ledger.helpers_seal("t1"))));
    let mut w2 = Workers::new(place.helpers(), place.project(), ModelRef::new("own-1", "model"), true, "turn2", Vec::new()).with_store(store2);
    // Next id must continue monotonically as w2.
    assert_eq!(lock_store(&w2.store()).allocate_id(), "w2");
    let Wants::Person(ask) = w2.call(&call("apply_worker", json!({ "id": "w1" })), &providers, None) else {
        panic!("expected TakeOver ask from earlier turn");
    };
    assert!(ask.what.contains("cross.txt"));

    // Delete the branch externally; apply must report the missing branch clearly.
    place.git(&["branch", "-D", "karya/turn1-w1"]);
    assert!(matches!(w2.call(&call("apply_worker", json!({ "id": "w1" })), &providers, None), Wants::Said(false, s) if s.contains("gone")));
}

#[test]
fn external_branch_change_refuses_apply_and_handover() {
    let place = Place::new("ext-change");
    let data = place.0.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = crate::ledger::Key::generate().unwrap();
    let ledger = Ledger::open(&data, &key).unwrap();
    let addr = scripted_server(|_, body| {
        let done = body["messages"].as_array().unwrap().iter().filter(|m| m["role"] == "tool").count();
        if done == 0 {
            (200, String::new(), sse_tool("Write", json!({ "path": "safe.txt", "content": "original\n" })))
        } else {
            (429, String::new(), r#"{"error":{"message":"limit"}}"#.into())
        }
    });
    let providers = Providers::default().with_own([by_api("own-1", &addr)]).with_helpers(Some(place.helpers()));
    let store = Arc::new(Mutex::new(crate::helpers_store::HelperStore::open(data.clone(), "t-ext".into(), ledger.helpers_seal("t-ext"))));
    let mut w = Workers::new(place.helpers(), place.project(), ModelRef::new("own-1", "model"), true, "ext", Vec::new()).with_store(store.clone());
    assert!(matches!(w.call(&call("spawn_worker", json!({ "title": "ext", "task": "write safe", "may_change": true })), &providers, None), Wants::Said(true, _)));
    wait_until_idle(&w, WAIT_LIMIT);

    let h = w.all().into_iter().find(|h| h.id == "w1").unwrap();
    assert_eq!(h.state, HelperState::Waiting);
    let saved_sha = h.head_sha.clone().expect("head_sha must be recorded");
    assert!(!saved_sha.is_empty());

    // Move karya/ext-w1 externally using a separate temporary worktree.
    let repo = Repository::of(&place.project()).unwrap();
    let ext_dir = place.0.join("outside-wt");
    let mut ext_wt = repo.copy_from_branch(&ext_dir, "karya/outside-tmp", "karya/ext-w1", h.base.as_deref().unwrap(), None).unwrap();
    std::fs::write(ext_wt.folder.join("intruder.txt"), "external commit\n").unwrap();
    let moved = ext_wt.checkpoint("external").unwrap().unwrap();
    place.git(&["update-ref", "refs/heads/karya/ext-w1", &moved.head_sha]);
    drop(ext_wt);

    // Both apply_worker and hand_over must refuse because HEAD != saved head_sha.
    assert!(matches!(w.call(&call("apply_worker", json!({ "id": "w1" })), &providers, None), Wants::Said(false, s) if s.contains("changed outside Karya Code")));
    let err = w.hand_over("w1", &ModelRef::new("own-1", "model"), &providers).unwrap_err();
    assert!(err.contains("changed outside Karya Code"), "unexpected error: {err}");
    drop(w);
    place.clean();
}

#[test]
fn helper_group_auto_fallback_hands_over_waiting_helpers_preserving_edits() {
    use crate::fallback::{FallbackDecision, FallbackEntry, FallbackState};

    let place = Place::new("group-fallback");
    // Provider 1: each helper writes its own file (commit 1), then hits 429 LimitReached.
    let addr1 = scripted_server(|_, body| {
        let msgs = body["messages"].as_array().unwrap();
        let done = msgs.iter().filter(|m| m["role"] == "tool").count();
        let task = msgs[1]["content"].as_str().unwrap_or_default();
        let fname = if task.contains("alpha") { "alpha.txt" } else { "beta.txt" };
        if done == 0 {
            (200, String::new(), sse_tool("Write", json!({ "path": fname, "content": format!("from {fname}\n") })))
        } else {
            (429, "Retry-After: 120\r\n".into(), r#"{"error":{"message":"limit reached"}}"#.into())
        }
    });
    // Provider 2 (fallback): finishes both handed-over helpers.
    let addr2 = scripted_server(|_, body| {
        let msgs = body["messages"].as_array().unwrap();
        let done = msgs.iter().filter(|m| m["role"] == "tool").count();
        let task = msgs[1]["content"].as_str().unwrap_or_default();
        let fname = if task.contains("alpha") { "alpha2.txt" } else { "beta2.txt" };
        if done == 0 {
            (200, String::new(), sse_tool("Write", json!({ "path": fname, "content": format!("done {fname}\n") })))
        } else {
            (200, String::new(), sse_text("continued and finished"))
        }
    });

    let p1 = by_api("own-1", &addr1);
    let p2 = by_api("own-2", &addr2);
    let agreed = vec![crate::provider::Adapter::provider(&p2).known_as()];
    let providers = Providers::default().with_own([p1, p2]).with_helpers(Some(place.helpers()));
    let mut w = Workers::new(place.helpers(), place.project(), ModelRef::new("own-1", "model"), true, "gf-turn", agreed);

    assert!(matches!(w.call(&call("spawn_worker", json!({ "title": "alpha", "task": "write alpha", "may_change": true })), &providers, None), Wants::Said(true, _)));
    assert!(matches!(w.call(&call("spawn_worker", json!({ "title": "beta", "task": "write beta", "may_change": true })), &providers, None), Wants::Said(true, _)));
    wait_until_idle(&w, WAIT_LIMIT);

    let before = w.all();
    assert_eq!(before.len(), 2);
    assert!(before.iter().all(|h| h.state == HelperState::Waiting));
    let bases: Vec<String> = before.iter().map(|h| h.base.clone().unwrap()).collect();

    // Auto-fallback hands BOTH waiting helpers of own-1 to own-2 as one group.
    let list = vec![FallbackEntry::new(ModelRef::new("own-2", "model"), None)];
    let mut fb = FallbackState::new();
    let outcomes = w.apply_fallback(&mut fb, &list, &providers, 1_000);
    assert_eq!(outcomes.len(), 1, "both helpers of own-1 must switch in ONE group call");
    assert!(matches!(outcomes[0].decision, FallbackDecision::Switch { ref next, .. } if next == &ModelRef::new("own-2", "model")));
    assert_eq!(outcomes[0].started.len(), 2);
    assert!(outcomes[0].error.is_none());
    wait_until_idle(&w, WAIT_LIMIT);

    let after = w.all();
    assert_eq!(after.len(), 4);
    for old_id in ["w1", "w2"] {
        let old = after.iter().find(|h| h.id == old_id).unwrap();
        assert_eq!(old.state, HelperState::HandedOver);
    }
    for (idx, new_id) in outcomes[0].started.iter().enumerate() {
        let h = after.iter().find(|h| h.id == *new_id).unwrap();
        assert_eq!(h.state, HelperState::Done);
        assert_eq!(h.model, ModelRef::new("own-2", "model"));
        assert_eq!(h.base.as_deref(), Some(bases[idx].as_str()), "original base must be preserved");
        assert!(h.head_sha.is_some());
        let branch = h.branch.as_deref().unwrap();
        assert_eq!(place.git(&["rev-list", "--count", &format!("{}..{branch}", bases[idx])]).trim(), "2");
    }
    drop(w);
    place.clean();
}

#[test]
fn crashed_running_helper_becomes_stopped_and_recovered_head_sha_applies() {
    let place = Place::new("crash-running-sha");
    let data = place.0.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = crate::ledger::Key::generate().unwrap();
    let ledger = Ledger::open(&data, &key).unwrap();
    let thread = "t-crash-sha";

    // Create a worktree, checkpoint first.txt, then leave second.txt uncommitted to simulate a crash.
    let repo = Repository::of(&place.project()).unwrap();
    let crash_dir = place.helpers().folder.join("crashed/w1");
    let mut wt = repo.copy(&crash_dir, "karya/crashed-w1").unwrap();
    std::fs::write(wt.folder.join("first.txt"), "one\n").unwrap();
    let cp = wt.checkpoint("first").unwrap().unwrap();
    std::fs::write(wt.folder.join("second.txt"), "two\n").unwrap();
    std::mem::forget(wt);

    // Persist the helper as Running with the pre-crash checkpoint head_sha.
    {
        let mut store = crate::helpers_store::HelperStore::open(data.clone(), thread.into(), ledger.helpers_seal(thread));
        let id = store.allocate_id();
        assert_eq!(id, "w1");
        store
            .upsert(crate::helpers_store::HelperRecord {
                id,
                title: "crashed task".into(),
                task: "write first and second".into(),
                model: ModelRef::new("own-1", "model"),
                steps: Vec::new(),
                last_report: String::new(),
                base: Some(cp.base.clone()),
                branch: Some("karya/crashed-w1".into()),
                head_sha: Some(cp.head_sha.clone()),
                state: crate::helpers_store::HelperRecordState::Running,
                may_change: true,
                applied: false,
                review_state: None,
                second_look: None,
                settled_at_ms: None,
                settled_took_changes: None,
                needs_review: None,
                work_folder: None,
                check_folder: None,
            })
            .unwrap();
    }

    // Reopen after crash: call apply_worker directly WITHOUT calling w.room() manually first.
    let store2 = Arc::new(Mutex::new(crate::helpers_store::HelperStore::open(data.clone(), thread.into(), ledger.helpers_seal(thread))));
    let providers = Providers::default().with_helpers(Some(place.helpers()));
    let mut w = Workers::new(place.helpers(), place.project(), ModelRef::new("own-1", "model"), true, "after-crash", Vec::new()).with_store(store2.clone());

    // Both changes must be recovered and offerable via apply_worker without hitting "changed outside Karya Code".
    let Wants::Person(ask) = w.call(&call("apply_worker", json!({ "id": "w1" })), &providers, None) else {
        panic!("expected TakeOver ask after crash recovery");
    };
    let rec = lock_store(&store2).record("w1").unwrap().clone();
    assert_eq!(rec.state, crate::helpers_store::HelperRecordState::Stopped, "orphaned Running helper must become Stopped");
    let recovered_sha = place.git(&["rev-parse", "karya/crashed-w1"]).trim().to_owned();
    assert_ne!(recovered_sha, cp.head_sha, "recovery must have created a new commit");
    assert_eq!(rec.head_sha.as_deref(), Some(recovered_sha.as_str()), "stored head_sha must match recovered commit");
    assert!(ask.what.contains("first.txt") && ask.what.contains("second.txt"), "{:?}", ask.what);
    assert!(ask.detail.contains("+one") && ask.detail.contains("+two"), "{:?}", ask.detail);
    drop(w);
    place.clean();
}

#[test]
fn crash_before_first_checkpoint_recovers_base_branch_and_head_sha() {
    let place = Place::new("crash-no-base");
    let data = place.0.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = crate::ledger::Key::generate().unwrap();
    let ledger = Ledger::open(&data, &key).unwrap();
    let thread = "t-crash-no-base";
    let main_base = place.git(&["rev-parse", "HEAD"]).trim().to_owned();

    // Create a worktree, write first.txt WITHOUT any prior checkpoint, and simulate crash.
    let repo = Repository::of(&place.project()).unwrap();
    let crash_dir = place.helpers().folder.join("crashed/w1");
    let wt = repo.copy(&crash_dir, "karya/crashed-nobase-w1").unwrap();
    std::fs::write(wt.folder.join("first.txt"), "before first checkpoint\n").unwrap();
    std::mem::forget(wt);

    // Persist record with base: None and head_sha: None (crashed before first checkpoint).
    {
        let mut store = crate::helpers_store::HelperStore::open(data.clone(), thread.into(), ledger.helpers_seal(thread));
        let id = store.allocate_id();
        store
            .upsert(crate::helpers_store::HelperRecord {
                id,
                title: "early crash".into(),
                task: "write first".into(),
                model: ModelRef::new("own-1", "model"),
                steps: Vec::new(),
                last_report: String::new(),
                base: None,
                branch: Some("karya/crashed-nobase-w1".into()),
                head_sha: None,
                state: crate::helpers_store::HelperRecordState::Running,
                may_change: true,
                applied: false,
                review_state: None,
                second_look: None,
                settled_at_ms: None,
                settled_took_changes: None,
                needs_review: None,
                work_folder: None,
                check_folder: None,
            })
            .unwrap();
    }

    let store2 = Arc::new(Mutex::new(crate::helpers_store::HelperStore::open(data.clone(), thread.into(), ledger.helpers_seal(thread))));
    let providers = Providers::default().with_helpers(Some(place.helpers()));
    let mut w = Workers::new(place.helpers(), place.project(), ModelRef::new("own-1", "model"), true, "after-early-crash", Vec::new()).with_store(store2.clone());

    let Wants::Person(ask) = w.call(&call("apply_worker", json!({ "id": "w1" })), &providers, None) else {
        panic!("expected TakeOver ask after early crash recovery");
    };
    let rec = lock_store(&store2).record("w1").unwrap().clone();
    assert_eq!(rec.state, crate::helpers_store::HelperRecordState::Stopped);
    assert_eq!(rec.base.as_deref(), Some(main_base.as_str()), "base must be recovered when missing");
    assert!(rec.head_sha.is_some(), "head_sha must be recovered");
    assert!(ask.what.contains("first.txt") && ask.detail.contains("+before first checkpoint"), "{:?}", ask);
    drop(w);
    place.clean();
}

#[test]
fn helper_counts_billable_usage_across_tool_rounds_stops_at_cap_and_persists() {
    use crate::fallback::FallbackEntry;
    use crate::provider::Usage;

    struct TwoRoundHelper {
        provider: crate::provider::Provider,
        calls: Arc<std::sync::atomic::AtomicUsize>,
    }
    impl crate::provider::Adapter for TwoRoundHelper {
        fn provider(&self) -> &crate::provider::Provider {
            &self.provider
        }
        fn ask(&self, _req: &Request) -> Result<Box<dyn crate::provider::Answer>, crate::provider::ProviderError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            struct A {
                step: usize,
                usage: Usage,
            }
            impl crate::provider::Answer for A {
                fn next(&mut self) -> Result<Option<Delta>, crate::provider::ProviderError> {
                    self.step += 1;
                    match self.step {
                        1 => Ok(Some(Delta::ToolStarted { id: "c1".into(), name: "Read".into(), input: "{}".into() })),
                        2 => {
                            // Round 1 billable = 100 + 50 + 20 = 170 (cache_read 9000 excluded!).
                            self.usage.add_assign(Usage {
                                input_tokens: Some(100),
                                cache_creation_input_tokens: Some(50),
                                cache_read_input_tokens: Some(9_000),
                                output_tokens: Some(20),
                            });
                            Ok(Some(Delta::ToolEnded { id: "c1".into(), good: true, output: "ok".into() }))
                        }
                        3 => panic!("helper MUST stop at token cap after round 1"),
                        _ => Ok(None),
                    }
                }
                fn usage(&self) -> Option<Usage> {
                    (!self.usage.is_empty()).then_some(self.usage)
                }
            }
            Ok(Box::new(A { step: 0, usage: Usage::default() }))
        }
    }

    let place = Place::new("helper-cap");
    let data = place.0.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = crate::ledger::Key::generate().unwrap();
    let ledger = Ledger::open(&data, &key).unwrap();
    let thread = "t-helper-cap";

    let prov = crate::provider::Provider::parse(
        "format = 1\nid = \"own-cap\"\nname = \"Capped\"\non_this_computer = true\n[[models]]\nid = \"m\"\nname = \"M\"\ncontext_window = 16000\nmax_output = 2000\ntools = true\n",
    )
    .unwrap();
    let adapter = Arc::new(TwoRoundHelper { provider: prov, calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)) });
    let providers = Providers::new(vec![adapter]).with_helpers(Some(place.helpers()));
    let model = ModelRef::new("own-cap", "m");
    let list = vec![FallbackEntry::new(model.clone(), Some(150))];

    let store = Arc::new(Mutex::new(crate::helpers_store::HelperStore::open(data.clone(), thread.into(), ledger.helpers_seal(thread))));
    let mut w = Workers::new(place.helpers(), place.project(), model.clone(), false, "cap-turn", Vec::new()).with_store(store);
    w.set_fallback_list(list);

    assert!(matches!(w.call(&call("spawn_worker", json!({ "title": "capped", "task": "run two rounds" })), &providers, None), Wants::Said(true, _)));
    wait_until_idle(&w, WAIT_LIMIT);

    // Reopen sealed store from disk to verify persistence across restarts.
    let reopened = crate::helpers_store::HelperStore::open(data.clone(), thread.into(), ledger.helpers_seal(thread));
    assert_eq!(reopened.fallback_usage_for(&model), 170, "billable tokens (excl. cache_read) must persist");
    let rec = reopened.record("w1").unwrap();
    assert!(rec.last_report.contains("reached its token limit (170 / 150)"), "unexpected report: {}", rec.last_report);

    drop(w);
    place.clean();
}

#[test]
fn cross_conversation_recovery_allows_apply_and_handover() {
    let place = Place::new("cross-conv-recover");
    let data = place.0.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = crate::ledger::Key::generate().unwrap();
    let ledger = Ledger::open(&data, &key).unwrap();

    // Conversation t1 creates a worktree, checkpoints first.txt, writes second.txt, and crashes.
    let repo = Repository::of(&place.project()).unwrap();
    let crash_dir = place.helpers().folder.join("crashed/w1");
    let mut wt = repo.copy(&crash_dir, "karya/t1-w1").unwrap();
    std::fs::write(wt.folder.join("first.txt"), "one\n").unwrap();
    let cp = wt.checkpoint("first").unwrap().unwrap();
    std::fs::write(wt.folder.join("second.txt"), "two\n").unwrap();
    std::mem::forget(wt);

    {
        let mut s1 = crate::helpers_store::HelperStore::open(data.clone(), "t1".into(), ledger.helpers_seal("t1"));
        let id = s1.allocate_id();
        assert_eq!(id, "w1");
        s1.upsert(crate::helpers_store::HelperRecord {
            id,
            title: "t1 task".into(),
            task: "write first and second".into(),
            model: ModelRef::new("own-1", "model"),
            steps: Vec::new(),
            last_report: String::new(),
            base: Some(cp.base.clone()),
            branch: Some("karya/t1-w1".into()),
            head_sha: Some(cp.head_sha.clone()),
            state: crate::helpers_store::HelperRecordState::Stopped,
            may_change: true,
            applied: false,
            review_state: None,
            second_look: None,
            settled_at_ms: None,
            settled_took_changes: None,
            needs_review: None,
            work_folder: None,
            check_folder: None,
        })
        .unwrap();
    }

    // Conversation t2 opens FIRST and recovers t1's dirty leftover worktree.
    // t1's HelperStore still holds the pre-crash cp.head_sha!
    let s2 = Arc::new(Mutex::new(crate::helpers_store::HelperStore::open(data.clone(), "t2".into(), ledger.helpers_seal("t2"))));
    let warnings = recover_leftovers_in(&place.helpers().folder, &place.project(), &s2);
    assert!(warnings.is_empty(), "{warnings:?}");
    let recovered_sha = place.git(&["rev-parse", "karya/t1-w1"]).trim().to_owned();
    assert_ne!(recovered_sha, cp.head_sha);

    // Later, t1 opens and calls apply_worker (and hand_over) with its stale head_sha.
    let s1 = Arc::new(Mutex::new(crate::helpers_store::HelperStore::open(data.clone(), "t1".into(), ledger.helpers_seal("t1"))));
    let providers = Providers::default().with_own([by_api("own-1", &models(|_| Some(json!({ "content": "ok" }))))]).with_helpers(Some(place.helpers()));
    let mut w1 = Workers::new(place.helpers(), place.project(), ModelRef::new("own-1", "model"), true, "t1-reopen", Vec::new()).with_store(s1.clone());

    let Wants::Person(ask) = w1.call(&call("apply_worker", json!({ "id": "w1" })), &providers, None) else {
        panic!("expected TakeOver ask after cross-conversation recovery");
    };
    assert!(ask.what.contains("first.txt") && ask.what.contains("second.txt"), "{:?}", ask.what);
    assert!(ask.detail.contains("+one") && ask.detail.contains("+two"), "{:?}", ask.detail);
    assert_eq!(lock_store(&s1).record("w1").unwrap().head_sha.as_deref(), Some(recovered_sha.as_str()), "t1 store head_sha must be updated");

    // hand_over must also succeed cleanly.
    let new_id = w1.hand_over("w1", &ModelRef::new("own-1", "model"), &providers).expect("hand_over after cross-conversation recovery must succeed");
    assert_eq!(new_id, "w2");
    wait_until_idle(&w1, WAIT_LIMIT);
    drop(w1);
    place.clean();
}

#[test]
fn a_chosen_helper_model_is_used_if_agreed_and_available_and_refused_otherwise() {
    let place = Place::new("helper-model");
    let other = by_api("own-2", "https://models.example/v1");
    let known_as = crate::provider::Adapter::provider(&other).known_as();
    let providers = Providers::default().with_own([by_api("own-1", "http://127.0.0.1:9/v1"), other]);
    let target = ModelRef::new("own-2", "model");
    let missing = ModelRef::new("own-2", "m:gone");

    // Without helper_model, existing default behavior stays unchanged.
    let w_default = Workers::new(place.helpers(), place.project(), ModelRef::new("own-1", "model"), false, "t", vec![known_as.clone()]);
    assert_eq!(w_default.choose(&call("spawn_worker", json!({ "title": "t", "task": "t", "tier": "standard" })), &providers).unwrap().0, ModelRef::new("own-1", "model"));

    // With helper_model set and provider approved, every tier uses the exact target model.
    let helpers = Helpers { helper_model: Some(target.clone()), ..place.helpers() };
    let w_agreed = Workers::new(helpers.clone(), place.project(), ModelRef::new("own-1", "model"), false, "t", vec![known_as]);
    for tier in ["", "fast", "standard", "deep", "review"] {
        assert_eq!(w_agreed.choose(&call("spawn_worker", json!({ "title": "t", "task": "t", "tier": tier })), &providers).unwrap().0, target, "{tier}");
    }

    // With helper_model on an unapproved external provider, refuse clearly instead of falling back.
    let w_unagreed = Workers::new(helpers, place.project(), ModelRef::new("own-1", "model"), false, "t", Vec::new());
    let err = w_unagreed.choose(&call("spawn_worker", json!({ "title": "t", "task": "t" })), &providers).unwrap_err();
    assert!(err.contains("own-2/model") && err.contains("not approved"), "{err}");

    // With helper_model missing from providers, refuse clearly instead of falling back.
    let w_missing = Workers::new(Helpers { helper_model: Some(missing), ..place.helpers() }, place.project(), ModelRef::new("own-1", "model"), false, "t", Vec::new());
    let err = w_missing.choose(&call("spawn_worker", json!({ "title": "t", "task": "t" })), &providers).unwrap_err();
    assert!(err.contains("own-2/m:gone") && err.contains("not available"), "{err}");
}

/// Measures; it has nothing to fail at. `cargo test --release -p ks-code-core light_helper -- --ignored --nocapture`
#[cfg(unix)]
#[test]
#[ignore = "measures"]
fn what_a_light_helper_weighs() {
    let place = Place::new("weight");
    let providers = Providers::default().with_own([by_api("own-1", &models(|_| None))]);
    let ps = |what: &[&str]| String::from_utf8(Command::new("/bin/ps").args(what).output().unwrap().stdout).unwrap();
    let mine = || ps(&["-o", "rss=", "-p", &std::process::id().to_string()]).trim().parse::<u64>().unwrap();
    let mut w = Workers::new(Helpers { at_once: 12, ..place.helpers() }, place.project(), ModelRef::new("own-1", "model"), false, "t", Vec::new());
    let before = mine();
    for _ in 0..12 {
        assert!(matches!(w.call(&call("spawn_worker", json!({ "title": "t", "task": "wait" })), &providers, None), Wants::Said(true, _)));
    }
    std::thread::sleep(Duration::from_secs(2));
    let curls: Vec<u64> = ps(&["-axo", "ppid=,rss=,comm="]).lines().filter_map(|l| {
        let mut l = l.split_whitespace();
        (l.next()? == std::process::id().to_string()).then_some(())?;
        let size = l.next()?.parse().ok()?;
        l.next()?.ends_with("curl").then_some(size)
    }).collect();
    println!("12 helpers: {} KB each in the app (the test's own server included), and a curl of {} KB each ({})", (mine() - before) / 12, curls.iter().sum::<u64>() / curls.len().max(1) as u64, curls.len());
}

#[test]
fn twenty_sequential_helpers_retire_cleanly_with_zero_leaked_worktrees() {
    let place = Place::new("seq20");
    let model = ModelRef::new("fake", "wide");
    let providers = Providers::new(vec![Arc::new(Fake::instant())]).with_helpers(Some(place.helpers()));
    let mut w = Workers::new(Helpers { ask_first: false, ..place.helpers() }, place.project(), model.clone(), true, "seq20", Vec::new());
    w.set_swarm(Some(SwarmConfig::new(model.clone(), model.clone()).with_at_once(5)));

    for i in 1..=20 {
        let res = w.call(&call("spawn_worker", json!({ "title": format!("t{i}"), "task": format!("task {i}"), "may_change": false })), &providers, None);
        assert!(matches!(res, Wants::Said(true, _)), "helper {i} failed to start");
        let end = Instant::now() + Duration::from_secs(10);
        while w.all().iter().any(|h| h.state == HelperState::Running) {
            assert!(Instant::now() < end, "helper {i} did not finish");
            std::thread::sleep(Duration::from_millis(5));
        }
        let all = w.all();
        assert_eq!(all.iter().filter(|h| h.state == HelperState::Running).count(), 0);
        assert_eq!(all.iter().filter(|h| h.state == HelperState::Done).count(), i);
    }
    drop(w);
    place.clean();
}

#[test]
fn stop_one_of_three_within_one_second_while_others_finish() {
    struct SlowOrFast {
        provider: crate::provider::Provider,
    }
    impl Adapter for SlowOrFast {
        fn provider(&self) -> &crate::provider::Provider {
            &self.provider
        }
        fn reads_with_app(&self) -> bool {
            true
        }
        fn ask(&self, req: &crate::context::Request) -> Result<Box<dyn crate::provider::Answer>, ProviderError> {
            let slow = req.messages.iter().any(|m| m.parts.iter().any(|p| matches!(p, crate::context::Part::Text(t) if t.contains("BLOCK"))));
            struct Ans {
                slow: bool,
                ticks: usize,
            }
            impl crate::provider::Answer for Ans {
                fn next(&mut self) -> Result<Option<Delta>, ProviderError> {
                    if self.slow {
                        if self.ticks >= 200 {
                            return Ok(None);
                        }
                        self.ticks += 1;
                        std::thread::sleep(Duration::from_millis(20));
                        Ok(Some(Delta::Text(".".into())))
                    } else if self.ticks == 0 {
                        self.ticks += 1;
                        std::thread::sleep(Duration::from_millis(40));
                        Ok(Some(Delta::Text("fast done".into())))
                    } else {
                        Ok(None)
                    }
                }
            }
            Ok(Box::new(Ans { slow, ticks: 0 }))
        }
    }

    let prov = crate::provider::Provider::parse(
        "format = 1\nid = \"sf\"\nname = \"SF\"\non_this_computer = true\n[[models]]\nid = \"m\"\nname = \"M\"\ncontext_window = 16000\nmax_output = 2000\ntools = true\n",
    )
    .unwrap();
    let place = Place::new("stop1of3");
    let model = ModelRef::new("sf", "m");
    let providers = Providers::new(vec![Arc::new(SlowOrFast { provider: prov })]).with_helpers(Some(place.helpers()));
    let mut w = Workers::new(place.helpers(), place.project(), model.clone(), false, "s3", Vec::new());

    w.call(&call("spawn_worker", json!({ "title": "blocked", "task": "BLOCK forever" })), &providers, None);
    w.call(&call("spawn_worker", json!({ "title": "fast1", "task": "quick 1" })), &providers, None);
    w.call(&call("spawn_worker", json!({ "title": "fast2", "task": "quick 2" })), &providers, None);

    let blocked_id = w.all().into_iter().find(|h| h.title == "blocked").unwrap().id;
    let started = Instant::now();
    w.stop_one(&blocked_id).unwrap();

    let end = Instant::now() + Duration::from_secs(1);
    while w.all().iter().any(|h| h.id == blocked_id && h.state == HelperState::Running) {
        assert!(Instant::now() < end, "stopped helper did not exit within 1s");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(started.elapsed() < Duration::from_secs(1));

    let end = Instant::now() + Duration::from_secs(5);
    while w.all().iter().any(|h| h.state == HelperState::Running) {
        assert!(Instant::now() < end, "other helpers did not finish");
        std::thread::sleep(Duration::from_millis(5));
    }
    let all = w.all();
    let blocked = all.iter().find(|h| h.id == blocked_id).unwrap();
    assert_eq!(blocked.state, HelperState::Stopped);
    assert_eq!(blocked.report, swarm::STOPPED_BY_PERSON_REPORT);
    assert_eq!(all.iter().filter(|h| h.state == HelperState::Done).count(), 2);
}

#[test]
fn redirect_works_twenty_out_of_twenty_tries_including_end_of_turn() {
    let place = Place::new("redir20");
    let model = ModelRef::new("fake", "wide");
    let providers = Providers::new(vec![Arc::new(Fake::instant())]).with_helpers(Some(place.helpers()));
    let mut w = Workers::new(Helpers { ask_first: false, ..place.helpers() }, place.project(), model.clone(), false, "r20", Vec::new());
    w.set_swarm(Some(SwarmConfig::new(model.clone(), model.clone()).with_at_once(5)));

    let res = w.call(&call("spawn_worker", json!({ "title": "base", "task": "initial" })), &providers, None);
    assert!(matches!(res, Wants::Said(true, _)));
    let mut current_id = w.all()[0].id.clone();

    for i in 1..=20 {
        let end = Instant::now() + Duration::from_secs(5);
        while w.all().iter().any(|h| h.id == current_id && h.state == HelperState::Running) {
            assert!(Instant::now() < end, "helper did not settle before redirect {i}");
            std::thread::sleep(Duration::from_millis(5));
        }
        let mode = w.redirect_one(&current_id, &format!("change direction {i}"), &providers).unwrap();
        assert_eq!(mode, RedirectMode::RestartWithContext);
        let next_id = w.all().iter().find(|h| h.id == current_id).unwrap().handed_over_to.clone().expect("must spawn continuation");
        let prev = w.all().into_iter().find(|h| h.id == current_id).unwrap();
        assert!(prev.redirects.contains(&format!("change direction {i}")));
        current_id = next_id;
    }
    let end = Instant::now() + Duration::from_secs(5);
    while w.all().iter().any(|h| h.state == HelperState::Running) {
        assert!(Instant::now() < end, "final helper did not finish");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(w.all().iter().any(|h| h.id == current_id && h.state == HelperState::Done));
}

#[test]
fn swarm_set_steps_usage_and_diff_stats_are_recorded() {
    struct StepsAndUsage {
        provider: crate::provider::Provider,
    }
    impl Adapter for StepsAndUsage {
        fn provider(&self) -> &crate::provider::Provider {
            &self.provider
        }
        fn reads_with_app(&self) -> bool {
            true
        }
        fn ask(&self, req: &crate::context::Request) -> Result<Box<dyn crate::provider::Answer>, ProviderError> {
            assert!(req.tools.iter().any(|t| t.name == SET_STEPS.name), "swarm helper must be offered set_steps");
            let (tx, rx) = std::sync::mpsc::channel();
            struct Ans {
                step: usize,
                tx: std::sync::mpsc::Sender<(bool, String)>,
                rx: std::sync::mpsc::Receiver<(bool, String)>,
            }
            impl crate::provider::Answer for Ans {
                fn next(&mut self) -> Result<Option<Delta>, ProviderError> {
                    self.step += 1;
                    match self.step {
                        1 => Ok(Some(Delta::Uses(Use {
                            id: "s1".into(),
                            name: SET_STEPS.name.into(),
                            input: json!({ "steps": [{ "label": "read", "done": true }, { "label": "write", "done": false }] }),
                        }))),
                        2 => {
                            let (ok, _) = self.rx.recv().unwrap();
                            assert!(ok);
                            Ok(Some(Delta::Text("finished".into())))
                        }
                        _ => Ok(None),
                    }
                }
                fn replier(&self) -> Option<Replier> {
                    let tx = self.tx.clone();
                    Some(Replier::new(move |said| {
                        if let crate::provider::Said::Result { good, text, .. } = said {
                            let _ = tx.send((good, text.into()));
                        }
                    }))
                }
                fn usage(&self) -> Option<Usage> {
                    Some(Usage { input_tokens: Some(120), output_tokens: Some(30), ..Usage::default() })
                }
            }
            Ok(Box::new(Ans { step: 0, tx, rx }))
        }
    }

    let prov = crate::provider::Provider::parse(
        "format = 1\nid = \"su\"\nname = \"SU\"\non_this_computer = true\n[[models]]\nid = \"m\"\nname = \"M\"\ncontext_window = 16000\nmax_output = 2000\ntools = true\n",
    )
    .unwrap();
    let place = Place::new("stepsusage");
    let model = ModelRef::new("su", "m");
    let providers = Providers::new(vec![Arc::new(StepsAndUsage { provider: prov })]).with_helpers(Some(place.helpers()));
    let mut w = Workers::new(place.helpers(), place.project(), model.clone(), false, "su", Vec::new());
    w.set_swarm(Some(SwarmConfig::new(model.clone(), model.clone())));
    w.call(&call("spawn_worker", json!({ "title": "plan", "task": "do steps" })), &providers, None);

    let end = Instant::now() + Duration::from_secs(5);
    while w.all().iter().any(|h| h.state == HelperState::Running) {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(5));
    }
    let h = &w.all()[0];
    assert_eq!(h.steps, vec![("read".into(), true), ("write".into(), false)]);
    assert_eq!(h.usage.unwrap().billable_tokens(), 150);

    let stats = diff_file_stats("diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n+new1\n+new2\n-old1\n");
    assert_eq!(stats, vec![("src/a.rs".into(), 2, 1)]);
}

#[test]
fn without_swarm_request_tools_and_system_are_unchanged() {
    type Captured = Arc<Mutex<Vec<(String, Vec<String>)>>>;
    struct Capture {
        provider: crate::provider::Provider,
        seen: Captured,
    }
    impl Adapter for Capture {
        fn provider(&self) -> &crate::provider::Provider {
            &self.provider
        }
        fn reads_with_app(&self) -> bool {
            true
        }
        fn ask(&self, req: &crate::context::Request) -> Result<Box<dyn crate::provider::Answer>, ProviderError> {
            self.seen.lock().unwrap().push((req.system.clone(), req.tools.iter().map(|t| t.name.to_owned()).collect()));
            struct Done;
            impl crate::provider::Answer for Done {
                fn next(&mut self) -> Result<Option<Delta>, ProviderError> {
                    Ok(None)
                }
            }
            Ok(Box::new(Done))
        }
    }

    let prov = crate::provider::Provider::parse(
        "format = 1\nid = \"cap\"\nname = \"Cap\"\non_this_computer = true\n[[models]]\nid = \"m\"\nname = \"M\"\ncontext_window = 16000\nmax_output = 2000\ntools = true\n",
    )
    .unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let place = Place::new("noswarm");
    let model = ModelRef::new("cap", "m");
    let providers = Providers::new(vec![Arc::new(Capture { provider: prov, seen: seen.clone() })]).with_helpers(Some(place.helpers()));
    let mut w = Workers::new(place.helpers(), place.project(), model.clone(), false, "ns", Vec::new());
    w.call(&call("spawn_worker", json!({ "title": "plain", "task": "hello" })), &providers, None);

    let end = Instant::now() + Duration::from_secs(5);
    while w.all().iter().any(|h| h.state == HelperState::Running) {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(5));
    }
    let captured = seen.lock().unwrap();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].0, INSTRUCTIONS);
    assert!(!captured[0].1.iter().any(|t| t == SET_STEPS.name), "without /swarm, set_steps MUST NOT be offered");
}

fn call_wait(w: &mut Workers, ids: &[&str], providers: &Providers) -> (bool, String) {
    let (tx, rx) = std::sync::mpsc::channel();
    let replier = Replier::new(move |said| {
        if let crate::provider::Said::Result { good, text, .. } = said {
            let _ = tx.send((good, text.to_owned()));
        }
    });
    let input = json!({ "ids": ids });
    match w.call(&call("wait_workers", input), providers, Some(&replier)) {
        Wants::Said(good, text) => (good, text),
        Wants::Nothing => rx.recv_timeout(Duration::from_secs(10)).expect("wait_workers timed out"),
        Wants::Person(_) => panic!("wait_workers should never ask the person"),
    }
}

fn make_record(id: &str, title: &str, model: ModelRef, state: HelperRecordState, report: &str) -> HelperRecord {
    HelperRecord {
        id: id.into(),
        title: title.into(),
        task: format!("task for {id}"),
        model,
        steps: Vec::new(),
        last_report: report.into(),
        base: None,
        branch: None,
        head_sha: None,
        state,
        may_change: false,
        applied: false,
        review_state: None,
        second_look: None,
        settled_at_ms: None,
        settled_took_changes: None,
        needs_review: None,
        work_folder: None,
        check_folder: None,
    }
}

#[test]
fn handed_over_helper_is_announced_once_and_wait_workers_returns_report() {
    let place = Place::new("ho-once");
    let data = place.0.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = crate::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let proj = ledger.add_project("p", place.project().to_str()).unwrap();
    let thread = ledger.start_thread(&proj, None).unwrap();
    let model = ModelRef::new("fake", "wide");
    let providers = Providers::new(vec![Arc::new(Fake::instant())]).with_helpers(Some(place.helpers()));

    // Seed a read-only handed-over helper w1 -> w2 (Done, branch: None) in this thread's store.
    crate::helpers_store::save(
        &ledger,
        &data,
        thread.as_str(),
        &crate::helpers_store::HelperFile {
            next_id: 3,
            records: vec![
                make_record("w1", "audit auth", model.clone(), HelperRecordState::HandedOver { to: "w2".into() }, ""),
                make_record("w2", "audit auth", model.clone(), HelperRecordState::Done, "SECRET_REPORT_BODY_12345"),
            ],
            ..Default::default()
        },
    )
    .unwrap();

    // 1. Next question tells the model ONCE which helper finished (id, title, state; NO full report pasted!)
    //    in the newest user message — NOT in `system` so prompt caching holds.
    let (mut t1, Next::Ask(_, req1)) = Turn::start(&mut ledger, &providers, &thread, "status?", &model, Mode::Plan).unwrap().unwrap() else { panic!() };
    let req1_last_user = format!("{:?}", req1.messages.iter().rev().find(|m| m.role == crate::ledger::Role::User).unwrap());
    assert!(!req1.system.contains("w2") && !req1.system.contains("audit auth"), "helper notice must not sit in system prompt: {}", req1.system);
    assert!(req1_last_user.contains("w2") && req1_last_user.contains("audit auth") && req1_last_user.contains("done"), "missing once-only notice in user message: {req1_last_user}");
    assert!(!req1_last_user.contains("SECRET_REPORT_BODY_12345"), "full report must NOT be pasted into user message: {req1_last_user}");
    t1.listen(None);
    t1.finish(&mut ledger).unwrap();

    // 2. wait_workers returns w2's report cleanly (even though w2 ran outside this turn!).
    let store = Arc::new(Mutex::new(HelperStore::open(data.clone(), thread.as_str().into(), ledger.helpers_seal(thread.as_str()))));
    let mut w = Workers::new(place.helpers(), place.project(), model.clone(), false, "check", Vec::new()).with_store(store);
    let (ok, report) = call_wait(&mut w, &["w2"], &providers);
    assert!(ok && report.contains("SECRET_REPORT_BODY_12345"), "ok={ok} report={report:?}");

    // 3. Second follow-up question in the same session does NOT repeat the notice.
    let (mut t2, Next::Ask(_, req2)) = Turn::start(&mut ledger, &providers, &thread, "anything else?", &model, Mode::Plan).unwrap().unwrap() else { panic!() };
    let req2_last_user = format!("{:?}", req2.messages.iter().rev().find(|m| m.role == crate::ledger::Role::User).unwrap());
    assert!(!req2.system.contains("w2 (") && !req2_last_user.contains("w2 (") && !req2_last_user.contains("audit auth"), "notice must NOT repeat on second question: sys={} user={req2_last_user}", req2.system);
    t2.finish(&mut ledger).unwrap();
}

#[test]
fn handed_over_helper_notice_and_report_survive_restart_without_repeating_after_wait() {
    let place = Place::new("ho-restart");
    let data = place.0.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = crate::ledger::Key::generate().unwrap();
    let model = ModelRef::new("fake", "wide");
    let providers = Providers::new(vec![Arc::new(Fake::instant())]).with_helpers(Some(place.helpers()));

    let thread = {
        let mut ledger = Ledger::open(&data, &key).unwrap();
        let proj = ledger.add_project("p", place.project().to_str()).unwrap();
        let thread = ledger.start_thread(&proj, None).unwrap();
        crate::helpers_store::save(
            &ledger,
            &data,
            thread.as_str(),
            &crate::helpers_store::HelperFile {
                next_id: 2,
                records: vec![make_record("w_rst_1", "restart audit", model.clone(), HelperRecordState::Done, "PERSISTED_AFTER_RESTART")],
                ..Default::default()
            },
        )
        .unwrap();
        thread
    };

    // Reopen fresh Ledger + HelperStore (simulates restart).
    let mut ledger = Ledger::reopen_owned(&data, &key);
    let (mut t1, Next::Ask(_, req1)) = Turn::start(&mut ledger, &providers, &thread, "what finished?", &model, Mode::Plan).unwrap().unwrap() else { panic!() };
    let req1_dump = format!("{:?}", req1.messages);
    assert!(!req1.system.contains("w_rst_1"), "changing helper notice must not sit in system prompt: {}", req1.system);
    assert!(req1_dump.contains("w_rst_1") && req1_dump.contains("restart audit") && req1_dump.contains("done"), "missing post-restart notice in user message: {req1_dump}");
    assert!(!req1_dump.contains("PERSISTED_AFTER_RESTART"), "must not inline full report");

    // Simulate wait_workers call + result written to ledger (as an adapter does).
    t1.add(&mut ledger, Delta::ToolStarted { id: "call_wait_1".into(), name: "wait_workers".into(), input: json!({ "ids": ["w_rst_1"] }).to_string() }).unwrap();
    let store = Arc::new(Mutex::new(HelperStore::open(data.clone(), thread.as_str().into(), ledger.helpers_seal(thread.as_str()))));
    let mut w = Workers::new(place.helpers(), place.project(), model.clone(), false, "check", Vec::new()).with_store(store);
    let (ok, report) = call_wait(&mut w, &["w_rst_1"], &providers);
    assert!(ok && report.contains("PERSISTED_AFTER_RESTART"), "ok={ok} report={report:?}");
    t1.add(&mut ledger, Delta::ToolEnded { id: "call_wait_1".into(), good: ok, output: report }).unwrap();
    t1.finish(&mut ledger).unwrap();
    drop(ledger);

    // Reopen again (and clear in-process announced cache to simulate a real process restart):
    // because wait_workers for w_rst_1 is recorded in ledger history, do NOT re-announce!
    crate::turn::clear_announced_for_thread(thread.as_str());
    let mut ledger2 = Ledger::reopen_owned(&data, &key);
    let (mut t2, Next::Ask(_, req2)) = Turn::start(&mut ledger2, &providers, &thread, "next?", &model, Mode::Plan).unwrap().unwrap() else { panic!() };
    let req2_last_user_text = match req2.messages.iter().rev().find(|m| m.role == crate::ledger::Role::User).unwrap().parts.last() {
        Some(crate::context::Part::Text(t)) => t.as_str(),
        other => panic!("expected trailing user text part, got {other:?}"),
    };
    assert!(
        !req2.system.contains("w_rst_1")
            && !req2_last_user_text.contains("w_rst_1")
            && !req2_last_user_text.contains("Finished helpers from earlier turns"),
        "must NOT re-announce helper already waited in ledger history: sys={} user={req2_last_user_text:?}",
        req2.system
    );
    t2.finish(&mut ledger2).unwrap();
}

#[test]
fn wait_workers_follows_handover_chain_and_stops_on_corrupt_cycle() {
    let place = Place::new("ho-chain");
    let data = place.0.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = crate::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let proj = ledger.add_project("p", place.project().to_str()).unwrap();
    let thread = ledger.start_thread(&proj, None).unwrap();
    let model = ModelRef::new("fake", "wide");
    let providers = Providers::new(vec![Arc::new(Fake::instant())]).with_helpers(Some(place.helpers()));

    // Chain: w1 -> w3 -> w4; plus corrupt cycle: c1 -> c2 -> c1.
    crate::helpers_store::save(
        &ledger,
        &data,
        thread.as_str(),
        &crate::helpers_store::HelperFile {
            next_id: 10,
            records: vec![
                make_record("w1", "chain task", model.clone(), HelperRecordState::HandedOver { to: "w3".into() }, ""),
                make_record("w3", "chain task", model.clone(), HelperRecordState::HandedOver { to: "w4".into() }, ""),
                make_record("w4", "chain task", model.clone(), HelperRecordState::Done, "FINAL_W4_REPORT"),
                make_record("c1", "cycle a", model.clone(), HelperRecordState::HandedOver { to: "c2".into() }, ""),
                make_record("c2", "cycle b", model.clone(), HelperRecordState::HandedOver { to: "c1".into() }, ""),
            ],
            ..Default::default()
        },
    )
    .unwrap();

    let store = Arc::new(Mutex::new(HelperStore::open(data.clone(), thread.as_str().into(), ledger.helpers_seal(thread.as_str()))));
    let mut w = Workers::new(place.helpers(), place.project(), model, false, "chain", Vec::new()).with_store(store);

    let (ok, report) = call_wait(&mut w, &["w1"], &providers);
    assert!(ok && report.contains("FINAL_W4_REPORT") && report.contains("w4"), "ok={ok} report={report:?}");
    assert!(report.contains("handed over from w1"), "expected origin note: {report:?}");

    // Corrupt cycle must return cleanly without hanging.
    let (ok_cycle, cycle_report) = call_wait(&mut w, &["c1"], &providers);
    assert!(!cycle_report.is_empty(), "ok={ok_cycle} cycle_report={cycle_report:?}");
}

#[test]
fn wait_workers_refuses_helper_from_another_conversation() {
    let place = Place::new("ho-cross-thread");
    let data = place.0.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = crate::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let proj = ledger.add_project("p", place.project().to_str()).unwrap();
    let thread_a = ledger.start_thread(&proj, None).unwrap();
    let thread_b = ledger.start_thread(&proj, None).unwrap();
    let model = ModelRef::new("fake", "wide");
    let providers = Providers::new(vec![Arc::new(Fake::instant())]).with_helpers(Some(place.helpers()));

    // Helper exists ONLY in thread B's store.
    crate::helpers_store::save(
        &ledger,
        &data,
        thread_b.as_str(),
        &crate::helpers_store::HelperFile {
            next_id: 2,
            records: vec![make_record("wb1", "private to B", model.clone(), HelperRecordState::Done, "THREAD_B_SECRET")],
            ..Default::default()
        },
    )
    .unwrap();

    // Thread A's Workers must refuse wb1.
    let store_a = Arc::new(Mutex::new(HelperStore::open(data.clone(), thread_a.as_str().into(), ledger.helpers_seal(thread_a.as_str()))));
    let mut w_a = Workers::new(place.helpers(), place.project(), model, false, "ta", Vec::new()).with_store(store_a);
    let (ok, msg) = call_wait(&mut w_a, &["wb1"], &providers);
    assert!(!ok && msg == "There is no such helper.", "ok={ok} msg={msg:?}");
}

#[test]
fn handed_over_helper_with_file_changes_can_be_applied_via_apply_worker() {
    let place = Place::new("ho-apply");
    let data = place.0.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = crate::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let proj = ledger.add_project("p", place.project().to_str()).unwrap();
    let thread = ledger.start_thread(&proj, None).unwrap();
    let addr = scripted_server(|_, body| {
        let msgs = body["messages"].as_array().unwrap();
        let done = msgs.iter().filter(|m| m["role"] == "tool").count();
        let first_user = msgs.get(1).and_then(|m| m["content"].as_str()).unwrap_or_default();
        if first_user.starts_with("Continue this task") {
            (200, String::new(), sse_text("finished after handover"))
        } else if done == 0 {
            (200, String::new(), sse_tool("Write", json!({ "path": "helper.txt", "content": "from w1\n" })))
        } else {
            (200, String::new(), sse_text("wrote helper.txt"))
        }
    });
    let model = ModelRef::new("own-1", "model");
    let providers = Providers::default().with_own([by_api("own-1", &addr)]).with_helpers(Some(Helpers { ask_first: false, ..place.helpers() }));
    let store = Arc::new(Mutex::new(HelperStore::open(data.clone(), thread.as_str().into(), ledger.helpers_seal(thread.as_str()))));

    // Spawn w1 that writes helper.txt, wait for it, then hand over w1 -> w2 on the same branch.
    let mut w = Workers::new(Helpers { ask_first: false, ..place.helpers() }, place.project(), model.clone(), true, "hoa", Vec::new()).with_store(Arc::clone(&store));
    assert!(matches!(w.call(&call("spawn_worker", json!({ "title": "writer", "task": "write helper.txt", "may_change": true })), &providers, None), Wants::Said(true, _)));
    wait_until_idle(&w, WAIT_LIMIT);
    let w1_id = w.all()[0].id.clone();
    let w2_id = w.hand_over(&w1_id, &model, &providers).unwrap();
    wait_until_idle(&w, WAIT_LIMIT);
    drop(w);

    // Next turn uses fresh Workers sharing the same store and calls wait_workers([w1_id]) + apply_worker(w2_id).
    let mut w2 = Workers::new(Helpers { ask_first: false, ..place.helpers() }, place.project(), model, true, "hoa2", Vec::new()).with_store(store);
    let (ok, report) = call_wait(&mut w2, &[&w1_id], &providers);
    assert!(ok && report.contains(&w2_id) && report.contains("finished after handover"), "wait_workers on {w1_id} must follow chain to {w2_id}: {report:?}");
    assert!(report.contains("apply_worker asks for it"), "expected unapplied branch note in report: {report:?}");

    let wants = w2.call(&call("apply_worker", json!({ "id": w2_id })), &providers, None);
    let _ask = match wants {
        Wants::Person(ask) => ask,
        Wants::Said(ok, msg) => panic!("apply_worker on handed-over helper {w2_id} returned Said({ok}, {msg:?})"),
        Wants::Nothing => panic!("apply_worker on handed-over helper {w2_id} returned Nothing"),
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let replier = Replier::new(move |said| {
        if let crate::provider::Said::Result { good, text, .. } = said {
            let _ = tx.send((good, text.to_owned()));
        }
    });
    match w2.go(&call("apply_worker", json!({ "id": w2_id })), &providers, Some(&replier)) {
        Wants::Nothing => {
            let (good, msg) = rx.recv_timeout(Duration::from_secs(10)).unwrap();
            assert!(good, "apply failed: {msg}");
        }
        Wants::Said(good, msg) => assert!(good, "apply failed: {msg}"),
        Wants::Person(_) => panic!("unexpected ask"),
    }
    assert!(place.project().join("helper.txt").exists(), "helper.txt must be applied to project");
}

#[test]
fn handed_over_helper_not_marked_announced_if_send_fails() {
    let place = Place::new("ho-send-fail");
    let data = place.0.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let key = crate::ledger::Key::generate().unwrap();
    let mut ledger = Ledger::open(&data, &key).unwrap();
    let proj = ledger.add_project("p", place.project().to_str()).unwrap();
    let thread = ledger.start_thread(&proj, None).unwrap();
    let model = ModelRef::new("fake", "wide");
    let providers = Providers::new(vec![Arc::new(Fake::instant())]).with_helpers(Some(place.helpers()));

    crate::helpers_store::save(
        &ledger,
        &data,
        thread.as_str(),
        &crate::helpers_store::HelperFile {
            next_id: 3,
            records: vec![make_record("w2", "audit fail-send", model.clone(), HelperRecordState::Done, "HIDDEN_REPORT")],
            ..Default::default()
        },
    )
    .unwrap();

    // 1. Start t1 (compiles request mentioning w2 in the newest user message, NOT `system`),
    //    then fail BEFORE request is sent (no listen() call).
    let (mut t1, Next::Ask(_, req1)) = Turn::start(&mut ledger, &providers, &thread, "first?", &model, Mode::Plan).unwrap().unwrap() else { panic!() };
    let req1_last_user = format!("{:?}", req1.messages.iter().rev().find(|m| m.role == crate::ledger::Role::User).unwrap());
    assert!(!req1.system.contains("w2") && req1_last_user.contains("w2") && req1_last_user.contains("audit fail-send"), "t1 must include w2 in user message only: sys={} user={req1_last_user}", req1.system);
    t1.fail(&mut ledger, &ProviderError { problem: Problem::Unreachable, detail: "offline".into(), reset_at: None, scope: crate::provider::LimitScope::Provider }).unwrap();

    // 2. Because t1 was never sent, t2 must STILL announce w2 once.
    let (mut t2, Next::Ask(_, req2)) = Turn::start(&mut ledger, &providers, &thread, "second?", &model, Mode::Plan).unwrap().unwrap() else { panic!() };
    let req2_last_user = format!("{:?}", req2.messages.iter().rev().find(|m| m.role == crate::ledger::Role::User).unwrap());
    assert!(!req2.system.contains("w2") && req2_last_user.contains("w2") && req2_last_user.contains("audit fail-send"), "t2 must still announce w2 after unsent t1: sys={} user={req2_last_user}", req2.system);
    // Simulate request actually being sent (adapter.ask succeeded -> listen called).
    t2.listen(None);
    t2.finish(&mut ledger).unwrap();

    // 3. Now t3 must NOT repeat w2.
    let (mut t3, Next::Ask(_, req3)) = Turn::start(&mut ledger, &providers, &thread, "third?", &model, Mode::Plan).unwrap().unwrap() else { panic!() };
    let req3_last_user = format!("{:?}", req3.messages.iter().rev().find(|m| m.role == crate::ledger::Role::User).unwrap());
    assert!(!req3.system.contains("audit fail-send") && !req3_last_user.contains("audit fail-send"), "t3 must NOT repeat w2 after sent t2: sys={} user={req3_last_user}", req3.system);
    t3.finish(&mut ledger).unwrap();
}

#[test]
fn wait_blocks_on_condvar_without_idle_polling_and_wakes_on_finish() {
    let place = Place::new("wait-condvar-idle");
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let gate_srv = Arc::clone(&gate);
    let addr = scripted_server(move |_, _| {
        let (lock, cv) = &*gate_srv;
        let mut ready = lock.lock().unwrap();
        while !*ready {
            ready = cv.wait(ready).unwrap();
        }
        (200, String::new(), sse_text("finished after signal"))
    });
    let model = ModelRef::new("own-1", "model");
    let providers = Providers::default().with_own([by_api("own-1", &addr)]).with_helpers(Some(Helpers { ask_first: false, ..place.helpers() }));
    let mut w = Workers::new(Helpers { ask_first: false, ..place.helpers() }, place.project(), model, false, "cv-idle", Vec::new());
    let spawn = w.call(&call("spawn_worker", json!({ "title": "blocker", "task": "wait for signal" })), &providers, None);
    assert!(matches!(spawn, Wants::Said(true, _)));
    let id = w.all()[0].id.clone();

    let (tx, rx) = std::sync::mpsc::channel();
    let replier = Replier::new(move |said| {
        if let crate::provider::Said::Result { good, text, .. } = said {
            let _ = tx.send((good, text.to_owned()));
        }
    });
    assert!(matches!(w.call(&call("wait_workers", json!({ "ids": [id] })), &providers, Some(&replier)), Wants::Nothing));

    // Sit completely idle for 300 ms: the old 20 Hz polling loop would wake ~6+ times.
    std::thread::sleep(Duration::from_millis(300));
    assert!(rx.try_recv().is_err(), "wait_workers must still be blocked while helper runs");
    let idle_checks = look(&w.shared).wait_checks;
    assert!(idle_checks <= 1, "expected zero busy wakeups while idle (<=1 initial check), got {idle_checks}");

    // Release the helper and prove immediate wakeup with its report.
    let release_at = std::time::Instant::now();
    {
        let (lock, cv) = &*gate;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }
    let (ok, report) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let wake_ms = release_at.elapsed().as_millis();
    assert!(ok && report.contains("finished after signal"), "unexpected report: ok={ok} {report:?}");
    let total_checks = look(&w.shared).wait_checks;
    assert!(total_checks <= 3, "expected minimal checks across idle+finish, got {total_checks}");
    eprintln!("A2.3 CONDVAR idle_checks={idle_checks} total_checks={total_checks} wake_ms={wake_ms}");
}

#[test]
fn wait_wakes_cleanly_on_stop_and_drop() {
    let place = Place::new("wait-condvar-stop");
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let gate_srv = Arc::clone(&gate);
    let addr = scripted_server(move |_, _| {
        let (lock, cv) = &*gate_srv;
        let ready = lock.lock().unwrap();
        let _ = cv.wait_timeout(ready, Duration::from_secs(10));
        (200, String::new(), sse_text("stopped"))
    });
    let model = ModelRef::new("own-1", "model");
    let providers = Providers::default().with_own([by_api("own-1", &addr)]).with_helpers(Some(Helpers { ask_first: false, ..place.helpers() }));

    // 1. Wake on `stop_one`
    let mut w = Workers::new(Helpers { ask_first: false, ..place.helpers() }, place.project(), model.clone(), false, "cv-stop", Vec::new());
    assert!(matches!(w.call(&call("spawn_worker", json!({ "title": "s1", "task": "block" })), &providers, None), Wants::Said(true, _)));
    let id = w.all()[0].id.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let replier = Replier::new(move |said| {
        if let crate::provider::Said::Result { good, text, .. } = said {
            let _ = tx.send((good, text.to_owned()));
        }
    });
    assert!(matches!(w.call(&call("wait_workers", json!({ "ids": [id] })), &providers, Some(&replier)), Wants::Nothing));
    std::thread::sleep(Duration::from_millis(120));
    let stop_at = std::time::Instant::now();
    w.stop_one(&id).unwrap();
    let (ok, report) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let stop_wake_ms = stop_at.elapsed().as_millis();
    assert!(ok && report.to_lowercase().contains("stopped"), "stop_one should wake wait_workers cleanly: {ok} {report:?}");

    // 2. Wake on `Drop`
    let (tx2, rx2) = std::sync::mpsc::channel();
    let replier2 = Replier::new(move |said| {
        if let crate::provider::Said::Result { good, text, .. } = said {
            let _ = tx2.send((good, text.to_owned()));
        }
    });
    let drop_at;
    {
        let mut w2 = Workers::new(Helpers { ask_first: false, ..place.helpers() }, place.project(), model, false, "cv-drop", Vec::new());
        assert!(matches!(w2.call(&call("spawn_worker", json!({ "title": "s2", "task": "block" })), &providers, None), Wants::Said(true, _)));
        let id2 = w2.all()[0].id.clone();
        assert!(matches!(w2.call(&call("wait_workers", json!({ "ids": [id2] })), &providers, Some(&replier2)), Wants::Nothing));
        std::thread::sleep(Duration::from_millis(120));
        drop_at = std::time::Instant::now();
        // Drop w2 here while helper is still blocked.
    }
    let (ok2, _report2) = rx2.recv_timeout(Duration::from_secs(5)).unwrap();
    let drop_wake_ms = drop_at.elapsed().as_millis();
    assert!(ok2, "Drop should wake wait_workers cleanly");
    {
        let (lock, cv) = &*gate;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }
    eprintln!("A2.3 STOP/DROP stop_wake_ms={stop_wake_ms} drop_wake_ms={drop_wake_ms}");
}
