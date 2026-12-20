//! Who is at the other end of a socket. On the Mac the person gives the microphone to karya-voice by its name and
//! certificate, so any other program of this person that reached it could listen through it. Both ends therefore look
//! at each other's signature: the certificate has to be the one that signed this end.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::ptr::{null, null_mut};

type Ref = *const c_void;

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecGuestAttributeAudit: Ref;
    fn SecCodeCopySelf(flags: u32, code: *mut Ref) -> i32;
    fn SecCodeCopyGuestWithAttributes(host: Ref, attributes: Ref, flags: u32, code: *mut Ref) -> i32;
    fn SecCodeCheckValidity(code: Ref, flags: u32, requirement: Ref) -> i32;
    fn SecCodeCopyDesignatedRequirement(code: Ref, flags: u32, requirement: *mut Ref) -> i32;
    fn SecRequirementCreateWithString(text: Ref, flags: u32, requirement: *mut Ref) -> i32;
    fn SecRequirementCopyString(requirement: Ref, flags: u32, text: *mut Ref) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeDictionaryKeyCallBacks: [u8; 0];
    static kCFTypeDictionaryValueCallBacks: [u8; 0];
    fn CFDataCreate(allocator: Ref, bytes: *const u8, length: isize) -> Ref;
    fn CFDictionaryCreate(allocator: Ref, keys: *const Ref, values: *const Ref, count: isize, key_calls: *const [u8; 0], value_calls: *const [u8; 0]) -> Ref;
    fn CFStringCreateWithCString(allocator: Ref, text: *const c_char, encoding: u32) -> Ref;
    fn CFStringGetCString(text: Ref, to: *mut c_char, size: isize, encoding: u32) -> u8;
    fn CFRelease(what: Ref);
}

unsafe extern "C" {
    fn getsockopt(socket: c_int, level: c_int, name: c_int, value: *mut c_void, length: *mut u32) -> c_int;
}

const UTF8: u32 = 0x0800_0100;
const SOL_LOCAL: c_int = 0;
/// The system's own mark of the process at the other end, which is never used for a second one (`sys/un.h`).
const LOCAL_PEERTOKEN: c_int = 0x006;

/// Something that the system gave to keep. Let go when dropped.
struct Kept(Ref);

impl Kept {
    fn new(what: Ref) -> Option<Kept> {
        // Not `then_some`: that would make one of nothing too, and letting go of nothing ends the program.
        (!what.is_null()).then(|| Kept(what))
    }

    /// From a function that gives it through a pointer, and 0 when all is well.
    fn from(get: impl FnOnce(*mut Ref) -> i32) -> Option<Kept> {
        let mut what = null();
        let status = get(&raw mut what);
        let kept = Kept::new(what);
        kept.filter(|_| status == 0)
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        // SAFETY: it is not null and was given to keep.
        unsafe { CFRelease(self.0) }
    }
}

/// The name and the certificate that this program was signed with. None for one without a certificate.
fn own() -> Option<(String, String)> {
    // SAFETY: each call gets what the one before it gave, and a place for its answer.
    let text = unsafe {
        let code = Kept::from(|to| SecCodeCopySelf(0, to))?;
        let requirement = Kept::from(|to| SecCodeCopyDesignatedRequirement(code.0, 0, to))?;
        let text = Kept::from(|to| SecRequirementCopyString(requirement.0, 0, to))?;
        let mut bytes = [0 as c_char; 1024];
        if CFStringGetCString(text.0, bytes.as_mut_ptr(), bytes.len() as isize, UTF8) == 0 {
            return None;
        }
        CStr::from_ptr(bytes.as_ptr()).to_str().ok()?.to_owned()
    };
    signed_by(&text)
}

/// From `identifier "…" and certificate leaf = H"…"`, which the suite's signing writes.
fn signed_by(requirement: &str) -> Option<(String, String)> {
    let between = |before: &str| requirement.split_once(before)?.1.split_once('"').map(|(text, _)| text);
    let leaf = between("certificate leaf = H\"")?;
    // The name stands without its signs when it has none that need them.
    let name = between("identifier \"").or_else(|| requirement.split_once("identifier ")?.1.split_whitespace().next())?;
    let good = leaf.len() == 40 && leaf.bytes().all(|b| b.is_ascii_hexdigit()) && is_name(name);
    good.then(|| (name.to_owned(), leaf.to_owned()))
}

fn is_name(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
}

/// Whether the other end is the program that this one works with: `name` makes its name out of this one's. A program
/// without a certificate, which only a build for trying has, has nothing to compare and takes whoever comes.
pub(crate) fn is_ours(stream: &UnixStream, name: impl FnOnce(&str) -> String) -> io::Result<bool> {
    let Some((own, leaf)) = own() else { return Ok(true) };
    let name = name(&own);
    if !is_name(&name) {
        return Ok(false);
    }
    is(stream, &format!("identifier \"{name}\" and certificate leaf = H\"{leaf}\""))
}

fn is(stream: &UnixStream, wanted: &str) -> io::Result<bool> {
    let mut token = [0u8; 32];
    let mut length = token.len() as u32;
    // SAFETY: the token is as long as it is told.
    if unsafe { getsockopt(stream.as_raw_fd(), SOL_LOCAL, LOCAL_PEERTOKEN, token.as_mut_ptr().cast(), &raw mut length) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if length as usize != token.len() {
        return Ok(false);
    }
    let wanted = CString::new(wanted)?;
    // SAFETY: the pointers live over each call; what is made is let go by `Kept`.
    let good = unsafe {
        (|| {
            let token = Kept::new(CFDataCreate(null(), token.as_ptr(), token.len() as isize))?;
            let attributes = Kept::new(CFDictionaryCreate(null(), &raw const kSecGuestAttributeAudit, &raw const token.0, 1, &raw const kCFTypeDictionaryKeyCallBacks, &raw const kCFTypeDictionaryValueCallBacks))?;
            let code = Kept::from(|to| SecCodeCopyGuestWithAttributes(null_mut::<c_void>(), attributes.0, 0, to))?;
            let text = Kept::new(CFStringCreateWithCString(null(), wanted.as_ptr(), UTF8))?;
            let requirement = Kept::from(|to| SecRequirementCreateWithString(text.0, 0, to))?;
            Some(SecCodeCheckValidity(code.0, 0, requirement.0) == 0)
        })()
    };
    Ok(good.unwrap_or(false))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEAF: &str = "0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn the_name_and_the_certificate_are_read() {
        let read = |text: String| signed_by(&text);
        let is = |name: &str| Some((name.to_owned(), LEAF.to_owned()));
        assert_eq!(read(format!("identifier \"com.ks.code.voice\" and certificate leaf = H\"{LEAF}\"")), is("com.ks.code.voice"));
        assert_eq!(read(format!("identifier app and certificate leaf = H\"{LEAF}\"")), is("app"));
        assert_eq!(read(format!("cdhash H\"{LEAF}\"")), None);
        assert_eq!(read(format!("identifier \"a b\" and certificate leaf = H\"{LEAF}\"")), None);
        assert_eq!(read("identifier \"a\" and certificate leaf = H\"12\"".into()), None);
    }

    #[test]
    fn another_signature_is_refused() {
        // Both ends are this test, which has no certificate.
        let (one, _other) = UnixStream::pair().unwrap();
        assert!(!is(&one, &format!("identifier \"com.ks.code\" and certificate leaf = H\"{LEAF}\"")).unwrap());
        assert!(!is(&one, "anchor apple").unwrap());
        assert!(!is(&one, "this is no requirement").unwrap());
        // It is looked at, and not just always refused.
        assert!(is(&one, "! anchor apple").unwrap());
    }
}
