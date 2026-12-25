//! A provider's own program on this computer: found by its full path, started without a shell, spoken to
//! through its standard input, and ended with everything it started.

use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};

/// The longest line that is read: more is no answer but a fault.
const LONGEST_LINE: u64 = 32 << 20;
/// How long a program may take to end what it started, before it is killed. Codex needs 0.06 seconds.
#[cfg(unix)]
const LEAVE: std::time::Duration = std::time::Duration::from_millis(500);
/// How much of what the program says about a fault is kept.
const COMPLAINT: usize = 2000;
/// How long to wait for stderr to reach EOF after ending the program.
const COMPLAINT_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// The program's full path: in the folders of `PATH`, then where its installer puts it. An app that was not
/// started from a terminal gets a short `PATH`.
pub(crate) fn find(name: &str, folders_at_home: &[&str]) -> Option<PathBuf> {
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let path = std::env::var_os("PATH").unwrap_or_default();
    let home = std::env::home_dir();
    let at_home = folders_at_home.iter().filter_map(|f| Some(home.as_ref()?.join(f)));
    let usual: &[&str] = if cfg!(windows) { &[] } else { &["/opt/homebrew/bin", "/usr/local/bin"] };
    // A relative folder in PATH depends on where the app happens to stand: never used.
    let all = std::env::split_paths(&path).chain(at_home).chain(usual.iter().map(PathBuf::from)).filter(|f| f.is_absolute());
    all.map(|folder| folder.join(&file)).find(|p| is_program(p))
}

fn is_program(path: &Path) -> bool {
    let Ok(about) = std::fs::metadata(path) else { return false };
    #[cfg(unix)]
    let may_run = std::os::unix::fs::PermissionsExt::mode(&about.permissions()) & 0o111 != 0;
    #[cfg(not(unix))]
    let may_run = true;
    about.is_file() && may_run
}

static SHARED: AtomicBool = AtomicBool::new(false);

/// For the command in a terminal: the programs it starts belong to the terminal as it does, so that Ctrl+C
/// ends them together.
pub fn share_terminal() {
    SHARED.store(true, Ordering::Relaxed);
}

/// The place of the running program. An answer that needs several programs, one after the other, uses one place.
pub(super) type Shared = Arc<Mutex<Slot>>;

#[derive(Default)]
pub(super) struct Slot {
    child: Option<Child>,
    /// The answer was stopped: nothing starts here any more.
    stopped: bool,
}

pub(super) fn is_stopped(place: &Shared) -> bool {
    place.lock().unwrap_or_else(PoisonError::into_inner).stopped
}

/// Ends the program and everything it started, at the latest when it is dropped. Nothing happens when the
/// program has ended by itself.
pub struct Stopper(Shared);

impl Stopper {
    pub fn stop(&self) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).stopped = true;
        end(&self.0);
    }
}

impl Drop for Stopper {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(super) fn stopper_of(place: &Shared) -> Stopper {
    Stopper(place.clone())
}

/// Ends the program that runs there, and not the answer: another one may start in its place.
pub(super) fn end(shared: &Shared) {
    // Whoever takes the child out ends it, so this happens once, and before its number can belong to another.
    let Some(mut child) = shared.lock().unwrap_or_else(PoisonError::into_inner).child.take() else { return };
    if matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }
    let id = child.id();
    // Asked first: the commands that Codex runs are in groups of their own, and only it knows them.
    #[cfg(unix)]
    {
        let asked = std::time::Instant::now();
        let told = group(id, "-TERM").status().is_ok_and(|s| s.success());
        while told && asked.elapsed() < LEAVE && matches!(child.try_wait(), Ok(None)) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    let mut whole = if cfg!(windows) {
        let system = std::env::var_os("SystemRoot").unwrap_or_else(|| OsString::from(r"C:\Windows"));
        let mut kill = Command::new(Path::new(&system).join(r"System32\taskkill.exe"));
        kill.args(["/T", "/F", "/PID", &id.to_string()]);
        kill
    } else {
        group(id, "-KILL")
    };
    no_window(&mut whole);
    let _ = whole.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    let _ = child.kill();
    let _ = child.wait();
}

/// A signal to the program's own group, see `start`.
fn group(id: u32, signal: &str) -> Command {
    let mut kill = Command::new("/bin/kill");
    kill.args([signal, "--", &format!("-{id}")]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    kill
}

/// Windows opens a console window for a console program that a windowed app starts.
pub(crate) fn no_window(command: &mut Command) {
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(command, 0x0800_0000);
    #[cfg(not(windows))]
    let _ = command;
}

struct Complaint {
    kept: Arc<Mutex<Vec<u8>>>,
    done: Option<Receiver<()>>,
}

/// A program that is answering, line by line.
pub(super) struct Running {
    child: Shared,
    lines: BufReader<ChildStdout>,
    complaint: Option<Complaint>,
    /// More for its input, as long as that is open.
    more: Option<Sender<String>>,
}

impl Running {
    /// Starts it and gives it `input`. That is all it gets, unless it is `open` for more.
    pub fn start(command: &mut Command, input: String, open: bool) -> io::Result<Running> {
        Running::start_in(&Shared::default(), command, input, open)
    }

    /// As [`start`](Running::start), in a place whose last program has ended.
    pub fn start_in(place: &Shared, command: &mut Command, input: String, open: bool) -> io::Result<Running> {
        if !SHARED.load(Ordering::Relaxed) {
            #[cfg(unix)]
            std::os::unix::process::CommandExt::process_group(command, 0);
            no_window(command);
        }
        let running = place.clone();
        let (stdin, stdout, stderr) = {
            // Held while it starts: a stop comes before that, and nothing starts, or after, and ends it.
            let mut slot = place.lock().unwrap_or_else(PoisonError::into_inner);
            if slot.stopped {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
            let pipes = (child.stdin.take(), child.stdout.take(), child.stderr.take());
            slot.child = Some(child);
            pipes
        };
        let missing = || io::Error::other("the program has no pipes");
        let (mut stdin, stdout, stderr) = (stdin.ok_or_else(missing)?, stdout.ok_or_else(missing)?, stderr.ok_or_else(missing)?);
        // Beside the reading: a program that writes before it has read everything would wait for us, and we for it.
        let (more, coming): (Sender<String>, Receiver<String>) = channel();
        std::thread::spawn(move || {
            for text in std::iter::once(input).chain(coming) {
                if stdin.write_all(text.as_bytes()).and_then(|()| stdin.flush()).is_err() {
                    break;
                }
            }
        });
        let kept = Arc::new(Mutex::new(Vec::new()));
        let (done_tx, done_rx) = sync_channel(1);
        let kept_reader = kept.clone();
        std::thread::spawn(move || last_of(stderr, &kept_reader, done_tx));
        Ok(Running {
            child: running,
            lines: BufReader::new(stdout),
            complaint: Some(Complaint { kept, done: Some(done_rx) }),
            more: open.then_some(more),
        })
    }

    /// A way to its input for another thread. None once that is closed.
    pub fn input(&self) -> Option<Sender<String>> {
        self.more.clone()
    }

    /// Ends its input, when no other thread holds it either.
    pub fn close_input(&mut self) {
        self.more = None;
    }

    pub fn stopper(&self) -> Stopper {
        stopper_of(&self.child)
    }

    /// The next line without its end; none when the program says no more.
    pub fn line(&mut self) -> io::Result<Option<String>> {
        let mut line = Vec::new();
        let length = (&mut self.lines).take(LONGEST_LINE).read_until(b'\n', &mut line)?;
        if length as u64 == LONGEST_LINE {
            return Err(io::Error::other("a line is too long"));
        }
        if length == 0 {
            return Ok(None);
        }
        Ok(Some(String::from_utf8_lossy(&line).trim_end().to_owned()))
    }

    /// The end of what it said about a fault. Ends the program.
    pub fn complaint(&mut self) -> String {
        end(&self.child);
        let Some(mut complaint) = self.complaint.take() else {
            return String::new();
        };
        if let Some(done) = complaint.done.take() {
            let _ = done.recv_timeout(COMPLAINT_WAIT);
        }
        let kept = complaint.kept.lock().unwrap_or_else(PoisonError::into_inner);
        let start = kept.len().saturating_sub(COMPLAINT);
        String::from_utf8_lossy(&kept[start..]).trim().to_owned()
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        end(&self.child);
    }
}

/// Reads everything, so that the program never waits, and keeps the end.
fn last_of(mut from: impl Read, kept: &Mutex<Vec<u8>>, done: SyncSender<()>) {
    let mut piece = [0; 4096];
    while let Ok(n @ 1..) = from.read(&mut piece) {
        let mut buf = kept.lock().unwrap_or_else(PoisonError::into_inner);
        buf.extend_from_slice(&piece[..n]);
        if buf.len() > 4 * COMPLAINT {
            let drain = buf.len() - COMPLAINT;
            buf.drain(..drain);
        }
    }
    let _ = done.try_send(());
}
