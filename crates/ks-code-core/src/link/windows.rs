//! A named pipe with a name that nobody can guess, for this user alone. The calls are declared by hand, as for the
//! Credential Manager. The folder needs no check: `%LOCALAPPDATA%` is closed to others.
//!
//! One end of such a pipe cannot read and write at the same moment: the second call would wait for the first. So
//! nothing here reads before something is there, and the two ends speak in turns.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

const ERROR_BROKEN_PIPE: i32 = 109;
const ERROR_PIPE_BUSY: i32 = 231;
const ERROR_NO_DATA: i32 = 232;
const ERROR_PIPE_CONNECTED: i32 = 535;
/// The other end may learn who we are, and never act as us.
const SECURITY_IDENTIFICATION: u32 = 0x1_0000;
const DEFAULT_PIPE_PREFIX: &str = r"\\.\pipe\karya-browser-";

#[allow(unsafe_code, non_snake_case)]
mod calls {
    use std::ffi::{OsString, c_void};
    use std::fs::File;
    use std::io::{Error, Result};
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
    use std::path::{Path, PathBuf};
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

    /// `BY_HANDLE_FILE_INFORMATION` (`[u32; 2]` for `FILETIME` keeps 4-byte alignment matching Win32).
    #[allow(dead_code)]
    #[repr(C)]
    struct ByHandleFileInformation {
        file_attributes: u32,
        creation_time: [u32; 2],
        last_access_time: [u32; 2],
        last_write_time: [u32; 2],
        volume_serial_number: u32,
        file_size_high: u32,
        file_size_low: u32,
        number_of_links: u32,
        file_index_high: u32,
        file_index_low: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateNamedPipeW(name: *const u16, open: u32, mode: u32, instances: u32, out: u32, into: u32, time: u32, rights: *const Rights) -> RawHandle;
        fn ConnectNamedPipe(pipe: RawHandle, overlapped: *mut c_void) -> i32;
        fn PeekNamedPipe(pipe: RawHandle, buffer: *mut c_void, size: u32, read: *mut u32, there: *mut u32, left: *mut u32) -> i32;
        fn GetNamedPipeClientProcessId(pipe: RawHandle, process: *mut u32) -> i32;
        fn GetNamedPipeServerProcessId(pipe: RawHandle, process: *mut u32) -> i32;
        fn OpenProcess(rights: u32, inherited: i32, process: u32) -> RawHandle;
        fn GetProcessTimes(process: RawHandle, began: *mut u64, ended: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
        fn GetSystemTimePreciseAsFileTime(now: *mut u64);
        fn QueryFullProcessImageNameW(process: RawHandle, flags: u32, name: *mut u16, size: *mut u32) -> i32;
        #[allow(dead_code)]
        fn GetFileInformationByHandle(file: RawHandle, info: *mut ByHandleFileInformation) -> i32;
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

    /// The program that opened the other end of a pipe before `met`: the caller, or with `made` who made the pipe. The
    /// system keeps that from the beginning: an end that was handed on still counts as the first one's. The number of a process is given anew when it
    /// has ended, so the process is held while it is asked, and has to be older than the call: one that got the number
    /// later is younger.
    pub fn other_end(pipe: &File, met: u64, made: bool) -> Option<PathBuf> {
        let (mut number, mut name, mut size) = (0, vec![0; 32 << 10], 32 << 10);
        let mut times = [0; 4];
        let [began, ended, kernel, user] = &mut times;
        // SAFETY: the pipe lives through the calls, every place is as large as said, and the new handle is owned and
        // closed by `process` alone.
        unsafe {
            let found = if made { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut number) } else { GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut number) };
            if found == 0 {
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
        if unsafe { PeekNamedPipe(pipe.as_raw_handle(), null::<c_void>().cast_mut(), 0, null_mut(), &mut there, null_mut()) } != 0 {
            Ok(there)
        } else {
            Err(Error::last_os_error())
        }
    }

    /// Identifies a file on disk by `(volume serial number, 64-bit file index)`.
    #[allow(dead_code)]
    pub fn file_id(path: &Path) -> Option<(u64, u64)> {
        let file = File::open(path).ok()?;
        let mut info = ByHandleFileInformation {
            file_attributes: 0,
            creation_time: [0; 2],
            last_access_time: [0; 2],
            last_write_time: [0; 2],
            volume_serial_number: 0,
            file_size_high: 0,
            file_size_low: 0,
            number_of_links: 0,
            file_index_high: 0,
            file_index_low: 0,
        };
        // SAFETY: `file` is a valid open handle living through the call and `info` is properly aligned and sized.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return None;
        }
        let index = (u64::from(info.file_index_high) << 32) | u64::from(info.file_index_low);
        Some((u64::from(info.volume_serial_number), index))
    }
}

/// Identifies a file on disk by `(volume serial number, 64-bit file index)`.
#[allow(dead_code)]
pub fn file_id(path: &Path) -> Option<(u64, u64)> {
    calls::file_id(path)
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
        Self::open_pipe(&format!("{DEFAULT_PIPE_PREFIX}{name}"))
    }

    /// Opens a user-only named pipe at an explicit pipe name (must start with `\\.\pipe\`).
    pub fn open_pipe(pipe_name: &str) -> io::Result<(Listener, String)> {
        let free = Mutex::new(calls::create(pipe_name, true)?);
        Ok((Listener { name: pipe_name.to_owned(), free }, pipe_name.to_owned()))
    }

    /// For one thread: it keeps the free place while it waits.
    pub fn accept(&self) -> io::Result<Stream> {
        let mut free = self.free.lock().unwrap_or_else(PoisonError::into_inner);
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

/// And when the other end was met.
pub struct Stream(File, u64);

impl Stream {
    /// `None` when every place is taken for the moment.
    pub fn to(at: &str) -> io::Result<Option<Stream>> {
        Self::to_with_prefix(at, DEFAULT_PIPE_PREFIX)
    }

    /// Connects to a local named pipe whose name starts with `prefix`.
    pub fn to_with_prefix(at: &str, prefix: &str) -> io::Result<Option<Stream>> {
        // The name comes from a file or hash: nothing but a pipe of this computer is opened.
        if !at.starts_with(prefix) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        match OpenOptions::new().read(true).write(true).security_qos_flags(SECURITY_IDENTIFICATION).open(at) {
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => Ok(None),
            opened => opened.map(|f| Some(Stream(f, calls::now()))),
        }
    }

    /// Clones the underlying pipe handle.
    pub fn try_clone(&self) -> io::Result<Stream> {
        Ok(Stream(self.0.try_clone()?, self.1))
    }

    /// Whether the program at the other end is the installed app, by its whole path: the installer knows only this one
    /// (`desktop/windows/installer.wxs`). Our programs are not signed for Windows.
    fn is_app(&self, dev: bool) -> bool {
        let folder = if dev { "Karya Code DEV" } else { "Karya Code" };
        std::env::var_os("LOCALAPPDATA").is_some_and(|l| self.is(&Path::new(&l).join(folder).join("ks-code.exe"), false))
    }

    fn is(&self, program: &Path, made: bool) -> bool {
        let real = |p: &Path| std::fs::canonicalize(p).ok();
        program.is_absolute() && real(program).is_some_and(|p| calls::other_end(&self.0, self.1, made).and_then(|o| real(&o)) == Some(p))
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

/// How the app and the helper prove to each other who they are: here the pipe itself tells it.
pub struct Door;

impl Door {
    pub fn open() -> io::Result<Door> {
        Ok(Door)
    }

    pub fn name(&self) -> &str {
        ""
    }

    /// The app's side: gives `line` to the helper, when it is the installed one. `folder`: `browser` in the app's data.
    pub fn tell_app(&self, host: &mut Stream, folder: &Path, line: &[u8]) -> io::Result<()> {
        if !folder.parent().is_some_and(|data| host.is(&data.join("extensions/karya-browser/karya-browser.exe"), true)) {
            return Err(io::Error::other("not_the_helper"));
        }
        host.write_all(&[line, b"\n"].concat())
    }

    /// The helper's side: what the installed app has to say, and nobody else.
    pub fn told_by_app(app: &mut Stream, dev: bool, max_len: usize, timeout: Duration) -> Option<Vec<u8>> {
        let ours = app.is_app(dev);
        // Read in any case: what is left in the pipe would end the line before the other one has our answer.
        let line = super::read_line(app, max_len, timeout).ok();
        line.filter(|_| ours)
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
    use std::os::windows::io::AsHandle;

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
        assert_eq!(calls::other_end(&met.0, before, false), None);
        assert_eq!(calls::other_end(&met.0, met.1, false).map(|p| std::fs::canonicalize(p).unwrap()), Some(std::fs::canonicalize(&here).unwrap()));
        assert!(!met.is_app(false));
        // Who made the pipe is this program.
        let mut back = Stream::to(&at).unwrap().unwrap();
        let _second = listener.accept().unwrap();
        assert_eq!(calls::other_end(&back.0, back.1, true).map(|p| std::fs::canonicalize(p).unwrap()), Some(std::fs::canonicalize(&here).unwrap()));
        assert!(back.read_within(&mut [0], Duration::ZERO).is_err());
        // One that has ended, though its number is still held here, is nobody either.
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(calls::other_end(&met.0, met.1, false), None);
    }

    /// The system keeps who opened the pipe: an end that the genuine app inherits, also as its only user, does not
    /// count as the app's. The genuine app is a copy of this test in another file.
    #[test]
    fn an_end_that_was_handed_on_stays_that_of_who_opened_it() {
        const AT: &str = "KARYA_TEST_HANDED";
        const APP: &str = "KARYA_TEST_APP_FILE";
        let name = std::thread::current().name().unwrap().to_owned();
        if let Some(at) = std::env::var_os(AT) {
            if at == "app" {
                // The end it was given is its input: one byte says that it runs and has it, then it stays until the other end goes.
                let mut end = File::from(std::io::stdin().as_handle().try_clone_to_owned().unwrap());
                end.write_all(b"!").unwrap();
                let _ = end.read(&mut [0]);
                return;
            }
            let to = Stream::to(&at.into_string().unwrap()).unwrap().unwrap();
            let mut app = std::process::Command::new(std::env::var_os(APP).unwrap());
            let mut app = app.args(["--exact", &name]).env(AT, "app").stdin(std::process::Stdio::from(to.0)).stdout(std::process::Stdio::null()).spawn().unwrap();
            app.wait().unwrap();
            return;
        }
        let here = std::env::current_exe().unwrap();
        let app = std::env::temp_dir().join(format!("kb-app-{}.exe", std::process::id()));
        std::fs::copy(&here, &app).unwrap();
        let (listener, at) = Listener::open(Path::new("")).unwrap();
        let mut child = std::process::Command::new(&here).args(["--exact", &name]).env(AT, &at).env(APP, &app).stdout(std::process::Stdio::null()).spawn().unwrap();
        let mut met = listener.accept().unwrap();
        // A new program file can take seconds to start: Windows looks through it first.
        assert_eq!(met.read_within(&mut [0], Duration::from_secs(60)).unwrap(), 1, "the app runs, and has the end");
        assert!(!met.is(&app, false) && met.is(&here, false));
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!met.is(&app, false) && !met.is(&here, false), "now the app alone has it");
        assert!(calls::there(&met.0).is_ok(), "and it is open");
        drop(met); // the app ends, and its file is free
        let until = Instant::now() + Duration::from_secs(20);
        while let Err(e) = std::fs::remove_file(&app) {
            assert!(Instant::now() < until, "{e}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}
