//! How the small program and the app prove to each other on macOS who they are. A socket cannot do that: it only
//! tells which process used it last, so a program could write and then become the genuine app, or let that one write
//! into it too. With a message from port to port the system itself writes down who sends it, in that moment, by a
//! token that belongs to that process and to the program that it is then. By the token the signature is checked: it
//! must have this program's name and the certificate that this program was signed with. Both ends check, and each
//! takes the message only from the process that is at the other end of its socket, so that no third one passes on
//! what the genuine one says.
//!
//! Copied from the browser helper (`ks-code-browser/src/link/mac_door.rs`, reviewed), with three changes: both are
//! the same program, so the name that is wanted is its own; a message counts only from the process at the socket;
//! and the doors are named over that socket. A shared crate for the three helpers is a follow-up.

use std::ffi::{CString, c_char, c_void};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::ptr::{NonNull, null};
use std::sync::OnceLock;
use std::time::Duration;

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
    fn getsockopt(socket: i32, level: i32, name: i32, to: *mut c_void, size: *mut u32) -> i32;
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
/// Only the name of a door is said.
const LONGEST: usize = LONGEST_NAME;
const TO_SAY_IT: Duration = Duration::from_secs(5);
const UTF8: u32 = 0x0800_0100;
const SIGNING_INFORMATION: u32 = 1 << 1;
const PREFIX: &str = "karya-computer-";
const SOL_LOCAL: i32 = 0;
const LOCAL_PEERTOKEN: i32 = 6;
/// In the token: which process, and which program it is since its last `exec`.
const PID: usize = 5;
const PID_VERSION: usize = 7;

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

/// Whether the other end of `other` is this same program, signed as this one is, and the other end checks the same
/// of this one. Either both pass or the line is not used.
pub fn meet(other: &UnixStream) -> io::Result<()> {
    static WANTED: OnceLock<Option<String>> = OnceLock::new();
    meet_as(other, WANTED.get_or_init(wanted).as_deref())
}

fn meet_as(other: &UnixStream, wanted: Option<&str>) -> io::Result<()> {
    let refused = || io::Error::new(io::ErrorKind::PermissionDenied, "another program");
    let door = Door::open()?;
    let mut line = other;
    line.write_all(format!("{}\n", door.name()).as_bytes())?;
    let theirs = read_name(other)?;
    door.send(&theirs, door.name().as_bytes())?;
    // Only now: the process that wrote the line is the one that used the socket last.
    let at_socket = peer(other)?;
    match door.hear(wanted.ok_or_else(refused)?, &at_socket) {
        Some(said) if said == theirs.as_bytes() => Ok(()),
        _ => Err(refused()),
    }
}

/// One line, read a byte at a time so that nothing after it is taken from who reads on.
fn read_name(mut other: &UnixStream) -> io::Result<String> {
    other.set_read_timeout(Some(TO_SAY_IT))?;
    let mut name = Vec::new();
    let read = loop {
        let mut byte = [0];
        match other.read(&mut byte) {
            Ok(0) => break Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(_) if byte[0] == b'\n' => break Ok(()),
            Ok(_) if name.len() < LONGEST_NAME => name.push(byte[0]),
            Ok(_) => break Err(io::ErrorKind::InvalidData.into()),
            Err(e) => break Err(e),
        }
    };
    other.set_read_timeout(None)?;
    read?;
    String::from_utf8(name).ok().filter(|n| n.strip_prefix(PREFIX).is_some_and(|r| r.len() == 64 && r.bytes().all(|b| b.is_ascii_hexdigit()))).ok_or_else(|| io::ErrorKind::InvalidData.into())
}

/// The token of the process that used the other end last, as it is now.
fn peer(other: &UnixStream) -> io::Result<Token> {
    let (mut token, mut size) = (Token::default(), size_of::<Token>() as u32);
    // SAFETY: the place is as large as said.
    let failed = unsafe { getsockopt(other.as_raw_fd(), SOL_LOCAL, LOCAL_PEERTOKEN, token.as_mut_ptr().cast(), &mut size) };
    if failed != 0 || size as usize != size_of::<Token>() {
        return Err(io::Error::last_os_error());
    }
    Ok(token)
}

fn random() -> io::Result<[u8; 32]> {
    let mut bytes = [0; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// A port of this process under a name that nobody can guess, for one message.
struct Door {
    port: u32,
    name: String,
}

impl Door {
    fn open() -> io::Result<Door> {
        let name = format!("{PREFIX}{}", random()?.iter().map(|b| format!("{b:02x}")).collect::<String>());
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

    fn name(&self) -> &str {
        &self.name
    }

    fn c_name(&self, name: &str) -> io::Result<CString> {
        CString::new(name).ok().filter(|n| n.as_bytes().len() < LONGEST_NAME).ok_or_else(|| io::ErrorKind::InvalidInput.into())
    }

    fn send(&self, to: &str, bytes: &[u8]) -> io::Result<()> {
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

    /// The first message, when its sender is what is wanted and is the process `at_socket`. `None` for any other:
    /// nobody else has the name.
    fn hear(&self, wanted: &str, at_socket: &Token) -> Option<Vec<u8>> {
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
        (token[PID] == at_socket[PID] && token[PID_VERSION] == at_socket[PID_VERSION]).then_some(())?;
        fits(token, wanted)?;
        let (long, body) = message.get(HEADER / 4..end)?.split_first()?;
        let mut bytes: Vec<u8> = body.iter().flat_map(|n| n.to_ne_bytes()).collect();
        (*long as usize <= bytes.len()).then(|| bytes.truncate(*long as usize))?;
        Some(bytes)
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

/// What the signature of the other end has to say: this program's name, and the certificate that this program was
/// signed with.
fn wanted() -> Option<String> {
    let (name, certificate) = own_signature()?;
    requirement(&name, certificate.as_deref(), cfg!(feature = "dev"))
}

/// Without a certificate of our own nobody is believed. Only a DEV program that was signed with none takes one that
/// says the right name, which anybody's signature can.
fn requirement(name: &str, certificate: Option<&str>, dev: bool) -> Option<String> {
    if name.is_empty() || name.contains('"') {
        return None;
    }
    match certificate {
        Some(leaf) => Some(format!("identifier \"{name}\" and certificate leaf = H\"{leaf}\"")),
        None => dev.then(|| format!("identifier \"{name}\"")),
    }
}

/// The name in the signature of this running program, and the SHA-1 of the certificate that signed it, as
/// requirements name it.
fn own_signature() -> Option<(String, Option<String>)> {
    // SAFETY: each object is held until the end, and what a "Get" gives lives as long as what it is of. The bytes are
    // as many as said, and the places for the name and the sum are as long as said.
    unsafe {
        let me = Held::got(|to| SecCodeCopySelf(0, to))?;
        let about = Held::got(|to| SecCodeCopySigningInformation(me.at(), SIGNING_INFORMATION, to))?;
        let id = NonNull::new(CFDictionaryGetValue(about.at(), kSecCodeInfoIdentifier).cast_mut())?;
        let mut name = [0 as c_char; 256];
        if CFStringGetCString(id.as_ptr(), name.as_mut_ptr(), name.len() as isize, UTF8) == 0 {
            return None;
        }
        let name = std::ffi::CStr::from_ptr(name.as_ptr()).to_str().ok()?.to_owned();
        let all = CFDictionaryGetValue(about.at(), kSecCodeInfoCertificates);
        if all.is_null() || CFArrayGetCount(all) < 1 {
            return Some((name, None));
        }
        let data = Held::made(SecCertificateCopyData(CFArrayGetValueAtIndex(all, 0)))?;
        let mut sum = [0; 20];
        CC_SHA1(CFDataGetBytePtr(data.at()).cast(), CFDataGetLength(data.at()).try_into().ok()?, sum.as_mut_ptr());
        Some((name, Some(sum.iter().map(|b| format!("{b:02x}")).collect())))
    }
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
mod tests {
    use super::*;
    use std::os::fd::OwnedFd;
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command, Stdio};

    const ROLE: &str = "KARYA_TEST_ROLE";
    const GENUINE: &str = "identifier \"com.test.genuine\"";

    #[test]
    fn without_a_certificate_only_a_dev_program_takes_a_name() {
        let (id, leaf) = ("com.ks.code.computer", "a".repeat(40));
        let with = format!("identifier \"{id}\" and certificate leaf = H\"{leaf}\"");
        assert_eq!((requirement(id, Some(&leaf), true), requirement(id, Some(&leaf), false)), (Some(with.clone()), Some(with)));
        assert_eq!((requirement(id, None, false), requirement(id, None, true)), (None, Some(format!("identifier \"{id}\""))));
        assert_eq!((requirement("", None, true), requirement("a\" or anchor apple", None, true)), (None, None));
    }

    #[test]
    fn this_program_knows_its_own_name() {
        let (name, _) = own_signature().unwrap();
        // The linker signs a test ad hoc, with the name of the file.
        assert!(name.starts_with("ks_code_computer"), "{name}");
        assert_eq!(wanted().is_some(), cfg!(feature = "dev"));
    }

    /// A copy of this test program, signed ad hoc as `com.test.genuine`.
    fn genuine() -> std::path::PathBuf {
        let app = std::env::temp_dir().join(format!("kc-door-{}-{:x}", std::process::id(), u64::from_ne_bytes(random().unwrap()[..8].try_into().unwrap())));
        std::fs::copy(std::env::current_exe().unwrap(), &app).unwrap();
        let signed = Command::new("/usr/bin/codesign").args(["-f", "-s", "-", "-o", "runtime", "-i", "com.test.genuine"]).arg(&app).output().unwrap();
        assert!(signed.status.success(), "{}", String::from_utf8_lossy(&signed.stderr));
        app
    }

    fn program(path: &std::path::Path, test: &str, role: &str) -> Command {
        let mut program = Command::new(path);
        program.args(["--exact", test, "--nocapture"]).env(ROLE, role);
        program
    }

    fn wait_for_there(child: &mut Child, role: &str) {
        let (mut said, mut piece) = (Vec::new(), [0; 256]);
        while !String::from_utf8_lossy(&said).contains("IT IS THERE") {
            let n = child.stdout.as_mut().unwrap().read(&mut piece).unwrap();
            assert!(n > 0, "{role}: {}", String::from_utf8_lossy(&said));
            said.extend_from_slice(&piece[..n]);
        }
    }

    /// A program says it and lets the genuine one be there when it is looked who said it. This test is all of them:
    /// the attacker, and, as a copy with another signature, the genuine program. The look comes only when the genuine
    /// one runs, as if the attacker had stopped meanwhile.
    #[test]
    fn who_spoke_is_believed_and_not_who_is_there_afterwards() {
        let name = "mac_door::tests::who_spoke_is_believed_and_not_who_is_there_afterwards";
        if let Ok(role) = std::env::var(ROLE) {
            let say = || Door::open().unwrap().send(&std::env::var("KARYA_TEST_DOOR").unwrap(), b"yes").unwrap();
            let mut app = program(std::path::Path::new(&std::env::var_os("KARYA_TEST_APP").unwrap()), name, "app");
            match role.as_str() {
                "app" => {}
                "speaks" => say(),
                "exec" => {
                    say();
                    panic!("{}", app.exec());
                }
                "starts it after" => {
                    say();
                    app.status().unwrap();
                }
                _ => {
                    let mut app = app.spawn().unwrap();
                    say();
                    app.wait().unwrap();
                }
            }
            println!("IT IS THERE {}", std::process::id());
            let _ = std::io::stdout().flush();
            let _ = std::io::stdin().read(&mut [0]);
            std::process::exit(0);
        }
        let (here, app) = (std::env::current_exe().unwrap(), genuine());
        for (path, role, believed) in [(&app, "speaks", true), (&here, "speaks", false), (&here, "exec", false), (&here, "starts it after", false), (&here, "starts it before", false)] {
            let door = Door::open().unwrap();
            let mut child = program(path, name, role).env("KARYA_TEST_DOOR", door.name()).env("KARYA_TEST_APP", &app).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
            wait_for_there(&mut child, role);
            // Which process it was does not matter here: the token alone is looked at.
            assert_eq!(door.hear_unbound(GENUINE), believed.then(|| b"yes".to_vec()), "{role}");
            drop(child.stdin.take());
            child.wait().unwrap();
        }
        std::fs::remove_file(&app).unwrap();
    }

    impl Door {
        /// For the test above: the sender's process is taken as it is.
        fn hear_unbound(&self, wanted: &str) -> Option<Vec<u8>> {
            let mut message = vec![0_u32; (LONGEST + 1024) / 4];
            // SAFETY: as in `hear`.
            let good = unsafe { mach_msg(message.as_mut_ptr().cast(), HEAR | HEAR_IN_TIME | WITH_TOKEN, 0, (message.len() * 4) as u32, self.port, TO_SAY_IT.as_millis() as u32, 0) == 0 };
            let end = (message[1] as usize).div_ceil(4);
            fits(message.get(end + 5..end + TRAILER / 4).filter(|_| good)?.try_into().ok()?, wanted)?;
            let (long, body) = message.get(HEADER / 4..end)?.split_first()?;
            let mut bytes: Vec<u8> = body.iter().flat_map(|n| n.to_ne_bytes()).collect();
            bytes.truncate(*long as usize);
            Some(bytes)
        }
    }

    #[test]
    fn the_longest_name_passes_and_nothing_without_a_name() {
        let (one, two) = (Door::open().unwrap(), Door::open().unwrap());
        let mut line = vec![b'x'; LONGEST];
        line[LONGEST - 1] = b'y';
        let at = two.name().to_owned();
        let me = peer(&UnixStream::pair().unwrap().0).unwrap();
        std::thread::scope(|s| {
            s.spawn(|| one.send(&at, &line).unwrap());
            assert_eq!(two.hear("!anchor apple", &me).map(|l| l.len()), Some(LONGEST));
        });
        assert!(one.send("karya-computer-nobody", b"x").is_err());
        drop(two);
        assert!(one.send(&at, b"x").is_err(), "a name goes with its door");
    }

    #[test]
    fn this_program_meets_itself() {
        let (a, b) = UnixStream::pair().unwrap();
        let (name, _) = own_signature().unwrap();
        let mine = format!("identifier \"{name}\"");
        std::thread::scope(|s| {
            let other = s.spawn(|| meet_as(&b, Some(&mine)));
            meet_as(&a, Some(&mine)).unwrap();
            other.join().unwrap().unwrap();
        });
        // Whatever comes after the names is left for who reads on.
        (&a).write_all(b"after\n").unwrap();
        let mut said = [0; 6];
        (&b).read_exact(&mut said).unwrap();
        assert_eq!(&said, b"after\n");
        // Without a requirement nobody is believed.
        let (a, b) = UnixStream::pair().unwrap();
        std::thread::scope(|s| {
            let other = s.spawn(|| meet_as(&b, Some(&mine)));
            assert!(meet_as(&a, None).is_err());
            let _ = other.join();
        });
    }

    /// The other end is the genuine program, or a program that is not it, or the genuine program passes on its word
    /// while another process writes on the socket.
    #[test]
    fn only_the_genuine_program_at_the_socket_is_believed() {
        let name = "mac_door::tests::only_the_genuine_program_at_the_socket_is_believed";
        if let Ok(role) = std::env::var(ROLE) {
            // The socket is the input.
            // SAFETY: the parent gave a socket there.
            let socket = UnixStream::from(unsafe { <OwnedFd as std::os::fd::FromRawFd>::from_raw_fd(0) });
            let wanted = std::env::var("KARYA_TEST_WANTED").unwrap();
            match role.as_str() {
                "meets" => {
                    let met = meet_as(&socket, Some(&wanted));
                    println!("IT IS THERE {}", met.is_ok());
                }
                // Says only its own door's name to the door that it is told, and checks nothing.
                _ => {
                    let theirs = std::env::var("KARYA_TEST_DOOR").unwrap();
                    let door = Door::open().unwrap();
                    println!("{}", door.name());
                    let _ = std::io::stdout().flush();
                    let mut go = String::new();
                    std::io::stdin().read_line(&mut go).ok();
                    door.send(&theirs, door.name().as_bytes()).unwrap();
                    println!("IT IS THERE");
                }
            }
            let _ = std::io::stdout().flush();
            std::thread::sleep(Duration::from_millis(500));
            std::process::exit(0);
        }
        let (here, app) = (std::env::current_exe().unwrap(), genuine());
        let (me, _) = own_signature().unwrap();
        let mine = format!("identifier \"{me}\"");
        // The genuine one, and this program, which is not.
        for (path, believed) in [(&app, true), (&here, false)] {
            let (a, b) = UnixStream::pair().unwrap();
            let mut child = program(path, name, "meets").env("KARYA_TEST_WANTED", &mine).stdin(OwnedFd::from(b)).stdout(Stdio::piped()).spawn().unwrap();
            let mine = meet_as(&a, Some(GENUINE));
            wait_for_there(&mut child, "meets");
            child.wait().unwrap();
            assert_eq!(mine.is_ok(), believed, "{path:?}");
        }
        // This process writes on the socket, and the genuine program sends the name. One who passes on what the
        // genuine one says is not believed.
        let (a, b) = UnixStream::pair().unwrap();
        let door = Door::open().unwrap();
        let mut child = program(&app, name, "passes on").env("KARYA_TEST_WANTED", &mine).env("KARYA_TEST_DOOR", door.name()).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        // The test program says other lines first.
        let (out, mut theirs) = (child.stdout.as_mut().unwrap(), Vec::new());
        while !theirs.starts_with(PREFIX.as_bytes()) {
            theirs.clear();
            let mut byte = [0];
            while out.read(&mut byte).unwrap() == 1 && byte[0] != b'\n' {
                theirs.push(byte[0]);
            }
        }
        (&b).write_all(&[&theirs[..], b"\n"].concat()).unwrap();
        assert_eq!(read_name(&a).unwrap().as_bytes(), theirs);
        child.stdin.as_mut().unwrap().write_all(b"go\n").unwrap();
        wait_for_there(&mut child, "passes on");
        assert!(door.hear(GENUINE, &peer(&a).unwrap()).is_none());
        child.wait().unwrap();
        std::fs::remove_file(&app).unwrap();
    }

    #[test]
    fn a_program_that_names_no_door_is_refused() {
        let (a, b) = UnixStream::pair().unwrap();
        let mine = "identifier \"x\"";
        (&b).write_all(b"karya-computer-nobody\n").unwrap();
        assert_eq!(meet_as(&a, Some(mine)).unwrap_err().kind(), io::ErrorKind::InvalidData);
        let (a, b) = UnixStream::pair().unwrap();
        drop(b);
        assert!(meet_as(&a, Some(mine)).is_err());
    }
}
