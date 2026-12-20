//! A named pipe with a name that nobody can guess, for this user alone. The calls are declared by hand, as for the
//! Credential Manager. The folder needs no check: `%LOCALAPPDATA%` is closed to others.
//!
//! One end of such a pipe cannot read and write at the same moment: the second call would wait for the first. So
//! nothing here reads before something is there, and the two ends speak in turns.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const ERROR_BROKEN_PIPE: i32 = 109;
const ERROR_PIPE_BUSY: i32 = 231;
const ERROR_NO_DATA: i32 = 232;
const ERROR_PIPE_CONNECTED: i32 = 535;
/// The other end may learn who we are, and never act as us.
const SECURITY_IDENTIFICATION: u32 = 0x1_0000;

#[allow(unsafe_code, non_snake_case)]
mod calls {
    use std::ffi::{OsString, c_void};
    use std::fs::File;
    use std::io::{Error, Result};
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
    use std::path::PathBuf;
    use std::ptr::{null, null_mut};

    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const PIPE_ACCESS_DUPLEX: u32 = 3;
    const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x8_0000;
    const PIPE_REJECT_REMOTE_CLIENTS: u32 = 8;
    const MOST_AT_ONCE: u32 = 64;
    const BUFFER: u32 = 64 << 10;
    /// Everything for the owner of the pipe, nothing for anybody else, nothing from above. Without it everybody on
    /// the computer may read from a new pipe.
    const ONLY_THE_OWNER: &str = "D:P(A;;GA;;;OW)";

    /// `SECURITY_ATTRIBUTES`.
    #[repr(C)]
    struct Rights {
        length: u32,
        descriptor: *mut c_void,
        inherited: i32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateNamedPipeW(name: *const u16, open: u32, mode: u32, instances: u32, out: u32, into: u32, time: u32, rights: *const Rights) -> RawHandle;
        fn ConnectNamedPipe(pipe: RawHandle, overlapped: *mut c_void) -> i32;
        fn PeekNamedPipe(pipe: RawHandle, buffer: *mut c_void, size: u32, read: *mut u32, there: *mut u32, left: *mut u32) -> i32;
        fn GetNamedPipeClientProcessId(pipe: RawHandle, process: *mut u32) -> i32;
        fn OpenProcess(rights: u32, inherited: i32, process: u32) -> RawHandle;
        fn GetProcessTimes(process: RawHandle, began: *mut u64, ended: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
        fn GetSystemTimePreciseAsFileTime(now: *mut u64);
        fn QueryFullProcessImageNameW(process: RawHandle, flags: u32, name: *mut u16, size: *mut u32) -> i32;
        fn LocalFree(memory: *mut c_void) -> *mut c_void;
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(text: *const u16, revision: u32, descriptor: *mut *mut c_void, size: *mut u32) -> i32;
    }

    #[link(name = "bcryptprimitives", kind = "raw-dylib")]
    unsafe extern "system" {
        fn ProcessPrng(bytes: *mut u8, length: usize) -> i32;
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    pub fn random() -> [u8; 32] {
        let mut bytes = [0; 32];
        // SAFETY: the length is that of the array. The call cannot fail (Microsoft's documentation).
        unsafe { ProcessPrng(bytes.as_mut_ptr(), bytes.len()) };
        bytes
    }

    /// One more place for a caller. The first one fails when the name is taken.
    pub fn create(name: &str, first: bool) -> Result<File> {
        let mut rights = Rights { length: size_of::<Rights>() as u32, descriptor: null_mut(), inherited: 0 };
        // SAFETY: the texts end with 0 and live through the calls; the descriptor is freed once, after its use; the
        // new handle is owned by the file alone.
        unsafe {
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(wide(ONLY_THE_OWNER).as_ptr(), 1, &mut rights.descriptor, null_mut()) == 0 {
                return Err(Error::last_os_error());
            }
            let open = PIPE_ACCESS_DUPLEX | if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 };
            let pipe = CreateNamedPipeW(wide(name).as_ptr(), open, PIPE_REJECT_REMOTE_CLIENTS, MOST_AT_ONCE, BUFFER, BUFFER, 0, &rights);
            let made = if pipe as isize == -1 { Err(Error::last_os_error()) } else { Ok(File::from_raw_handle(pipe)) };
            LocalFree(rights.descriptor);
            made
        }
    }

    /// Waits for a caller.
    pub fn connect(pipe: &File) -> Result<()> {
        // SAFETY: the handle is the file's, which lives through the call.
        if unsafe { ConnectNamedPipe(pipe.as_raw_handle(), null_mut()) } != 0 { Ok(()) } else { Err(Error::last_os_error()) }
    }

    /// The time of the system, as it writes down when a process began.
    pub fn now() -> u64 {
        let mut now = 0;
        // SAFETY: a `FILETIME` is two halves of one number, and there is a place for it.
        unsafe { GetSystemTimePreciseAsFileTime(&mut now) };
        now
    }

    /// The program that called at the other end of a pipe before `met`. The number of a process is given anew when it
    /// has ended, so the process is held while it is asked, and has to be older than the call: one that got the number
    /// later is younger.
    pub fn caller(pipe: &File, met: u64) -> Option<PathBuf> {
        let (mut number, mut name, mut size) = (0, vec![0; 32 << 10], 32 << 10);
        let mut times = [0; 4];
        let [began, ended, kernel, user] = &mut times;
        // SAFETY: the pipe lives through the calls, every place is as large as said, and the new handle is owned and
        // closed by `process` alone.
        unsafe {
            if GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut number) == 0 {
                return None;
            }
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, number);
            if process.is_null() {
                return None;
            }
            let process = OwnedHandle::from_raw_handle(process);
            if GetProcessTimes(process.as_raw_handle(), began, ended, kernel, user) == 0 || *began >= met {
                return None;
            }
            (QueryFullProcessImageNameW(process.as_raw_handle(), 0, name.as_mut_ptr(), &mut size) != 0).then(|| OsString::from_wide(&name[..size as usize]).into())
        }
    }

    /// How many bytes are there to read.
    pub fn there(pipe: &impl AsRawHandle) -> Result<u32> {
        let mut there = 0;
        // SAFETY: as above, with a place for the number; nothing is copied.
        if unsafe { PeekNamedPipe(pipe.as_raw_handle(), null::<c_void>().cast_mut(), 0, null_mut(), &mut there, null_mut()) } != 0 { Ok(there) } else { Err(Error::last_os_error()) }
    }
}

pub fn random() -> io::Result<[u8; 32]> {
    Ok(calls::random())
}

pub fn make_private(folder: &Path) -> io::Result<()> {
    std::fs::create_dir_all(folder)
}

pub fn check_private(_: &Path) -> io::Result<()> {
    Ok(())
}

/// There is always one place free, so that a caller finds the pipe.
pub struct Listener {
    name: String,
    free: Mutex<File>,
}

impl Listener {
    pub fn open(_: &Path) -> io::Result<(Listener, String)> {
        let name: String = calls::random().iter().map(|b| format!("{b:02x}")).collect();
        let name = format!(r"\\.\pipe\karya-browser-{name}");
        let free = Mutex::new(calls::create(&name, true)?);
        Ok((Listener { name: name.clone(), free }, name))
    }

    /// For one thread: it keeps the free place while it waits.
    pub fn accept(&self) -> io::Result<Stream> {
        let mut free = crate::lock(&self.free);
        loop {
            match calls::connect(&free) {
                Err(e) if e.raw_os_error() == Some(ERROR_NO_DATA) => *free = calls::create(&self.name, false)?, // came and went
                Err(e) if e.raw_os_error() != Some(ERROR_PIPE_CONNECTED) => return Err(e),
                _ => return Ok(Stream(std::mem::replace(&mut *free, calls::create(&self.name, false)?), calls::now())),
            }
        }
    }

    /// Nothing is left of a pipe.
    pub fn close(&self, _: &Path) {}
}

/// And when the other end was met, where it called.
pub struct Stream(File, u64);

impl Stream {
    /// `None` when every place is taken for the moment.
    pub fn to(at: &str) -> io::Result<Option<Stream>> {
        // The name comes from a file: nothing but a pipe of this computer is opened.
        if !at.starts_with(r"\\.\pipe\karya-browser-") {
            return Err(io::ErrorKind::InvalidData.into());
        }
        match OpenOptions::new().read(true).write(true).security_qos_flags(SECURITY_IDENTIFICATION).open(at) {
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => Ok(None),
            opened => opened.map(|f| Some(Stream(f, 0))),
        }
    }

    /// Whether the program at the other end is the installed app, by its whole path: the installer knows only this one
    /// (`desktop/windows/installer.wxs`). Our programs are not signed for Windows.
    pub fn is_app(&self) -> bool {
        let folder = if cfg!(feature = "dev") { "Karya Code DEV" } else { "Karya Code" };
        let app = std::env::var_os("LOCALAPPDATA").map(|l| Path::new(&l).join(folder).join("ks-code.exe")).filter(|p| p.is_absolute());
        let real = |p: std::path::PathBuf| std::fs::canonicalize(p).ok();
        app.and_then(real).is_some_and(|app| calls::caller(&self.0, self.1).and_then(real) == Some(app))
    }

    /// Reads what is there, 0 at the end; `TimedOut` when nothing comes.
    pub fn read_within(&mut self, into: &mut [u8], time: Duration) -> io::Result<usize> {
        let until = Instant::now() + time;
        loop {
            match calls::there(&self.0) {
                Err(e) if e.raw_os_error() == Some(ERROR_BROKEN_PIPE) => return Ok(0),
                Err(e) => return Err(e),
                Ok(0) if Instant::now() >= until => return Err(io::ErrorKind::TimedOut.into()),
                Ok(0) => std::thread::sleep(Duration::from_millis(5)),
                Ok(_) => return self.0.read(into),
            }
        }
    }
}

impl Write for Stream {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.write(bytes)
    }

    /// `File::flush` does nothing, and the system's own would wait for the other end.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program that began after the connection has only the number of the one that made it. This test is both ends:
    /// it starts itself once more as the caller.
    #[test]
    fn a_caller_that_began_after_the_connection_is_nobody() {
        const AT: &str = "KARYA_TEST_PIPE";
        if let Some(at) = std::env::var_os(AT) {
            let mut to = Stream::to(&at.into_string().unwrap()).unwrap().unwrap();
            let _ = to.read_within(&mut [0], Duration::from_secs(20));
            return;
        }
        let (listener, at) = Listener::open(Path::new("")).unwrap();
        let before = calls::now();
        let here = std::env::current_exe().unwrap();
        let name = std::thread::current().name().unwrap().to_owned();
        let mut child = std::process::Command::new(&here).args(["--exact", &name]).env(AT, &at).stdout(std::process::Stdio::null()).spawn().unwrap();
        let met = listener.accept().unwrap();
        assert_eq!(calls::caller(&met.0, before), None);
        assert_eq!(calls::caller(&met.0, met.1).map(|p| std::fs::canonicalize(p).unwrap()), Some(std::fs::canonicalize(&here).unwrap()));
        assert!(!met.is_app());
        // One that has ended, though its number is still held here, is nobody either.
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(calls::caller(&met.0, met.1), None);
    }
}
