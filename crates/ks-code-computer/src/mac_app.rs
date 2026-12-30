//! On macOS a permission belongs to the app that a program was started by. So that Karya Code and everything else
//! that it starts never gets this one, `karya-computer` is an app of its own, `Karya Computer.app`, which the system
//! starts. The same program has three ways:
//!
//! - **inside the app, as Karya Code starts it:** it has no permission and needs none. It lets the system start the app
//!   and passes lines between the two.
//! - **as the app** (`--session <socket>`): it does the work, and asks the person first, since any program could have
//!   started it.
//! - **outside of an app**, as in tests: it can only look, if at all.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::journal::Journal;
use crate::mac::{Mac, elevated, trusted, trusted_with};
use crate::mac_door::meet;
use crate::mac_panel;
use crate::policy::{Policy, parted};
use crate::server::{Server, Stop};

const SESSION: &str = "--session";
/// Asks only whether the system permits it, and for which of the apps that follow. For the page in Settings.
const PERMISSION: &str = "--permission";
/// Passed on when the input ended as it should. Without it the one who started this is gone, and everything stops.
const END: &[u8] = b"{\"end\":true}\n";
const START: Duration = Duration::from_secs(15);

pub fn run(args: Vec<String>) -> Result<(), String> {
    if elevated() {
        return Err("it does not run as administrator".into());
    }
    if args.first().is_some_and(|a| a == SESSION) {
        let place = args.get(1).ok_or("--session needs a place")?;
        return session(UnixStream::connect(place).map_err(|e| e.to_string())?, &args[2..]);
    }
    let only_asks = args.first().is_some_and(|a| a == PERMISSION);
    // What is wrong with the arguments is said here, where somebody reads it.
    let policy = Policy::of(args.iter().skip(usize::from(only_asks)).cloned())?;
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    if let Some(app) = app_around(&me) {
        return pass_on(&app, &args).map_err(|e| format!("Karya Computer did not start: {e}"));
    }
    if only_asks {
        return writeln!(io::stdout(), "{}", permission(&args)).map_err(|e| e.to_string());
    }
    let desktop = Mac::new(None).ok_or("the system gave no accessibility")?;
    let journal = Journal::of(&policy)?;
    Server::new(desktop, policy, journal, Stop::default()).serve(io::stdin().lock(), io::stdout().lock()).map_err(|e| e.to_string())
}

/// An app with `null` is of a system where the permission is for all. `false` may also mean that the system asks first.
fn permission(args: &[String]) -> String {
    // As it was given: to the system a capital letter is another letter.
    let ids = args.windows(2).filter(|w| w[0] == "--target-app").map(|w| &w[1]);
    let apps: serde_json::Map<_, _> = ids.map(|id| (id.clone(), json!(trusted_with(parted(id).0)))).collect();
    json!({ "permission": trusted(), "apps": apps }).to_string()
}

fn app_around(program: &Path) -> Option<PathBuf> {
    let app = program.parent().filter(|p| p.ends_with("Contents/MacOS"))?.parent()?.parent()?;
    app.extension().is_some_and(|e| e == "app").then(|| app.to_owned())
}

// ---- As Karya Code starts it ----

/// A folder that only this user can open, gone when dropped.
struct Meeting(PathBuf);

impl Meeting {
    fn new() -> io::Result<Meeting> {
        let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| t.subsec_nanos());
        let folder = std::env::temp_dir().join(format!("karya-{}-{time}", std::process::id()));
        // One that is there already, also a link, is an error.
        std::fs::DirBuilder::new().mode(0o700).create(&folder)?;
        Ok(Meeting(folder))
    }

    fn place(&self) -> PathBuf {
        self.0.join("s")
    }
}

impl Drop for Meeting {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.place());
        let _ = std::fs::remove_dir(&self.0);
    }
}

fn pass_on(app: &Path, args: &[String]) -> io::Result<()> {
    let meeting = Meeting::new()?;
    let listener = UnixListener::bind(meeting.place())?;
    // In the background, and a new one for each answer.
    let started = Command::new("/usr/bin/open").args(["-g", "-n"]).arg(app).arg("--args").arg(SESSION).arg(meeting.place()).args(args).status()?;
    if !started.success() {
        return Err(io::Error::other("the system refused"));
    }
    let other = accept(&listener, START)?;
    drop(meeting);
    if meet(&other).is_err() {
        return Err(io::Error::other("another program answered"));
    }
    between(other, io::stdin(), io::stdout())
}

fn accept(listener: &UnixListener, time: Duration) -> io::Result<UnixStream> {
    listener.set_nonblocking(true)?;
    let until = Instant::now() + time;
    loop {
        match listener.accept() {
            Ok((other, _)) => {
                other.set_nonblocking(false)?;
                return Ok(other);
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < until => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => return Err(e),
        }
    }
}

/// Passes on both ways until the app ends.
fn between(app: UnixStream, mut input: impl Read + Send + 'static, mut output: impl Write) -> io::Result<()> {
    let mut to = app.try_clone()?;
    std::thread::spawn(move || {
        if io::copy(&mut input, &mut to).is_ok() {
            let _ = to.write_all(END);
        }
        let _ = to.shutdown(std::net::Shutdown::Write);
    });
    let (mut from, mut room) = (app, [0; 16_384]);
    loop {
        let long = from.read(&mut room)?;
        if long == 0 {
            return Ok(());
        }
        output.write_all(&room[..long])?;
        output.flush()?;
    }
}

// ---- As the app ----

fn session(mut other: UnixStream, args: &[String]) -> Result<(), String> {
    if meet(&other).is_err() {
        return Err("it was not started by its own program".into());
    }
    if args.first().is_some_and(|a| a == PERMISSION) {
        return writeln!(other, "{}", permission(args)).map_err(|e| e.to_string());
    }
    let policy = Policy::of(args.iter().cloned())?;
    let (journal, stop) = (policy.log.clone(), Stop::default());
    let input = watched(other.try_clone().map_err(|e| e.to_string())?, stop.clone()).map_err(|e| e.to_string())?;
    let (language, stopping) = (policy.language, stop.clone());
    mac_panel::run(stop, language, move |panel| {
        // The log is opened here: it may hold anything that has a `Write`.
        let journal = journal.as_deref().map_or(Ok(Journal::none()), Journal::open);
        let done = match (Mac::new(Some(panel)), journal) {
            (Some(mac), Ok(journal)) => Server::new(mac, policy, journal, stopping).serve(input, other).is_ok(),
            _ => false,
        };
        std::process::exit(i32::from(!done));
    })
}

/// The lines that come, read on a thread of their own, so that it is seen at once when the other side is gone, also
/// in the middle of a long text that is being typed.
fn watched(other: UnixStream, stop: Stop) -> io::Result<BufReader<io::PipeReader>> {
    let (out, mut to) = io::pipe()?;
    std::thread::spawn(move || {
        let mut lines = BufReader::new(other);
        let mut line = Vec::new();
        loop {
            line.clear();
            // A line that never ends is cut, and the server refuses it.
            match lines.by_ref().take(2 << 20).read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => return stop.now(),
                Ok(_) if line == END => return,
                Ok(_) => {
                    if to.write_all(&line).is_err() {
                        return;
                    }
                }
            }
        }
    });
    Ok(BufReader::new(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The name of the folder is this process and the time, and the clock of macOS only counts microseconds. The app makes
    /// one for each process; two tests at the same moment would get the same one. So only one test has one at a time.
    static ONE_MEETING: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn it_knows_when_it_is_in_its_app() {
        let app = app_around(Path::new("/a/Karya Computer.app/Contents/MacOS/karya-computer"));
        assert_eq!(app.as_deref(), Some(Path::new("/a/Karya Computer.app")));
        assert!(app_around(Path::new("/a/target/release/karya-computer")).is_none());
    }

    #[test]
    fn lines_go_both_ways_and_the_end_is_not_a_stop() {
        let _one = ONE_MEETING.lock().unwrap_or_else(|e| e.into_inner());
        let meeting = Meeting::new().unwrap();
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&meeting.0).unwrap().permissions()) & 0o777, 0o700);
        let listener = UnixListener::bind(meeting.place()).unwrap();
        let app = UnixStream::connect(meeting.place()).unwrap();
        let other = accept(&listener, START).unwrap();
        let folder = meeting.0.clone();
        drop(meeting);
        assert!(!folder.exists());
        let stop = Stop::default();
        let mut input = watched(app.try_clone().unwrap(), stop.clone()).unwrap();
        let work = std::thread::spawn(move || {
            let (mut app, mut said) = (app, String::new());
            input.read_to_string(&mut said).unwrap();
            app.write_all(format!("heard {said}").as_bytes()).unwrap();
        });
        let mut out = Vec::new();
        between(other, &b"one\ntwo\n"[..], &mut out).unwrap();
        work.join().unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "heard one\ntwo\n");
        assert!(!stop.is_set());
    }

    #[test]
    fn when_the_other_side_is_gone_everything_stops() {
        let (app, mut other) = UnixStream::pair().unwrap();
        let stop = Stop::default();
        let mut input = watched(app, stop.clone()).unwrap();
        other.write_all(b"one\n").unwrap();
        drop(other);
        let mut said = String::new();
        input.read_to_string(&mut said).unwrap();
        assert!(said == "one\n" && stop.is_set());
    }

    #[test]
    fn nobody_who_comes_is_not_waited_for_for_ever() {
        let _one = ONE_MEETING.lock().unwrap_or_else(|e| e.into_inner());
        let meeting = Meeting::new().unwrap();
        let listener = UnixListener::bind(meeting.place()).unwrap();
        assert!(accept(&listener, Duration::from_millis(30)).is_err());
    }
}
