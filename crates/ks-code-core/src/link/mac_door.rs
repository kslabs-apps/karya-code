//! How the app and the helper prove to each other on macOS who they are. A socket cannot do that: it only tells which
//! process used it last, so a program could write and then become the genuine app, or let that one write into it
//! too. With a message from port to port the system itself writes down who sends it, in that moment, by a token that
//! belongs to that process and to the program that it is then. By the token the signature is checked: it must have the
//! right name and the certificate that this program was signed with. The check is like `mac_peer.rs` of the computer
//! helper, which knows only itself.

use std::ffi::{CString, c_char, c_void};
use std::io;
use std::ptr::{NonNull, null};
use std::sync::OnceLock;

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
#[cfg(test)]
const DEFAULT_LONGEST: usize = 256 << 10;
#[cfg(test)]
const DEFAULT_TIMEOUT_MS: u32 = 5_000;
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

/// A port of this process under a name that nobody can guess, for one message.
pub struct Door {
    port: u32,
    name: String,
}

impl Door {
    pub fn open() -> io::Result<Door> {
        Self::open_named("karya-browser-")
    }

    pub fn open_named(prefix: &str) -> io::Result<Door> {
        let name = format!("{prefix}{}", super::random()?.iter().map(|b| format!("{b:02x}")).collect::<String>());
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

    pub fn name(&self) -> &str {
        &self.name
    }

    /// The app's side: gives `line` to the helper, when it is the installed one that answers here.
    pub fn tell_named(&self, line: &[u8], host_name: &str, dev: bool, max_len: usize, timeout_ms: u32) -> io::Result<()> {
        static HELPER: OnceLock<Option<String>> = OnceLock::new();
        let theirs = self
            .hear_with(HELPER.get_or_init(|| wanted(host_name, dev)).as_deref(), max_len, timeout_ms)
            .and_then(|t| String::from_utf8(t).ok());
        self.send_with(&theirs.ok_or_else(|| io::Error::other("not_the_helper"))?, line, timeout_ms)
    }

    /// The helper's side: what the installed app has to say, and nobody else.
    pub fn told_named(theirs: &str, app_id: &str, dev: bool, max_len: usize, timeout_ms: u32) -> Option<Vec<u8>> {
        static APP: OnceLock<Option<String>> = OnceLock::new();
        let mine = Door::open().ok()?;
        mine.send_with(theirs, mine.name.as_bytes(), timeout_ms).ok()?;
        mine.hear_with(APP.get_or_init(|| wanted(app_id, dev)).as_deref(), max_len, timeout_ms)
    }

    fn c_name(&self, name: &str) -> io::Result<CString> {
        CString::new(name)
            .ok()
            .filter(|n| n.as_bytes().len() < LONGEST_NAME)
            .ok_or_else(|| io::ErrorKind::InvalidInput.into())
    }

    #[cfg(test)]
    fn send(&self, to: &str, bytes: &[u8]) -> io::Result<()> {
        self.send_with(to, bytes, DEFAULT_TIMEOUT_MS)
    }

    fn send_with(&self, to: &str, bytes: &[u8], timeout_ms: u32) -> io::Result<()> {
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
            let done = mach_msg(message.as_mut_ptr().cast(), SEND | SEND_IN_TIME, size as u32, 0, 0, timeout_ms, 0);
            mach_port_deallocate(mach_task_self_, port);
            if done == 0 { Ok(()) } else { Err(io::ErrorKind::BrokenPipe.into()) }
        }
    }

    #[cfg(test)]
    fn hear(&self, wanted: Option<&str>) -> Option<Vec<u8>> {
        self.hear_with(wanted, DEFAULT_LONGEST, DEFAULT_TIMEOUT_MS)
    }

    /// The first message, when its sender is what is wanted. `None` for any other: nobody else has the name.
    fn hear_with(&self, wanted: Option<&str>, max_len: usize, timeout_ms: u32) -> Option<Vec<u8>> {
        let mut message = vec![0_u32; (max_len + 1024) / 4];
        // SAFETY: the place is as large as said. What came with the message beside its bytes is given back.
        let (good, simple) = unsafe {
            let good = mach_msg(
                message.as_mut_ptr().cast(),
                HEAR | HEAR_IN_TIME | WITH_TOKEN,
                0,
                (message.len() * 4) as u32,
                self.port,
                timeout_ms,
                0,
            ) == 0;
            let simple = message[0] >> 31 == 0;
            if good {
                mach_msg_destroy(message.as_mut_ptr().cast());
            }
            (good, simple)
        };
        let end = (message[1] as usize).div_ceil(4);
        // Behind the message the system writes: kind, size, number, two ids, and the token of who sent it as it was then.
        let about = message.get(end..end + TRAILER / 4).filter(|t| good && simple && t[0] == 0 && t[1] as usize >= TRAILER)?;
        fits(about[5..].try_into().ok()?, wanted?)?;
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

/// What the signature of the program called `name` has to say: that, and the certificate that this program was signed
/// with.
fn wanted(name: &str, dev: bool) -> Option<String> {
    requirement(name, own_certificate().as_deref(), dev)
}

/// Without a certificate of our own nobody is believed. Only a DEV program that was signed with none takes one that
/// says the right name, which anybody's signature can.
fn requirement(name: &str, certificate: Option<&str>, dev: bool) -> Option<String> {
    match certificate {
        Some(leaf) => Some(format!("identifier \"{name}\" and certificate leaf = H\"{leaf}\"")),
        None => dev.then(|| format!("identifier \"{name}\"")),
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

/// Whether a running program is what is wanted. A process that has become another program since has another token.
fn fits(token: Token, wanted: &str) -> Option<()> {
    // SAFETY: all that is created is held until the end, and the two tables of the dictionary are the system's own.
    unsafe {
        let token = Held::made(CFDataCreate(null(), token.as_ptr().cast(), size_of::<Token>() as isize))?;
        let (keys, values) = ([kSecGuestAttributeAudit], [token.at()]);
        let who = Held::made(CFDictionaryCreate(
            null(),
            keys.as_ptr(),
            values.as_ptr(),
            1,
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        ))?;
        let it = Held::got(|to| SecCodeCopyGuestWithAttributes(null(), who.at(), 0, to))?;
        let text = Held::made(CFStringCreateWithBytes(null(), wanted.as_ptr(), wanted.len() as isize, UTF8, 0))?;
        let wanted = Held::got(|to| SecRequirementCreateWithString(text.at(), 0, to))?;
        (SecCodeCheckValidity(it.at(), 0, wanted.at()) == 0).then_some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    #[test]
    fn without_a_certificate_only_a_dev_program_takes_a_name() {
        let app_id = "com.ks.code";
        let leaf = "a".repeat(40);
        let with = format!("identifier \"{app_id}\" and certificate leaf = H\"{leaf}\"");
        assert_eq!((requirement(app_id, Some(&leaf), true), requirement(app_id, Some(&leaf), false)), (Some(with.clone()), Some(with)));
        assert_eq!((requirement(app_id, None, false), requirement(app_id, None, true)), (None, Some(format!("identifier \"{app_id}\""))));
    }

    /// A program says yes and lets the genuine app be there when it is looked who said it. This test is all of them:
    /// the attacker, and, as a copy with another signature, the genuine app. The look comes only when the genuine app
    /// runs, as if the attacker had stopped the helper meanwhile.
    #[test]
    fn who_spoke_is_believed_and_not_who_is_there_afterwards() {
        const ROLE: &str = "KARYA_TEST_ROLE";
        const GENUINE: &str = "identifier \"com.test.genuine\"";
        let name = std::thread::current().name().unwrap().to_owned();
        let program = |path: &std::ffi::OsStr, role: &str| {
            let mut program = Command::new(path);
            program.args(["--exact", &name, "--nocapture"]).env(ROLE, role);
            program
        };
        if let Ok(role) = std::env::var(ROLE) {
            let say = || Door::open().unwrap().send(&std::env::var("KARYA_TEST_DOOR").unwrap(), b"yes").unwrap();
            let mut app = program(&std::env::var_os("KARYA_TEST_APP").unwrap(), "app");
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
            println!("IT IS THERE");
            let _ = std::io::stdout().flush();
            let _ = std::io::stdin().read(&mut [0]);
            std::process::exit(0);
        }
        let here = std::env::current_exe().unwrap();
        let app = std::env::temp_dir().join(format!("kb-door-{}", std::process::id()));
        std::fs::copy(&here, &app).unwrap();
        let signed = Command::new("/usr/bin/codesign")
            .args(["-f", "-s", "-", "-o", "runtime", "-i", "com.test.genuine"])
            .arg(&app)
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(signed.success());
        for (path, role, believed) in [
            (&app, "speaks", true),
            (&here, "speaks", false),
            (&here, "exec", false),
            (&here, "starts it after", false),
            (&here, "starts it before", false),
        ] {
            let door = Door::open().unwrap();
            let mut child = program(path.as_os_str(), role)
                .env("KARYA_TEST_DOOR", door.name())
                .env("KARYA_TEST_APP", &app)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let (mut said, mut piece) = (Vec::new(), [0; 256]);
            while !String::from_utf8_lossy(&said).contains("IT IS THERE") {
                let n = child.stdout.as_mut().unwrap().read(&mut piece).unwrap();
                assert!(n > 0, "{role}: {}", String::from_utf8_lossy(&said));
                said.extend_from_slice(&piece[..n]);
            }
            assert_eq!(door.hear(Some(GENUINE)), believed.then(|| b"yes".to_vec()), "{role}");
            drop(child.stdin.take());
            child.wait().unwrap();
        }
        std::fs::remove_file(&app).unwrap();
    }

    #[test]
    fn the_longest_call_passes_and_nothing_without_a_name() {
        let (one, two) = (Door::open().unwrap(), Door::open().unwrap());
        let mut line = vec![b'x'; DEFAULT_LONGEST];
        line[DEFAULT_LONGEST - 1] = b'y';
        let at = two.name().to_owned();
        std::thread::scope(|s| {
            s.spawn(|| one.send(&at, &line).unwrap());
            assert_eq!(two.hear(Some("!anchor apple")).map(|l| l.len()), Some(DEFAULT_LONGEST));
        });
        assert!(one.send("karya-browser-nobody", b"x").is_err());
        drop(two);
        assert!(one.send(&at, b"x").is_err(), "a name goes with its door");
    }
}
