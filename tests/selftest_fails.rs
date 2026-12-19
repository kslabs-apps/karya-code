//! The self-test has to fail, with the reason, when the app did not do what it tests.
#![cfg(feature = "ks-selftest")]

use std::process::Command;

/// The result line and the exit code of the self-test with a fault in the app. No window is opened.
fn with_fault(fault: &str) -> (String, Option<i32>, String) {
    let run = Command::new(env!("CARGO_BIN_EXE_ks-code"))
        .env("KS_SELFTEST", "1")
        .env("KS_SELFTEST_TIMEOUT", "60")
        .env("KS_CODE_SELFTEST_SHOW", "1")
        .env("KS_CODE_SELFTEST_FAULT", fault)
        .env_remove("KS_SELFTEST_OUT")
        .output()
        .unwrap();
    let out = String::from_utf8(run.stdout).unwrap();
    let line = out.lines().find(|l| l.starts_with("KS_SELFTEST ")).unwrap_or_default().to_owned();
    (line, run.status.code(), String::from_utf8_lossy(&run.stderr).into_owned())
}

// issue: CD-002
#[test]
fn an_app_without_a_window_is_a_failure_with_the_reason() {
    let (line, code, errors) = with_fault("no-window");
    assert!(line.contains(" FAIL ") && line.contains("start") && line.contains("no window: refused, to test this"), "{line}");
    assert_eq!(code, Some(1));
    // The app itself said it in words, too.
    assert!(errors.contains("Karya Code DEV") && errors.contains("refused, to test this"), "{errors}");
}

// issue: CD-002
#[test]
fn an_app_that_ends_without_doing_anything_is_a_failure() {
    let (line, code, _) = with_fault("silent");
    assert!(line.contains(" FAIL ") && line.contains("start") && line.contains("the app ended without this step"), "{line}");
    assert_eq!(code, Some(1));
}

/// gpui's `Window::resize` takes the focus on Windows. Neither the app nor the self-test may call it
/// there; the step `window-resized` then checks on Windows itself that the focus stays where it was.
// issue: CD-003
#[test]
fn gpuis_resize_is_not_used_on_windows() {
    let mut calls = 0;
    let mut paths = vec![std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src"))];
    while let Some(path) = paths.pop() {
        if path.is_dir() {
            paths.extend(std::fs::read_dir(path).unwrap().map(|f| f.unwrap().path()));
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().map(str::trim).collect();
        for (i, _) in lines.iter().enumerate().filter(|(_, l)| l.contains("window.resize(")) {
            calls += 1;
            assert!(i >= 2 && lines[i - 2] == "#[cfg(not(windows))]", "{}:{}", path.display(), i + 1);
        }
    }
    assert_eq!(calls, 1);
}
