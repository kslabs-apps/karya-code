//! The real program over its input and output.

use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn it_answers_each_line_and_ends_with_its_input() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_karya-voice")).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    input.write_all(b"nonsense\n{\"do\":\"load\",\"model\":\"m\",\"detector\":\"d\"}\n").unwrap();
    // Closed only after both answers are on their way: the end of the input cancels what is not done.
    let mut output = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut lines = [String::new(), String::new()];
    for line in &mut lines {
        std::io::BufRead::read_line(&mut output, line).unwrap();
    }
    drop(input);
    assert!(child.wait().unwrap().success());
    assert_eq!(lines[0], "{\"is\":\"problem\",\"id\":null,\"what\":\"message\"}\n");
    // There is no such file; without an engine it does not even look.
    let what = if cfg!(feature = "engine") { "model" } else { "engine" };
    assert_eq!(lines[1], format!("{{\"is\":\"problem\",\"id\":null,\"what\":\"{what}\"}}\n"));
}
