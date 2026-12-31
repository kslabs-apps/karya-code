//! The program itself, through its input and output.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

/// What it says to these lines, and whether it ended well.
fn run(input: &[u8]) -> (Vec<serde_json::Value>, bool) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_karya-connected")).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let _ = child.stdin.take().unwrap().write_all(input); // it may be gone already; then its input ends
    let said = BufReader::new(child.stdout.take().unwrap()).lines().map(|l| serde_json::from_str(&l.unwrap()).unwrap()).collect();
    (said, child.wait().unwrap().success())
}

const START: &str = r#"{"do":"start","protocol":1,"name":"x","computers":[]}"#;

#[test]
fn it_begins_and_ends_with_its_input() {
    assert_eq!(run(b""), (vec![], true));
    let (said, well) = run(format!("{START}\n").as_bytes());
    assert!(well && said.len() == 1 && said[0]["is"] == "ready", "{said:?}");
    assert!(said[0].get("listens").is_none(), "nothing listens that was not asked for");
    let (said, well) = run(START.replace(r#""computers""#, r#""listen":"127.0.0.1:0","computers""#).as_bytes());
    assert!(well && said[0]["listens"].as_str().unwrap().starts_with("127.0.0.1:"), "{said:?}");
}

#[test]
fn what_makes_no_sense_ends_it_with_a_reason() {
    let twice = format!("{START}\n{START}\n");
    let unknown = format!("{START}\n{{\"do\":\"run\",\"command\":\"x\"}}\n");
    for (input, why, before) in [
        ("{}\n", "bad-start", 0),
        ("\u{0}\u{1}\n", "bad-start", 0),
        ("{\"do\":\"open-pairing\"}\n", "bad-start", 0),
        (&START.replace(":1,", ":2,"), "other-version", 0),
        (&START.replace("\"computers\"", "\"key\":\"00\",\"computers\""), "bad-start", 0),
        (&START.replace("\"computers\"", "\"listen\":\"8.8.8.8:1\",\"computers\""), "cannot-listen", 0),
        (&twice, "bad-start", 1),
        (&unknown, "bad-start", 1),
    ] {
        let (said, well) = run(input.as_bytes());
        assert!(!well && said.len() == before + 1, "{input} {said:?}");
        assert_eq!((&said[before]["is"], &said[before]["why"]), (&"failed".into(), &why.into()), "{input}");
    }
}

/// The app's look at a program it has just installed: its name, without waiting for a first line.
#[test]
fn check_says_its_name_and_reads_nothing() {
    let said = Command::new(env!("CARGO_BIN_EXE_karya-connected")).arg("--check").stdin(Stdio::piped()).output().unwrap();
    assert!(said.status.success());
    assert_eq!(String::from_utf8(said.stdout).unwrap(), format!("karya-connected {}\n", env!("CARGO_PKG_VERSION")));
}

/// With `--app=2`, the program speaks `talks { version: 2 }` before `ready`.
#[test]
fn app_v2_flag_emits_talks_before_ready() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_karya-connected")).arg("--app=2").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(format!("{START}\n").as_bytes()).unwrap();
    let said: Vec<serde_json::Value> = BufReader::new(child.stdout.take().unwrap()).lines().map(|l| serde_json::from_str(&l.unwrap()).unwrap()).collect();
    assert!(child.wait().unwrap().success());
    assert!(said.len() == 2 && said[0]["is"] == "talks" && said[0]["version"] == 2 && said[1]["is"] == "ready", "{said:?}");
}
