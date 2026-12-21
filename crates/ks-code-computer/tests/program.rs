//! The program as Karya Code starts it. The app that is granted here does not exist, so nothing is read.

use std::io::Write;
use std::process::{Command, Output, Stdio};

fn ask(args: &[&str], said: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_karya-computer")).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    // It may have ended already, over its arguments.
    let _ = child.stdin.take().unwrap().write_all(said.as_bytes());
    child.wait_with_output().unwrap()
}

#[test]
fn it_answers_line_by_line_and_ends_with_its_input() {
    let said = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#, "\n",
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#, "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#, "\n",
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"list_windows","arguments":{}}}"#, "\n",
    );
    let out = ask(&["--target-app", "com.example.notes"], said);
    // A CI computer runs everything as administrator, and there it has to refuse.
    #[cfg(windows)]
    if ks_code_computer::win::elevated() {
        let why = String::from_utf8(out.stderr).unwrap();
        assert!(out.status.code() == Some(2) && out.stdout.is_empty() && why.contains("it does not run as administrator"), "{why}");
        return;
    }
    let text = String::from_utf8(out.stdout).unwrap();
    let lines: Vec<serde_json::Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert!(out.status.success() && out.stderr.is_empty() && lines.len() == 3, "{text}");
    assert_eq!(lines[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(lines[1]["result"]["tools"].as_array().unwrap().len(), 3);
    let said = lines[2]["result"]["content"][0]["text"].as_str().unwrap();
    let why = if cfg!(target_os = "macos") { "Privacy & Security, System & App Protection Override" } else { "on this system yet" };
    // Whoever runs this test may have the Mac's permission, and Windows asks for none.
    let seen = cfg!(any(target_os = "macos", windows)) && said.starts_with("No window of an app that the person granted");
    assert!(seen || (lines[2]["result"]["isError"] == true && said.contains(why)), "{said}");
}

#[test]
fn arguments_that_are_wrong_start_nothing_and_are_not_repeated() {
    for args in [&["--target-app", "*"][..], &["--target-app"], &["--allow-actions"], &["--password=hunter2"]] {
        let out = ask(args, "");
        let said = String::from_utf8(out.stderr).unwrap();
        assert!(out.status.code() == Some(2) && out.stdout.is_empty() && !said.contains("hunter2"), "{args:?}: {said}");
    }
}

/// For the page in Settings. Nothing is started for it.
#[test]
fn an_app_is_looked_at_before_it_can_be_granted() {
    let look = |path: &str| serde_json::from_slice::<serde_json::Value>(&ask(&["--look-at", path], "").stdout).unwrap();
    assert!(look("/no/such/thing")["app"].is_null());
    #[cfg(target_os = "macos")]
    {
        let (text, finder) = (look("/System/Applications/TextEdit.app"), look("/System/Library/CoreServices/Finder.app"));
        assert!(text["app"].as_str().is_some_and(|a| a.len() == 51 && a.starts_with("com.apple.TextEdit@")) && text["never"].is_null(), "{text}");
        assert!(finder["app"].as_str().is_some_and(|a| a.starts_with("com.apple.finder@")) && finder["never"].is_string(), "{finder}");
    }
    #[cfg(windows)]
    {
        let here = std::env::current_exe().unwrap();
        assert_eq!(look(here.to_str().unwrap())["app"], here.to_str().unwrap());
        assert!(look(r"C:\Windows\explorer.exe")["never"].is_string() && look(r"C:\Windows\win.ini")["app"].is_null());
    }
}

#[test]
fn it_says_whether_the_system_permits_it() {
    let said: serde_json::Value = serde_json::from_slice(&ask(&["--permission", "--target-app", "com.example.notes"], "").stdout).unwrap();
    assert!(said["permission"].is_boolean() && said["apps"].is_object(), "{said}");
}
