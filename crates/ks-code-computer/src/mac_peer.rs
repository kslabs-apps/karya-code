//! Whose program something is, by its signature: who is at the other end of a socket, and who made an app.
//!
//! Who is at the other end of a socket. The small program and the app are the same signed file, so each takes only
//! that one. This keeps other programs out of the line between them. It does not say who started the small program,
//! which anybody can: for that the person is asked.

use std::ffi::c_void;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::ptr::null;

use crate::mac::{Held, Ref};

/// `audit_token_t`: which process it is, also when its number is given to another one later.
type Token = [u32; 8];

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFDataCreate(allocator: Ref, bytes: *const u8, length: isize) -> Ref;
    fn CFDataGetBytePtr(data: Ref) -> *const u8;
    fn CFDataGetLength(data: Ref) -> isize;
    fn CFNumberCreate(allocator: Ref, kind: isize, from: *const c_void) -> Ref;
    fn CFURLCreateFromFileSystemRepresentation(allocator: Ref, path: *const u8, length: isize, folder: u8) -> Ref;
}

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecGuestAttributeAudit: Ref;
    static kSecGuestAttributePid: Ref;
    fn SecStaticCodeCreateWithPath(path: Ref, flags: u32, code: *mut Ref) -> i32;
    fn SecRequirementCopyData(requirement: Ref, flags: u32, data: *mut Ref) -> i32;
    fn SecRequirementCopyString(requirement: Ref, flags: u32, text: *mut Ref) -> i32;
    fn SecCodeCopySelf(flags: u32, code: *mut Ref) -> i32;
    fn SecCodeCopyGuestWithAttributes(host: Ref, attributes: Ref, flags: u32, code: *mut Ref) -> i32;
    fn SecCodeCopyDesignatedRequirement(code: Ref, flags: u32, requirement: *mut Ref) -> i32;
    fn SecCodeCheckValidity(code: Ref, flags: u32, requirement: Ref) -> i32;
}

unsafe extern "C" {
    fn CC_SHA256(data: *const c_void, length: u32, to: *mut u8) -> *mut u8;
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

const NOT_SIGNED: i32 = -67062;
const NUMBER_I32: isize = 3;

/// Who signed a running program, as a short text to compare. None when nobody did, or nobody who could be known
/// again: a program signed ad hoc is a new one after each build.
pub fn signer_of(pid: i32) -> Result<Option<String>, i32> {
    // SAFETY: the number is copied; a constant of the system; what comes back is ours.
    let number = Held::made(unsafe { CFNumberCreate(null(), NUMBER_I32, (&raw const pid).cast()) }).ok_or(-1)?;
    let who = Held::pairing(unsafe { kSecGuestAttributePid }, number.at()).ok_or(-1)?;
    let code = given(|to| unsafe { SecCodeCopyGuestWithAttributes(null(), who.at(), 0, to) })?;
    let Some((wanted, signer)) = signature(&code)? else { return Ok(None) };
    // What a signature says of itself counts only when the running program is like that.
    match unsafe { SecCodeCheckValidity(code.at(), 0, wanted.at()) } {
        0 => Ok(Some(signer)),
        error => Err(error),
    }
}

/// The same of an app that the person chooses. Whether it is true is seen when it runs.
pub fn signer_at(app: &Path) -> Option<String> {
    let path = app.as_os_str().as_encoded_bytes();
    // SAFETY: the bytes are copied, and are as many as said; what comes back is ours.
    let url = Held::made(unsafe { CFURLCreateFromFileSystemRepresentation(null(), path.as_ptr(), path.len() as isize, 1) })?;
    let code = given(|to| unsafe { SecStaticCodeCreateWithPath(url.at(), 0, to) }).ok()?;
    signature(&code).ok()?.map(|(_, signer)| signer)
}

/// What the maker says by which his program is known, also after an update: the id, and Apple's or his certificate.
fn signature(code: &Held) -> Result<Option<(Held, String)>, i32> {
    // SAFETY: everything is alive, and what comes back is ours.
    let wanted = match given(|to| unsafe { SecCodeCopyDesignatedRequirement(code.at(), 0, to) }) {
        Err(NOT_SIGNED) => return Ok(None),
        other => other?,
    };
    let words = given(|to| unsafe { SecRequirementCopyString(wanted.at(), 0, to) })?.text().ok_or(-1)?;
    if words.starts_with("cdhash") {
        return Ok(None);
    }
    let data = given(|to| unsafe { SecRequirementCopyData(wanted.at(), 0, to) })?;
    let mut sum = [0u8; 32];
    // SAFETY: as many bytes as the data has, and the place is as long as the sum.
    unsafe { CC_SHA256(CFDataGetBytePtr(data.at()).cast(), CFDataGetLength(data.at()) as u32, sum.as_mut_ptr()) };
    Ok(Some((wanted, sum[..16].iter().map(|b| format!("{b:02x}")).collect())))
}

fn given(get: impl FnOnce(*mut Ref) -> i32) -> Result<Held, i32> {
    let mut it = null();
    match get(&mut it) {
        0 => Held::made(it).ok_or(-1),
        error => Err(error),
    }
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

    #[test]
    fn an_app_is_known_by_its_signature_and_a_plain_program_is_not() {
        let edit = signer_at(Path::new("/System/Applications/TextEdit.app")).unwrap();
        assert!(edit.len() == 32 && edit != signer_at(Path::new("/System/Applications/Calculator.app")).unwrap());
        assert!(signer_at(Path::new("/nowhere/A.app")).is_none());
        // This one is signed by nobody, or ad hoc by the linker.
        assert_eq!(signer_of(std::process::id() as i32), Ok(None));
        assert!(signer_of(-1).is_err());
        // Apple's own, while it runs.
        let mut cat = Command::new("/bin/cat").stdin(Stdio::piped()).spawn().unwrap();
        let (running, file) = (signer_of(cat.id() as i32), signer_at(Path::new("/bin/cat")));
        cat.kill().unwrap();
        cat.wait().unwrap();
        assert!(running == Ok(file.clone()) && file.is_some(), "{running:?} {file:?}");
    }
}
