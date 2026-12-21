//! The engine: whisper.cpp behind the few functions of `engine/shim.cpp`.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;

use crate::languages::{pieces, runs, words_for};
use crate::program::{Engine, RATE};
use crate::protocol::{Language, Problem};

type Stop = extern "C" fn(*mut c_void) -> bool;
type Text = extern "C" fn(*mut c_void, *const c_char, usize);

unsafe extern "C" {
    fn karya_engine_load(model: *const c_char, detector: *const c_char, gpu: bool) -> *mut c_void;
    fn karya_engine_free(engine: *mut c_void);
    fn karya_engine_begin(engine: *mut c_void);
    fn karya_engine_speech(engine: *mut c_void, sound: *const f32, count: c_int) -> f32;
    fn karya_engine_language(engine: *mut c_void, sound: *const f32, count: c_int, threads: c_int) -> c_int;
    fn karya_engine_text(engine: *mut c_void, sound: *const f32, count: c_int, language: *const c_char, words: *const c_char, threads: c_int, steps: c_int, once: bool, stop: Stop, text: Text, user: *mut c_void) -> c_int;
}

/// Whisper takes nothing shorter.
const SHORTEST: usize = RATE + RATE / 10;
/// Nothing shorter is cut in two.
const HALVED: usize = 4 * RATE;

pub struct Whisper {
    /// Null until a model was loaded.
    engine: *mut c_void,
    threads: c_int,
}

struct Call<'a> {
    stop: &'a dyn Fn() -> bool,
    text: Vec<u8>,
}

extern "C" fn stop(user: *mut c_void) -> bool {
    // SAFETY: `text` below gives its own `Call`, which lives until the engine is done. Nobody writes to it now.
    let call = unsafe { &*user.cast::<Call>() };
    (call.stop)()
}

extern "C" fn take(user: *mut c_void, text: *const c_char, length: usize) {
    // SAFETY: as above; the engine's other threads are done by now. `text` has `length` bytes.
    unsafe { (*user.cast::<Call>()).text.extend_from_slice(std::slice::from_raw_parts(text.cast(), length)) }
}

impl Default for Whisper {
    fn default() -> Whisper {
        // The graphics chip does the work on a Mac. Without one, a thread for each core; a second one for a core
        // takes more than it gives, and something is left for the person.
        let all = std::thread::available_parallelism().map_or(4, |n| n.get());
        let threads = if cfg!(target_os = "macos") { 4 } else { (all / 2).clamp(2, 8) };
        Whisper { engine: std::ptr::null_mut(), threads: threads as c_int }
    }
}

impl Drop for Whisper {
    fn drop(&mut self) {
        // SAFETY: it came from `karya_engine_load` or is null, and is not used after this.
        unsafe { karya_engine_free(self.engine) }
    }
}

/// On Windows this is the way that the engine opens files with: UTF-8, which it turns into UTF-16 itself.
fn name(path: &Path) -> Result<CString, Problem> {
    path.to_str().and_then(|p| CString::new(p).ok()).ok_or(Problem::Model)
}

/// What the engine was built for.
fn can_run() -> bool {
    #[cfg(target_arch = "x86_64")]
    return std::is_x86_feature_detected!("avx2") && std::is_x86_feature_detected!("fma") && std::is_x86_feature_detected!("f16c") && std::is_x86_feature_detected!("bmi2");
    #[cfg(not(target_arch = "x86_64"))]
    true
}

impl Engine for Whisper {
    fn load(&mut self, model: &Path, detector: &Path) -> Result<(), Problem> {
        if !can_run() {
            return Err(Problem::Processor);
        }
        let (model, detector) = (name(model)?, name(detector)?);
        // The old one goes first: two do not fit into every computer.
        // SAFETY: as in `drop`; null is put in its place at once.
        unsafe { karya_engine_free(std::mem::replace(&mut self.engine, std::ptr::null_mut())) };
        // SAFETY: both are texts with an end that live over the call.
        self.engine = unsafe { karya_engine_load(model.as_ptr(), detector.as_ptr(), cfg!(target_os = "macos")) };
        if self.engine.is_null() { Err(Problem::Model) } else { Ok(()) }
    }

    fn begin(&mut self) {
        if !self.engine.is_null() {
            // SAFETY: a loaded engine.
            unsafe { karya_engine_begin(self.engine) }
        }
    }

    fn speech(&mut self, frame: &[f32]) -> f32 {
        if self.engine.is_null() {
            return 0.0;
        }
        // SAFETY: a loaded engine, and as many samples as it is told.
        let likely = unsafe { karya_engine_speech(self.engine, frame.as_ptr(), frame.len() as c_int) };
        // A detector that fails must not lose what was said.
        if likely < 0.0 { 1.0 } else { likely }
    }

    fn text(&mut self, sound: &[f32], language: Language, words: &str, stopped: &dyn Fn() -> bool) -> Result<String, Problem> {
        if self.engine.is_null() {
            return Err(Problem::NoModel);
        }
        // Words of the other script would pull the engine into it, so it is told the language first and then only
        // the words written as that language is (`languages.rs`). Automatic finds it for each stretch between pauses.
        let found = if language == Language::Auto {
            let mut found = Vec::new();
            for piece in pieces(sound) {
                if stopped() {
                    return Ok(String::new());
                }
                let language = self.language(&sound[piece.clone()])?;
                found.push((piece, language));
            }
            runs(found)
        } else {
            vec![(0..sound.len(), language)]
        };
        let mut all = String::new();
        for (run, language) in found {
            let words = CString::new(words_for(words, language).replace('\0', "")).map_err(|_| Problem::Engine)?;
            let text = self.part(&sound[run], language, &words, stopped)?;
            all = format!("{all} {text}").trim().to_owned();
        }
        Ok(all)
    }
}

impl Whisper {
    /// The most likely of English, Hindi and Sanskrit, without any prompt.
    fn language(&mut self, sound: &[f32]) -> Result<Language, Problem> {
        let mut room = zeroize::Zeroizing::new(Vec::new());
        let sound = longer(sound, &mut room);
        // SAFETY: a loaded engine (`text` looked), and as many samples as it is told.
        match unsafe { karya_engine_language(self.engine, sound.as_ptr(), sound.len() as c_int, self.threads) } {
            0 => Ok(Language::English),
            1 => Ok(Language::Hindi),
            2 => Ok(Language::Sanskrit),
            _ => Err(Problem::Engine),
        }
    }

    /// The engine writes about 220 tokens at once and leaves out the rest without a word. Hindi gets there in some
    /// 15 seconds. So what is too much is cut in two where it is most quiet.
    fn part(&mut self, sound: &[f32], language: Language, words: &CStr, stopped: &dyn Fn() -> bool) -> Result<String, Problem> {
        let can_halve = sound.len() >= HALVED;
        if let Some(text) = self.once(sound, language, words, can_halve, stopped)? {
            return Ok(text);
        }
        let (first, second) = sound.split_at(quietest(sound));
        let first = self.part(first, language, words, stopped)?;
        let second = self.part(second, language, words, stopped)?;
        Ok(format!("{first} {second}").trim().to_owned())
    }

    /// None when there was too much in it.
    fn once(&mut self, sound: &[f32], language: Language, words: &CStr, can_halve: bool, stopped: &dyn Fn() -> bool) -> Result<Option<String>, Problem> {
        let language = match language {
            // `text` decided it before.
            Language::Auto => return Err(Problem::Engine),
            Language::English => c"en",
            Language::Hindi | Language::Hinglish => c"hi",
            Language::Sanskrit => c"sa",
            // The engine finds it for each 30 s, among all it knows.
            Language::Any => c"auto",
        };
        let mut room = zeroize::Zeroizing::new(Vec::new());
        let sound = longer(sound, &mut room);
        let mut call = Call { stop: stopped, text: Vec::new() };
        // SAFETY: a loaded engine (`text` looked); as many samples as it is told; texts with an end; `call` lives over
        // the call, and both functions take exactly it.
        let done = unsafe {
            let language = language.as_ptr();
            karya_engine_text(self.engine, sound.as_ptr(), sound.len() as c_int, language, words.as_ptr(), self.threads, steps(sound.len()), can_halve, stop, take, (&raw mut call).cast())
        };
        match done {
            // A part of a letter at the end is left out.
            0 => Ok(Some(String::from_utf8_lossy(&call.text).replace('\u{fffd}', "").trim().to_owned())),
            1 => Ok(Some(String::new())),
            3 => Ok(None),
            _ => Err(Problem::Engine),
        }
    }
}

/// Whisper takes nothing shorter than [`SHORTEST`]: silence is put after it, in `room`, which wipes it.
fn longer<'a>(sound: &'a [f32], room: &'a mut zeroize::Zeroizing<Vec<f32>>) -> &'a [f32] {
    if sound.len() >= SHORTEST {
        return sound;
    }
    room.reserve_exact(SHORTEST);
    room.extend_from_slice(sound);
    room.resize(SHORTEST, 0.0);
    &room[..]
}

/// How much of its 30 s the engine looks at, in 50ths of a second; 0 is all of it. The model learnt from 30 s each time.
/// With half of that it makes no more mistakes, in half the time. With less, it says short sentences several times over.
fn steps(samples: usize) -> c_int {
    const LEAST: usize = 768;
    const MORE: usize = 128;
    const ALL: usize = 1500;
    let steps = (samples.div_ceil(RATE / 50) + MORE).max(LEAST);
    if steps >= ALL { 0 } else { steps as c_int }
}

/// The middle of the softest fifth of a second in the middle third.
fn quietest(sound: &[f32]) -> usize {
    const WINDOW: usize = RATE / 5;
    let third = sound.len() / 3;
    let loud = |at: usize| sound[at..at + WINDOW].iter().map(|s| s * s).sum::<f32>();
    let best = (third..2 * third - WINDOW).step_by(WINDOW / 4).min_by(|a, b| loud(*a).total_cmp(&loud(*b)));
    best.unwrap_or(third) + WINDOW / 2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_looks_at_half_or_as_much_as_there_is() {
        assert_eq!([1, 4, 12, 20, 27, 28].map(|s| steps(s * RATE)), [768, 768, 768, 1128, 1478, 0]);
    }

    #[test]
    fn it_is_cut_where_it_is_most_quiet() {
        let mut sound = vec![0.5f32; 9 * RATE];
        sound[4 * RATE..4 * RATE + RATE / 2].fill(0.01);
        sound[RATE..2 * RATE].fill(0.0);
        assert!((4 * RATE..4 * RATE + RATE / 2).contains(&quietest(&sound)));
        assert!((HALVED / 3..HALVED * 2 / 3).contains(&quietest(&vec![0.0; HALVED])));
    }
}
