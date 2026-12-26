//! At an update on the Mac the old version hands the ledger's key to the new one, so that macOS has nothing to ask
//! (`specs/encryption.md`, "Without a question"). The new version is started once as a child of the old one, before the
//! apps are swapped, and keeps the key in an entry of its own. The key goes through the pipe between the two and
//! nowhere else. Whatever fails here, the update goes on and the new version asks once.

use std::ffi::CString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::{ffi::OsStrExt, process::CommandExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use ks_code_core::journal;
use ks_code_core::ledger::{Key, Proof};
use ks_utility::app_update::confirm;
use objc2_security::SecRequirement;
use zeroize::Zeroizing;

use crate::keychain::{Keychain, own_requirement, runs_as, this_build};
use crate::own_key::{self, Found, Held, MESSAGE};

/// The one argument of the mode in which the program only takes over a key.
const OPTION: &str = "--take-over-key";
const OK: &str = "ok";
/// The app's own program in its bundle.
const PROGRAM: &str = "ks-code";
/// The update waits no longer than this for the new version.
const LONGEST: Duration = Duration::from_secs(5);

/// The app that this program is part of, also when it was started through the link `karya`.
fn this_app() -> Option<PathBuf> {
    confirm::running_bundle(&std::env::current_exe().ok()?.canonicalize().ok()?)
}

/// Whether an update has begun or is not confirmed yet, or the previous app is still there and may come back.
fn update_waits(app: Option<&Path>) -> bool {
    app.is_some_and(|app| confirm::state_path(app).exists() || confirm::previous_path(app).exists())
}

/// After the ledger was opened with this key: the next start asks nothing. What goes wrong is one line in the
/// journal, and the app goes on. `owner`: this app has the ledger's lock, and keeps it while this runs.
pub fn make_own(owner: bool, held: &Held) {
    let app = this_app();
    if own_key::make_own(&Keychain, owner, held, this_build(), &|| update_waits(app.as_deref())).is_err() {
        journal::record_key_not_own();
    }
}

/// The step before the swap: `new` is the new app, which the updater has checked.
pub fn before_swap(new: &Path, proof: &Proof) {
    let handed = this_app().ok_or("this is no app").and_then(|running| {
        let program = checked(new, &running)?;
        let ours = own_requirement().ok_or("this app is not signed")?;
        // This version has an entry of its own: nothing is asked, and the key is in memory for this moment only.
        let key = || match own_key::find(&Keychain, proof, this_build()) {
            Ok(Found::Key(key)) => Ok(key),
            _ => Err("the key cannot be read without a question"),
        };
        hand_over(&program, &ours, key, LONGEST)
    });
    if handed.is_err() {
        journal::record_key_not_handed_over();
    }
}

/// The program of the new app, if the app is whole, signed for the same requirement as the running one, and no link
/// leads out of it.
fn checked(new: &Path, running: &Path) -> Result<PathBuf, &'static str> {
    let program = new.join("Contents/MacOS").join(PROGRAM);
    let real = |path: &Path, file: bool| path.symlink_metadata().is_ok_and(|m| if file { m.is_file() } else { m.is_dir() });
    if !(real(new, false) && real(&new.join("Contents"), false) && real(&new.join("Contents/MacOS"), false) && real(&program, true)) {
        return Err("a link in the new app");
    }
    if !codesign(&["--verify", "--strict"], new).is_some_and(|(whole, _)| whole) {
        return Err("the new app's signature is not whole");
    }
    if tool("/usr/bin/plutil", &["-extract", "CFBundleExecutable", "raw", "-o", "-"], &new.join("Contents/Info.plist")).is_none_or(|(good, name)| !good || name.trim_end() != PROGRAM) {
        return Err("the new app starts another program");
    }
    match (requirement(new), requirement(running)) {
        (Some(new), Some(running)) if new == running => Ok(program),
        _ => Err("the new app is signed by somebody else"),
    }
}

fn codesign(arguments: &[&str], app: &Path) -> Option<(bool, String)> {
    tool("/usr/bin/codesign", arguments, app)
}

fn tool(program: &str, arguments: &[&str], file: &Path) -> Option<(bool, String)> {
    let out = Command::new(program).args(arguments).arg(file).stdin(Stdio::null()).output().ok()?;
    Some((out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned()))
}

/// The designated requirement of an app.
fn requirement(app: &Path) -> Option<String> {
    let (_, said) = codesign(&["--display", "--requirements", "-"], app).filter(|(good, _)| *good)?;
    said.lines().find_map(|l| l.trim_start_matches("# ").strip_prefix("designated => ")).map(str::to_owned)
}

/// Starts the program as a child that only takes over the key. One that does not say "ok" in time is ended. The file
/// was checked, but somebody could have changed it since: so the child itself is checked before it runs a single step
/// of its own, and only then the key is read and written.
fn hand_over(program: &Path, ours: &SecRequirement, key: impl FnOnce() -> Result<Held, &'static str>, longest: Duration) -> Result<(), &'static str> {
    let until = Instant::now() + longest;
    let mut child = suspended(program)?;
    let answer = if runs_as(child.id(), ours) { key().and_then(|key| talk(&mut child, &key, until)) } else { Err("another program was started") };
    if answer.is_err() {
        // Harmless for one that has ended.
        let _ = child.kill();
    }
    let _ = child.wait();
    answer
}

/// The program as a child that stands still before its first step. A program that ran before it was checked could leave
/// a helper at the pipe and then become the right one.
fn suspended(program: &Path) -> Result<Child, &'static str> {
    let path = CString::new(program.as_os_str().as_bytes()).map_err(|_| "no path")?;
    let option = CString::new(OPTION).map_err(|_| "no option")?;
    let mut how: libc::posix_spawnattr_t = std::ptr::null_mut();
    // SAFETY: the attributes are made here, given flags of the system, and freed below.
    let made = unsafe { libc::posix_spawnattr_init(&mut how) == 0 && libc::posix_spawnattr_setflags(&mut how, (libc::POSIX_SPAWN_SETEXEC | libc::POSIX_SPAWN_START_SUSPENDED) as libc::c_short) == 0 };
    if !made {
        return Err("it cannot be started standing still");
    }
    let start = how as usize;
    let mut command = Command::new(program);
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    // SAFETY: between fork and exec only one call of the system, with memory that was ready before. It puts the program
    // in the place of this copy, as exec does, or gives the reason.
    unsafe {
        command.pre_exec(move || {
            let how = start as libc::posix_spawnattr_t;
            let arguments = [path.as_ptr().cast_mut(), option.as_ptr().cast_mut(), std::ptr::null_mut()];
            Err(io::Error::from_raw_os_error(libc::posix_spawn(std::ptr::null_mut(), path.as_ptr(), std::ptr::null(), &how, arguments.as_ptr(), *libc::_NSGetEnviron())))
        });
    }
    let child = command.spawn().map_err(|_| "it did not start");
    // SAFETY: made above, and nobody uses it any more.
    unsafe { libc::posix_spawnattr_destroy(&mut how) };
    child
}

fn talk(child: &mut Child, key: &Key, until: Instant) -> Result<(), &'static str> {
    let message = own_key::message(key).ok_or("no id of a key")?;
    if Instant::now() >= until {
        return Err("it did not answer in time");
    }
    // SAFETY: a signal to a child that was not waited for: it goes on.
    if unsafe { libc::kill(child.id().cast_signed(), libc::SIGCONT) } != 0 {
        return Err("it does not go on");
    }
    // So few bytes always fit into the pipe. It is closed at the end of this line, so the child sees the end.
    let written = child.stdin.take().is_some_and(|mut to| to.write_all(&message[..]).is_ok());
    drop(message);
    let ended = loop {
        match child.try_wait() {
            Ok(Some(status)) => break written && status.success(),
            Ok(None) if written && Instant::now() < until => std::thread::sleep(Duration::from_millis(10)),
            _ => return Err("it did not answer in time"),
        }
    };
    let mut said = String::new();
    let read = child.stdout.take().is_some_and(|from| from.take(16).read_to_string(&mut said).is_ok());
    if ended && read && said.trim_end() == OK { Ok(()) } else { Err("it did not keep the key") }
}

/// Whether the program was started only to take over a key. Asked first of all in `main`.
pub fn is_wanted() -> bool {
    std::env::args_os().nth(1).is_some_and(|a| a == OPTION)
}

/// The mode that takes over a key: no window, no ledger, no lock, no network. It reads an id and a key, writes the
/// entry of this build, and gives no key out. The exit code.
pub fn take_over() -> i32 {
    let taken = read_message().is_ok_and(|message| message.is_some_and(|m| own_key::take(&Keychain, &m[..], this_build())));
    if !taken {
        return 1;
    }
    println!("{OK}");
    0
}

/// Exactly one message on standard input, read without a buffer that would keep a copy.
fn read_message() -> io::Result<Option<Zeroizing<[u8; MESSAGE]>>> {
    let mut input = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    let mut message = Zeroizing::new([0; MESSAGE]);
    if input.read_exact(&mut message[..]).is_err() {
        return Ok(None);
    }
    Ok((input.read(&mut [0; 1])? == 0).then_some(message))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::ptr::NonNull;

    use objc2_core_foundation::{CFRetained, CFString};
    use objc2_security::SecCSFlags;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Folder {
            let dir = std::env::temp_dir().join("aiDevTest").join(format!("ks-code-hand-over-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Folder(dir)
        }

        fn program(&self, name: &str, lines: &str) -> PathBuf {
            let file = self.0.join(name);
            std::fs::write(&file, format!("#!/bin/sh\n{lines}\n")).unwrap();
            std::fs::set_permissions(&file, PermissionsExt::from_mode(0o755)).unwrap();
            file
        }

        /// An app whose program is a copy of a small one of the system, signed for this identifier without a certificate.
        fn app(&self, name: &str, requirement: &str) -> PathBuf {
            self.app_that_starts("ks-code", name, requirement)
        }

        fn app_that_starts(&self, program: &str, name: &str, requirement: &str) -> PathBuf {
            let app = self.0.join(name);
            std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
            let info = "<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>com.ks.code.test</string><key>CFBundleExecutable</key><string>ks-code</string><key>CFBundlePackageType</key><string>APPL</string></dict></plist>";
            std::fs::write(app.join("Contents/Info.plist"), info.replace("<string>ks-code<", &format!("<string>{program}<"))).unwrap();
            for file in ["ks-code", program] {
                std::fs::copy("/usr/bin/true", app.join("Contents/MacOS").join(file)).unwrap();
            }
            if program != "ks-code" {
                assert!(Command::new("/usr/bin/codesign").args(["--force", "--sign", "-"]).arg(app.join("Contents/MacOS/ks-code")).output().unwrap().status.success());
            }
            let signed = Command::new("/usr/bin/codesign").args(["--force", "--sign", "-", "--requirements", &format!("=designated => {requirement}")]).arg(&app).output().unwrap();
            assert!(signed.status.success(), "{}", String::from_utf8_lossy(&signed.stderr));
            app
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn the_key_goes_through_the_pipe_and_only_ok_counts() {
        let folder = Folder::new("pipe");
        let (key, apple) = (Key::generate().unwrap(), signed_by("anchor apple"));
        let give = || Ok(key.clone().into());
        let got = folder.0.join("got");
        // What it was started with, and what came through the pipe.
        let good = folder.program("good", &format!("echo \"$@\" > '{0}.arguments'; env > '{0}.environment'; cat > '{0}'; echo ok", got.display()));
        assert_eq!(hand_over(&good, &apple, give, LONGEST), Ok(()));
        assert_eq!(std::fs::read(&got).unwrap(), own_key::message(&key).unwrap()[..]);
        assert_eq!(std::fs::read_to_string(got.with_added_extension("arguments")).unwrap(), "--take-over-key\n");
        let environment = std::fs::read(got.with_added_extension("environment")).unwrap();
        assert!(!environment.windows(32).any(|w| w == key.secret()));
        assert!(hand_over(&folder.program("silent", "cat > /dev/null"), &apple, give, LONGEST).is_err());
        assert!(hand_over(&folder.program("failed", "cat > /dev/null; echo ok; exit 1"), &apple, give, LONGEST).is_err());
        assert!(hand_over(&folder.0.join("missing"), &apple, give, LONGEST).is_err());
    }

    /// What a script runs as is the system's shell, which Apple has signed.
    fn signed_by(requirement: &str) -> CFRetained<SecRequirement> {
        let mut made = std::ptr::null_mut();
        // SAFETY: the call puts an object of ours (Create rule) there.
        unsafe {
            SecRequirement::create_with_string(&CFString::from_str(requirement), SecCSFlags::empty(), NonNull::from(&mut made));
            CFRetained::from_raw(NonNull::new(made).unwrap())
        }
    }

    /// Changed between the check of the file and the start.
    #[test]
    fn a_child_of_another_signer_gets_no_byte_and_runs_no_step() {
        let folder = Folder::new("another");
        let ran = folder.0.join("ran");
        let another = folder.program("another", &format!("echo ran > '{0}'; cat >> '{0}'; echo ok", ran.display()));
        let read = std::cell::Cell::new(false);
        let give = || {
            read.set(true);
            Ok(Key::generate().unwrap().into())
        };
        assert_eq!(hand_over(&another, &signed_by("identifier \"com.ks.code\" and anchor apple"), give, LONGEST), Err("another program was started"));
        assert!(!read.get(), "the key was not even read");
        std::thread::sleep(Duration::from_millis(300));
        assert!(!ran.exists());
        // The same one with the right signer does run.
        assert_eq!(hand_over(&another, &signed_by("anchor apple"), give, LONGEST), Ok(()));
        assert!(ran.exists());
    }

    #[test]
    fn without_a_key_the_child_is_ended_before_its_first_step() {
        let folder = Folder::new("no-key");
        let ran = folder.0.join("ran");
        let program = folder.program("program", &format!("echo ran > '{}'", ran.display()));
        assert_eq!(hand_over(&program, &signed_by("anchor apple"), || Err("no"), LONGEST), Err("no"));
        std::thread::sleep(Duration::from_millis(300));
        assert!(!ran.exists());
    }

    #[test]
    fn a_new_version_that_does_not_answer_is_ended() {
        let folder = Folder::new("slow");
        let pid = folder.0.join("pid");
        let slow = folder.program("slow", &format!("echo $$ > '{}'; exec sleep 60", pid.display()));
        let start = Instant::now();
        assert_eq!(hand_over(&slow, &signed_by("anchor apple"), || Ok(Key::generate().unwrap().into()), Duration::from_secs(2)), Err("it did not answer in time"));
        assert!(start.elapsed() < Duration::from_secs(10));
        // Ended and waited for: there is no such process any more, not even an ended one.
        let pid = std::fs::read_to_string(pid).unwrap();
        assert!(!Command::new("/bin/ps").args(["-p", pid.trim()]).output().unwrap().status.success());
    }

    #[test]
    fn only_a_whole_app_of_the_same_signer_without_links_gets_the_key() {
        let folder = Folder::new("checked");
        let same = "identifier \"com.ks.code.test\"";
        let running = folder.app("Running.app", same);
        let new = folder.app("New.app", same);
        let program = new.join("Contents/MacOS/ks-code");
        assert_eq!(checked(&new, &running), Ok(program.clone()));
        let other = folder.app("Other.app", "identifier \"com.ks.code.test\" and anchor apple");
        assert_eq!(checked(&other, &running), Err("the new app is signed by somebody else"));
        let starts_another = folder.app_that_starts("another", "Another.app", same);
        assert_eq!(checked(&starts_another, &running), Err("the new app starts another program"));
        // A link instead of the program, also to the very same bytes, and instead of a folder.
        let real = folder.0.join("real");
        std::fs::rename(&program, &real).unwrap();
        symlink(&real, &program).unwrap();
        assert_eq!(checked(&new, &running), Err("a link in the new app"));
        std::fs::remove_file(&program).unwrap();
        std::fs::rename(&real, &program).unwrap();
        assert!(checked(&new, &running).is_ok());
        symlink(&new, folder.0.join("Link.app")).unwrap();
        assert_eq!(checked(&folder.0.join("Link.app"), &running), Err("a link in the new app"));
        // Changed after it was signed.
        std::fs::write(new.join("Contents/Info.plist"), "changed").unwrap();
        assert_eq!(checked(&new, &running), Err("the new app's signature is not whole"));
    }

    #[test]
    fn an_update_waits_until_it_is_confirmed_and_the_previous_app_is_gone() {
        let folder = Folder::new("waits");
        let app = folder.0.join("Karya.app");
        std::fs::create_dir_all(&app).unwrap();
        assert!(!update_waits(None) && !update_waits(Some(&app)));
        confirm::write_state(&app, "n", "2.0.0").unwrap();
        std::fs::create_dir_all(confirm::previous_path(&app)).unwrap();
        assert!(update_waits(Some(&app)));
        std::fs::remove_file(confirm::state_path(&app)).unwrap();
        assert!(update_waits(Some(&app)), "the previous app is still there");
        std::fs::remove_dir_all(confirm::previous_path(&app)).unwrap();
        assert!(!update_waits(Some(&app)));
    }
}
