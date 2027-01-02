//! Shared guarded local IPC link for Karya Code (`specs/karya-browser.md`, `Spec 28 §5`).
//!
//! Uses a Unix domain socket inside a `0700` user-only directory (with `0600` socket permissions
//! and `getpeereid` peer UID verification) on Unix, and a user-scoped named pipe (DACL
//! `D:P(A;;GA;;;OW)`, `PIPE_REJECT_REMOTE_CLIENTS`, `SECURITY_IDENTIFICATION`) on Windows.
//! Zero network ports and zero extra crates.

use std::io::{self, Write};
use std::time::{Duration, Instant};

#[cfg(unix)]
#[path = "unix.rs"]
mod system;
#[cfg(windows)]
#[path = "windows.rs"]
mod system;

pub use system::{Door, Listener, Stream, check_private, file_id, make_private, random};
#[cfg(unix)]
pub use system::{check_private_socket, own_uid};

/// Constant-time string comparison for non-empty secrets.
pub fn same_secret(one: &str, other: &str) -> bool {
    one.len() == other.len()
        && !one.is_empty()
        && one.bytes().zip(other.bytes()).fold(0, |d, (a, b)| d | (a ^ b)) == 0
}

/// Writes a single newline-delimited message and flushes.
pub fn write_line(to: &mut Stream, bytes: &[u8]) -> io::Result<()> {
    to.write_all(bytes)?;
    to.write_all(b"\n")?;
    to.flush()
}

/// Reads one line without its trailing `\n`. Returns an error when it exceeds `most`, times out,
/// or hits EOF before `\n`.
pub fn read_line(from: &mut Stream, most: usize, time: Duration) -> io::Result<Vec<u8>> {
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

/// Generates 128-bit random lowercase hex string (32 characters) suitable for ids.
pub fn random_hex_16() -> io::Result<String> {
    let bytes = random()?;
    Ok(bytes[..16].iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_secret_checks_length_and_content() {
        assert!(same_secret("abc123", "abc123"));
        assert!(!same_secret("", ""));
        assert!(!same_secret("abc123", "abc124"));
        assert!(!same_secret("abc", "abcd"));
    }

    #[cfg(unix)]
    #[test]
    fn unix_socket_enforces_private_dir_mode_and_peer_uid() {
        use std::os::unix::fs::PermissionsExt;

        let base = std::path::PathBuf::from("/tmp").join(format!("kc-link-uid-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        make_private(&base).unwrap();
        let dir_mode = std::fs::symlink_metadata(&base).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);

        let (listener, at) = Listener::open_socket(&base, "test.sock").unwrap();
        let sock_path = base.join("test.sock");
        check_private_socket(&sock_path).unwrap();
        let sock_mode = std::fs::symlink_metadata(&sock_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(sock_mode, 0o600);

        let handle = std::thread::spawn(move || {
            let mut server = listener.accept().unwrap();
            assert_eq!(server.peer_uid(), Some(own_uid()));
            let line = read_line(&mut server, 1024, Duration::from_secs(2)).unwrap();
            assert_eq!(line, b"hello");
            write_line(&mut server, b"world").unwrap();
            listener.close_socket(&base, "test.sock");
        });

        let mut client = Stream::to(&at).unwrap().unwrap();
        assert_eq!(client.peer_uid(), Some(own_uid()));
        write_line(&mut client, b"hello").unwrap();
        let reply = read_line(&mut client, 1024, Duration::from_secs(2)).unwrap();
        assert_eq!(reply, b"world");
        handle.join().unwrap();

        // A folder open to others must be refused, not silently fixed.
        let open_dir = std::path::PathBuf::from("/tmp").join(format!("kc-link-open-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&open_dir);
        std::fs::create_dir_all(&open_dir).unwrap();
        std::fs::set_permissions(&open_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(check_private(&open_dir).unwrap_err().kind(), io::ErrorKind::PermissionDenied);

        let _ = std::fs::remove_dir_all(&open_dir);
        let _ = std::fs::remove_dir_all(sock_path.parent().unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn unix_stream_try_clone_supports_full_duplex_io() {
        let base = std::path::PathBuf::from("/tmp").join(format!("kc-link-dup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        make_private(&base).unwrap();
        let (listener, at) = Listener::open_socket(&base, "dup.sock").unwrap();
        let base_srv = base.clone();
        let h = std::thread::spawn(move || {
            let mut s = listener.accept().unwrap();
            let mut w = s.try_clone().unwrap();
            write_line(&mut w, b"from-server").unwrap();
            let line = read_line(&mut s, 1024, Duration::from_secs(2)).unwrap();
            assert_eq!(line, b"from-client");
            listener.close_socket(&base_srv, "dup.sock");
        });
        let mut c = Stream::to(&at).unwrap().unwrap();
        let mut cw = c.try_clone().unwrap();
        write_line(&mut cw, b"from-client").unwrap();
        let line = read_line(&mut c, 1024, Duration::from_secs(2)).unwrap();
        assert_eq!(line, b"from-server");
        h.join().unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }
}
