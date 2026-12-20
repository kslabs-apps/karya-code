//! macOS: Audio Queue. The system asks the person at the first use. It asks for the app that is responsible for this
//! program, which has to be our own (`specs/karya-voice.md`).

use std::ffi::{CStr, c_char, c_void};
use std::sync::Mutex;

use ks_code_voice::program::{Ear, Microphone, RATE};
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
type Came = unsafe extern "C" fn(*mut c_void, Queue, *mut Buffer, *const c_void, u32, *const c_void);

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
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

/// Only looks; it never makes the system ask.
fn permission() -> Permission {
    let name = |n: &CStr| n.as_ptr();
    // SAFETY: the class and the method are there since macOS 10.14: one object in, one whole number out.
    unsafe {
        let ask: unsafe extern "C" fn(*const c_void, *const c_void, *const c_void) -> isize = std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        permission_of(ask(objc_getClass(name(c"AVCaptureDevice")), sel_registerName(name(c"authorizationStatusForMediaType:")), AVMediaTypeAudio))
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

#[derive(Default)]
pub struct System(Option<(Queue, *mut Listener)>);

impl Microphone for System {
    fn start(&mut self, ear: Ear) -> Result<(), Problem> {
        self.stop();
        if permission() == Permission::Refused {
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

    #[test]
    fn stopping_without_a_start_is_nothing() {
        System::default().stop();
    }
}
