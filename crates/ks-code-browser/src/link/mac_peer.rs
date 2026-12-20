//! Whether the other end of a socket is Karya Code itself: by the system's token for that process, which no other
//! process ever gets again, and by its signature. It must have the app's name and the certificate that this program
//! was signed with. The idea is that of `mac_peer.rs` of the computer helper, which knows only itself.

use std::ffi::c_void;
use std::os::fd::RawFd;
use std::ptr::{NonNull, null};
use std::sync::OnceLock;

use crate::APP_ID;

type Ref = *const c_void;
/// `audit_token_t`.
type Token = [u32; 8];

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    fn CFRelease(it: Ref);
    fn CFDataCreate(allocator: Ref, bytes: *const u8, length: isize) -> Ref;
    fn CFDataGetBytePtr(data: Ref) -> *const u8;
    fn CFDataGetLength(data: Ref) -> isize;
    fn CFArrayGetCount(array: Ref) -> isize;
    fn CFArrayGetValueAtIndex(array: Ref, at: isize) -> Ref;
    fn CFDictionaryCreate(allocator: Ref, keys: *const Ref, values: *const Ref, count: isize, on_keys: Ref, on_values: Ref) -> Ref;
    fn CFDictionaryGetValue(dictionary: Ref, key: Ref) -> Ref;
    fn CFStringCreateWithBytes(allocator: Ref, bytes: *const u8, length: isize, encoding: u32, external: u8) -> Ref;
}

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecGuestAttributeAudit: Ref;
    static kSecCodeInfoCertificates: Ref;
    fn SecCodeCopySelf(flags: u32, code: *mut Ref) -> i32;
    fn SecCodeCopyGuestWithAttributes(host: Ref, attributes: Ref, flags: u32, code: *mut Ref) -> i32;
    fn SecCodeCopySigningInformation(code: Ref, flags: u32, about: *mut Ref) -> i32;
    fn SecCodeCheckValidity(code: Ref, flags: u32, requirement: Ref) -> i32;
    fn SecRequirementCreateWithString(text: Ref, flags: u32, requirement: *mut Ref) -> i32;
    fn SecCertificateCopyData(certificate: Ref) -> Ref;
}

unsafe extern "C" {
    fn getsockopt(socket: RawFd, level: i32, name: i32, to: *mut c_void, size: *mut u32) -> i32;
    fn CC_SHA1(bytes: *const c_void, length: u32, to: *mut u8) -> *mut u8;
}

const SOL_LOCAL: i32 = 0;
const LOCAL_PEERTOKEN: i32 = 6;
const UTF8: u32 = 0x0800_0100;
const SIGNING_INFORMATION: u32 = 1 << 1;

struct Held(NonNull<c_void>);

impl Drop for Held {
    fn drop(&mut self) {
        // SAFETY: one hold was ours since this was made.
        unsafe { CFRelease(self.0.as_ptr()) }
    }
}

impl Held {
    /// What a function with "Create" or "Copy" in its name gave.
    fn made(it: Ref) -> Option<Held> {
        NonNull::new(it.cast_mut()).map(Held)
    }

    fn got(get: impl FnOnce(*mut Ref) -> i32) -> Option<Held> {
        let mut it = null();
        (get(&mut it) == 0).then(|| Held::made(it))?
    }

    fn at(&self) -> Ref {
        self.0.as_ptr()
    }
}

/// Whether the program at the other end is the app.
pub fn is_app(socket: RawFd) -> bool {
    static WANTED: OnceLock<Option<String>> = OnceLock::new();
    WANTED.get_or_init(|| wanted(own_certificate().as_deref(), cfg!(feature = "dev"))).as_deref().is_some_and(|w| fits(socket, w).is_some())
}

/// What the app's signature has to say. Without a certificate of our own nobody is the app. Only a DEV program that
/// was signed with none takes an app that says the DEV name, which anybody's signature can.
fn wanted(certificate: Option<&str>, dev: bool) -> Option<String> {
    match certificate {
        Some(leaf) => Some(format!("identifier \"{APP_ID}\" and certificate leaf = H\"{leaf}\"")),
        None => dev.then(|| format!("identifier \"{APP_ID}\"")),
    }
}

/// The SHA-1 of the certificate that signed this running program, as requirements name it.
fn own_certificate() -> Option<String> {
    // SAFETY: each object is held until the end, and what a "Get" gives lives as long as what it is of. The bytes are
    // as many as said, and the place for the sum has its 20.
    unsafe {
        let me = Held::got(|to| SecCodeCopySelf(0, to))?;
        let about = Held::got(|to| SecCodeCopySigningInformation(me.at(), SIGNING_INFORMATION, to))?;
        let all = NonNull::new(CFDictionaryGetValue(about.at(), kSecCodeInfoCertificates).cast_mut())?;
        if CFArrayGetCount(all.as_ptr()) < 1 {
            return None;
        }
        let data = Held::made(SecCertificateCopyData(CFArrayGetValueAtIndex(all.as_ptr(), 0)))?;
        let mut sum = [0; 20];
        CC_SHA1(CFDataGetBytePtr(data.at()).cast(), CFDataGetLength(data.at()).try_into().ok()?, sum.as_mut_ptr());
        Some(sum.iter().map(|b| format!("{b:02x}")).collect())
    }
}

fn fits(socket: RawFd, wanted: &str) -> Option<()> {
    let (mut token, mut size) = (Token::default(), size_of::<Token>() as u32);
    // SAFETY: the places are as large as said, all that is created is held until the end, and the two tables of the
    // dictionary are the system's own.
    unsafe {
        if getsockopt(socket, SOL_LOCAL, LOCAL_PEERTOKEN, token.as_mut_ptr().cast(), &mut size) != 0 || size as usize != size_of::<Token>() {
            return None;
        }
        let token = Held::made(CFDataCreate(null(), token.as_ptr().cast(), size as isize))?;
        let (keys, values) = ([kSecGuestAttributeAudit], [token.at()]);
        let who = Held::made(CFDictionaryCreate(null(), keys.as_ptr(), values.as_ptr(), 1, &raw const kCFTypeDictionaryKeyCallBacks, &raw const kCFTypeDictionaryValueCallBacks))?;
        let it = Held::got(|to| SecCodeCopyGuestWithAttributes(null(), who.at(), 0, to))?;
        let text = Held::made(CFStringCreateWithBytes(null(), wanted.as_ptr(), wanted.len() as isize, UTF8, 0))?;
        let wanted = Held::got(|to| SecRequirementCreateWithString(text.at(), 0, to))?;
        (SecCodeCheckValidity(it.at(), 0, wanted.at()) == 0).then_some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_a_certificate_only_a_dev_program_takes_a_name() {
        let leaf = "a".repeat(40);
        let with = format!("identifier \"{APP_ID}\" and certificate leaf = H\"{leaf}\"");
        assert_eq!((wanted(Some(&leaf), true), wanted(Some(&leaf), false)), (Some(with.clone()), Some(with)));
        assert_eq!((wanted(None, false), wanted(None, true)), (None, Some(format!("identifier \"{APP_ID}\""))));
    }
}
