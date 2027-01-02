//! A socket in a folder that is closed to everybody else.

use std::fs::{DirBuilder, Permissions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::time::Duration;

const DEFAULT_SOCKET: &str = "host.sock";
/// What fits into macOS's `sun_path` beside its end.
const LONGEST_PATH: usize = 103;

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
#[path = "mac_door.rs"]
mod door;
/// Nowhere else is there an app.
#[cfg(not(target_os = "macos"))]
mod door {
    use std::io;

    pub struct Door;

    impl Door {
        pub fn open() -> io::Result<Door> {
            Err(io::ErrorKind::Unsupported.into())
        }
        pub fn open_named(_prefix: &str) -> io::Result<Door> {
            Err(io::ErrorKind::Unsupported.into())
        }
        pub fn name(&self) -> &str {
            ""
        }
        pub fn tell_named(&self, _: &[u8], _host_name: &str, _dev: bool, _max_len: usize, _timeout_ms: u32) -> io::Result<()> {
            Err(io::ErrorKind::Unsupported.into())
        }
        pub fn told_named(_: &str, _app_id: &str, _dev: bool, _max_len: usize, _timeout_ms: u32) -> Option<Vec<u8>> {
            None
        }
    }
}
pub use door::Door;

#[allow(unsafe_code)]
mod user {
    unsafe extern "C" {
        safe fn getuid() -> u32;
        fn getpeereid(socket: i32, user: *mut u32, group: *mut u32) -> i32;
    }

    pub fn ours() -> u32 {
        getuid()
    }

    /// The user at the other end of a socket.
    pub fn other_end(socket: i32) -> Option<u32> {
        let (mut user, mut group) = (0, 0);
        // SAFETY: two places for the answer that live through the call; a wrong socket is an error.
        (unsafe { getpeereid(socket, &mut user, &mut group) } == 0).then_some(user)
    }
}

/// The UID of the current process.
#[allow(dead_code)]
pub fn own_uid() -> u32 {
    user::ours()
}

/// Identifies a file on disk by `(device, inode)` numbers.
#[allow(dead_code)]
pub fn file_id(path: &Path) -> Option<(u64, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.dev(), meta.ino()))
}

pub fn random() -> io::Result<[u8; 32]> {
    let mut bytes = [0; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes)
}

pub fn make_private(folder: &Path) -> io::Result<()> {
    if let Some(above) = folder.parent() {
        DirBuilder::new().recursive(true).mode(0o700).create(above)?;
    }
    match DirBuilder::new().mode(0o700).create(folder) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    check_private(folder)
}

/// A folder that is not this user's alone is not put right but refused: somebody else may have been in it.
pub fn check_private(folder: &Path) -> io::Result<()> {
    let about = std::fs::symlink_metadata(folder)?;
    if about.is_dir() && about.uid() == user::ours() && about.mode() & 0o777 == 0o700 {
        Ok(())
    } else {
        Err(io::Error::new(io::ErrorKind::PermissionDenied, "the folder is open to others"))
    }
}

/// Verifies a socket file belongs to this user and has strict `0600` permissions.
#[allow(dead_code)]
pub fn check_private_socket(path: &Path) -> io::Result<()> {
    let about = std::fs::symlink_metadata(path)?;
    if about.file_type().is_socket() && about.uid() == user::ours() && about.mode() & 0o777 == 0o600 {
        Ok(())
    } else {
        Err(io::Error::new(io::ErrorKind::PermissionDenied, "the socket is open to others"))
    }
}

pub struct Listener(UnixListener);

impl Listener {
    /// Only for who holds the lock: a socket that is there is a dead one.
    pub fn open(folder: &Path) -> io::Result<(Listener, String)> {
        Self::open_socket(folder, DEFAULT_SOCKET)
    }

    /// Opens a Unix domain socket named `socket_name` inside `folder` with `0600` permissions.
    pub fn open_socket(folder: &Path, socket_name: &str) -> io::Result<(Listener, String)> {
        let path = folder.join(socket_name);
        let at = path
            .to_str()
            .filter(|p| p.len() <= LONGEST_PATH)
            .ok_or_else(|| io::Error::other("the path of the home folder is too long"))?
            .to_owned();
        match std::fs::symlink_metadata(&path) {
            Ok(old) if old.file_type().is_socket() => std::fs::remove_file(&path)?,
            Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
            Err(_) => {}
        }
        let listener = UnixListener::bind(&path)?;
        std::fs::set_permissions(&path, Permissions::from_mode(0o600))?;
        Ok((Listener(listener), at))
    }

    #[allow(dead_code)]
    pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        self.0.set_nonblocking(nonblocking)
    }

    pub fn accept(&self) -> io::Result<Stream> {
        loop {
            let (stream, _) = self.0.accept()?;
            // On macOS/BSD, accepted streams inherit non-blocking mode from the listener.
            let _ = stream.set_nonblocking(false);
            if user::other_end(stream.as_raw_fd()) == Some(user::ours()) {
                return Ok(Stream(stream));
            }
        }
    }

    pub fn close(&self, folder: &Path) {
        self.close_socket(folder, DEFAULT_SOCKET);
    }

    pub fn close_socket(&self, folder: &Path, socket_name: &str) {
        let _ = std::fs::remove_file(folder.join(socket_name));
    }
}

pub struct Stream(UnixStream);

impl Stream {
    /// Never `None` here: a socket has no "all lines busy".
    pub fn to(at: &str) -> io::Result<Option<Stream>> {
        let stream = UnixStream::connect(at)?;
        if user::other_end(stream.as_raw_fd()) != Some(user::ours()) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(Some(Stream(stream)))
    }

    /// The UID of the peer process connected to the other end of this socket.
    #[allow(dead_code)]
    pub fn peer_uid(&self) -> Option<u32> {
        user::other_end(self.0.as_raw_fd())
    }

    /// Clones the underlying stream handle for full-duplex reader/writer threads.
    #[allow(dead_code)]
    pub fn try_clone(&self) -> io::Result<Stream> {
        Ok(Stream(self.0.try_clone()?))
    }

    /// Reads what is there, 0 at the end; `TimedOut` when nothing comes.
    pub fn read_within(&mut self, into: &mut [u8], time: Duration) -> io::Result<usize> {
        self.0.set_read_timeout(Some(time.max(Duration::from_millis(1))))?;
        loop {
            match self.0.read(into) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Err(io::ErrorKind::TimedOut.into()),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                done => return done,
            }
        }
    }
}

impl Write for Stream {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}
