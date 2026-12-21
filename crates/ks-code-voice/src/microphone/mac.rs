//! macOS: Audio Queue. The system asks the person at the first use, for the app that is responsible for this program,
//! which has to be our own (`specs/karya-voice.md`). It is asked before the queue opens: a queue that is opened before
//! the yes hears only silence, and so does every later one of the same program.

use std::ffi::{CStr, c_char, c_void};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use ks_code_voice::chime::{self, Chime};
use ks_code_voice::program::{Answer, Ear, Microphone, RATE};
use ks_code_voice::protocol::Problem;
use zeroize::Zeroize;

use super::{PIECE, PIECES};

/// `AudioStreamBasicDescription`.
#[repr(C)]
struct Format {
    rate: f64,
    id: u32,
    flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels: u32,
    bits: u32,
    reserved: u32,
}

const FORMAT: Format = Format { rate: RATE as f64, id: u32::from_be_bytes(*b"lpcm"), flags: 1 | 8, bytes_per_packet: 4, frames_per_packet: 1, bytes_per_frame: 4, channels: 1, bits: 32, reserved: 0 };

/// `AudioQueueBuffer`, up to what is needed of it.
#[repr(C)]
struct Buffer {
    room: u32,
    data: *mut f32,
    bytes: u32,
}

type Queue = *mut c_void;
type Came2 = unsafe extern "C" fn(*mut c_void, Queue, *mut Buffer);
type Came = unsafe extern "C" fn(*mut c_void, Queue, *mut Buffer, *const c_void, u32, *const c_void);

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AudioQueueNewOutput(format: *const Format, played: Came2, user: *mut c_void, run_loop: *mut c_void, mode: *const c_void, flags: u32, queue: *mut Queue) -> i32;
    fn AudioQueueNewInput(format: *const Format, came: Came, user: *mut c_void, run_loop: *mut c_void, mode: *const c_void, flags: u32, queue: *mut Queue) -> i32;
    fn AudioQueueAllocateBuffer(queue: Queue, bytes: u32, buffer: *mut *mut Buffer) -> i32;
    fn AudioQueueEnqueueBuffer(queue: Queue, buffer: *mut Buffer, count: u32, packets: *const c_void) -> i32;
    fn AudioQueueStart(queue: Queue, at: *const c_void) -> i32;
    fn AudioQueueDispose(queue: Queue, at_once: u8) -> i32;
}

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {
    static AVMediaTypeAudio: *const c_void;
}

// `_NSConcreteGlobalBlock` of the system's blocks, in libSystem.
unsafe extern "C" {
    static _NSConcreteGlobalBlock: [*const c_void; 32];
}

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *const c_void;
    fn sel_registerName(name: *const c_char) -> *const c_void;
    fn objc_msgSend();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Permission {
    NotAsked,
    Given,
    Refused,
}

fn permission_of(status: isize) -> Permission {
    match status {
        0 => Permission::NotAsked,
        3 => Permission::Given,
        // 1: an administrator's rule, 2: the person.
        _ => Permission::Refused,
    }
}

/// The person said yes in this program. The system's own answer may lag behind it here.
static GIVEN: AtomicBool = AtomicBool::new(false);
/// Who waits for the person's answer. Each new question takes the place of an older one.
static WAITS: Mutex<Option<Answer>> = Mutex::new(None);

/// Only looks; it never makes the system ask.
fn permission() -> Permission {
    if GIVEN.load(Ordering::SeqCst) {
        return Permission::Given;
    }
    let name = |n: &CStr| n.as_ptr();
    // SAFETY: the class and the method are there since macOS 10.14: one object in, one whole number out.
    unsafe {
        let ask: unsafe extern "C" fn(*const c_void, *const c_void, *const c_void) -> isize = std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        permission_of(ask(objc_getClass(name(c"AVCaptureDevice")), sel_registerName(name(c"authorizationStatusForMediaType:")), AVMediaTypeAudio))
    }
}

/// The person's answer, on a thread of the system's.
fn answered(yes: bool) {
    if yes {
        GIVEN.store(true, Ordering::SeqCst);
    }
    if let Some(answer) = WAITS.lock().unwrap_or_else(|e| e.into_inner()).take() {
        answer(yes);
    }
}

/// A block as the system's compiler makes it, without anything captured, so that it never needs to be copied.
#[repr(C)]
struct Block {
    isa: *const c_void,
    flags: i32,
    reserved: i32,
    invoke: unsafe extern "C" fn(*const Block, u8),
    descriptor: *const Descriptor,
}

#[repr(C)]
struct Descriptor {
    reserved: usize,
    size: usize,
    signature: *const c_char,
}

/// `BLOCK_IS_GLOBAL | BLOCK_HAS_SIGNATURE`.
const GLOBAL_WITH_SIGNATURE: i32 = (1 << 28) | (1 << 30);
/// `void (^)(BOOL)`; BOOL is a C `bool` on Apple silicon.
const SIGNATURE: &CStr = if cfg!(target_arch = "aarch64") { c"v12@?0B8" } else { c"v12@?0c8" };

unsafe extern "C" fn came_answer(_: *const Block, yes: u8) {
    answered(yes != 0);
}

/// Makes the system ask the person, once the answer is not known. The answer comes to [`answered`].
fn ask() {
    // One block for the life of the program: the system may keep it.
    static BLOCK: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let block = *BLOCK.get_or_init(|| {
        let descriptor = Box::leak(Box::new(Descriptor { reserved: 0, size: std::mem::size_of::<Block>(), signature: SIGNATURE.as_ptr() }));
        // Only the address of the system's class of global blocks is taken.
        let isa = (&raw const _NSConcreteGlobalBlock).cast();
        Box::leak(Box::new(Block { isa, flags: GLOBAL_WITH_SIGNATURE, reserved: 0, invoke: came_answer, descriptor })) as *const Block as usize
    });
    let name = |n: &CStr| n.as_ptr();
    // SAFETY: `requestAccessForMediaType:completionHandler:` is there since macOS 10.14: a media type and a block
    // that takes a BOOL. The block lives as long as the program.
    unsafe {
        let request: unsafe extern "C" fn(*const c_void, *const c_void, *const c_void, *const Block) = std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        request(objc_getClass(name(c"AVCaptureDevice")), sel_registerName(name(c"requestAccessForMediaType:completionHandler:")), AVMediaTypeAudio, block as *const Block);
    }
}

struct Listener {
    /// None once it was stopped.
    ear: Mutex<Option<Ear>>,
    permission: fn() -> Permission,
    /// Puts a buffer back for more.
    again: unsafe fn(Queue, *mut Buffer),
}

unsafe fn enqueue(queue: Queue, buffer: *mut Buffer) {
    // SAFETY: both are those of the call that this is done in. An error means that the queue is ending.
    unsafe { AudioQueueEnqueueBuffer(queue, buffer, 0, std::ptr::null()) };
}

unsafe extern "C" fn came(user: *mut c_void, queue: Queue, buffer: *mut Buffer, _: *const c_void, _: u32, _: *const c_void) {
    // SAFETY: `user` is the listener of `System`, which frees it only after the queue is gone. The system gives a
    // buffer with `bytes` bytes of floats, which is ours until it is put back.
    unsafe {
        let listener = &*user.cast::<Listener>();
        let mut ear = listener.ear.lock().unwrap_or_else(|e| e.into_inner());
        let Some(hear) = ear.as_mut() else { return };
        let sound = std::slice::from_raw_parts_mut((*buffer).data, (*buffer).bytes as usize / 4);
        match (listener.permission)() {
            Permission::Given => hear(Ok(sound.to_vec().into())),
            // Until the person has answered there is only silence, which is not theirs. Nothing says: still here.
            Permission::NotAsked => hear(Ok(Vec::new().into())),
            Permission::Refused => {
                hear(Err(Problem::NotAllowed));
                *ear = None;
                return;
            }
        }
        sound.zeroize();
        (listener.again)(queue, buffer);
    }
}

unsafe extern "C" fn played(_: *mut c_void, _: Queue, _: *mut Buffer) {}

/// The tone's format: one channel of 16 bit whole numbers.
const TONE: Format = Format { rate: chime::RATE as f64, id: u32::from_be_bytes(*b"lpcm"), flags: 4 | 8, bytes_per_packet: 2, frames_per_packet: 1, bytes_per_frame: 2, channels: 1, bits: 16, reserved: 0 };

/// Plays the tone through the system's output and waits until it has played. The system's volume and mute count.
fn play(sound: &[i16]) {
    let bytes = std::mem::size_of_val(sound) as u32;
    let mut queue = std::ptr::null_mut();
    // SAFETY: a whole format, and a callback that does nothing; without a run loop the system calls it on a thread of
    // its own. The buffer has room for `bytes`, into which exactly so many are copied. Disposing at once frees it.
    unsafe {
        if AudioQueueNewOutput(&TONE, played, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null(), 0, &mut queue) != 0 {
            return;
        }
        let mut buffer = std::ptr::null_mut();
        if AudioQueueAllocateBuffer(queue, bytes, &mut buffer) == 0 {
            std::ptr::copy_nonoverlapping(sound.as_ptr(), (*buffer).data.cast::<i16>(), sound.len());
            (*buffer).bytes = bytes;
            if AudioQueueEnqueueBuffer(queue, buffer, 0, std::ptr::null()) == 0 && AudioQueueStart(queue, std::ptr::null()) == 0 {
                // A little more than it lasts: the output starts a moment late.
                std::thread::sleep(std::time::Duration::from_secs_f32(sound.len() as f32 / chime::RATE as f32) + std::time::Duration::from_millis(60));
            }
        }
        AudioQueueDispose(queue, 1);
    }
}

#[derive(Default)]
pub struct System(Option<(Queue, *mut Listener)>);

/// Whether it may listen now, or whether it waits for the person, who is asked then.
fn allowed_by(permission: Permission, answer: Answer, ask: fn()) -> Option<bool> {
    match permission {
        Permission::Given => Some(true),
        Permission::Refused => Some(false),
        Permission::NotAsked => {
            *WAITS.lock().unwrap_or_else(|e| e.into_inner()) = Some(answer);
            ask();
            None
        }
    }
}

impl Microphone for System {
    fn allowed(&mut self, answer: Answer) -> Option<bool> {
        allowed_by(permission(), answer, ask)
    }

    fn start(&mut self, ear: Ear) -> Result<(), Problem> {
        self.stop();
        // Never before the yes: such a queue, and every later one of this program, hears only silence.
        if permission() != Permission::Given {
            return Err(Problem::NotAllowed);
        }
        let listener = Box::into_raw(Box::new(Listener { ear: Mutex::new(Some(ear)), permission, again: enqueue }));
        let mut queue = std::ptr::null_mut();
        // SAFETY: a whole description of the format, and a listener that outlives the queue. Without a run loop the
        // system calls it on a thread of its own.
        let made = unsafe { AudioQueueNewInput(&FORMAT, came, listener.cast(), std::ptr::null_mut(), std::ptr::null(), 0, &mut queue) };
        if made != 0 {
            // SAFETY: nobody else has it.
            drop(unsafe { Box::from_raw(listener) });
            return Err(Problem::NoMicrophone);
        }
        self.0 = Some((queue, listener));
        let started = (0..PIECES).all(|_| {
            let mut buffer = std::ptr::null_mut();
            // SAFETY: the queue from above; the buffer is used only when there is one.
            unsafe { AudioQueueAllocateBuffer(queue, (PIECE * 4) as u32, &mut buffer) == 0 && AudioQueueEnqueueBuffer(queue, buffer, 0, std::ptr::null()) == 0 }
        }) && unsafe { AudioQueueStart(queue, std::ptr::null()) } == 0;
        if started {
            return Ok(());
        }
        self.stop();
        Err(Problem::NoMicrophone)
    }

    fn stop(&mut self) {
        let Some((queue, listener)) = self.0.take() else { return };
        // SAFETY: both came from `start`. The ear goes first, so that it hears nothing after this. Disposing at once
        // waits for a call that is going on, so the listener is not in use any more.
        unsafe {
            *(*listener).ear.lock().unwrap_or_else(|e| e.into_inner()) = None;
            AudioQueueDispose(queue, 1);
            drop(Box::from_raw(listener));
        }
    }

    fn chime(&mut self, chime: Chime) {
        let sound = chime.sound();
        match chime {
            Chime::Start => play(&sound),
            // The rest of the text is not held up by it.
            Chime::End => drop(std::thread::spawn(move || play(&sound))),
        }
    }
}

impl Drop for System {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::channel;

    /// No test opens the microphone: that would make the system ask. The system's side is played here.
    #[test]
    fn what_comes_is_given_on_only_with_permission() {
        static AGAIN: AtomicUsize = AtomicUsize::new(0);
        assert_eq!((std::mem::size_of::<Format>(), std::mem::offset_of!(Buffer, data), std::mem::offset_of!(Buffer, bytes)), (40, 8, 16));
        assert_eq!([0, 1, 2, 3, 9].map(permission_of), [Permission::NotAsked, Permission::Refused, Permission::Refused, Permission::Given, Permission::Refused]);
        type Case = (fn() -> Permission, Result<usize, Problem>, usize);
        let cases: [Case; 3] = [(|| Permission::Given, Ok(3), 1), (|| Permission::NotAsked, Ok(0), 1), (|| Permission::Refused, Err(Problem::NotAllowed), 0)];
        for (permission, heard, again) in cases {
            AGAIN.store(0, Ordering::SeqCst);
            let (to, from) = channel();
            let ear: Ear = Box::new(move |sound| to.send(sound.map(|s| s.len())).unwrap());
            let mut listener = Listener { ear: Mutex::new(Some(ear)), permission, again: |_, _| _ = AGAIN.fetch_add(1, Ordering::SeqCst) };
            let mut sound = [0.5f32, -0.5, 1.0, 9.0];
            let mut buffer = Buffer { room: 16, data: sound.as_mut_ptr(), bytes: 12 };
            let mut call = || unsafe { came((&raw mut listener).cast(), std::ptr::null_mut(), &mut buffer, std::ptr::null(), 0, std::ptr::null()) };
            call();
            assert_eq!((from.try_recv().unwrap(), AGAIN.load(Ordering::SeqCst)), (heard, again));
            if heard.is_err() {
                call();
                assert!(from.try_recv().is_err(), "told once");
            } else {
                assert_eq!(sound, [0.0, 0.0, 0.0, 9.0], "what was heard is wiped");
            }
        }
    }

    /// The question is open while the dictation begins, and the yes comes later: what comes after it is heard, and
    /// the yes counts for the program even while the system's answer still says otherwise.
    #[test]
    fn the_person_is_asked_first_and_the_yes_counts_at_once() {
        let (to, from) = channel();
        let answer: Answer = Box::new(move |yes| to.send(yes).unwrap());
        assert_eq!(allowed_by(Permission::Given, Box::new(|_| panic!("not asked")), || panic!("not asked")), Some(true));
        assert_eq!(allowed_by(Permission::Refused, Box::new(|_| panic!("not asked")), || panic!("not asked")), Some(false));
        static ASKED: AtomicUsize = AtomicUsize::new(0);
        assert_eq!(allowed_by(Permission::NotAsked, answer, || _ = ASKED.fetch_add(1, Ordering::SeqCst)), None);
        assert_eq!((ASKED.load(Ordering::SeqCst), from.try_recv().ok()), (1, None), "asked, and no answer yet");
        assert!(!GIVEN.load(Ordering::SeqCst));
        answered(true);
        assert_eq!(from.try_recv().ok(), Some(true));
        assert_eq!(permission(), Permission::Given, "the yes counts in this program at once");
        answered(true);
        assert!(from.try_recv().is_err(), "answered once");

        // A queue that runs while the answer changes: silence before, the sound after.
        static NOW: AtomicUsize = AtomicUsize::new(0);
        let (to, from) = channel();
        let ear: Ear = Box::new(move |sound| to.send(sound.map(|s| s.len())).unwrap());
        let permission = || if NOW.load(Ordering::SeqCst) == 0 { Permission::NotAsked } else { Permission::Given };
        let mut listener = Listener { ear: Mutex::new(Some(ear)), permission, again: |_, _| {} };
        let mut sound = [0.5f32; 4];
        let mut buffer = Buffer { room: 16, data: sound.as_mut_ptr(), bytes: 16 };
        let mut call = || unsafe { came((&raw mut listener).cast(), std::ptr::null_mut(), &mut buffer, std::ptr::null(), 0, std::ptr::null()) };
        call();
        NOW.store(1, Ordering::SeqCst);
        call();
        assert_eq!([from.try_recv().unwrap(), from.try_recv().unwrap()], [Ok(0), Ok(4)]);
    }

    #[test]
    fn stopping_without_a_start_is_nothing() {
        System::default().stop();
    }
}
