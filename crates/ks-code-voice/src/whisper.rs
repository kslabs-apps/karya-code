//! The engine: whisper.cpp behind the few functions of `engine/shim.cpp`.

use std::ffi::{CString, c_char, c_int, c_void};
use std::path::Path;

use crate::program::{Engine, RATE};
use crate::protocol::{Language, Problem};

type Stop = extern "C" fn(*mut c_void) -> bool;
type Text = extern "C" fn(*mut c_void, *const c_char, usize);

unsafe extern "C" {
    fn karya_engine_load(model: *const c_char, detector: *const c_char, gpu: bool) -> *mut c_void;
    fn karya_engine_free(engine: *mut c_void);
    fn karya_engine_begin(engine: *mut c_void);
    fn karya_engine_speech(engine: *mut c_void, sound: *const f32, count: c_int) -> f32;
    fn karya_engine_text(engine: *mut c_void, sound: *const f32, count: c_int, language: *const c_char, words: *const c_char, threads: c_int, stop: Stop, text: Text, user: *mut c_void) -> c_int;
}

/// Whisper takes nothing shorter.
const SHORTEST: usize = RATE + RATE / 10;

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
        let language = match language {
            Language::Auto => None,
            Language::English => Some(c"en"),
            Language::Hindi | Language::Hinglish => Some(c"hi"),
        };
        let words = CString::new(words.replace('\0', "")).map_err(|_| Problem::Engine)?;
        let mut longer = zeroize::Zeroizing::new(Vec::new());
        let sound = if sound.len() < SHORTEST {
            longer.reserve_exact(SHORTEST);
            longer.extend_from_slice(sound);
            longer.resize(SHORTEST, 0.0);
            &longer[..]
        } else {
            sound
        };
        let mut call = Call { stop: stopped, text: Vec::new() };
        // SAFETY: a loaded engine; as many samples as it is told; texts with an end; `call` lives over the call, and
        // both functions take exactly it.
        let done = unsafe {
            karya_engine_text(self.engine, sound.as_ptr(), sound.len() as c_int, language.map_or(std::ptr::null(), |l| l.as_ptr()), words.as_ptr(), self.threads, stop, take, (&raw mut call).cast())
        };
        match done {
            // A part of a letter at the end is left out.
            0 => Ok(String::from_utf8_lossy(&call.text).replace('\u{fffd}', "").trim().to_owned()),
            1 => Ok(String::new()),
            _ => Err(Problem::Engine),
        }
    }
}
