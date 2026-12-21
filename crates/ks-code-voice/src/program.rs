//! The program's work: it reads commands, listens, and gives text. The engine and the microphone stand behind
//! traits, so all of this is tested without either.

use std::io::{self, BufRead, Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::time::Duration;

use crate::chime::Chime;
pub use crate::cutter::{Cutter, FRAME, RATE, Sound};
use crate::protocol::{Command, Language, Problem, Report, Why};

/// No message is near this.
const LONGEST: u64 = 64 << 10;
/// A microphone that sends nothing for so long is not there any more.
const GONE: Duration = Duration::from_secs(3);

pub trait Engine {
    fn load(&mut self, model: &Path, detector: &Path) -> Result<(), Problem>;
    /// A new dictation begins.
    fn begin(&mut self) {}
    /// How likely it is that somebody speaks in this frame, from 0 to 1.
    fn speech(&mut self, frame: &[f32]) -> f32;
    /// What was said. It looks at `stop` while it works and ends early when that says so.
    fn text(&mut self, sound: &[f32], language: Language, words: &str, stop: &dyn Fn() -> bool) -> Result<String, Problem>;
}

/// Takes what is heard: one channel, [`RATE`] samples a second, from -1 to 1. An error ends it.
pub type Ear = Box<dyn FnMut(Result<Sound, Problem>) + Send>;

/// The person's answer to the system's question, from any thread.
pub type Answer = Box<dyn FnOnce(bool) + Send>;

pub trait Microphone {
    /// Whether it may listen: `Some` when that is known now, else the system asks the person and `answer` gets it
    /// later. Nothing is opened before a yes, as a microphone opened before it only hears silence.
    fn allowed(&mut self, answer: Answer) -> Option<bool> {
        drop(answer);
        Some(true)
    }
    fn start(&mut self, ear: Ear) -> Result<(), Problem>;
    /// After it the ear is not called any more. Without a start before it, nothing.
    fn stop(&mut self);
    /// Plays the soft tone through the system's output, at the system's volume. [`Chime::Start`] has ended when
    /// this returns, so the microphone that opens next does not hear it; the end's may still play.
    fn chime(&mut self, _: Chime) {}
}

enum Event {
    Said(Command),
    Nonsense,
    Heard(u64, Result<Sound, Problem>),
    /// The person answered the system's question for this dictation.
    Answered(u64, bool),
    /// All that was heard in this dictation has come before this.
    End(u64, Why),
    /// The app is gone.
    Gone,
}

struct Dictation {
    id: u64,
    language: Language,
    words: String,
    /// The tone when it begins and ends.
    chime: bool,
    cutter: Cutter,
    /// The end is on its way.
    ending: bool,
    /// The system asks the person; nothing listens yet.
    asking: bool,
    /// Samples and their loudest since the last level.
    level: (usize, f32),
}

/// Works until the input ends.
pub fn run(input: impl BufRead + Send + 'static, mut output: impl Write, engine: &mut impl Engine, microphone: &mut impl Microphone) -> io::Result<()> {
    let (events, next) = channel();
    // The highest number of a dictation that was cancelled. Read beside the queue, since the engine may be at work.
    let cancelled = Arc::new(AtomicU64::new(0));
    let (to, flag) = (events.clone(), cancelled.clone());
    std::thread::spawn(move || read(input, &to, &flag));
    let mut tell = |report: Report| -> io::Result<()> {
        let mut line = serde_json::to_vec(&report)?;
        line.push(b'\n');
        output.write_all(&line)?;
        output.flush()
    };
    let is_cancelled = |id: u64| cancelled.load(Ordering::SeqCst) >= id;
    let mut loaded = false;
    let mut now: Option<Dictation> = None;
    let done = (|| {
        loop {
            let event = match next.recv_timeout(GONE) {
                Ok(event) => event,
                // Microphones send something all the time, also in silence.
                Err(RecvTimeoutError::Timeout) => match &now {
                    Some(d) if !d.ending && !d.asking => Event::Heard(d.id, Err(Problem::NoMicrophone)),
                    _ => continue,
                },
                Err(RecvTimeoutError::Disconnected) => break,
            };
            match event {
                Event::Gone => break,
                Event::Nonsense => tell(Report::Problem { id: None, what: Problem::Message })?,
                Event::Said(Command::Load { .. }) if now.is_some() => tell(Report::Problem { id: None, what: Problem::Busy })?,
                Event::Said(Command::Load { model, detector }) => {
                    let done = engine.load(&model, &detector);
                    loaded = done.is_ok();
                    tell(done.map_or_else(|what| Report::Problem { id: None, what }, |()| Report::Ready))?;
                }
                Event::Said(Command::Start { id, language, words, chime }) => {
                    let ready = if now.is_some() {
                        Err(Problem::Busy)
                    } else if !loaded {
                        Err(Problem::NoModel)
                    } else if is_cancelled(id) {
                        tell(Report::Done { id, why: Why::Cancelled })?;
                        continue;
                    } else {
                        let to = events.clone();
                        match microphone.allowed(Box::new(move |yes| _ = to.send(Event::Answered(id, yes)))) {
                            Some(true) => listen(microphone, &events, id, chime),
                            Some(false) => Err(Problem::NotAllowed),
                            None => {
                                now = Some(Dictation { id, language, words, chime, cutter: Cutter::default(), ending: false, asking: true, level: (0, 0.0) });
                                tell(Report::Asking { id })?;
                                continue;
                            }
                        }
                    };
                    match ready {
                        Ok(()) => {
                            engine.begin();
                            now = Some(Dictation { id, language, words, chime, cutter: Cutter::default(), ending: false, asking: false, level: (0, 0.0) });
                            tell(Report::Listening { id })?;
                        }
                        Err(what) => {
                            tell(Report::Problem { id: Some(id), what })?;
                            tell(Report::Done { id, why: Why::Failed })?;
                        }
                    }
                }
                // An answer for a dictation that was stopped or cancelled while the system asked counts for the next.
                Event::Answered(id, _) if now.as_ref().is_none_or(|d| d.id != id || !d.asking) || is_cancelled(id) => {}
                Event::Answered(id, yes) => {
                    let chime = now.as_ref().is_some_and(|d| d.chime);
                    let ready = if yes { listen(microphone, &events, id, chime) } else { Err(Problem::NotAllowed) };
                    match ready {
                        Ok(()) => {
                            engine.begin();
                            if let Some(d) = now.as_mut() {
                                d.asking = false;
                            }
                            tell(Report::Listening { id })?;
                        }
                        Err(what) => {
                            now = None;
                            tell(Report::Problem { id: Some(id), what })?;
                            tell(Report::Done { id, why: Why::Failed })?;
                        }
                    }
                }
                Event::Said(Command::Stop { id }) => {
                    // Nothing was heard yet, so nothing is left to write.
                    if now.take_if(|d| d.id == id && d.asking).is_some() {
                        tell(Report::Done { id, why: Why::Stopped })?;
                    } else if let Some(d) = now.as_mut().filter(|d| d.id == id && !d.ending) {
                        d.ending = true;
                        stop(microphone, d.chime);
                        // Behind what was heard up to now.
                        let _ = events.send(Event::End(id, Why::Stopped));
                    }
                }
                Event::Said(Command::Cancel { id }) => {
                    // It counts for every earlier one too, as the flag does.
                    if let Some(d) = now.take_if(|d| d.id <= id) {
                        stop(microphone, d.chime && !d.asking);
                        tell(Report::Done { id: d.id, why: Why::Cancelled })?;
                    }
                }
                // What an ended dictation left in the queue, or what a cancelled one will not need.
                Event::Heard(id, _) if now.as_ref().is_none_or(|d| d.id != id) || is_cancelled(id) => {}
                Event::Heard(id, Err(what)) => {
                    microphone.stop();
                    now = None;
                    tell(Report::Problem { id: Some(id), what })?;
                    tell(Report::Done { id, why: Why::Failed })?;
                }
                Event::Heard(id, Ok(sound)) => {
                    let Some(d) = now.as_mut() else { continue };
                    d.level.0 += sound.len();
                    d.level.1 = sound.iter().fold(d.level.1, |most, s| most.max(s.abs()));
                    if d.level.0 >= RATE / 10 {
                        tell(Report::Level { id, percent: percent(d.level.1) })?;
                        d.level = (0, 0.0);
                    }
                    let (parts, end) = d.cutter.push(&sound, |frame| engine.speech(frame));
                    drop(sound);
                    if end.is_some() {
                        stop(microphone, d.chime);
                    }
                    let mut failed = None;
                    for part in parts {
                        if let Err(what) = write(engine, d, &part, &is_cancelled, &mut tell)? {
                            failed = Some(what);
                            break;
                        }
                    }
                    if let Some(what) = failed {
                        microphone.stop();
                        tell(Report::Problem { id: Some(id), what })?;
                    }
                    // A cancelled one is answered when its command comes.
                    if let Some(why) = failed.map(|_| Why::Failed).or(end).filter(|_| !is_cancelled(id)) {
                        now = None;
                        tell(Report::Done { id, why })?;
                    }
                }
                Event::End(id, why) => {
                    let Some(mut d) = now.take_if(|d| d.id == id && !is_cancelled(id)) else { continue };
                    let mut why = why;
                    if let Some(part) = d.cutter.take()
                        && let Err(what) = write(engine, &d, &part, &is_cancelled, &mut tell)?
                    {
                        tell(Report::Problem { id: Some(id), what })?;
                        why = Why::Failed;
                    }
                    if is_cancelled(id) {
                        // Its command still comes, and is answered there.
                        now = Some(d);
                    } else {
                        tell(Report::Done { id, why })?;
                    }
                }
            }
        }
        Ok(())
    })();
    microphone.stop();
    done
}

fn listen(microphone: &mut impl Microphone, events: &Sender<Event>, id: u64, chime: bool) -> Result<(), Problem> {
    if chime {
        microphone.chime(Chime::Start);
    }
    let to = events.clone();
    microphone.start(Box::new(move |sound| {
        let _ = to.send(Event::Heard(id, sound));
    }))
}

/// Listening ends as the person wanted it, or after a silence or the limit; not after an error.
fn stop(microphone: &mut impl Microphone, chime: bool) {
    microphone.stop();
    if chime {
        microphone.chime(Chime::End);
    }
}

/// From 0 at -60 dB and below to 100, as ears hear it: soft speech still shows.
fn percent(loudest: f32) -> u8 {
    ((20.0 * loudest.log10() + 60.0) / 0.6).clamp(0.0, 100.0) as u8
}

/// Gives the text of one part, unless the dictation was cancelled meanwhile.
fn write(engine: &mut impl Engine, d: &Dictation, part: &[f32], is_cancelled: &dyn Fn(u64) -> bool, tell: &mut impl FnMut(Report) -> io::Result<()>) -> io::Result<Result<(), Problem>> {
    let done = engine.text(part, d.language, &d.words, &|| is_cancelled(d.id));
    if is_cancelled(d.id) {
        return Ok(Ok(()));
    }
    Ok(match done {
        Ok(text) => {
            let text = text.trim();
            if !text.is_empty() {
                tell(Report::Text { id: d.id, text: text.into() })?;
            }
            Ok(())
        }
        Err(what) => Err(what),
    })
}

fn read(mut input: impl BufRead, to: &Sender<Event>, cancelled: &AtomicU64) {
    let mut line = Vec::new();
    loop {
        line.clear();
        let got = input.by_ref().take(LONGEST).read_until(b'\n', &mut line);
        // A line that is longer is no message, and neither is what follows it.
        if !matches!(got, Ok(1..)) || line.last() != Some(&b'\n') {
            break;
        }
        let event = match serde_json::from_slice(&line) {
            Ok(command) => {
                if let Command::Cancel { id } = command {
                    cancelled.fetch_max(id, Ordering::SeqCst);
                }
                Event::Said(command)
            }
            Err(_) => Event::Nonsense,
        };
        if to.send(event).is_err() {
            return;
        }
    }
    // Nobody waits for the text any more.
    cancelled.store(u64::MAX, Ordering::SeqCst);
    let _ = to.send(Event::Gone);
}
