//! Who is at the other end of a socket. The small program and the app are the same signed file, so each takes only
//! that one. This keeps other programs out of the line between them. It does not say who started the small program,
//! which anybody can: for that the person is asked.

use std::ffi::c_void;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::ptr::null;

use crate::mac::{Held, Ref};

/// `audit_token_t`: which process it is, also when its number is given to another one later.
type Token = [u32; 8];

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFDataCreate(allocator: Ref, bytes: *const u8, length: isize) -> Ref;
}

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecGuestAttributeAudit: Ref;
    fn SecCodeCopySelf(flags: u32, code: *mut Ref) -> i32;
    fn SecCodeCopyGuestWithAttributes(host: Ref, attributes: Ref, flags: u32, code: *mut Ref) -> i32;
    fn SecCodeCopyDesignatedRequirement(code: Ref, flags: u32, requirement: *mut Ref) -> i32;
    fn SecCodeCheckValidity(code: Ref, flags: u32, requirement: Ref) -> i32;
}

unsafe extern "C" {
    fn getsockopt(socket: i32, level: i32, name: i32, to: *mut c_void, size: *mut u32) -> i32;
}

const SOL_LOCAL: i32 = 0;
const LOCAL_PEERTOKEN: i32 = 6;

/// Whether the other end is this same program, by its signature.
pub fn same_program(other: &UnixStream) -> bool {
    check(other).is_some()
}

fn check(other: &UnixStream) -> Option<()> {
    let (mut token, mut size) = (Token::default(), size_of::<Token>() as u32);
    // SAFETY: the place is as large as said.
    let failed = unsafe { getsockopt(other.as_raw_fd(), SOL_LOCAL, LOCAL_PEERTOKEN, token.as_mut_ptr().cast(), &mut size) };
    if failed != 0 || size as usize != size_of::<Token>() {
        return None;
    }
    // SAFETY: as many bytes as said, which are copied.
    let token = Held::made(unsafe { CFDataCreate(null(), token.as_ptr().cast(), size as isize) })?;
    // SAFETY: a constant of the system.
    let who = Held::pairing(unsafe { kSecGuestAttributeAudit }, token.at())?;
    // SAFETY: everything is alive, and what comes back is ours.
    let me = made(|to| unsafe { SecCodeCopySelf(0, to) })?;
    let it = made(|to| unsafe { SecCodeCopyGuestWithAttributes(null(), who.at(), 0, to) })?;
    let wanted = made(|to| unsafe { SecCodeCopyDesignatedRequirement(me.at(), 0, to) })?;
    (unsafe { SecCodeCheckValidity(it.at(), 0, wanted.at()) } == 0).then_some(())
}

fn made(get: impl FnOnce(*mut Ref) -> i32) -> Option<Held> {
    let mut it = null();
    (get(&mut it) == 0).then(|| Held::made(it))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::process::{Command, Stdio};

    #[test]
    fn this_program_is_known_and_another_is_not() {
        let (a, _b) = UnixStream::pair().unwrap();
        assert!(same_program(&a));
        let place = std::env::temp_dir().join(format!("karya-peer-{}", std::process::id()));
        let listener = UnixListener::bind(&place).unwrap();
        let mut other = Command::new("/usr/bin/nc").arg("-U").arg(&place).stdin(Stdio::piped()).spawn().unwrap();
        let (end, _) = listener.accept().unwrap();
        let known = same_program(&end);
        other.kill().unwrap();
        other.wait().unwrap();
        std::fs::remove_file(&place).unwrap();
        assert!(!known);
    }
}
