//! The program as the app starts it.

use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn one_request_gets_one_answer() {
    let folder = std::env::temp_dir().join(format!("ks-code-logs-program-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("a.js"), "const a = 1;\n").unwrap();
    let ask = |request: &str| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_karya-logs")).arg(folder.join("data")).current_dir(&folder).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(request.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        (out.status.success(), String::from_utf8(out.stdout).unwrap())
    };
    let (good, said) = ask(r#"{"do":"add","file":"a.js","line":1,"name":"a"}"#);
    assert!(good && said.contains("[karya 1] a.js:2 a:"), "{said}");
    assert!(ask(r#"{"do":"list"}"#).1.contains(r#""line":2"#));
    assert_eq!(ask("nonsense"), (false, String::new()));
    std::fs::remove_dir_all(folder).unwrap();
}
