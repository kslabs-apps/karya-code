//! Windows: `waveIn`. No program is asked about; there is one switch for all desktop apps.

use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use ks_code_voice::program::{Ear, Microphone, RATE, Sound};
use ks_code_voice::protocol::Problem;
use zeroize::Zeroize;

use super::{PIECE, PIECES};

/// `WAVEFORMATEX`, which has no gaps.
#[repr(C, packed)]
struct Format {
    sort: u16,
    channels: u16,
    rate: u32,
    bytes_per_second: u32,
    bytes_per_frame: u16,
    bits: u16,
    more: u16,
}

const FORMAT: Format = Format { sort: 1, channels: 1, rate: RATE as u32, bytes_per_second: RATE as u32 * 2, bytes_per_frame: 2, bits: 16, more: 0 };

/// `WAVEHDR`.
#[repr(C)]
struct Header {
    data: *mut i16,
    room: u32,
    bytes: u32,
    user: usize,
    flags: u32,
    loops: u32,
    next: *mut Header,
    reserved: usize,
}

const DONE: u32 = 1;
const MAPPER: u32 = u32::MAX;
const CALLBACK_EVENT: u32 = 0x0005_0000;
const HEADER: u32 = std::mem::size_of::<Header>() as u32;

type Handle = *mut c_void;

#[link(name = "winmm")]
unsafe extern "system" {
    fn waveInGetNumDevs() -> u32;
    fn waveInOpen(wave: *mut Handle, device: u32, format: *const Format, callback: usize, user: usize, flags: u32) -> u32;
    fn waveInPrepareHeader(wave: Handle, header: *mut Header, size: u32) -> u32;
    fn waveInUnprepareHeader(wave: Handle, header: *mut Header, size: u32) -> u32;
    fn waveInAddBuffer(wave: Handle, header: *mut Header, size: u32) -> u32;
    fn waveInStart(wave: Handle) -> u32;
    fn waveInStop(wave: Handle) -> u32;
    fn waveInReset(wave: Handle) -> u32;
    fn waveInClose(wave: Handle) -> u32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateEventW(security: *const c_void, by_hand: i32, set: i32, name: *const u16) -> Handle;
    fn WaitForSingleObject(event: Handle, milliseconds: u32) -> u32;
    fn CloseHandle(handle: Handle) -> i32;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegGetValueW(root: Handle, key: *const u16, value: *const u16, flags: u32, sort: *mut u32, data: *mut u16, bytes: *mut u32) -> i32;
}

/// `HKEY_CURRENT_USER` and `HKEY_LOCAL_MACHINE`.
const ROOTS: [isize; 2] = [0x8000_0001_u32 as i32 as isize, 0x8000_0002_u32 as i32 as isize];
const SWITCHES: &str = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone";

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Whether the person or an administrator turned the microphone off for desktop apps. Windows gives only silence then.
fn is_refused() -> bool {
    ROOTS.iter().flat_map(|root| ["", r"\NonPackaged"].map(|apps| (root, wide(&format!("{SWITCHES}{apps}"))))).any(|(root, key)| {
        let (mut said, mut bytes) = ([0u16; 16], 32);
        // SAFETY: names with an end, and room for `bytes` bytes. 2 asks for a text, which then has an end too.
        let done = unsafe { RegGetValueW(*root as Handle, key.as_ptr(), wide("Value").as_ptr(), 2, std::ptr::null_mut(), said.as_mut_ptr(), &mut bytes) };
        done == 0 && said.starts_with(&wide("Deny"))
    })
}

fn samples(heard: &[i16]) -> Sound {
    heard.iter().map(|s| f32::from(*s) / 32768.0).collect::<Vec<_>>().into()
}

/// The open device with its buffers, for the thread that listens.
struct Device {
    wave: Handle,
    event: Handle,
    headers: Vec<Header>,
    /// The headers point into it, so it stays where it is.
    _room: Vec<i16>,
}

// SAFETY: the functions of `waveIn` may be called from any thread, and only one has this at a time.
unsafe impl Send for Device {}

impl Device {
    fn open() -> Result<Device, Problem> {
        // SAFETY: plain calls, with a whole format and places for what comes back. What was opened goes in `drop`.
        unsafe {
            if waveInGetNumDevs() == 0 {
                return Err(Problem::NoMicrophone);
            }
            let event = CreateEventW(std::ptr::null(), 0, 0, std::ptr::null());
            if event.is_null() {
                return Err(Problem::NoMicrophone);
            }
            let mut wave = std::ptr::null_mut();
            if waveInOpen(&mut wave, MAPPER, &FORMAT, event as usize, 0, CALLBACK_EVENT) != 0 {
                CloseHandle(event);
                return Err(Problem::NoMicrophone);
            }
            let mut room = vec![0i16; PIECE * PIECES];
            let headers = room.as_chunks_mut::<PIECE>().0.iter_mut().map(|r| Header { data: r.as_mut_ptr(), room: (PIECE * 2) as u32, bytes: 0, user: 0, flags: 0, loops: 0, next: std::ptr::null_mut(), reserved: 0 }).collect();
            let mut device = Device { wave, event, headers, _room: room };
            let ready = device.headers.iter_mut().all(|h| waveInPrepareHeader(wave, h, HEADER) == 0 && waveInAddBuffer(wave, h, HEADER) == 0);
            if ready && waveInStart(wave) == 0 { Ok(device) } else { Err(Problem::NoMicrophone) }
        }
    }

    /// Gives on what is there, from the buffer `at` on, and puts the buffers back. False when that failed.
    fn give(&mut self, at: &mut usize, ear: &mut Ear, more: bool) -> bool {
        for _ in 0..PIECES {
            let header = &mut self.headers[*at];
            // SAFETY: the system writes the flags from a thread of its own.
            if unsafe { std::ptr::read_volatile(&header.flags) } & DONE == 0 {
                break;
            }
            // SAFETY: a buffer that is done is ours, and has `bytes` bytes of it filled.
            let heard = unsafe { std::slice::from_raw_parts_mut(header.data, (header.bytes as usize / 2).min(PIECE)) };
            ear(Ok(samples(heard)));
            heard.zeroize();
            // SAFETY: a prepared header of this device.
            if more && unsafe { waveInAddBuffer(self.wave, header, HEADER) } != 0 {
                return false;
            }
            if !more {
                header.flags &= !DONE;
            }
            *at = (*at + 1) % PIECES;
        }
        true
    }

    fn listen(mut self, mut ear: Ear, over: &AtomicBool) {
        let mut at = 0;
        while !over.load(Ordering::SeqCst) {
            // SAFETY: our own event. The time is only there so that a lost one does not hold us up.
            unsafe { WaitForSingleObject(self.event, 200) };
            if !self.give(&mut at, &mut ear, true) {
                // It was pulled out.
                ear(Err(Problem::NoMicrophone));
                return;
            }
        }
        // SAFETY: our own device. After this the buffer that was being filled counts as done.
        unsafe { waveInStop(self.wave) };
        self.give(&mut at, &mut ear, false);
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: all of these are ours. The reset gives the buffers back, so that nothing writes into them later.
        unsafe {
            waveInReset(self.wave);
            for header in &mut self.headers {
                waveInUnprepareHeader(self.wave, header, HEADER);
            }
            waveInClose(self.wave);
            CloseHandle(self.event);
        }
    }
}

#[derive(Default)]
pub struct System(Option<(Arc<AtomicBool>, JoinHandle<()>)>);

impl Microphone for System {
    fn start(&mut self, ear: Ear) -> Result<(), Problem> {
        self.stop();
        if is_refused() {
            return Err(Problem::NotAllowed);
        }
        let device = Device::open()?;
        let over = Arc::new(AtomicBool::new(false));
        let told = over.clone();
        self.0 = Some((over, std::thread::spawn(move || device.listen(ear, &told))));
        Ok(())
    }

    fn stop(&mut self) {
        if let Some((over, thread)) = self.0.take() {
            over.store(true, Ordering::SeqCst);
            // It looks at least after the next piece. After it the ear is gone.
            let _ = thread.join();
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

    /// No test opens the microphone.
    #[test]
    fn the_shapes_are_those_of_windows() {
        assert_eq!((std::mem::size_of::<Format>(), HEADER), (18, 48));
        assert_eq!(**samples(&[0, 16384, i16::MIN]), [0.0, 0.5, -1.0]);
        let _ = is_refused();
        System::default().stop();
    }
}
