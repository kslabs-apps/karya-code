//! `karya --start-server`, as a provider's program starts it: from the project's folder and with a key of
//! something else among its variables.

use std::process::{Command, Output};

fn karya(keep: &str, program: &str, arguments: &[&str]) -> Output {
    let project = std::env::temp_dir();
    Command::new(env!("CARGO_BIN_EXE_karya"))
        .args(["--start-server", keep, program])
        .args(arguments)
        .current_dir(project)
        .env("KEEP_THIS", "for it")
        .env("NOT_THIS", "secret")
        .output()
        .unwrap()
}

#[cfg(unix)]
const SHOW: (&str, &[&str]) = ("/usr/bin/env", &[]);
#[cfg(windows)]
const SHOW: (&str, &[&str]) = ("C:\\Windows\\System32\\cmd.exe", &["/D", "/C", "set"]);

#[test]
fn the_server_knows_only_the_named_variables_and_stands_in_the_home_folder() {
    let said = karya("KEEP_THIS", SHOW.0, SHOW.1);
    let text = String::from_utf8_lossy(&said.stdout).to_uppercase();
    assert!(said.status.success() && text.contains("KEEP_THIS=FOR IT"), "{text}");
    assert!(!text.contains("NOT_THIS") && text.contains("PATH="), "{text}");
}

#[cfg(unix)]
#[test]
fn the_exit_code_comes_back_and_nothing_is_read_by_a_shell() {
    let said = karya("", "/bin/sh", &["-c", "pwd; echo \"$1\"; exit 3", "x", "$(touch /tmp/ks-code-no) `x` \"; y"]);
    assert_eq!(said.status.code(), Some(3));
    let text = String::from_utf8_lossy(&said.stdout).into_owned();
    let home = std::env::var("HOME").unwrap();
    assert_eq!(text.lines().next().map(|l| std::fs::canonicalize(l).unwrap()), Some(std::fs::canonicalize(home).unwrap()));
    assert!(text.ends_with("$(touch /tmp/ks-code-no) `x` \"; y\n"), "{text}");
    assert!(!std::path::Path::new("/tmp/ks-code-no").exists());
}

#[cfg(windows)]
#[test]
fn the_exit_code_comes_back() {
    assert_eq!(karya("", SHOW.0, &["/D", "/C", "exit 3"]).status.code(), Some(3));
}

#[test]
fn a_program_that_is_not_there_is_no_success() {
    let said = karya("", "/no/such/program-here", &[]);
    assert_eq!(said.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&said.stderr).contains("did not start"));
}
