//! A trial, never shipped (`specs/karya-computer.md`, "The trial"): to which app does macOS give the permission
//! to control others? `scripts/mac/trial-permission.sh` puts it into two small apps and a plain program. Each writes
//! into a file whether the system trusts it. It reads no window and never makes the system ask.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() -> std::io::Result<()> {
    use std::process::Command;

    let me = std::env::current_exe()?;
    let role = me.file_name().unwrap_or_default().to_string_lossy().into_owned();
    // The folder of the trial: around the app, or the plain program's own.
    let folder = me.ancestors().find(|f| f.file_name().is_some_and(|n| n == "karya-trial")).ok_or(std::io::Error::other("not in the trial's folder"))?;
    let answer = if ks_code_computer::mac::trusted() { "yes" } else { "no" };
    std::fs::write(folder.join(format!("{role}.txt")), answer)?;
    if role == "parent" {
        // As Karya Code starts a server: through a shell that becomes the program.
        Command::new("/bin/sh").args(["-c", r#"exec "$0""#]).arg(folder.join("child")).status()?;
        // As an app of its own would be started: by the system.
        Command::new("/usr/bin/open").args(["-g", "-j", "-n"]).arg(folder.join("Karya Trial Computer DEV.app")).status()?;
    }
    Ok(())
}
