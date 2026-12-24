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
        Helpers { folder: self.0.join("helpers"), ask_first: true, at_once: AT_ONCE[0] }
    }

    /// Nothing of the copies is left.
    fn clean(&self) {
        let end = Instant::now() + Duration::from_secs(10);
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
    assert!(began.elapsed() < Duration::from_secs(5));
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
    assert_eq!(state, HelperState::Failed);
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
