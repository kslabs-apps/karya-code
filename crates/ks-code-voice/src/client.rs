//! The app's side: it starts karya-voice, tells it what to do, and passes on what comes back.
//!
//! On Windows, and for a program that is no app bundle, both talk over the program's input and output. On the Mac the
//! microphone is given to an app, and to the one that the system holds responsible. So there the system opens
//! `Karya Voice.app`, which then is responsible for itself, and it comes to a socket that waits in a folder that only
//! this person can open.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, Command as Program, Stdio};

use crate::protocol::{Command, Report};

/// No report is near this.
const LONGEST: u64 = 1 << 20;

pub struct Client {
    to: Box<dyn Write + Send>,
    #[cfg(target_os = "macos")]
    socket: Option<std::os::unix::net::UnixStream>,
}

impl Client {
    /// Starts the program, and blocks until it is there. `said` gets every report on a thread of its own, and at last
    /// None: the program is gone, by itself or because the client was dropped.
    pub fn start(program: &Path, said: impl FnMut(Option<Report>) + Send + 'static) -> io::Result<Client> {
        #[cfg(target_os = "macos")]
        if let Some(app) = program.ancestors().nth(3).filter(|a| a.extension().is_some_and(|e| e == "app")) {
            let stream = mac::open(app)?;
            let (from, socket) = (stream.try_clone()?, stream.try_clone()?);
            listen(from, None, said);
            return Ok(Client { to: Box::new(stream), socket: Some(socket) });
        }
        let mut command = Program::new(program);
        command.current_dir(std::env::temp_dir()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000); // no window
        let mut child = command.spawn()?;
        let (Some(to), Some(from)) = (child.stdin.take(), child.stdout.take()) else { return Err(io::ErrorKind::BrokenPipe.into()) };
        listen(from, Some(child), said);
        Ok(Client {
            to: Box::new(to),
            #[cfg(target_os = "macos")]
            socket: None,
        })
    }

    /// An error means that the program is gone.
    pub fn tell(&mut self, command: &Command) -> io::Result<()> {
        let mut line = serde_json::to_vec(command)?;
        line.push(b'\n');
        self.to.write_all(&line)?;
        self.to.flush()
    }
}

/// The program ends when nobody tells it anything any more.
impl Drop for Client {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        if let Some(socket) = &self.socket {
            let _ = socket.shutdown(std::net::Shutdown::Both);
        }
    }
}

fn listen(from: impl Read + Send + 'static, child: Option<Child>, mut said: impl FnMut(Option<Report>) + Send + 'static) {
    std::thread::spawn(move || {
        let mut from = BufReader::new(from);
        let mut line = Vec::new();
        loop {
            line.clear();
            let got = from.by_ref().take(LONGEST).read_until(b'\n', &mut line);
            if !matches!(got, Ok(1..)) || line.last() != Some(&b'\n') {
                break;
            }
            // A later version may say more than this one knows.
            if let Ok(report) = serde_json::from_slice(&line) {
                said(Some(report));
            }
        }
        drop(from);
        if let Some(mut child) = child {
            let _ = child.wait();
        }
        said(None);
    });
}

#[cfg(target_os = "macos")]
pub use mac::connect;

#[cfg(target_os = "macos")]
mod mac {
    use std::os::unix::fs::DirBuilderExt;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::peer;

    /// The system may look at a new app before it opens it.
    const OPENS: Duration = Duration::from_secs(20);
    const VOICE: &str = ".voice";

    /// The program's side: goes to the app that waits, and looks who that is.
    pub fn connect(socket: &Path) -> io::Result<UnixStream> {
        let stream = UnixStream::connect(socket)?;
        // "com.ks.code.voice" works for "com.ks.code", and the same with ".dev" behind both.
        if !peer::is_ours(&stream, |own| own.replacen(VOICE, "", 1))? {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "this is not Karya Code"));
        }
        Ok(stream)
    }

    /// The name of karya-voice, from the app's.
    fn voice_of(app: &str) -> String {
        match app.strip_suffix(".dev") {
            Some(app) => format!("{app}{VOICE}.dev"),
            None => format!("{app}{VOICE}"),
        }
    }

    /// A folder for one socket, which goes with it.
    struct Folder(PathBuf);

    impl Folder {
        fn new() -> io::Result<Folder> {
            static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64);
            // Short: a socket's path may have 103 signs. It fails when somebody made the folder before.
            let path = std::env::temp_dir().join(format!("kv-{}-{n}-{since:x}", std::process::id()));
            std::fs::DirBuilder::new().mode(0o700).create(&path)?;
            Ok(Folder(path))
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    pub(super) fn open(app: &Path) -> io::Result<UnixStream> {
        let folder = Folder::new()?;
        let socket = folder.0.join("s");
        let waits = UnixListener::bind(&socket)?;
        let opened = Program::new("/usr/bin/open").args(["-n", "-g"]).arg(app).args(["--args", "--socket"]).arg(&socket).stdin(Stdio::null()).output()?;
        if !opened.status.success() {
            return Err(io::Error::other(String::from_utf8_lossy(&opened.stderr).trim().to_owned()));
        }
        accept(&waits, Instant::now() + OPENS)
    }

    /// The first that comes and is ours. Others are sent away.
    pub(super) fn accept(waits: &UnixListener, until: Instant) -> io::Result<UnixStream> {
        waits.set_nonblocking(true)?;
        loop {
            match waits.accept() {
                Ok((stream, _)) => {
                    if peer::is_ours(&stream, voice_of).unwrap_or(false) {
                        stream.set_nonblocking(false)?;
                        return Ok(stream);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < until => std::thread::sleep(Duration::from_millis(5)),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Err(io::ErrorKind::TimedOut.into()),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn both_know_the_others_name() {
            for (app, voice) in [("com.ks.code", "com.ks.code.voice"), ("com.ks.code.dev", "com.ks.code.voice.dev")] {
                assert_eq!(voice_of(app), voice);
                assert_eq!(voice.replacen(VOICE, "", 1), app);
            }
        }

        #[test]
        fn a_socket_is_only_for_this_person_and_goes_after_use() {
            let folder = Folder::new().unwrap();
            let (path, socket) = (folder.0.clone(), folder.0.join("s"));
            assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&path).unwrap().permissions()) & 0o777, 0o700);
            assert!(socket.as_os_str().len() < 104);
            let waits = UnixListener::bind(&socket).unwrap();
            let late = accept(&waits, Instant::now()).unwrap_err();
            assert_eq!(late.kind(), io::ErrorKind::TimedOut);
            let there = std::thread::spawn(move || connect(&socket).unwrap());
            let mut here = accept(&waits, Instant::now() + OPENS).unwrap();
            let mut other = there.join().unwrap();
            here.write_all(b"hello\n").unwrap();
            let mut line = [0; 6];
            other.read_exact(&mut line).unwrap();
            assert_eq!(&line, b"hello\n");
            drop(folder);
            assert!(!path.exists());
        }
    }
}
