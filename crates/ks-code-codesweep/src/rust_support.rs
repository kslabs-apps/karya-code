//! Rust support for Karya CodeSweep (Spec 30 §2 & §5):
//! - Runs `rustfmt` on changed files (reading edition from nearest `Cargo.toml`)
//! - Runs `cargo check --message-format=json` ONLY for `whole_project` mode to surface unused warnings

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::{Finding, LineRange, format};

const CARGO_CHECK_TIMEOUT: Duration = Duration::from_secs(120);

/// Reads `edition` from the nearest `Cargo.toml` between `file` and `root_folder`.
fn rust_edition(root_folder: &Path, file: &Path) -> String {
    let mut cur = file.parent();
    while let Some(dir) = cur {
        let manifest = dir.join("Cargo.toml");
        if let Ok(text) = std::fs::read_to_string(&manifest)
            && let Some(ed) = parse_edition(&text)
        {
            return ed;
        }
        if dir == root_folder {
            break;
        }
        cur = dir.parent();
    }
    "2021".into()
}

fn parse_edition(cargo_toml: &str) -> Option<String> {
    for line in cargo_toml.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("edition")
            && let Some(val) = rest.trim().strip_prefix('=')
        {
            let ed = val.trim().trim_matches('"');
            if matches!(ed, "2015" | "2018" | "2021" | "2024") {
                return Some(ed.to_owned());
            }
        }
    }
    None
}

/// Formats a Rust file via `rustfmt` stdin/stdout and keeps only changed lines when requested.
pub fn format_rust(
    root_folder: &Path,
    file: &Path,
    original: &str,
    changed_lines: Option<&[LineRange]>,
) -> Option<String> {
    let edition = rust_edition(root_folder, file);
    let mut cmd = Command::new("rustfmt");
    cmd.args(["--edition", &edition, "--emit", "stdout"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);

    let mut child = cmd.spawn().ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(original.as_bytes());
    }
    let output = child.wait_with_output().ok()?;
    if !output.status.success() {
        return None;
    }
    let formatted = String::from_utf8(output.stdout).ok()?;
    let merged = match changed_lines {
        None => formatted,
        Some(ranges) => format::merge_changed_lines(original, &formatted, ranges),
    };
    if format::only_whitespace_changed(original, &merged) {
        Some(merged)
    } else {
        None
    }
}

/// Runs `cargo check --message-format=json` with a 2-minute timeout and extracts unused warnings.
pub fn check_rust_project(folder: &Path) -> Vec<Finding> {
    if !folder.join("Cargo.toml").is_file() {
        return Vec::new();
    }
    let mut cmd = Command::new("cargo");
    cmd.current_dir(folder)
        .args(["check", "--message-format=json", "--quiet"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);

    let Ok(mut child) = cmd.spawn() else {
        return Vec::new();
    };
    let deadline = Instant::now() + CARGO_CHECK_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Vec::new();
            }
        }
    }
    let Ok(output) = child.wait_with_output() else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut findings = Vec::new();

    for line in text.lines() {
        let Ok(val) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if val["reason"] != "compiler-message" {
            continue;
        }
        let msg = &val["message"];
        if msg["level"] != "warning" {
            continue;
        }
        let code = msg["code"]["code"].as_str().unwrap_or("");
        if !matches!(
            code,
            "dead_code" | "unused_imports" | "unused_variables" | "unused_mut"
        ) {
            continue;
        }
        let Some(span) = msg["spans"].as_array().and_then(|arr| arr.first()) else {
            continue;
        };
        let file = span["file_name"].as_str().unwrap_or("").to_owned();
        let line_no = span["line_start"].as_u64().unwrap_or(1) as usize;
        let text_msg = msg["message"].as_str().unwrap_or("").to_owned();
        findings.push(Finding {
            file,
            line: line_no,
            rule: format!("rust_{code}"),
            name: None,
            message: text_msg,
            action: "show".into(),
        });
    }

    findings
}
