//! Running `karya-connected` (CD-143): what the person's asks become, what the program's lines make of the page,
//! when it starts and ends, the paired computers sealed on the disk, and two real programs on 127.0.0.1.

use std::sync::mpsc::RecvTimeoutError;

use gpui::{TestAppContext, VisualTestContext};
use ks_code_connected_wire::{Message, PairingTrouble};
use ks_code_core::ledger::Key;
use ks_code_voice_wire::words::Words;

use super::*;
use crate::updates::tests::Answers;

/// A folder of this test alone, removed at the end.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let dir = std::env::temp_dir().join(format!("ks-code-run-connected-{name}-{}", std::process::id()));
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

fn office() -> Computer {
    Computer { key: Bytes32([7; 32]), name: "Office PC".into(), way: Way::Waits { token_hash: Bytes32([1; 32]) } }
}

// ---- Without a window ----

// issue: CD-143
#[test]
fn what_the_person_asks_becomes_what_the_program_is_told() {
    let join = to_program(&ConnectedAsk::Join { address: "mac.local".into(), pin: "042117".into() });
    assert_eq!(join, Some(ToProgram::JoinPairing { address: format!("mac.local:{PORT}"), pin: Secret::new("042117".into()) }));
    assert_eq!(to_program(&ConnectedAsk::OpenPairing), Some(ToProgram::OpenPairing));
    assert_eq!(to_program(&ConnectedAsk::ClosePairing), Some(ToProgram::ClosePairing));
    assert_eq!(to_program(&ConnectedAsk::Agreed { number: 3, yes: false }), Some(ToProgram::Agreed { number: 3, yes: false }));
    assert_eq!(to_program(&ConnectedAsk::Revoke(Bytes32([2; 32]))), Some(ToProgram::Revoke { key: Bytes32([2; 32]) }));
    assert_eq!(to_program(&ConnectedAsk::Share { key: Bytes32([2; 32]), project: "p".into(), on: true }), None, "only the app shares");
    assert_eq!(to_program(&ConnectedAsk::TurnOn(true)), None);
    assert_eq!(to_program(&ConnectedAsk::Tailscale(true)), None);
    for (typed, wanted) in [
        ("192.168.1.5", format!("192.168.1.5:{PORT}")),
        ("192.168.1.5:9000", "192.168.1.5:9000".into()),
        (" mac.local:80 ", "mac.local:80".into()),
        ("fe80::1", format!("[fe80::1]:{PORT}")),
        ("[fe80::1]:7", "[fe80::1]:7".into()),
        ("mac.local:x", format!("mac.local:x:{PORT}")),
    ] {
        assert_eq!(with_port(typed), wanted, "{typed}");
    }
}

// issue: CD-143
#[test]
fn it_runs_only_when_on_installed_and_paired_or_asked() {
    for on in [false, true] {
        for installed in [false, true] {
            for paired in [false, true] {
                for asked in [false, true] {
                    assert_eq!(may_run(on, installed, paired, asked), on && installed && (paired || asked), "{on} {installed} {paired} {asked}");
                }
            }
        }
    }
    assert!(!still_needed(false, &Pairing::Closed) && !still_needed(false, &Pairing::Failed { why: PairingTrouble::TimeOver, claimed: false }));
    assert!(still_needed(true, &Pairing::Closed) && still_needed(false, &Pairing::Joining));
    assert!(still_needed(false, &Pairing::Showing { pin: "1".into(), address: "a".into() }));
    let waits = Kept { computers: vec![office()], ..Kept::default() };
    let connects = Kept { computers: vec![Computer { way: Way::Connects { address: "a:1".into(), token: Secret::new("t".into()) }, ..office() }], ..Kept::default() };
    assert!(listens(&waits, &[]) && listens(&Kept::default(), &[ConnectedAsk::OpenPairing]));
    assert_eq!(listens(&connects, &[ConnectedAsk::ClosePairing]), cfg!(target_os = "macos"), "the Mac listens, another computer only when it must");
}

// issue: CD-143
#[test]
fn the_paired_computers_are_kept_sealed_and_never_written_over() {
    let folder = Folder::new("kept");
    let ledger = Ledger::in_memory().unwrap();
    assert_eq!(read_kept(&ledger, &folder.0).unwrap(), Kept::default(), "nothing paired");
    let kept = Kept {
        key: Some(Secret::new("private-key-4711".into())),
        computers: vec![office(), Computer { key: Bytes32([8; 32]), name: "Laptop".into(), way: Way::Connects { address: "10.0.0.2:1".into(), token: Secret::new("token-0815".into()) } }],
        shared: vec![(Bytes32([7; 32]), vec!["p1".into()])],
    };
    keep(&ledger, &folder.0, &kept).unwrap();
    assert_eq!(read_kept(&ledger, &folder.0).unwrap(), kept);
    let file = std::fs::read(kept_file(&folder.0)).unwrap();
    for clear in ["private-key-4711", "token-0815", "Office PC", "10.0.0.2"] {
        assert!(!file.windows(clear.len()).any(|w| w == clear.as_bytes()), "{clear} is not in the clear");
    }
    #[cfg(unix)]
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(kept_file(&folder.0)).unwrap().permissions()) & 0o777, 0o600);
    // Another ledger cannot read it, and the page then changes nothing.
    let other = Ledger::in_memory().unwrap();
    assert!(read_kept(&other, &folder.0).is_err());
    assert_eq!(std::fs::read(kept_file(&folder.0)).unwrap(), file);
    assert_eq!(kept.shared_with(&Bytes32([7; 32])), BTreeSet::from([ProjectId("p1".into())]));
}

// issue: CD-143
#[test]
fn what_the_program_says_fills_the_page() {
    let folder = Folder::new("notices");
    let mut ledger = Ledger::in_memory().unwrap();
    let mut page = ConnectedPage::default();
    let mut runner = Runner::new(&folder.0, Kept::default(), Some("127.0.0.1:0".parse().unwrap()));
    let voice = Voice::default();
    runner.ask(&mut ledger, &ConnectedAsk::OpenPairing);
    assert!(runner.take_out().is_empty(), "nothing before the program is there");
    let ToProgram::Start { key: None, listen: Some(_), computers, .. } = runner.start_line("Mac".into()) else { panic!() };
    assert!(computers.is_empty());

    let heard = runner.heard(&mut ledger, &mut page, voice, FromProgram::Ready { key: Bytes32([9; 32]), new_key: Some(Secret::new("new".into())), listens: Some("127.0.0.1:5000".parse().unwrap()) });
    assert_eq!(heard, Heard::default());
    assert_eq!(runner.take_out(), [ToProgram::OpenPairing], "what waited goes now");
    assert_eq!(read_kept(&ledger, &folder.0).unwrap().key, Some(Secret::new("new".into())), "the new key is kept before anything is paired");

    runner.heard(&mut ledger, &mut page, voice, FromProgram::PairingOpen { pin: Secret::new("042117".into()), seconds: 120 });
    assert_eq!(page.pairing, Pairing::Showing { pin: "042117".into(), address: "127.0.0.1:5000".into() });
    runner.heard(&mut ledger, &mut page, voice, FromProgram::PairingFailed { why: PairingTrouble::WrongPin, open: true, claimed: false });
    assert!(matches!(page.pairing, Pairing::Showing { .. }), "the same PIN still counts");
    runner.heard(&mut ledger, &mut page, voice, FromProgram::Agree { number: 4, name: "Office PC".into(), signs: "ab cd".into() });
    assert_eq!(page.pairing, Pairing::Agree { number: 4, name: "Office PC".into(), signs: "ab cd".into() });
    runner.heard(&mut ledger, &mut page, voice, FromProgram::Paired { computer: office() });
    assert_eq!(page.pairing, Pairing::Closed);
    assert_eq!(read_kept(&ledger, &folder.0).unwrap().computers, [office()]);
    assert_eq!((page.computers.len(), page.computers[0].name.as_ref(), page.computers[0].connected), (1, "Office PC", false));

    runner.heard(&mut ledger, &mut page, voice, FromProgram::Connected { key: office().key, name: "Office PC".into() });
    assert!(page.computers[0].connected);
    let sent = runner.take_out();
    assert!(sent.iter().any(|l| matches!(l, ToProgram::Send { message: Message::Offer { .. }, .. })), "{sent:?}");
    runner.heard(&mut ledger, &mut page, voice, FromProgram::Connected { key: Bytes32([3; 32]), name: "Stranger".into() });
    assert_eq!(page.computers.len(), 1, "one that is not paired here is not shown");
    runner.heard(&mut ledger, &mut page, voice, FromProgram::Disconnected { key: office().key, why: Why::Lost });
    assert!(!page.computers[0].connected);

    runner.heard(&mut ledger, &mut page, voice, FromProgram::PairingFailed { why: PairingTrouble::TimeOver, open: false, claimed: false });
    assert_eq!(page.pairing, Pairing::Failed { why: PairingTrouble::TimeOver, claimed: false });

    runner.ask(&mut ledger, &ConnectedAsk::Share { key: office().key, project: "p1".into(), on: true });
    runner.fill(&ledger, &mut page);
    assert_eq!(page.computers[0].shared, ["p1"]);
    runner.ask(&mut ledger, &ConnectedAsk::Revoke(office().key));
    assert_eq!(runner.take_out(), [ToProgram::Revoke { key: office().key }]);
    let kept = read_kept(&ledger, &folder.0).unwrap();
    assert!(kept.computers.is_empty() && kept.shared.is_empty() && kept.key.is_some(), "revoked at once; the own key stays");

    let heard = runner.heard(&mut ledger, &mut page, voice, FromProgram::Failed { why: Why::CannotListen });
    assert!(heard.end && runner.problem == Some(Problem::Stopped(Why::CannotListen)));
}

// ---- In the window ----

/// A window with a data folder, the program "installed" there, and a program that only notes its lines.
struct Trial {
    folder: Folder,
    /// What each program that was started was told.
    lines: Arc<Mutex<Vec<Receiver<Vec<u8>>>>>,
    said: Arc<Mutex<Option<Said>>>,
    started: Arc<Mutex<u32>>,
}

impl Trial {
    fn new<'a>(cx: &'a mut TestAppContext, name: &str, settings: Settings, kept: Option<Kept>) -> (Trial, Entity<Shell>, &'a mut VisualTestContext) {
        let folder = Folder::new(name);
        let place = program(&folder.0);
        std::fs::create_dir_all(place.parent().unwrap()).unwrap();
        std::fs::write(&place, "").unwrap();
        std::fs::write(place.with_file_name("about.json"), r#"{"name":"karya-connected","version":"0.0.0"}"#).unwrap();
        let ledger = Ledger::in_memory().unwrap();
        if let Some(kept) = &kept {
            keep(&ledger, &folder.0, kept).unwrap();
        }
        cx.update(crate::app::bind_keys);
        let updater = Updater { net: Arc::<Answers>::default(), version: "0.0.0", platform: None, trust: crate::updates::trust(), folder: folder.0.join("updates"), install: crate::updates::install, quit: |cx| cx.quit() };
        let path = folder.0.join("settings.toml");
        let (shell, cx) = cx.add_window_view(|window, cx| Shell::new(ledger, Providers::new(vec![]), updater, settings, Some(path), Language::English, window, cx));
        let lines: Arc<Mutex<Vec<Receiver<Vec<u8>>>>> = Arc::default();
        let said: Arc<Mutex<Option<Said>>> = Arc::default();
        let started: Arc<Mutex<u32>> = Arc::default();
        let (keep_said, count, keep_lines) = (said.clone(), started.clone(), lines.clone());
        shell.update(cx, |s, _| {
            s.connected.running.start = Some(Arc::new(move |_, said| {
                *keep_said.lock().unwrap() = Some(said);
                *count.lock().unwrap() += 1;
                let (to, lines) = channel();
                keep_lines.lock().unwrap().push(lines);
                Ok(Process { to, ended: None })
            }));
        });
        cx.run_until_parked();
        (Trial { folder, lines, said, started }, shell, cx)
    }

    fn say(&self, cx: &mut VisualTestContext, said: FromProgram) {
        self.said.lock().unwrap().as_mut().unwrap()(Some(said));
        cx.run_until_parked();
    }

    fn told(&self) -> Vec<ToProgram> {
        let all = self.lines.lock().unwrap();
        let Some(lines) = all.last() else { return Vec::new() };
        std::iter::from_fn(|| lines.try_recv().ok()).map(|l| serde_json::from_slice(&l).unwrap()).collect()
    }

    fn started(&self) -> u32 {
        *self.started.lock().unwrap()
    }
}

fn turned_on() -> Settings {
    Settings { connected: crate::settings::ConnectedSwitch { on: true, tailscale: false }, ..Settings::default() }
}

// issue: CD-143
#[gpui::test]
fn nothing_starts_while_it_is_off(cx: &mut TestAppContext) {
    let paired = Kept { computers: vec![office()], ..Kept::default() };
    let (trial, shell, cx) = Trial::new(cx, "off", Settings::default(), Some(paired));
    shell.update(cx, |s, cx| s.connected_at_start(cx));
    shell.update(cx, |s, cx| s.connected_ask(ConnectedAsk::OpenPairing, cx));
    cx.run_until_parked();
    assert_eq!(trial.started(), 0, "off: no program, also for a computer that is paired");
    assert_eq!(shell.read_with(cx, |s, _| s.connected.said.clone()).as_deref(), Some("Turn on Connected Computers first."));
    // Revoking works without the program.
    shell.update(cx, |s, cx| s.connected_ask(ConnectedAsk::Revoke(office().key), cx));
    let kept = shell.read_with(cx, |s, _| read_kept(&s.ledger, &trial.folder.0).unwrap());
    assert!(kept.computers.is_empty());
    assert_eq!(trial.started(), 0);
}

// issue: CD-143
#[gpui::test]
fn on_with_nothing_paired_it_starts_only_when_asked_and_ends_when_turned_off(cx: &mut TestAppContext) {
    let (trial, shell, cx) = Trial::new(cx, "asked", turned_on(), None);
    shell.update(cx, |s, cx| s.connected_at_start(cx));
    cx.run_until_parked();
    assert_eq!(trial.started(), 0, "nothing paired, nothing asked: nothing runs");

    shell.update(cx, |s, cx| s.connected_ask(ConnectedAsk::OpenPairing, cx));
    cx.run_until_parked();
    assert_eq!(trial.started(), 1);
    let told = trial.told();
    let [ToProgram::Start { protocol: PROTOCOL, key: None, listen: Some(at), computers, .. }] = told.as_slice() else { panic!("{told:?}") };
    assert!(computers.is_empty() && at.port() == PORT);
    trial.say(cx, FromProgram::Ready { key: Bytes32([9; 32]), new_key: Some(Secret::new("new".into())), listens: Some(*at) });
    assert_eq!(trial.told(), [ToProgram::OpenPairing]);
    trial.say(cx, FromProgram::PairingOpen { pin: Secret::new("042117".into()), seconds: 120 });
    assert!(matches!(shell.read_with(cx, |s, _| s.connected.pairing.clone()), Pairing::Showing { pin, .. } if pin.as_ref() == "042117"));

    // The PIN's time ends with nothing paired: the program is not needed any more.
    trial.say(cx, FromProgram::PairingFailed { why: PairingTrouble::TimeOver, open: false, claimed: false });
    assert!(shell.read_with(cx, |s, _| s.connected.running.runner.is_none()));
    assert!(matches!(trial.lines.lock().unwrap()[0].try_recv(), Err(std::sync::mpsc::TryRecvError::Disconnected)), "its input ended");

    // Asked again, paired, then turned off.
    shell.update(cx, |s, cx| s.connected_ask(ConnectedAsk::OpenPairing, cx));
    cx.run_until_parked();
    assert_eq!(trial.started(), 2);
    trial.say(cx, FromProgram::Ready { key: Bytes32([9; 32]), new_key: None, listens: None });
    trial.say(cx, FromProgram::Paired { computer: office() });
    assert_eq!(shell.read_with(cx, |s, _| s.connected.computers.len()), 1);
    shell.update(cx, |s, cx| s.connected_ask(ConnectedAsk::TurnOn(false), cx));
    assert!(shell.read_with(cx, |s, _| s.connected.running.runner.is_none() && s.connected.running.process.is_none() && !s.settings.connected.on));
    assert!(!Settings::load(&trial.folder.0.join("settings.toml")).connected.on);

    // On again: a computer is paired, so it starts by itself, with it.
    shell.update(cx, |s, cx| s.connected_ask(ConnectedAsk::TurnOn(true), cx));
    cx.run_until_parked();
    assert_eq!(trial.started(), 3);
    let told = trial.told();
    assert!(matches!(told.last(), Some(ToProgram::Start { computers, key: Some(_), .. }) if computers == &[office()]), "{told:?}");
}

// issue: CD-143
#[gpui::test]
fn a_new_word_goes_to_the_connected_computers(cx: &mut TestAppContext) {
    let mut settings = turned_on();
    settings.voice.installed = true;
    let paired = Kept { key: Some(Secret::new("k".into())), computers: vec![office()], ..Kept::default() };
    let (trial, shell, cx) = Trial::new(cx, "words", settings, Some(paired));
    assert_eq!(trial.started(), 0, "not at the window's start itself");
    shell.update(cx, |s, cx| s.connected_at_start(cx));
    cx.run_until_parked();
    assert_eq!(trial.started(), 1, "paired: it starts");
    trial.say(cx, FromProgram::Ready { key: Bytes32([9; 32]), new_key: None, listens: None });
    trial.say(cx, FromProgram::Connected { key: office().key, name: "Office PC".into() });
    let words = |told: Vec<ToProgram>| told.into_iter().filter_map(|l| if let ToProgram::Send { message: Message::Words { entries, .. }, .. } = l { Some(entries) } else { None }).collect::<Vec<_>>();
    assert_eq!(words(trial.told()).len(), 1, "the dictionary goes when it connects");
    shell.update(cx, |s, cx| {
        s.voice_words.update(cx, |f, cx| f.set("Kumar Sumit", cx));
        s.add_voice_words(cx);
    });
    cx.run_until_parked();
    let sent = words(trial.told());
    assert!(sent.len() == 1 && sent[0].iter().any(|e| e.word == "Kumar Sumit"), "{sent:?}");
    shell.update(cx, |s, _| s.end_connected());
    assert!(shell.read_with(cx, |s, _| s.connected.running.runner.is_none()));
}

// ---- Two real programs ----

/// One computer: its ledger in a folder of its own, the real program, and what it said.
struct Side {
    data: PathBuf,
    ledger: Ledger,
    page: ConnectedPage,
    runner: Runner,
    process: Process,
    said: Receiver<Option<FromProgram>>,
    voice: Voice,
}

impl Side {
    fn new(data: PathBuf, name: &str, listen: Option<SocketAddr>) -> Side {
        std::fs::create_dir_all(&data).unwrap();
        let mut ledger = Ledger::open(&data, &Key::generate().unwrap()).unwrap();
        ledger.take_over().unwrap();
        // Beside this test: `cargo test --workspace` builds it, for the program's own tests.
        let me = std::env::current_exe().unwrap();
        let exe = me.ancestors().map(|a| a.join(format!("karya-connected{EXE}"))).find(|p| p.is_file());
        let exe = exe.unwrap_or_else(|| panic!("karya-connected is not built beside {}: run the tests with --workspace", me.display()));
        let (tell, said) = channel();
        let process = Process::spawn(&exe, Box::new(move |s| drop(tell.send(s)))).unwrap();
        let runner = Runner::new(&data, Kept::default(), listen);
        process.tell(&runner.start_line(name.into()));
        Side { data, ledger, page: ConnectedPage::default(), runner, process, said, voice: Voice { installed: true, ..Voice::default() } }
    }

    /// Takes one line, if one comes soon.
    fn turn(&mut self) {
        match self.said.recv_timeout(Duration::from_millis(20)) {
            Ok(Some(said)) => {
                if let FromProgram::Agree { number, .. } = &said {
                    self.runner.ask(&mut self.ledger, &ConnectedAsk::Agreed { number: *number, yes: true });
                }
                self.ledger.refresh().unwrap();
                let heard = self.runner.heard(&mut self.ledger, &mut self.page, self.voice, said);
                assert!(!heard.end, "{:?}", self.runner.problem);
            }
            Ok(None) => panic!("the program ended"),
            Err(RecvTimeoutError::Timeout) => {}
            Err(e) => panic!("{e:?}"),
        }
        self.flush();
    }

    fn flush(&mut self) {
        for line in self.runner.take_out() {
            self.process.tell(&line);
        }
    }

    fn ask(&mut self, ask: ConnectedAsk) {
        self.runner.ask(&mut self.ledger, &ask);
        self.flush();
    }
}

/// Both take what comes until `done`, 30 seconds at most.
fn until(a: &mut Side, b: &mut Side, what: &str, done: impl Fn(&Side, &Side) -> bool) {
    let end = Instant::now() + Duration::from_secs(30);
    while !done(a, b) {
        assert!(Instant::now() < end, "not within 30 s: {what}");
        a.turn();
        b.turn();
    }
}

// issue: CD-143
#[test]
fn two_programs_pair_with_the_pin_sync_a_thread_and_words_and_revoke() {
    let folder = Folder::new("two");
    let mut a = Side::new(folder.0.join("a"), "Mac A", Some("127.0.0.1:0".parse().unwrap()));
    let mut b = Side::new(folder.0.join("b"), "PC B", None);
    // A thread on A, and a word in its dictionary.
    let project = a.ledger.add_project("काम", Some("/secret/folder")).unwrap();
    let model = ModelRef::new("one", "large");
    let thread = a.ledger.start_thread(&project, Some(model.clone())).unwrap();
    let turn = a.ledger.begin_turn(&thread, "q1", &model, Mode::Quick).unwrap();
    a.ledger.end_turn(&thread, &turn, &model, "a1", TurnOutcome::Done, "").unwrap();
    let mut words = Words::default();
    assert!(words.add_typed("Kumar Sumit").is_empty());
    voice::keep_words(&a.ledger, &a.data, &words).unwrap();

    until(&mut a, &mut b, "both ready", |a, b| a.runner.sync.is_some() && b.runner.sync.is_some());
    a.ask(ConnectedAsk::OpenPairing);
    until(&mut a, &mut b, "a PIN", |a, _| matches!(a.page.pairing, Pairing::Showing { .. }));
    let Pairing::Showing { pin, address } = a.page.pairing.clone() else { unreachable!() };
    // A wrong PIN first: it fails, and the PIN still counts.
    let wrong = if pin.as_ref() == "000000" { "111111" } else { "000000" };
    b.ask(ConnectedAsk::Join { address: address.to_string(), pin: wrong.into() });
    until(&mut a, &mut b, "a wrong PIN", |_, b| matches!(b.page.pairing, Pairing::Failed { why: PairingTrouble::WrongPin, .. }));
    b.ask(ConnectedAsk::Join { address: address.to_string(), pin: pin.to_string() });
    until(&mut a, &mut b, "paired", |a, b| a.runner.kept.is_paired() && b.runner.kept.is_paired());
    let (on_a, on_b) = (read_kept(&a.ledger, &a.data).unwrap(), read_kept(&b.ledger, &b.data).unwrap());
    assert!(matches!(on_a.computers[0].way, Way::Waits { .. }) && matches!(on_b.computers[0].way, Way::Connects { .. }), "kept, sealed, on both");
    let (key_of_a, key_of_b) = (on_b.computers[0].key, on_a.computers[0].key);
    until(&mut a, &mut b, "connected", |a, b| a.page.computers.iter().all(|p| p.connected) && b.page.computers.iter().all(|p| p.connected));

    // The words went at once; the thread only once its project is shared.
    until(&mut a, &mut b, "the words", |_, b| voice::words(&b.ledger, &b.data).is_ok_and(|w| w.own().contains(&"Kumar Sumit")));
    assert!(b.runner.sync.as_ref().unwrap().copy_of(key_of_a).unwrap().thread(&thread).unwrap().is_none(), "nothing shared yet");
    a.ask(ConnectedAsk::Share { key: key_of_b, project: project.0.clone(), on: true });
    let copied = |_: &Side, b: &Side| b.runner.sync.as_ref().unwrap().copy_of(key_of_a).unwrap().entries(&thread).is_ok_and(|e| e.len() >= 2);
    until(&mut a, &mut b, "the thread", copied);
    let entries = b.runner.sync.as_ref().unwrap().copy_of(key_of_a).unwrap().entries(&thread).unwrap();
    assert_eq!(entries.iter().map(|e| e.body.clone()).collect::<Vec<_>>(), a.ledger.entries(&thread).unwrap().into_iter().map(|e| e.body).collect::<Vec<_>>());
    assert!(b.ledger.thread(&thread).unwrap().is_none(), "never in B's own ledger");

    // Revoked on A: off at once, and kept so.
    a.ask(ConnectedAsk::Revoke(key_of_b));
    assert!(read_kept(&a.ledger, &a.data).unwrap().computers.is_empty());
    until(&mut a, &mut b, "cut off", |_, b| b.page.computers.iter().all(|p| !p.connected));
    for _ in 0..25 {
        a.turn();
        b.turn();
    }
    assert!(b.page.computers.iter().all(|p| !p.connected), "it does not get in again");

    // Both programs end with their input.
    for side in [a, b] {
        let Side { mut process, .. } = side;
        let ended = process.ended.take().unwrap();
        drop(process);
        ended.recv_timeout(Duration::from_secs(5)).unwrap();
    }
}

#[test]
fn saved_addresses_are_sealed_with_their_own_purpose_and_never_overwritten() {
    let folder = Folder::new("addresses");
    let ledger = Ledger::in_memory().unwrap();
    let other = Ledger::in_memory().unwrap();
    let mut map = HashMap::new();
    map.insert(Bytes32([5; 32]), vec!["192.168.1.9:47531".into(), "mac.local:47531".into()]);
    keep_addresses(&ledger, &folder.0, &map).unwrap();
    assert_eq!(read_addresses(&ledger, &folder.0).unwrap(), map);
    let raw = std::fs::read(addresses_file(&folder.0)).unwrap();
    assert!(!raw.windows(11).any(|w| w == b"192.168.1.9"));
    assert!(ledger.open_computers(&raw).is_none(), "different seal domain than computers");
    assert!(read_addresses(&other, &folder.0).is_err());
    #[cfg(unix)]
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(addresses_file(&folder.0)).unwrap().permissions()) & 0o777, 0o600);
}

#[test]
fn tailscale_disconnect_reports_plain_message_and_switch_toggles_helper() {
    let folder = Folder::new("ts-ui");
    let mut ledger = Ledger::in_memory().unwrap();
    let mut page = ConnectedPage::default();
    let mut runner = Runner::new(&folder.0, Kept { computers: vec![office()], ..Kept::default() }, None);
    let voice = Voice::default();
    runner.heard(&mut ledger, &mut page, voice, FromProgram::Talks { version: 2 });
    assert!(runner.helper_v2);
    let out = runner.take_out();
    assert!(matches!(out.as_slice(), [ToProgram::Here { tailscale: false, .. }]), "{out:?}");

    runner.heard(&mut ledger, &mut page, voice, FromProgram::Ready { key: Bytes32([9; 32]), new_key: None, listens: None });
    runner.heard(&mut ledger, &mut page, voice, FromProgram::Disconnected { key: office().key, why: Why::TailscaleOff });
    assert_eq!(runner.problem, Some(Problem::TailscaleOff(office().key)));

    runner.ask(&mut ledger, &ConnectedAsk::Tailscale(true));
    assert!(runner.tailscale);
    let out = runner.take_out();
    assert!(matches!(out.as_slice(), [ToProgram::Here { tailscale: true, .. }]), "{out:?}");
}
