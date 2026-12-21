use std::io::{BufReader, Read};
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::chime::Chime;
use crate::cutter::{Cutter, FRAME, RATE};
use crate::program::{Answer, Ear, Engine, Microphone, run};
use crate::protocol::{Command, Language, Problem, Report, Why};

/// Hears speech in everything that is loud and says how much of it there was.
#[derive(Default)]
struct Fake {
    /// Works until it is told to stop.
    slow: bool,
    fails: bool,
}

impl Engine for Fake {
    fn load(&mut self, model: &Path, _: &Path) -> Result<(), Problem> {
        if model.ends_with("bad") { Err(Problem::Model) } else { Ok(()) }
    }
    fn speech(&mut self, frame: &[f32]) -> f32 {
        assert_eq!(frame.len(), FRAME);
        if frame[0].abs() > 0.1 { 0.9 } else { 0.1 }
    }
    fn text(&mut self, sound: &[f32], language: Language, words: &str, stop: &dyn Fn() -> bool) -> Result<String, Problem> {
        let since = Instant::now();
        while self.slow && !stop() {
            assert!(since.elapsed() < Duration::from_secs(20), "nobody stopped it");
            std::thread::sleep(Duration::from_millis(1));
        }
        if self.fails { Err(Problem::Engine) } else { Ok(format!(" {} loud, {language:?}, {words} ", sound.iter().filter(|s| s.abs() > 0.1).count())) }
    }
}

/// The test speaks into the ear that it was given. With a question the system asks the person first, and the test
/// answers.
#[derive(Clone, Default)]
/// The third part writes down each chime, and whether the microphone was open while it played.
struct FakeMicrophone(Arc<Mutex<Option<Ear>>>, Arc<Mutex<Question>>, Arc<Mutex<Vec<(Chime, bool)>>>);

#[derive(Default)]
enum Question {
    /// Given before.
    #[default]
    Answered,
    /// The next start asks.
    Open,
    Asked(Answer),
}

impl FakeMicrophone {
    fn hear(&self, seconds: f32, loud: f32) {
        let mut left = (seconds * RATE as f32) as usize;
        while left > 0 {
            // No multiple of a frame, as with real ones.
            let n = left.min(700);
            if let Some(ear) = self.0.lock().unwrap().as_mut() {
                ear(Ok(vec![loud; n].into()));
            }
            left -= n;
        }
    }
    fn on(&self) -> bool {
        self.0.lock().unwrap().is_some()
    }
    /// The person answers the question that is open.
    fn answer(&self, yes: bool) {
        let Question::Asked(answer) = std::mem::take(&mut *self.1.lock().unwrap()) else { panic!("nothing was asked") };
        answer(yes);
    }
}

impl Microphone for FakeMicrophone {
    fn allowed(&mut self, answer: Answer) -> Option<bool> {
        let mut question = self.1.lock().unwrap();
        match *question {
            Question::Answered => Some(true),
            Question::Open | Question::Asked(_) => {
                *question = Question::Asked(answer);
                None
            }
        }
    }
    fn start(&mut self, ear: Ear) -> Result<(), Problem> {
        assert!(self.0.lock().unwrap().replace(ear).is_none(), "started twice");
        Ok(())
    }
    fn stop(&mut self) {
        *self.0.lock().unwrap() = None;
    }
    fn chime(&mut self, chime: Chime) {
        let on = self.on();
        self.2.lock().unwrap().push((chime, on));
    }
}

struct Pipe(Receiver<Vec<u8>>, Vec<u8>);

impl Read for Pipe {
    fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
        if self.1.is_empty() {
            self.1 = self.0.recv().unwrap_or_default();
        }
        let n = self.1.len().min(to.len());
        to[..n].copy_from_slice(&self.1[..n]);
        self.1.drain(..n);
        Ok(n)
    }
}

struct Out(Sender<Report>);

impl std::io::Write for Out {
    fn write(&mut self, line: &[u8]) -> std::io::Result<usize> {
        let _ = self.0.send(serde_json::from_slice(line).expect("one whole line at a time"));
        Ok(line.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct Running {
    to: Option<Sender<Vec<u8>>>,
    from: Receiver<Report>,
    microphone: FakeMicrophone,
    thread: Option<std::thread::JoinHandle<std::io::Result<()>>>,
}

impl Running {
    fn new(mut engine: Fake) -> Running {
        let (to, input) = channel();
        let (output, from) = channel();
        let microphone = FakeMicrophone::default();
        let mut given = microphone.clone();
        let thread = std::thread::spawn(move || run(BufReader::new(Pipe(input, Vec::new())), Out(output), &mut engine, &mut given));
        Running { to: Some(to), from, microphone, thread: Some(thread) }
    }
    fn loaded(engine: Fake) -> Running {
        let r = Running::new(engine);
        r.say(Command::Load { model: "good".into(), detector: "d".into() });
        assert_eq!(r.next(), Report::Ready);
        r
    }
    fn raw(&self, line: &str) {
        self.to.as_ref().unwrap().send(format!("{line}\n").into_bytes()).unwrap();
    }
    fn say(&self, command: Command) {
        self.raw(&serde_json::to_string(&command).unwrap());
    }
    fn start(&self, id: u64) {
        self.say(Command::Start { id, language: Language::Hindi, words: "Karya".into(), chime: false });
        assert_eq!(self.next(), Report::Listening { id });
    }
    /// The next report that is no level.
    fn next(&self) -> Report {
        loop {
            let report = self.from.recv_timeout(Duration::from_secs(20)).expect("a report");
            if !matches!(report, Report::Level { .. }) {
                return report;
            }
        }
    }
    fn end(mut self) {
        self.to = None;
        self.thread.take().unwrap().join().unwrap().unwrap();
        assert!(!self.microphone.on(), "it stopped listening");
    }
}

fn loud(id: u64, seconds: f32) -> Report {
    Report::Text { id, text: format!("{} loud, Hindi, Karya", (seconds * RATE as f32) as usize) }
}

#[test]
fn text_comes_at_each_pause_and_the_rest_at_the_end() {
    let r = Running::loaded(Fake::default());
    r.start(1);
    r.microphone.hear(1.0, 0.5);
    r.microphone.hear(1.0, 0.0);
    assert_eq!(r.next(), loud(1, 1.0));
    r.microphone.hear(2.0, 0.5);
    r.say(Command::Stop { id: 1 });
    // Less than a frame at the very end is not looked at.
    let Report::Text { id: 1, text } = r.next() else { panic!() };
    let heard: usize = text.split(' ').next().unwrap().parse().unwrap();
    assert!((2 * RATE - FRAME..=2 * RATE).contains(&heard), "{text}");
    assert_eq!(r.next(), Report::Done { id: 1, why: Why::Stopped });
    assert!(!r.microphone.on());
    // Nothing is left for the next one, and silence gives no text.
    r.start(2);
    r.microphone.hear(3.0, 0.0);
    r.say(Command::Stop { id: 2 });
    assert_eq!(r.next(), Report::Done { id: 2, why: Why::Stopped });
    r.end();
}

/// The system's question is still open when the person presses the button: it listens only after the yes, and the
/// very next dictation after it works too, in the same program.
#[test]
fn it_listens_only_after_the_yes() {
    let r = Running::loaded(Fake::default());
    *r.microphone.1.lock().unwrap() = Question::Open;
    r.say(Command::Start { id: 1, language: Language::Hindi, words: "Karya".into(), chime: false });
    assert_eq!(r.next(), Report::Asking { id: 1 });
    std::thread::sleep(Duration::from_millis(30));
    assert!(!r.microphone.on(), "nothing is opened before the answer");
    r.microphone.answer(true);
    assert_eq!(r.next(), Report::Listening { id: 1 });
    assert!(r.microphone.on());
    r.microphone.hear(1.0, 0.5);
    r.microphone.hear(1.0, 0.0);
    assert_eq!(r.next(), loud(1, 1.0));
    r.say(Command::Stop { id: 1 });
    assert_eq!(r.next(), Report::Done { id: 1, why: Why::Stopped });
    r.start(2);
    r.microphone.hear(1.0, 0.5);
    r.microphone.hear(1.0, 0.0);
    assert_eq!(r.next(), loud(2, 1.0));
    r.say(Command::Stop { id: 2 });
    assert_eq!(r.next(), Report::Done { id: 2, why: Why::Stopped });
    r.end();
}

#[test]
fn a_no_or_an_end_while_it_asks_opens_nothing() {
    let r = Running::loaded(Fake::default());
    let ask = |id| {
        *r.microphone.1.lock().unwrap() = Question::Open;
        r.say(Command::Start { id, language: Language::Auto, words: String::new(), chime: false });
        assert_eq!(r.next(), Report::Asking { id });
    };
    ask(1);
    r.microphone.answer(false);
    assert_eq!(r.next(), Report::Problem { id: Some(1), what: Problem::NotAllowed });
    assert_eq!(r.next(), Report::Done { id: 1, why: Why::Failed });
    // Long without sound is no lost microphone while the person thinks.
    ask(2);
    std::thread::sleep(Duration::from_millis(3200));
    r.say(Command::Stop { id: 2 });
    assert_eq!(r.next(), Report::Done { id: 2, why: Why::Stopped });
    r.microphone.answer(true);
    ask(3);
    r.say(Command::Cancel { id: 3 });
    assert_eq!(r.next(), Report::Done { id: 3, why: Why::Cancelled });
    // A late yes for an ended one opens nothing.
    r.microphone.answer(true);
    std::thread::sleep(Duration::from_millis(30));
    assert!(!r.microphone.on());
    r.end();
}

#[test]
fn cancelling_counts_while_the_engine_works() {
    let r = Running::loaded(Fake { slow: true, ..Default::default() });
    for (id, stopped) in [(1, false), (2, true)] {
        r.start(id);
        r.microphone.hear(1.0, 0.5);
        if stopped {
            r.say(Command::Stop { id });
        } else {
            r.microphone.hear(1.0, 0.0);
        }
        std::thread::sleep(Duration::from_millis(30));
        r.say(Command::Cancel { id });
        assert_eq!(r.next(), Report::Done { id, why: Why::Cancelled }, "and no text");
        assert!(!r.microphone.on());
    }
    // One that was cancelled before it began does not begin.
    r.say(Command::Cancel { id: 3 });
    r.say(Command::Start { id: 3, language: Language::Auto, words: String::new(), chime: false });
    assert_eq!(r.next(), Report::Done { id: 3, why: Why::Cancelled });
    // A later number ends the earlier one, which is told all the same.
    r.start(4);
    r.say(Command::Cancel { id: 9 });
    assert_eq!(r.next(), Report::Done { id: 4, why: Why::Cancelled });
    assert!(!r.microphone.on());
    r.end();
}

#[test]
fn it_ends_with_the_app_also_while_the_engine_works() {
    let r = Running::loaded(Fake { slow: true, ..Default::default() });
    r.start(1);
    r.microphone.hear(1.0, 0.5);
    r.microphone.hear(1.0, 0.0);
    r.end();
}

#[test]
fn problems_are_told_and_it_goes_on() {
    let r = Running::new(Fake { fails: true, ..Default::default() });
    let failed = |id, what| {
        assert_eq!(r.next(), Report::Problem { id: Some(id), what });
        assert_eq!(r.next(), Report::Done { id, why: Why::Failed });
    };
    for line in ["", "{}", "nonsense", r#"{"do":"listen"}"#, r#"{"do":"stop"}"#, r#"{"do":"stop","id":-1}"#, r#"{"do":"stop","id":1,"more":2}"#] {
        r.raw(line);
        assert_eq!(r.next(), Report::Problem { id: None, what: Problem::Message }, "{line}");
    }
    r.say(Command::Start { id: 1, language: Language::Auto, words: String::new(), chime: false });
    failed(1, Problem::NoModel);
    r.say(Command::Load { model: "bad".into(), detector: "d".into() });
    assert_eq!(r.next(), Report::Problem { id: None, what: Problem::Model });
    r.say(Command::Load { model: "good".into(), detector: "d".into() });
    assert_eq!(r.next(), Report::Ready);
    r.start(2);
    r.say(Command::Start { id: 3, language: Language::Auto, words: String::new(), chime: false });
    failed(3, Problem::Busy);
    r.say(Command::Load { model: "good".into(), detector: "d".into() });
    assert_eq!(r.next(), Report::Problem { id: None, what: Problem::Busy });
    // Numbers of others change nothing.
    r.say(Command::Stop { id: 9 });
    r.microphone.hear(1.0, 0.5);
    r.microphone.hear(1.0, 0.0);
    failed(2, Problem::Engine);
    assert!(!r.microphone.on());
    r.start(4);
    let mut ear = r.microphone.0.lock().unwrap().take().unwrap();
    ear(Err(Problem::NoMicrophone));
    failed(4, Problem::NoMicrophone);
    // What still comes of an ended one is not for the next.
    r.start(5);
    ear(Ok(vec![0.5; RATE].into()));
    r.say(Command::Stop { id: 5 });
    assert_eq!(r.next(), Report::Done { id: 5, why: Why::Stopped });
    r.end();
}

#[test]
fn a_line_without_an_end_is_not_collected() {
    let r = Running::new(Fake::default());
    r.to.as_ref().unwrap().send(vec![b'x'; 200 << 10]).unwrap();
    r.end();
}

#[test]
fn the_level_comes_about_ten_times_a_second() {
    let r = Running::loaded(Fake::default());
    r.start(1);
    r.microphone.hear(1.0, 0.25);
    r.say(Command::Stop { id: 1 });
    let all: Vec<Report> = std::iter::from_fn(|| r.from.recv_timeout(Duration::from_secs(20)).ok().filter(|r| !matches!(r, Report::Done { .. }))).collect();
    let levels = all.iter().filter(|r| matches!(r, Report::Level { id: 1, percent: 79 })).count();
    assert!((6..=10).contains(&levels), "{all:?}");
    r.end();
}

#[test]
fn speech_is_cut_at_pauses_and_before_it_is_too_long() {
    let speech = |f: &[f32]| f[0];
    let seconds = |s: f32, loud: f32| vec![loud; (s * RATE as f32) as usize];
    let mut c = Cutter::default();
    assert_eq!(c.push(&seconds(5.0, 0.0), speech), (vec![], None));
    // A short pause stays inside.
    let (parts, end) = c.push(&[seconds(1.0, 0.9), seconds(0.4, 0.0), seconds(1.0, 0.9), seconds(1.0, 0.0)].concat(), speech);
    assert_eq!((parts.len(), end), (1, None));
    let length = parts[0].len() as f32 / RATE as f32;
    assert!((2.85..3.05).contains(&length), "with a little before, the short pause, and a quarter second after: {length}");
    assert_eq!(parts[0][0], 0.0);
    // Without any pause.
    let mut c = Cutter::default();
    let (parts, end) = c.push(&seconds(60.0, 0.9), speech);
    assert_eq!((parts.len(), end), (2, None));
    assert!(parts.iter().all(|p| p.len() <= 28 * RATE));
    assert!(c.take().is_some_and(|rest| rest.len() > 3 * RATE));
    assert!(c.take().is_none());
    assert_eq!(Cutter::default().push(&seconds(31.0, 0.0), speech), (vec![], Some(Why::Silence)));
    let (parts, end) = Cutter::default().push(&seconds(301.0, 0.9), speech);
    assert_eq!(end, Some(Why::Limit));
    assert_eq!(parts.iter().map(|p| p.len()).sum::<usize>(), 300 * RATE / FRAME * FRAME, "all of it, up to the limit");
}

#[test]
fn soft_speech_is_made_louder_for_the_detector_alone() {
    let mut most = 0f32;
    let mut c = Cutter::default();
    let soft = vec![0.015; 2 * RATE];
    c.push(&soft, |f| {
        most = most.max(f[0]);
        1.0
    });
    assert!((0.29..0.31).contains(&most), "{most}");
    assert!(c.take().unwrap().iter().all(|s| *s == 0.015));
    let mut seen = 0f32;
    Cutter::default().push(&vec![0.0001; RATE], |f| {
        seen = seen.max(f[0]);
        0.0
    });
    assert!(seen < 0.004, "nearly nothing stays nearly nothing: {seen}");
}

#[test]
fn a_microphone_that_falls_silent_for_good_is_gone() {
    let r = Running::loaded(Fake::default());
    r.start(1);
    assert_eq!(r.next(), Report::Problem { id: Some(1), what: Problem::NoMicrophone });
    assert_eq!(r.next(), Report::Done { id: 1, why: Why::Failed });
    r.end();
}

// issue: CD-122
#[test]
fn the_chime_plays_before_the_microphone_opens_and_after_it_closes_and_only_when_asked() {
    let r = Running::loaded(Fake::default());
    let chimes = || std::mem::take(&mut *r.microphone.2.lock().unwrap());
    r.start(1);
    r.say(Command::Stop { id: 1 });
    assert_eq!(r.next(), Report::Done { id: 1, why: Why::Stopped });
    assert!(chimes().is_empty(), "off unless the app asks");

    r.say(Command::Start { id: 2, language: Language::Auto, words: String::new(), chime: true });
    assert_eq!(r.next(), Report::Listening { id: 2 });
    r.microphone.hear(1.0, 0.5);
    r.say(Command::Stop { id: 2 });
    assert!(matches!(r.next(), Report::Text { id: 2, .. }));
    assert_eq!(r.next(), Report::Done { id: 2, why: Why::Stopped });
    assert_eq!(chimes(), [(Chime::Start, false), (Chime::End, false)], "never while the microphone hears");

    // Escape ends it too; and a question that is still open has played nothing yet, so nothing ends either.
    r.say(Command::Start { id: 3, language: Language::Auto, words: String::new(), chime: true });
    assert_eq!(r.next(), Report::Listening { id: 3 });
    r.say(Command::Cancel { id: 3 });
    assert_eq!(r.next(), Report::Done { id: 3, why: Why::Cancelled });
    *r.microphone.1.lock().unwrap() = Question::Open;
    r.say(Command::Start { id: 4, language: Language::Auto, words: String::new(), chime: true });
    assert_eq!(r.next(), Report::Asking { id: 4 });
    r.say(Command::Cancel { id: 4 });
    assert_eq!(r.next(), Report::Done { id: 4, why: Why::Cancelled });
    assert_eq!(chimes(), [(Chime::Start, false), (Chime::End, false)]);
    r.end();
}

/// An app before 1.3.0 sends no `chime`, and a program before it would refuse one: it is only written when true.
#[test]
fn the_chime_is_left_out_of_the_message_when_it_is_off() {
    let off = serde_json::to_string(&Command::Start { id: 1, language: Language::Sanskrit, words: String::new(), chime: false }).unwrap();
    assert_eq!(off, r#"{"do":"start","id":1,"language":"sanskrit","words":""}"#);
    let on: Command = serde_json::from_str(r#"{"do":"start","id":1,"language":"any","words":"","chime":true}"#).unwrap();
    assert_eq!(on, Command::Start { id: 1, language: Language::Any, words: String::new(), chime: true });
}
