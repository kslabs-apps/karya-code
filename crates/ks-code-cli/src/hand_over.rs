//! At an update on the Mac the old version hands the ledger's key to the new one, so that macOS has nothing to ask
//! (`specs/encryption.md`, "Without a question"). The new version is started once as a child of the old one, before the
//! apps are swapped, and keeps the key in an entry of its own. The key goes through the pipe between the two and
//! nowhere else. Whatever fails here, the update goes on and the new version asks once.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use ks_code_core::journal;
use ks_code_core::ledger::{Key, Proof};
use ks_utility::app_update::confirm;
use zeroize::Zeroizing;

use crate::keychain::{Keychain, this_build};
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

/// Whether the previous app may still come back: the update is not confirmed, or that app is still there.
fn update_waits(app: Option<&Path>) -> bool {
    app.is_some_and(|app| confirm::state_path(app).exists() || confirm::previous_path(app).exists())
}

/// After the ledger was opened with this key: the next start asks nothing. What goes wrong is one line in the
/// journal, and the app goes on. `owner`: this app has the ledger's lock, and keeps it while this runs.
pub fn make_own(owner: bool, held: &Held) {
    if own_key::make_own(&Keychain, owner, held, this_build(), update_waits(this_app().as_deref())).is_err() {
        journal::record_key_not_own();
    }
}

/// The step before the swap: `new` is the new app, which the updater has checked.
pub fn before_swap(new: &Path, proof: &Proof) {
    let handed = this_app().ok_or("this is no app").and_then(|running| {
        let program = checked(new, &running)?;
        // This version has an entry of its own: nothing is asked, and the key is in memory for this moment only.
        let Ok(Found::Key(key)) = own_key::find(&Keychain, proof, this_build()) else { return Err("the key cannot be read without a question") };
        hand_over(&program, &key, LONGEST)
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
    match (requirement(new), requirement(running)) {
        (Some(new), Some(running)) if new == running => Ok(program),
        _ => Err("the new app is signed by somebody else"),
    }
}

fn codesign(arguments: &[&str], app: &Path) -> Option<(bool, String)> {
    let out = Command::new("/usr/bin/codesign").args(arguments).arg(app).stdin(Stdio::null()).output().ok()?;
    Some((out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned()))
}

/// The designated requirement of an app.
fn requirement(app: &Path) -> Option<String> {
    let (_, said) = codesign(&["--display", "--requirements", "-"], app).filter(|(good, _)| *good)?;
    said.lines().find_map(|l| l.trim_start_matches("# ").strip_prefix("designated => ")).map(str::to_owned)
}

/// Starts the program as a child that only takes over the key. One that does not say "ok" in time is ended.
fn hand_over(program: &Path, key: &Key, longest: Duration) -> Result<(), &'static str> {
    let message = own_key::message(key).ok_or("no id of a key")?;
    let mut child = Command::new(program).arg(OPTION).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|_| "it did not start")?;
    // So few bytes always fit into the pipe. It is closed at the end of this line, so the child sees the end.
    let written = child.stdin.take().is_some_and(|mut to| to.write_all(&message[..]).is_ok());
    drop(message);
    let until = Instant::now() + longest;
    let ended = loop {
        match child.try_wait() {
            Ok(Some(status)) => break written && status.success(),
            Ok(None) if written && Instant::now() < until => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("it did not answer in time");
            }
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
            let app = self.0.join(name);
            std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
            let info = "<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>com.ks.code.test</string><key>CFBundleExecutable</key><string>ks-code</string><key>CFBundlePackageType</key><string>APPL</string></dict></plist>";
            std::fs::write(app.join("Contents/Info.plist"), info).unwrap();
            std::fs::copy("/usr/bin/true", app.join("Contents/MacOS/ks-code")).unwrap();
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
        let key = Key::generate().unwrap();
        let got = folder.0.join("got");
        // What it was started with, and what came through the pipe.
        let good = folder.program("good", &format!("echo \"$@\" > '{0}.arguments'; env > '{0}.environment'; cat > '{0}'; echo ok", got.display()));
        assert_eq!(hand_over(&good, &key, LONGEST), Ok(()));
        assert_eq!(std::fs::read(&got).unwrap(), own_key::message(&key).unwrap()[..]);
        assert_eq!(std::fs::read_to_string(got.with_added_extension("arguments")).unwrap(), "--take-over-key\n");
        let environment = std::fs::read(got.with_added_extension("environment")).unwrap();
        assert!(!environment.windows(32).any(|w| w == key.secret()));
        assert!(hand_over(&folder.program("silent", "cat > /dev/null"), &key, LONGEST).is_err());
        assert!(hand_over(&folder.program("failed", "cat > /dev/null; echo ok; exit 1"), &key, LONGEST).is_err());
        assert!(hand_over(&folder.0.join("missing"), &key, LONGEST).is_err());
    }

    #[test]
    fn a_new_version_that_does_not_answer_is_ended() {
        let folder = Folder::new("slow");
        let pid = folder.0.join("pid");
        let slow = folder.program("slow", &format!("echo $$ > '{}'; exec sleep 60", pid.display()));
        let start = Instant::now();
        assert_eq!(hand_over(&slow, &Key::generate().unwrap(), Duration::from_secs(2)), Err("it did not answer in time"));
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
