//! How the app and karya-voice prove to each other on macOS who they are. On the Mac the person gives the microphone
//! to karya-voice by its name and certificate, so any other program of this person that reached it could listen
//! through it, and a program that took karya-voice's place would hear what the app sends.
//!
//! A socket alone cannot tell: it only names which process used it last, so a program could write and then become the
//! genuine one, or let that one write into it too. With a message from port to port the system itself writes down who
//! sends it, in that moment, by a token that belongs to that process and to the program that it is then. By the token
//! the signature is checked: it must have the right name and the certificate that this program was signed with. And
//! the process that spoke at the port has to be the very one at the other end of the socket, by the same token.
//!
//! The port part is a copy of `crates/ks-code-browser/src/link/mac_door.rs` (reviewed), with the token given back
//! beside the bytes. Both could go to one crate of their own.

use std::ffi::{CString, c_char, c_int, c_void};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::ptr::{NonNull, null};
use std::sync::OnceLock;
use std::time::Duration;

type Ref = *const c_void;
/// `audit_token_t`.
pub(crate) type Token = [u32; 8];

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
    fn CFStringGetCString(text: Ref, to: *mut c_char, size: isize, encoding: u32) -> u8;
}

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecGuestAttributeAudit: Ref;
    static kSecCodeInfoCertificates: Ref;
    static kSecCodeInfoIdentifier: Ref;
    fn SecCodeCopySelf(flags: u32, code: *mut Ref) -> i32;
    fn SecCodeCopyGuestWithAttributes(host: Ref, attributes: Ref, flags: u32, code: *mut Ref) -> i32;
    fn SecCodeCopySigningInformation(code: Ref, flags: u32, about: *mut Ref) -> i32;
    fn SecCodeCheckValidity(code: Ref, flags: u32, requirement: Ref) -> i32;
    fn SecRequirementCreateWithString(text: Ref, flags: u32, requirement: *mut Ref) -> i32;
    fn SecCertificateCopyData(certificate: Ref) -> Ref;
}

unsafe extern "C" {
    static mach_task_self_: u32;
    static bootstrap_port: u32;
    fn mach_port_allocate(task: u32, right: u32, port: *mut u32) -> i32;
    fn mach_port_insert_right(task: u32, port: u32, from: u32, how: u32) -> i32;
    fn mach_port_mod_refs(task: u32, port: u32, right: u32, more: i32) -> i32;
    fn mach_port_deallocate(task: u32, port: u32) -> i32;
    fn bootstrap_register(at: u32, name: *const c_char, port: u32) -> i32;
    fn bootstrap_look_up(at: u32, name: *const c_char, port: *mut u32) -> i32;
    fn mach_msg(message: *mut c_void, how: i32, size: u32, room: u32, at: u32, time: u32, notify: u32) -> i32;
    fn mach_msg_destroy(message: *mut c_void);
    fn CC_SHA1(bytes: *const c_void, length: u32, to: *mut u8) -> *mut u8;
    fn getsockopt(socket: c_int, level: c_int, name: c_int, value: *mut c_void, length: *mut u32) -> c_int;
}

/// `mach_msg_header_t`, and `mach_msg_audit_trailer_t`.
const HEADER: usize = 24;
const TRAILER: usize = 52;
const RECEIVE: u32 = 1;
const COPY_SEND: u32 = 19;
const MAKE_SEND: u32 = 20;
const SEND: i32 = 1;
const SEND_IN_TIME: i32 = 0x10;
const HEAR: i32 = 2;
const HEAR_IN_TIME: i32 = 0x100;
/// `MACH_RCV_TRAILER_ELEMENTS(MACH_RCV_TRAILER_AUDIT)`.
const WITH_TOKEN: i32 = 3 << 24;
const LONGEST_NAME: usize = 128;
/// Only names of doors go through them.
const LONGEST: usize = 1024;
/// The system may look at a new app before it opens it; after that both are quick.
const TO_SAY_IT: Duration = Duration::from_secs(5);
const UTF8: u32 = 0x0800_0100;
const SIGNING_INFORMATION: u32 = 1 << 1;
const SOL_LOCAL: c_int = 0;
/// The token of the process at the other end of a socket, the one that used it last (`sys/un.h`).
const LOCAL_PEERTOKEN: c_int = 0x006;
/// "com.ks.code.voice" belongs to "com.ks.code", and the same with ".dev" behind both.
const VOICE: &str = ".voice";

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

/// A port of this process under a name that nobody can guess, for one message.
pub(crate) struct Door {
    port: u32,
    name: String,
}

impl Door {
    pub(crate) fn open() -> io::Result<Door> {
        let name = format!("karya-voice-{}", random()?.iter().map(|b| format!("{b:02x}")).collect::<String>());
        let mut door = Door { port: 0, name };
        let called = door.c_name(&door.name)?;
        // SAFETY: there is a place for the port, which is ours alone, and the name lives through the call.
        let good = unsafe {
            mach_port_allocate(mach_task_self_, RECEIVE, &mut door.port) == 0
                && mach_port_insert_right(mach_task_self_, door.port, door.port, MAKE_SEND) == 0
                && bootstrap_register(bootstrap_port, called.as_ptr(), door.port) == 0
        };
        if good { Ok(door) } else { Err(io::Error::other("the system gives no port")) }
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    fn c_name(&self, name: &str) -> io::Result<CString> {
        CString::new(name).ok().filter(|n| n.as_bytes().len() < LONGEST_NAME).ok_or_else(|| io::ErrorKind::InvalidInput.into())
    }

    pub(crate) fn send(&self, to: &str, bytes: &[u8]) -> io::Result<()> {
        let (to, mut port) = (self.c_name(to)?, 0);
        // A header, how many bytes, and these up to the next four.
        let size = HEADER + 4 + bytes.len().next_multiple_of(4);
        let mut message = vec![0_u32; size / 4];
        // SAFETY: the name and the message live through the calls, the message is as long as said, and the right that
        // the name gave is given back.
        unsafe {
            if bootstrap_look_up(bootstrap_port, to.as_ptr(), &mut port) != 0 {
                return Err(io::ErrorKind::NotFound.into());
            }
            message[..3].copy_from_slice(&[COPY_SEND, size as u32, port]);
            message[HEADER / 4] = bytes.len() as u32;
            for (to, from) in message[HEADER / 4 + 1..].iter_mut().zip(bytes.chunks(4)) {
                *to = u32::from_ne_bytes(std::array::from_fn(|n| from.get(n).copied().unwrap_or(0)));
            }
            let done = mach_msg(message.as_mut_ptr().cast(), SEND | SEND_IN_TIME, size as u32, 0, 0, TO_SAY_IT.as_millis() as u32, 0);
            mach_port_deallocate(mach_task_self_, port);
            if done == 0 { Ok(()) } else { Err(io::ErrorKind::BrokenPipe.into()) }
        }
    }

    /// The first message, and the token of who sent it, when the sender is what is wanted. `None` for any other:
    /// nobody else has the name.
    pub(crate) fn hear(&self, wanted: Option<&str>) -> Option<(Vec<u8>, Token)> {
        let mut message = vec![0_u32; (LONGEST + 1024) / 4];
        // SAFETY: the place is as large as said. What came with the message beside its bytes is given back.
        let (good, simple) = unsafe {
            let good = mach_msg(message.as_mut_ptr().cast(), HEAR | HEAR_IN_TIME | WITH_TOKEN, 0, (message.len() * 4) as u32, self.port, TO_SAY_IT.as_millis() as u32, 0) == 0;
            let simple = message[0] >> 31 == 0;
            if good {
                mach_msg_destroy(message.as_mut_ptr().cast());
            }
            (good, simple)
        };
        let end = (message[1] as usize).div_ceil(4);
        // Behind the message the system writes: kind, size, number, two ids, and the token of who sent it as it was then.
        let about = message.get(end..end + TRAILER / 4).filter(|t| good && simple && t[0] == 0 && t[1] as usize >= TRAILER)?;
        let token: Token = about[5..].try_into().ok()?;
        fits(token, wanted?)?;
        let (long, body) = message.get(HEADER / 4..end)?.split_first()?;
        let mut bytes: Vec<u8> = body.iter().flat_map(|n| n.to_ne_bytes()).collect();
        (*long as usize <= bytes.len()).then(|| bytes.truncate(*long as usize))?;
        Some((bytes, token))
    }
}

impl Drop for Door {
    fn drop(&mut self) {
        // SAFETY: both rights to the port are ours, and this is the last use of it. The name goes with it.
        unsafe {
            mach_port_deallocate(mach_task_self_, self.port);
            mach_port_mod_refs(mach_task_self_, self.port, RECEIVE, -1);
        }
    }
}

fn random() -> io::Result<[u8; 32]> {
    let mut bytes = [0; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// The app's side, on a socket where something came: it has to be karya-voice, signed as the app is, and the process
/// that spoke at the door has to be the one at the other end of the socket. Then karya-voice hears from the app.
pub(crate) fn app_side(stream: &mut UnixStream) -> io::Result<()> {
    static VOICE_IS: OnceLock<Option<String>> = OnceLock::new();
    let wanted = VOICE_IS.get_or_init(|| own().and_then(|(name, leaf)| requirement(&voice_of(&name), leaf.as_deref(), is_dev(&name))));
    let door = Door::open()?;
    stream.write_all(format!("{}\n", door.name()).as_bytes())?;
    stream.flush()?;
    let (theirs, token) = door.hear(wanted.as_deref()).ok_or_else(|| refused("this is not karya-voice"))?;
    if peer(stream)? != token {
        return Err(refused("this is not karya-voice"));
    }
    door.send(std::str::from_utf8(&theirs).map_err(|_| refused("this is not karya-voice"))?, b"karya-code")
}

/// karya-voice's side: the door that the app named on the socket hears from it, and the app answers at its own door,
/// signed as karya-voice is and from the process at the other end of the socket.
pub(crate) fn voice_side(stream: &UnixStream) -> io::Result<()> {
    let wanted = own().and_then(|(name, leaf)| requirement(&app_of(&name)?, leaf.as_deref(), is_dev(&name)));
    stream.set_read_timeout(Some(TO_SAY_IT))?;
    let mut line = Vec::new();
    BufReader::new(stream.take(LONGEST_NAME as u64)).read_until(b'\n', &mut line)?;
    stream.set_read_timeout(None)?;
    let theirs = line.strip_suffix(b"\n").and_then(|l| std::str::from_utf8(l).ok()).ok_or_else(|| refused("this is not Karya Code"))?;
    let mine = Door::open()?;
    mine.send(theirs, mine.name().as_bytes())?;
    let (_, token) = mine.hear(wanted.as_deref()).ok_or_else(|| refused("this is not Karya Code"))?;
    if peer(stream)? != token {
        return Err(refused("this is not Karya Code"));
    }
    Ok(())
}

fn refused(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, why)
}

/// The token of the process that used the other end of the socket last.
pub(crate) fn peer(stream: &UnixStream) -> io::Result<Token> {
    let mut token: Token = [0; 8];
    let mut length = size_of::<Token>() as u32;
    // SAFETY: the token is as long as it is told.
    if unsafe { getsockopt(stream.as_raw_fd(), SOL_LOCAL, LOCAL_PEERTOKEN, token.as_mut_ptr().cast(), &raw mut length) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if length as usize != size_of::<Token>() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(token)
}

/// The name of karya-voice, from the app's.
pub(crate) fn voice_of(app: &str) -> String {
    match app.strip_suffix(".dev") {
        Some(app) => format!("{app}{VOICE}.dev"),
        None => format!("{app}{VOICE}"),
    }
}

/// The name of the app, from karya-voice's. None for any other program.
pub(crate) fn app_of(voice: &str) -> Option<String> {
    match voice.strip_suffix(".dev") {
        Some(voice) => voice.strip_suffix(VOICE).map(|app| format!("{app}.dev")),
        None => voice.strip_suffix(VOICE).map(str::to_owned),
    }
}

fn is_dev(name: &str) -> bool {
    name.ends_with(".dev")
}

/// What the signature of the program called `name` has to say: that, and the certificate that this program was signed
/// with. Without a certificate of our own nobody is believed. Only a DEV program that was signed with none takes one
/// that says the right name, which anybody's signature can.
pub(crate) fn requirement(name: &str, certificate: Option<&str>, dev: bool) -> Option<String> {
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b)) {
        return None;
    }
    match certificate {
        Some(leaf) => Some(format!("identifier \"{name}\" and certificate leaf = H\"{leaf}\"")),
        None => dev.then(|| format!("identifier \"{name}\"")),
    }
}

/// The name that this running program was signed with, and the SHA-1 of its certificate, as requirements name it.
pub(crate) fn own() -> Option<(String, Option<String>)> {
    // SAFETY: each object is held until the end, and what a "Get" gives lives as long as what it is of. The bytes are
    // as many as said, and the place for the sum has its 20.
    unsafe {
        let me = Held::got(|to| SecCodeCopySelf(0, to))?;
        let about = Held::got(|to| SecCodeCopySigningInformation(me.at(), SIGNING_INFORMATION, to))?;
        let name = NonNull::new(CFDictionaryGetValue(about.at(), kSecCodeInfoIdentifier).cast_mut())?;
        let mut bytes = [0 as c_char; LONGEST_NAME];
        if CFStringGetCString(name.as_ptr(), bytes.as_mut_ptr(), bytes.len() as isize, UTF8) == 0 {
            return None;
        }
        let name = std::ffi::CStr::from_ptr(bytes.as_ptr()).to_str().ok()?.to_owned();
        let leaf = (|| {
            let all = NonNull::new(CFDictionaryGetValue(about.at(), kSecCodeInfoCertificates).cast_mut())?;
            if CFArrayGetCount(all.as_ptr()) < 1 {
                return None;
            }
            let data = Held::made(SecCertificateCopyData(CFArrayGetValueAtIndex(all.as_ptr(), 0)))?;
            let mut sum = [0; 20];
            CC_SHA1(CFDataGetBytePtr(data.at()).cast(), CFDataGetLength(data.at()).try_into().ok()?, sum.as_mut_ptr());
            Some(sum.iter().map(|b| format!("{b:02x}")).collect())
        })();
        Some((name, leaf))
    }
}

/// Whether this program was signed with a certificate: then it is a build of the app's, never one for trying.
pub fn has_certificate() -> bool {
    own().is_some_and(|(_, leaf)| leaf.is_some())
}

/// Whether a running program is what is wanted. A process that has become another program since has another token.
fn fits(token: Token, wanted: &str) -> Option<()> {
    // SAFETY: all that is created is held until the end, and the two tables of the dictionary are the system's own.
    unsafe {
        let token = Held::made(CFDataCreate(null(), token.as_ptr().cast(), size_of::<Token>() as isize))?;
        let (keys, values) = ([kSecGuestAttributeAudit], [token.at()]);
        let who = Held::made(CFDictionaryCreate(null(), keys.as_ptr(), values.as_ptr(), 1, &raw const kCFTypeDictionaryKeyCallBacks, &raw const kCFTypeDictionaryValueCallBacks))?;
        let it = Held::got(|to| SecCodeCopyGuestWithAttributes(null(), who.at(), 0, to))?;
        let text = Held::made(CFStringCreateWithBytes(null(), wanted.as_ptr(), wanted.len() as isize, UTF8, 0))?;
        let wanted = Held::got(|to| SecRequirementCreateWithString(text.at(), 0, to))?;
        (SecCodeCheckValidity(it.at(), 0, wanted.at()) == 0).then_some(())
    }
}

#[cfg(test)]
#[path = "door_tests.rs"]
mod tests;
