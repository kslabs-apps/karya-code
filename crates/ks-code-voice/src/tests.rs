use std::io::{BufReader, Read};
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::cutter::{Cutter, FRAME, RATE};
use crate::model::{DETECTOR, Model};
use crate::program::{Answer, Ear, Engine, Microphone, run};
use crate::protocol::{Command, Language, Problem, Report, Why};
use crate::words::{Words, names};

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
struct FakeMicrophone(Arc<Mutex<Option<Ear>>>, Arc<Mutex<Question>>);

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
        self.say(Command::Start { id, language: Language::Hindi, words: "Karya".into() });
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
    r.say(Command::Start { id: 1, language: Language::Hindi, words: "Karya".into() });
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
        r.say(Command::Start { id, language: Language::Auto, words: String::new() });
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
    r.say(Command::Start { id: 3, language: Language::Auto, words: String::new() });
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
    r.say(Command::Start { id: 1, language: Language::Auto, words: String::new() });
    failed(1, Problem::NoModel);
    r.say(Command::Load { model: "bad".into(), detector: "d".into() });
    assert_eq!(r.next(), Report::Problem { id: None, what: Problem::Model });
    r.say(Command::Load { model: "good".into(), detector: "d".into() });
    assert_eq!(r.next(), Report::Ready);
    r.start(2);
    r.say(Command::Start { id: 3, language: Language::Auto, words: String::new() });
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

#[test]
fn the_models_are_named_exactly() {
    for file in Model::ALL.map(Model::file).iter().chain([&DETECTOR]) {
        assert!(file.sha256.len() == 64 && file.sha256.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')), "{}", file.name);
        assert!(file.url.starts_with("https://huggingface.co/") && file.url.ends_with(file.name) && !file.url.contains("/main/"), "{}", file.url);
        assert!(file.bytes > 500_000);
    }
}

#[test]
fn a_correction_counts_for_the_prompt_at_once_and_by_itself_after_two() {
    let mut w = Words::default();
    assert_eq!(w.learn("open the cargo tommel, please", "Look here: open the Cargo.toml, please and go on"), 1);
    assert_eq!(w.prompt(&[]), "Cargo.toml");
    assert_eq!(w.correct("a cargo tommel"), "a cargo tommel", "once may be a mistake");
    assert_eq!(w.learn("Cargo tommel", "Cargo.toml"), 1);
    assert_eq!(w.entries().len(), 1);
    assert_eq!(w.correct("See (Cargo tommel).\nThe  cargo tommel!"), "See (Cargo.toml).\nThe  Cargo.toml!");
    assert_eq!(w.correct("my cargo. Tommel came"), "my cargo. Tommel came");
    // Taken back by the person: it was wrong.
    assert_eq!(w.learn("the Cargo.toml is", "the cargo tommel is"), 0);
    assert!(w.entries().is_empty());
}

#[test]
fn hindi_and_both_scripts() {
    let mut w = Words::default();
    for _ in 0..2 {
        assert_eq!(w.learn("यह गिटहब पर है।", "यह GitHub पर है।"), 1);
        assert_eq!(w.learn("मेरा नाम सुमीत है", "मेरा नाम सुमित है"), 1);
    }
    assert_eq!(w.correct("सुमीत, गिटहब।"), "सुमित, GitHub।");
    assert_eq!(w.prompt(&[]), "सुमित, GitHub", "the one used last stands last");
}

#[test]
fn what_is_no_correction_is_not_learnt() {
    for (put, sent) in [
        ("please fix the login page", "rewrite everything in another way"),
        ("send it now", "send it tomorrow"),
        ("hello world", "Hello world"),
        ("the same text", "the same text"),
        ("all of it", ""),
        ("", "typed by hand"),
        ("call 98765 4321", "call 98765 4322"),
        ("key sk abcd", "key sk-abcd1234efgh5678"),
        ("mail sumit at example", "mail sumit@example.org"),
        ("a b", "a c"),
    ] {
        let mut w = Words::default();
        assert_eq!(w.learn(put, sent), 0, "{put} / {sent}: {w:?}");
    }
    // A common word helps the engine, but is never replaced by itself.
    let mut w = Words::default();
    for _ in 0..3 {
        w.learn("give me code now", "give me Coder now");
    }
    assert_eq!((w.entries().len(), w.correct("code")), (1, "code".into()));
}

#[test]
fn the_newest_correction_counts_and_the_list_has_an_end() {
    let mut w = Words::default();
    w.learn("a jeepyui b", "a gpui b");
    w.learn("a jeepyui b", "a jeepui b");
    assert_eq!(w.entries().iter().map(|e| e.word.as_str()).collect::<Vec<_>>(), ["jeepui"]);
    w.remove(&w.entries()[0].clone());
    assert!(w.entries().is_empty());
    assert!(!w.add("") && !w.add("sumit@example.org") && !w.add("one two three four") && w.add(" Kubernetes "));
    let letters = |n: usize| [n / 676 % 26, n / 26 % 26, n % 26, 0].map(|d| (b'a' + d as u8) as char).iter().collect::<String>();
    for n in 0..600 {
        assert!(w.add(&letters(n)));
    }
    assert_eq!(w.entries().len(), 500);
    assert!(w.entries().iter().all(|e| e.word != "Kubernetes"), "the one unused for longest went");
}

/// What the person typed in Settings: it goes to the engine first, puts the way it is written right, and a
/// correction to it counts at once.
#[test]
fn the_persons_own_words() {
    let mut w = Words::default();
    assert_eq!(w.add_typed("Kumar Sumit, कुमार सुमित\nbackend ,बैकएंड, sumit@example.org,,"), ["sumit@example.org"]);
    assert_eq!(w.own(), ["Kumar Sumit", "कुमार सुमित", "backend", "बैकएंड"]);
    for _ in 0..3 {
        w.learn("ask kubernetis now", "ask Kubernetes now");
    }
    let prompt = w.prompt(&["gpui".into()]);
    assert!(prompt.ends_with("Kumar Sumit, कुमार सुमित, backend, बैकएंड") || prompt.ends_with("बैकएंड, backend, कुमार सुमित, Kumar Sumit"), "{prompt}");
    assert!(prompt.starts_with("gpui, Kubernetes"), "{prompt}");
    assert_eq!(w.correct("I am kumar sumit. Backend and the kumarsumit app."), "I am Kumar Sumit. Backend and the Kumar Sumit app.");
    assert_eq!(w.learn("मेरा नाम कुमाद सुमित है", "मेरा नाम कुमार सुमित है"), 1);
    assert_eq!(w.learn("I am Kumasu-mito", "I am Kumar Sumit"), 1);
    assert_eq!(w.correct("नाम कुमाद सुमित, Kumasu-mito."), "नाम कुमार सुमित, Kumar Sumit.", "at the first correction");
    w.remove_own("Kumar Sumit");
    assert_eq!(w.own(), ["कुमार सुमित", "backend", "बैकएंड"]);
    assert_eq!(w.correct("Kumasu-mito"), "Kumasu-mito", "what was learnt for it went too");
}

#[test]
fn the_prompt_is_short_and_has_nothing_secret() {
    let mut w = Words::default();
    w.add("Karya");
    let others: Vec<String> = ["gpui", "sk-abcd1234efgh5678", "Karya", "a\nb"].map(String::from).into_iter().chain((0..500).map(|n| format!("नामनाम{}", "क".repeat(n % 7)))).collect();
    let prompt = w.prompt(&others);
    assert!(prompt.ends_with("gpui, Karya"), "{prompt}");
    assert!(!prompt.contains("sk-") && !prompt.contains('\n'));
    assert!(prompt.chars().filter(|c| !c.is_ascii()).count() < 100, "{prompt}");
}

#[test]
fn names_come_from_code() {
    let code = "fn read_place(text: &str) -> LogPlace { let x = LogPlace::new(); HTTP_PORT; __init__; token_4711_a; Hello }";
    assert_eq!(names(code), ["read_place", "LogPlace", "HTTP_PORT"]);
}

#[test]
fn long_texts_are_compared_in_time() {
    let text = (0..1400).map(|n| format!("w{}x", n % 97)).collect::<Vec<_>>().join(" ");
    let since = Instant::now();
    Words::default().learn(&text, &text.replace("w5x", "other"));
    assert!(since.elapsed() < Duration::from_secs(2));
}
