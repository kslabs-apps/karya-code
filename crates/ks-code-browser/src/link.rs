//! How the two parts of the program find and believe each other (`specs/karya-browser.md`, "The parts"). The host
//! listens where only this user gets in, and writes the place and a key into a file that only this user reads. A
//! caller sends one line with the key and one call, and gets one line back. Every key is good for one call.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::APP_ID;
#[cfg(unix)]
use crate::HOST_NAME;
use crate::message::Call;

#[cfg(unix)]
#[path = "../../ks-code-core/src/link/unix.rs"]
mod system;
#[cfg(windows)]
#[path = "../../ks-code-core/src/link/windows.rs"]
mod system;

pub use system::{Listener, Stream};
use system::Door;

const FILE: &str = "host.json";
/// The longest call: a text of 20,000 bytes may take six times that as JSON.
const LONGEST_CALL: usize = 256 << 10;
/// The longest answer: no more than came from Chrome.
const LONGEST_ANSWER: usize = crate::frame::MOST_FROM_CHROME + 1024;
const TO_SAY_IT: Duration = Duration::from_secs(5);
/// Longer than the host waits for the extension.
const TO_ANSWER: Duration = Duration::from_secs(100);
/// Others may take the key that was just read. Each time somebody is served, so this is enough for many at once.
const TRIES: u32 = 40;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Done(Value),
    /// A word of [`crate::policy::No`], of the extension, or of this program.
    Refused(String),
}

/// The folder of the browser helper in the app's data folder. It is not made here.
pub fn folder() -> io::Result<PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("HOME").map(|h| Path::new(&h).join("Library/Application Support"))
    };
    Ok(base
        .filter(|b| b.is_absolute())
        .ok_or_else(|| io::Error::other("no home folder"))?
        .join(APP_ID)
        .join("browser"))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Place {
    at: String,
    key: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Asked {
    key: String,
    /// The answer of a model that it is for.
    answer: String,
    wish: Wish,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Wish {
    /// To do it. The host does what was approved.
    Call(Call),
    /// The person said yes to something. The app says what as soon as both know who the other is, at this door.
    Approve(String),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Approval {
    answer: String,
    call: Call,
}

/// The host's end. While it is there nobody else of this user can be host.
pub struct Home {
    folder: PathBuf,
    listener: Listener,
    at: String,
    key: std::sync::Mutex<String>,
    _lock: File,
}

impl Home {
    /// `None` when another host is there.
    pub fn open(folder: &Path) -> io::Result<Option<Home>> {
        system::make_private(folder)?;
        let lock = OpenOptions::new().create(true).truncate(false).write(true).open(folder.join("lock"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(e)) => return Err(e),
        }
        // Whoever holds the lock may take away what a host left that was killed.
        let (listener, at) = Listener::open(folder)?;
        let home = Home { folder: folder.into(), listener, at, key: Default::default(), _lock: lock };
        home.renew(&mut crate::lock(&home.key))?;
        Ok(Some(home))
    }

    /// The next caller, whoever it is. Waits.
    pub fn accept(&self) -> io::Result<Stream> {
        self.listener.accept()
    }

    /// What a caller asks, when its key is the one of now. That key is spent before anything else happens.
    pub fn hear(&self, caller: &mut Stream) -> Option<(String, Wish)> {
        let line = read_line(caller, LONGEST_CALL, TO_SAY_IT).ok()?;
        let asked: Asked = serde_json::from_slice(&line).ok()?;
        let good = {
            let mut key = crate::lock(&self.key);
            same(&key, &asked.key) && self.renew(&mut key).is_ok()
        };
        if !good {
            let _ = answer(caller, &Answer::Refused("key".into()));
        }
        good.then_some((asked.answer, asked.wish))
    }

    /// Whole or not at all: a caller never reads half of it, and when it cannot be written the old key stays.
    fn renew(&self, key: &mut String) -> io::Result<()> {
        let new: String = system::random()?.iter().map(|b| format!("{b:02x}")).collect();
        let (file, beside) = (self.folder.join(FILE), self.folder.join("host.new"));
        let mut options = OpenOptions::new();
        options.create(true).truncate(true).write(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(&beside)?.write_all(&serde_json::to_vec(&Place { at: self.at.clone(), key: new.clone() })?)?;
        std::fs::rename(beside, file)?;
        *key = new;
        Ok(())
    }

    /// Takes the place away. The program ends right after.
    pub fn leave(&self) {
        // With the lock on the key, so that no caller gets a new one written afterwards.
        crate::lock(&self.key).clear();
        let _ = std::fs::remove_file(self.folder.join(FILE));
        self.listener.close(&self.folder);
    }
}

/// In the same time wherever they differ.
fn same(one: &str, other: &str) -> bool {
    one.len() == other.len() && !one.is_empty() && one.bytes().zip(other.bytes()).fold(0, |d, (a, b)| d | (a ^ b)) == 0
}

pub fn answer(caller: &mut Stream, answer: &Answer) -> io::Result<()> {
    let mut line = serde_json::to_vec(answer)?;
    line.push(b'\n');
    caller.write_all(&line)?;
    caller.flush()?;
    // Windows may throw away what was not read when this end is closed first.
    let until = Instant::now() + TO_SAY_IT;
    while Instant::now() < until && !left(caller) {}
    Ok(())
}

/// Tells the app that it was understood. The line stays open.
pub fn noted(app: &mut Stream) -> io::Result<()> {
    app.write_all(b"{\"done\":null}\n")?;
    app.flush()
}

/// Whether the caller is gone, looked at for a moment. It has nothing more to say, so a word also ends it.
pub fn left(caller: &mut Stream) -> bool {
    left_in(caller, Duration::from_millis(100))
}

pub fn left_in(caller: &mut Stream, time: Duration) -> bool {
    !matches!(caller.read_within(&mut [0], time), Err(e) if e.kind() == io::ErrorKind::TimedOut)
}

/// One call to the host. An error means that there is none; nothing was done then.
pub fn ask(folder: &Path, answer: &str, call: &Call) -> io::Result<Answer> {
    say(folder, answer, &Wish::Call(call.clone()), TO_ANSWER).map(|(said, _)| said)
}

/// Tells the host that the person said yes to this call, in the app alone. Whoever took the host's place learns
/// nothing of it. It holds as long as what comes back is held, and for [`crate::approvals::FOR`] at most.
pub fn approve(folder: &Path, answer: &str, call: &Call) -> io::Result<Held> {
    let door = Door::open()?;
    let (said, host) = say(folder, "", &Wish::Approve(door.name().into()), TO_SAY_IT)?;
    let (Answer::Done(_), Some(mut host)) = (said, host) else { return Err(io::ErrorKind::ConnectionAborted.into()) };
    let line = serde_json::to_vec(&Approval { answer: answer.into(), call: call.clone() })?;
    #[cfg(unix)]
    door.tell_named(&line, HOST_NAME, cfg!(feature = "dev"), LONGEST_CALL, TO_SAY_IT.as_millis() as u32)?;
    #[cfg(windows)]
    door.tell_app(&mut host, folder, &line)?;
    match serde_json::from_slice(&read_line(&mut host, LONGEST_ANSWER, TO_SAY_IT)?)? {
        Answer::Done(_) => Ok(Held(host)),
        Answer::Refused(why) => Err(io::Error::other(why)),
    }
}

/// The host's side of it: the answer and the call that the installed app said at `door`.
pub fn approval(app: &mut Stream, door: &str) -> Option<(String, Call)> {
    #[cfg(not(unix))]
    let _ = door;
    noted(app).ok()?;
    #[cfg(unix)]
    let bytes = Door::told_named(door, APP_ID, cfg!(feature = "dev"), LONGEST_CALL, TO_SAY_IT.as_millis() as u32)?;
    #[cfg(windows)]
    let bytes = Door::told_by_app(app, cfg!(feature = "dev"), LONGEST_CALL, TO_SAY_IT)?;
    let said: Approval = serde_json::from_slice(&bytes).ok()?;
    Some((said.answer, said.call))
}

/// An approval. When this is gone, also because the app was ended, so is the approval.
pub struct Held(Stream);

impl Held {
    /// Until it was used, its time is over, or `over` says that it is not wanted any more.
    pub fn wait(mut self, over: &dyn Fn() -> bool) {
        let until = Instant::now() + crate::approvals::FOR + TO_SAY_IT;
        while !over() && Instant::now() < until && !left_in(&mut self.0, Duration::from_millis(5)) {}
    }
}

/// Says one thing to the host, and what it answers. The line is still open then.
fn say(folder: &Path, of: &str, wish: &Wish, time: Duration) -> io::Result<(Answer, Option<Stream>)> {
    for _ in 0..TRIES {
        system::check_private(folder)?;
        let place: Place = serde_json::from_slice(&std::fs::read(folder.join(FILE))?)?;
        let Some(mut host) = Stream::to(&place.at)? else {
            std::thread::sleep(Duration::from_millis(25));
            continue;
        };
        let mut line = serde_json::to_vec(&Asked { key: place.key, answer: of.into(), wish: wish.clone() })?;
        line.push(b'\n');
        host.write_all(&line)?;
        // From here on the call may have been done, so it is never sent again but after a refused key.
        let answer = read_line(&mut host, LONGEST_ANSWER, time).ok().and_then(|l| serde_json::from_slice(&l).ok());
        match answer.unwrap_or_else(|| Answer::Refused("ended".into())) {
            Answer::Refused(why) if why == "key" => {}
            answer => return Ok((answer, Some(host))),
        }
    }
    Ok((Answer::Refused("busy".into()), None))
}

/// One line without its end. An error when it is too long, too late, or was cut.
fn read_line(from: &mut Stream, most: usize, time: Duration) -> io::Result<Vec<u8>> {
    let until = Instant::now() + time;
    let (mut line, mut piece) = (Vec::new(), [0; 16 << 10]);
    loop {
        let rest = until.saturating_duration_since(Instant::now());
        if rest.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let n = from.read_within(&mut piece, rest)?;
        if let Some(end) = piece[..n].iter().position(|b| *b == b'\n') {
            line.extend_from_slice(&piece[..end]);
            return Ok(line);
        }
        line.extend_from_slice(&piece[..n]);
        if n == 0 || line.len() > most {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On both systems: it is the only test of the pipe that needs no second program.
    #[test]
    fn a_key_is_good_for_one_call_and_there_is_one_host() {
        let base = if cfg!(windows) { std::env::temp_dir() } else { "/tmp".into() };
        let folder = base.join(format!("kb-link-{}", std::process::id()));
        assert!(ask(&folder, "", &Call::Tabs {}).is_err(), "nobody is there");
        let home = std::sync::Arc::new(Home::open(&folder).unwrap().unwrap());
        assert!(Home::open(&folder).unwrap().is_none(), "a second one");
        let place = || serde_json::from_slice::<Place>(&std::fs::read(folder.join(FILE)).unwrap()).unwrap();
        let door = home.clone();
        std::thread::spawn(move || {
            while let Ok(mut caller) = door.accept() {
                let home = door.clone();
                std::thread::spawn(move || {
                    if let Some((_, Wish::Call(call))) = home.hear(&mut caller) {
                        answer(&mut caller, &Answer::Done(serde_json::to_value(call).unwrap())).unwrap();
                    }
                });
            }
        });
        let with = |key: String| {
            let mut stream = Stream::to(&place().at).unwrap().unwrap();
            let line = serde_json::to_string(&Asked { key, answer: String::new(), wish: Wish::Call(Call::Tabs {}) }).unwrap();
            stream.write_all(format!("{line}\n").as_bytes()).unwrap();
            serde_json::from_slice::<Answer>(&read_line(&mut stream, 1024, TO_SAY_IT).unwrap()).unwrap()
        };
        let (key, no) = (place().key, Answer::Refused("key".into()));
        assert_eq!((with("0".repeat(64)), with(String::new())), (no.clone(), no.clone()));
        assert_eq!(place().key, key, "a wrong one spends nothing");
        assert_eq!((with(key.clone()), with(key)), (Answer::Done(serde_json::json!({ "tool": "tabs" })), no));
        let many: Vec<_> = (1..=12)
            .map(|ms| (ms, folder.clone()))
            .map(|(ms, f)| std::thread::spawn(move || (ms, ask(&f, "", &Call::Read { tab: ms, site: String::new(), tree: false }))))
            .collect();
        for caller in many {
            let (ms, answer) = caller.join().unwrap();
            assert!(matches!(answer.unwrap(), Answer::Done(said) if said["tab"] == ms));
        }
        home.leave();
        assert!(ask(&folder, "", &Call::Tabs {}).is_err());
        assert!(folder.file_name().unwrap().to_str().unwrap().starts_with("kb-link-"));
        let _ = std::fs::remove_dir_all(&folder);
    }
}
