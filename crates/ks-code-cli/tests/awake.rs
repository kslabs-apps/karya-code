//! In a process of its own: it starts programs, and a program that is just being started holds the file locks of
//! the tests beside it for a moment.

use ks_code_cli::awake::Awake;

/// What the system itself lists for this process.
#[cfg(target_os = "macos")]
fn listed() -> bool {
    let out = std::process::Command::new("/usr/bin/pmset").args(["-g", "assertions"]).output().unwrap();
    let pid = format!("pid {}(", std::process::id());
    String::from_utf8_lossy(&out.stdout).lines().any(|l| l.contains(&pid) && l.contains("PreventUserIdleSystemSleep"))
}

#[cfg(target_os = "macos")]
#[test]
fn the_mac_stays_awake_only_while_it_is_held() {
    assert!(!listed());
    let held = Awake::start().expect("macOS gives it");
    assert!(listed());
    drop(held);
    assert!(!listed());
}

#[cfg(windows)]
#[test]
fn windows_gives_it_and_takes_it_back() {
    drop(Awake::start().expect("Windows gives it"));
}
