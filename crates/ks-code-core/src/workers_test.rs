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
    let ask = |kind, what: &Path| Ask { id: String::new(), call: String::new(), kind, what: what.to_string_lossy().into(), also: Vec::new(), detail: String::new(), files: true };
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
