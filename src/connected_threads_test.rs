//! The threads of the paired computers in the window (CD-165 to CD-168): two windows in one process, each with its
//! own ledger in a folder of its own and a made-up program that carries what one says to the other.

use std::sync::Mutex;
use std::sync::mpsc::{Receiver, channel};

use gpui::{TestAppContext, VisualTestContext};
use ks_code_connected_wire::{Computer, FromProgram, Id, Message, Secret, ToProgram, Way};
use ks_code_core::ledger::Key;

use super::super::connected::{Kept, Process, Said, keep, program};
use super::super::connected_view::ConnectedAsk;
use super::*;
use crate::updates::tests::Answers;

const A: Bytes32 = Bytes32([0xaa; 32]);
const B: Bytes32 = Bytes32([0xbb; 32]);
/// A third computer that B is paired with, so that its program still runs after A is revoked.
const C: Bytes32 = Bytes32([0xcc; 32]);

/// A folder of this test alone, removed at the end.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let dir = std::env::temp_dir().join(format!("ks-code-threads-there-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Folder(dir)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The made-up program of one window: what it was told, and how it speaks to the window.
#[derive(Default, Clone)]
struct Wire {
    said: Arc<Mutex<Option<Said>>>,
    lines: Arc<Mutex<Option<Receiver<Vec<u8>>>>>,
}

impl Wire {
    fn say(&self, said: FromProgram) {
        self.said.lock().unwrap().as_mut().expect("the program runs")(Some(said));
    }

    fn told(&self) -> Vec<ToProgram> {
        let lines = self.lines.lock().unwrap();
        let Some(lines) = lines.as_ref() else { return Vec::new() };
        std::iter::from_fn(|| lines.try_recv().ok()).map(|l| serde_json::from_slice(&l).unwrap()).collect()
    }
}

/// Both windows, side by side in one; only the one in front is drawn.
struct Two {
    a: Entity<Shell>,
    b: Entity<Shell>,
    front: bool,
}

impl Render for Two {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(if self.front { self.b.clone() } else { self.a.clone() })
    }
}

/// A data folder with the program "installed", a ledger and what is kept of the paired computers.
fn side(folder: &Path, kept: &Kept) -> (Ledger, PathBuf) {
    std::fs::create_dir_all(folder).unwrap();
    let place = program(folder);
    std::fs::create_dir_all(place.parent().unwrap()).unwrap();
    std::fs::write(&place, "").unwrap();
    std::fs::write(place.with_file_name("about.json"), r#"{"name":"karya-connected","version":"0.0.0"}"#).unwrap();
    let mut ledger = Ledger::open(folder, &Key::generate().unwrap()).unwrap();
    ledger.take_over().unwrap();
    keep(&ledger, folder, kept).unwrap();
    (ledger, folder.join("settings.toml"))
}

fn start_with(wire: &Wire) -> super::super::connected::Start {
    let wire = wire.clone();
    Arc::new(move |_, said| {
        *wire.said.lock().unwrap() = Some(said);
        let (to, lines) = channel();
        *wire.lines.lock().unwrap() = Some(lines);
        Ok(Process { to, ended: None })
    })
}

/// Carries what each program is told to send to the other, and says that it went out, until both are quiet.
fn carry(cx: &mut VisualTestContext, a: &Wire, b: &Wire) {
    for round in 0.. {
        assert!(round < 500, "they never stop talking");
        cx.run_until_parked();
        let (from_a, from_b) = (a.told(), b.told());
        if from_a.is_empty() && from_b.is_empty() {
            return;
        }
        for (lines, me, other, there) in [(from_a, A, a, b), (from_b, B, b, a)] {
            for line in lines {
                if let ToProgram::Send { to, number, message } = line {
                    if (me, to) == (A, B) || (me, to) == (B, A) {
                        there.say(FromProgram::Got { from: me, message });
                    }
                    other.say(FromProgram::Sent { to, number });
                }
            }
        }
    }
}

fn spoken(cx: &mut VisualTestContext) -> String {
    cx.simulate_accessibility_activation();
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
        window.debug_a11y_tree_json().unwrap()
    })
}

fn id(thread: &ThreadId) -> Id {
    Id::try_from(thread.0.clone()).unwrap()
}

// issue: CD-165
// issue: CD-166
// issue: CD-167
// issue: CD-168
#[gpui::test]
fn the_other_computers_threads_are_listed_continued_here_copied_and_gone_when_it_is_revoked(cx: &mut TestAppContext) {
    let folder = Folder::new("two");
    let on = Settings { connected: crate::settings::ConnectedSwitch { on: true, tailscale: false }, ..Settings::default() };

    // A, the Mac, with two threads in a shared project; B with nothing yet.
    let a_kept = Kept { key: Some(Secret::new("a".into())), computers: vec![Computer { key: B, name: "PC B".into(), way: Way::Waits { token_hash: Bytes32([1; 32]) } }], shared: Vec::new() };
    let (mut a_ledger, a_path) = side(&folder.0.join("a"), &a_kept);
    let project = a_ledger.add_project("work", Some("/secret/folder")).unwrap();
    let model = ModelRef::new("one", "large");
    let mut threads = Vec::new();
    for question in ["first question", "second question"] {
        let thread = a_ledger.start_thread(&project, Some(model.clone())).unwrap();
        let turn = a_ledger.begin_turn(&thread, question, &model, Mode::Quick).unwrap();
        a_ledger.end_turn(&thread, &turn, &model, "an answer", TurnOutcome::Done, "").unwrap();
        threads.push(thread);
    }
    let private = a_ledger.start_thread(&project, Some(model.clone())).unwrap();
    a_ledger.set_private(&private, true).unwrap();
    let (one, two) = (threads[0].clone(), threads[1].clone());
    let a_kept = Kept { shared: vec![(B, vec![project.0.clone()])], ..a_kept };
    keep(&a_ledger, &folder.0.join("a"), &a_kept).unwrap();
    let other = Computer { key: C, name: "Laptop C".into(), way: Way::Connects { address: "10.0.0.3:1".into(), token: Secret::new("c".into()) } };
    let b_kept = Kept { key: Some(Secret::new("b".into())), computers: vec![Computer { key: A, name: "Mac A".into(), way: Way::Connects { address: "10.0.0.1:1".into(), token: Secret::new("t".into()) } }, other], shared: Vec::new() };
    let (b_ledger, b_path) = side(&folder.0.join("b"), &b_kept);

    cx.update(crate::app::bind_keys);
    let updater = |name: &str| Updater { net: Arc::<Answers>::default(), version: "0.0.0", platform: None, trust: crate::updates::trust(), folder: folder.0.join(name).join("updates"), install: crate::updates::install, quit: |cx| cx.quit() };
    let (a_up, b_up) = (updater("a"), updater("b"));
    let mut shells = None;
    let (two_view, cx) = cx.add_window_view(|window, cx| {
        let a = cx.new(|cx| Shell::new(a_ledger, Providers::new(vec![]), a_up, on.clone(), Some(a_path), Language::English, window, cx));
        let b = cx.new(|cx| Shell::new(b_ledger, Providers::new(vec![]), b_up, on.clone(), Some(b_path), Language::English, window, cx));
        shells = Some((a.clone(), b.clone()));
        Two { a, b, front: true }
    });
    let (a, b) = shells.unwrap();
    let (wa, wb) = (Wire::default(), Wire::default());
    a.update(cx, |s, _| s.connected.running.start = Some(start_with(&wa)));
    b.update(cx, |s, _| s.connected.running.start = Some(start_with(&wb)));
    a.update(cx, |s, cx| s.connected_at_start(cx));
    b.update(cx, |s, cx| s.connected_at_start(cx));
    cx.run_until_parked();
    assert!(matches!(wa.told().as_slice(), [ToProgram::Start { .. }]) && matches!(wb.told().as_slice(), [ToProgram::Start { .. }]));
    wa.say(FromProgram::Ready { key: A, new_key: None, listens: None });
    wb.say(FromProgram::Ready { key: B, new_key: None, listens: None });
    wa.say(FromProgram::Connected { key: B, name: "PC B".into() });
    wb.say(FromProgram::Connected { key: A, name: "Mac A".into() });
    carry(cx, &wa, &wb);

    // 1. B lists A's threads, marked with A's name; never the private one.
    let listed = b.read_with(cx, |s, _| s.connected.threads.iter().map(|t| (t.thread.id.clone(), t.computer.to_string(), t.project.clone())).collect::<Vec<_>>());
    assert_eq!(listed.len(), 2, "{listed:?}");
    assert!(listed.iter().all(|(t, name, p)| *t != private && name == "Mac A" && p == "work"));
    let shown = spoken(cx);
    assert!(shown.contains("first question, on Mac A") && shown.contains("second question, on Mac A") && shown.contains("work"), "{shown}");

    // Opened, it is read only: no composer, Continue here, no copy while A is there.
    b.update_in(cx, |s, window, cx| s.show_there(Some(A), &one, window, cx));
    let shown = spoken(cx);
    assert!(shown.contains("Written on Mac A. Here it can only be read.") && shown.contains("Continue here") && !shown.contains("Continue a copy here"), "{shown}");
    assert!(b.read_with(cx, |s, _| s.open.is_none() && s.entries.len() >= 2));

    // A's answer runs: its text arrives live, and Stop and continuing ask first.
    let turn = Id::try_from("turn-live".to_owned()).unwrap();
    wb.say(FromProgram::Got { from: A, message: Message::Live { thread: id(&one), turn: turn.clone(), from: 0, text: "half an ans".into() } });
    wb.say(FromProgram::Got { from: A, message: Message::Live { thread: id(&one), turn, from: 11, text: "wer".into() } });
    cx.run_until_parked();
    let shown = spoken(cx);
    assert!(shown.contains("Running on Mac A") && shown.contains("half an answer") && shown.contains("Stop"), "{shown}");
    b.update(cx, |s, cx| s.continue_there(cx));
    assert!(spoken(cx).contains("An answer is running on Mac A. Stop it, then continue here?"));
    b.update(cx, |s, cx| s.stop_and_continue(cx));
    cx.run_until_parked();
    let told = wb.told();
    assert!(told.iter().any(|l| matches!(l, ToProgram::Send { message: Message::Stop { .. }, .. })), "{told:?}");
    assert!(!told.iter().any(|l| matches!(l, ToProgram::Send { message: Message::Ask { .. }, .. })), "not before the answer has ended");
    for line in told {
        if let ToProgram::Send { to, number, .. } = line {
            wb.say(FromProgram::Sent { to, number });
        }
    }
    assert!(spoken(cx).contains("Stopping the answer on Mac A"));
    // It ended there: the thread is asked for now, and one look waits for the answer.
    wb.say(FromProgram::Got { from: A, message: Message::Quiet { thread: id(&one) } });
    cx.run_until_parked();
    assert!(b.read_with(cx, |s, _| matches!(s.connected.handover, Some((A, _, Handover::Waiting))) && s.connected.running.look.is_some()));

    // 2. Continue here: the lease moves. Writable on B, read only on A.
    carry(cx, &wa, &wb);
    b.read_with(cx, |s, _| {
        assert!(s.connected.viewing.is_none() && s.open.as_ref().is_some_and(|t| t.id == one), "open here, to write in");
        assert!(s.ledger.holds(&one).unwrap() && s.connected.handover.is_none());
        assert!(s.connected.running.look.is_none(), "no look while nothing waits");
        assert!(!s.connected.threads.iter().any(|t| t.thread.id == one), "listed once, as a thread of this ledger");
    });
    assert!(spoken(cx).contains("The thread is here now, and you can write in it."));
    b.update(cx, |s, _| {
        let turn = s.ledger.begin_turn(&one, "goes on here", &model, Mode::Quick).unwrap();
        s.ledger.end_turn(&one, &turn, &model, "fine", TurnOutcome::Done, "").unwrap();
    });
    a.update(cx, |s, _| assert!(!s.ledger.holds(&one).unwrap() && s.ledger.begin_turn(&one, "no", &model, Mode::Quick).is_err(), "A writes no more"));
    two_view.update(cx, |t, cx| {
        t.front = false;
        cx.notify();
    });
    let shown = spoken(cx);
    assert!(shown.contains("first question, on PC B"), "{shown}");
    a.update_in(cx, |s, window, cx| s.show(&one, window, cx));
    a.read_with(cx, |s, _| assert!(s.open.is_none() && s.connected.viewing.as_ref().is_some_and(|v| v.thread.id == one)));
    let shown = spoken(cx);
    assert!(shown.contains("Written on PC B. Here it can only be read."), "{shown}");
    two_view.update(cx, |t, cx| {
        t.front = true;
        cx.notify();
    });

    // 3. Continue a copy here: a new thread with new ids; A's stays A's.
    b.update_in(cx, |s, window, cx| s.show_there(Some(A), &two, window, cx));
    wb.say(FromProgram::Disconnected { key: A, why: ks_code_connected_wire::Trouble::Lost });
    cx.run_until_parked();
    let shown = spoken(cx);
    assert!(shown.contains("Mac A is not connected.") && shown.contains("Continue a copy here") && !shown.contains("\"Continue here\""), "{shown}");
    b.update_in(cx, |s, window, cx| s.copy_there(window, cx));
    let copy = b.read_with(cx, |s, _| {
        let copy = s.open.as_ref().map(|t| t.id.clone()).expect("the copy is open");
        assert!(copy != two && s.ledger.holds(&copy).unwrap() && s.ledger.entries(&copy).unwrap().len() >= 2);
        copy
    });
    assert!(spoken(cx).contains("This is a copy with new ids."));
    a.read_with(cx, |s, _| assert!(s.ledger.holds(&two).unwrap() && s.ledger.thread(&copy).unwrap().is_none()));
    wb.say(FromProgram::Connected { key: A, name: "Mac A".into() });
    carry(cx, &wa, &wb);
    assert!(b.read_with(cx, |s, _| s.connected.threads.iter().any(|t| t.thread.id == two)));

    // 4. Revoked: A's threads go at once, also the open one, and what comes from it later is dropped.
    b.update_in(cx, |s, window, cx| s.show_there(Some(A), &two, window, cx));
    b.update(cx, |s, cx| s.connected_ask(ConnectedAsk::Revoke(A), cx));
    b.read_with(cx, |s, _| assert!(s.connected.threads.is_empty() && s.connected.viewing.is_none() && s.connected.running.runner.is_some()));
    assert!(!spoken(cx).contains("on Mac A"));
    a.update(cx, |s, _| {
        let more = s.ledger.start_thread(&project, Some(model.clone())).unwrap();
        let turn = s.ledger.begin_turn(&more, "after revoking", &model, Mode::Quick).unwrap();
        s.ledger.end_turn(&more, &turn, &model, "x", TurnOutcome::Done, "").unwrap();
    });
    a.update(cx, |s, cx| s.connected_look(cx));
    carry(cx, &wa, &wb);
    b.read_with(cx, |s, _| assert!(s.connected.threads.is_empty() && s.connected.running.runner.as_ref().unwrap().notices.is_empty()));
    let shown = spoken(cx);
    assert!(!shown.contains("on Mac A") && !shown.contains("after revoking"), "{shown}");
}
