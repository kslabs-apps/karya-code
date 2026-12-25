//! Rust support for Karya CodeSweep (Spec 30 §2, §3, §5):
//! - Runs `rustfmt` via stdin and keeps only changed lines when requested
//! - Runs `cargo check --message-format=json` (and `cargo clippy` in `WholeProject` mode)
//!   with an optional isolated `--target-dir` and 2-minute timeout
//! - Fast lightweight checks without requiring `cargo`: `dbg!`/`todo!`, unused/test-only `pub` items,
//!   and discarded results (`Ok(_x)`, `let _ = fn(...)`), respecting `#[allow(dead_code)]` and OS `cfg(...)`

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::{Finding, LineRange, Mode, format};

const CARGO_CHECK_TIMEOUT: Duration = Duration::from_secs(120);
const RUSTFMT_TIMEOUT: Duration = Duration::from_secs(30);
const SKIP_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    "dist",
    "build",
    ".next",
    "__pycache__",
];

/// Reads `edition` from the nearest `Cargo.toml` between `file` and `root_folder`.
fn rust_edition(root_folder: &Path, file: &Path) -> String {
    let mut cur = file.parent();
    let mut saw_workspace_edition = false;
    while let Some(dir) = cur {
        let manifest = dir.join("Cargo.toml");
        if let Ok(text) = std::fs::read_to_string(&manifest)
            && let Ok(val) = toml::from_str::<toml::Value>(&text)
        {
            if let Some(pkg) = val.get("package")
                && let Some(ed) = pkg.get("edition")
            {
                if let Some(s) = ed.as_str()
                    && matches!(s, "2015" | "2018" | "2021" | "2024")
                {
                    return s.to_owned();
                }
                if ed.get("workspace").and_then(|w| w.as_bool()) == Some(true) {
                    saw_workspace_edition = true;
                }
            }
            if saw_workspace_edition
                && let Some(s) = val
                    .get("workspace")
                    .and_then(|w| w.get("package"))
                    .and_then(|p| p.get("edition"))
                    .and_then(|e| e.as_str())
                && matches!(s, "2015" | "2018" | "2021" | "2024")
            {
                return s.to_owned();
            }
        }
        if dir == root_folder && !saw_workspace_edition {
            break;
        }
        cur = dir.parent();
    }
    "2021".into()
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
    let input = original.as_bytes().to_vec();
    let stdin_handle = child.stdin.take().map(|mut stdin| {
        std::thread::spawn(move || {
            let _ = stdin.write_all(&input);
        })
    });
    let stdout_handle = child.stdout.take().map(|mut stdout| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stdout.read_to_end(&mut buf);
            buf
        })
    });

    let deadline = Instant::now() + RUSTFMT_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(h) = stdin_handle {
                    let _ = h.join();
                }
                if let Some(h) = stdout_handle {
                    let _ = h.join();
                }
                return None;
            }
        }
    };
    if let Some(h) = stdin_handle {
        let _ = h.join();
    }
    let out_bytes = stdout_handle.and_then(|h| h.join().ok())?;
    if !status.success() {
        return None;
    }

    let mut formatted = String::from_utf8(out_bytes).ok()?;
    // Preserve CRLF line endings if the original file used CRLF.
    if original.contains("\r\n") && !formatted.contains("\r\n") {
        formatted = formatted.replace('\n', "\r\n");
    }

    let merged = match changed_lines {
        None => formatted,
        Some(ranges) => format::merge_changed_lines(original, &formatted, ranges),
    };
    if merged != original && format::only_whitespace_changed(original, &merged) {
        Some(merged)
    } else {
        None
    }
}

/// Runs `cargo check` (and `cargo clippy` in `WholeProject` mode) using the default target dir.
/// Kept for compatibility with `lib.rs`.
pub fn check_rust_project(folder: &Path) -> Vec<Finding> {
    check_rust_project_with_target(folder, None, Mode::WholeProject)
}

/// Runs `cargo check --message-format=json` (and `cargo clippy` in `WholeProject` mode).
///
/// Target directory rules (Spec 30 §5):
/// - Passes `--target-dir <target_dir>` when provided so background checks never lock active builds.
/// - ONLY `Mode::WholeProject` creates `target_dir` and runs `cargo clippy`.
/// - In `Mode::Changed`, runs `cargo check` ONLY if `target_dir` is `Some(p)` and `p.exists()`.
///   Otherwise skips `cargo check` and returns an empty list (caller runs lightweight checks).
pub fn check_rust_project_with_target(
    folder: &Path,
    target_dir: Option<&Path>,
    mode: Mode,
) -> Vec<Finding> {
    if !folder.join("Cargo.toml").is_file() {
        return Vec::new();
    }

    match mode {
        Mode::Changed => {
            let Some(td) = target_dir else {
                return Vec::new();
            };
            if !td.exists() {
                return Vec::new();
            }
            run_cargo_subcommand(folder, "check", Some(td))
        }
        Mode::WholeProject => {
            if let Some(td) = target_dir
                && std::fs::create_dir_all(td).is_err()
            {
                return vec![Finding {
                    file: "Cargo.toml".into(),
                    line: 1,
                    rule: "rust_target_dir_error".into(),
                    name: None,
                    message: "Could not create the separate Rust check build folder.".into(),
                    action: "show".into(),
                }];
            }
            let mut findings = run_cargo_subcommand(folder, "check", target_dir);
            let timed_out = findings.iter().any(|f| f.rule == "rust_timeout");
            if !timed_out {
                let clippy_findings = run_cargo_subcommand(folder, "clippy", target_dir);
                let mut seen: BTreeSet<(String, usize, String)> = findings
                    .iter()
                    .map(|f| (f.file.clone(), f.line, f.rule.clone()))
                    .collect();
                for f in clippy_findings {
                    if seen.insert((f.file.clone(), f.line, f.rule.clone())) {
                        findings.push(f);
                    }
                }
            }
            findings
        }
    }
}

fn run_cargo_subcommand(folder: &Path, subcommand: &str, target_dir: Option<&Path>) -> Vec<Finding> {
    run_cargo_subcommand_with_timeout(folder, subcommand, target_dir, CARGO_CHECK_TIMEOUT)
}

fn run_cargo_subcommand_with_timeout(
    folder: &Path,
    subcommand: &str,
    target_dir: Option<&Path>,
    timeout: Duration,
) -> Vec<Finding> {
    let mut cmd = Command::new("cargo");
    cmd.current_dir(folder)
        .arg(subcommand)
        .args(["--message-format=json", "--quiet"]);
    if let Some(td) = target_dir {
        cmd.arg("--target-dir").arg(td);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);

    let Ok(mut child) = cmd.spawn() else {
        return Vec::new();
    };
    let stdout_handle = child.stdout.take().map(|mut stdout| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stdout.read_to_end(&mut buf);
            buf
        })
    });

    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(h) = stdout_handle {
                    let _ = h.join();
                }
                return vec![Finding {
                    file: "Cargo.toml".into(),
                    line: 1,
                    rule: "rust_timeout".into(),
                    name: None,
                    message: format!("`cargo {subcommand}` took too long and was stopped."),
                    action: "show".into(),
                }];
            }
        }
    }

    let bytes = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let text = String::from_utf8_lossy(&bytes);
    parse_cargo_messages(&text)
}

/// Parses `cargo check` / `cargo clippy` `--message-format=json` lines into plain-word findings.
fn parse_cargo_messages(stdout: &str) -> Vec<Finding> {
    let mut findings = Vec::new();

    for line in stdout.lines() {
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
        let (rule, action) = match code {
            "dead_code" => ("rust_dead_code".to_owned(), "show"),
            "unused_imports" => ("rust_unused_imports".to_owned(), "show"),
            "unused_variables" => ("rust_unused_variables".to_owned(), "show"),
            "unused_mut" => ("rust_unused_mut".to_owned(), "change"),
            c if c.starts_with("clippy::") => {
                let is_likely_mistake = matches!(
                    c,
                    "clippy::eq_op"
                        | "clippy::if_same_then_else"
                        | "clippy::never_loop"
                        | "clippy::infinite_loop"
                        | "clippy::almost_swapped"
                        | "clippy::impossible_comparisons"
                        | "clippy::overly_complex_bool_expr"
                        | "clippy::logic_bug"
                        | "clippy::bool_comparison"
                        | "clippy::bad_bit_mask"
                        | "clippy::erase_op"
                );
                (
                    format!("rust_{}", c.replace("::", "_")),
                    if is_likely_mistake { "agent" } else { "show" },
                )
            }
            _ => continue,
        };
        let Some(span) = msg["spans"].as_array().and_then(|arr| {
            arr.iter()
                .find(|s| s["is_primary"].as_bool() == Some(true))
                .or_else(|| arr.first())
        }) else {
            continue;
        };
        let file = span["file_name"].as_str().unwrap_or("").replace('\\', "/");
        if file.is_empty() {
            continue;
        }
        let line_no = span["line_start"].as_u64().unwrap_or(1) as usize;
        let text_msg = msg["message"].as_str().unwrap_or("").to_owned();
        findings.push(Finding {
            file,
            line: line_no,
            rule,
            name: None,
            message: text_msg,
            action: action.into(),
        });
    }

    findings
}

/// Runs lightweight per-file Rust checks that work without `cargo`:
/// flags `dbg!` and `todo!` left outside strings and comments.
pub fn check_rust_file(file: &str, text: &str) -> Vec<Finding> {
    let masked = mask_rust_to_spaces(text);
    let mut findings = Vec::new();
    check_dbg_and_todo(file, &masked, &mut findings);
    findings
}

/// Runs lightweight whole-project Rust checks on all `.rs` files under `folder`,
/// respecting `#[allow(dead_code)]` and the current host OS for `cfg(...)` gates.
pub fn check_rust_whole_project(folder: &Path) -> Vec<Finding> {
    check_rust_whole_project_for_os(folder, std::env::consts::OS)
}

/// Same as [`check_rust_whole_project`] with an explicit `host_os` (`"macos"`, `"windows"`, `"linux"`).
pub fn check_rust_whole_project_for_os(folder: &Path, host_os: &str) -> Vec<Finding> {
    let mut files: Vec<(String, String)> = Vec::new();
    collect_rust_files(folder, folder, &mut files);
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut findings = Vec::new();
    let mut pub_items: Vec<PubItem> = Vec::new();
    let mut prod_refs: BTreeMap<String, usize> = BTreeMap::new();
    let mut test_refs: BTreeMap<String, usize> = BTreeMap::new();

    for (rel, text) in &files {
        let masked = mask_rust_to_spaces(text);
        let is_test_file = is_test_path(rel);

        // Always flag dbg! and todo! outside strings/comments.
        check_dbg_and_todo(rel, &masked, &mut findings);

        // Flag discarded results (`Ok(_x)` / `let _ = fn(...)`) outside test files.
        if !is_test_file {
            check_discarded_results(rel, &masked, &mut findings);
        }

        // Split lines into production vs #[cfg(test)] regions and collect refs + pub items.
        let line_is_test = mark_cfg_test_lines(&masked);
        let masked_lines: Vec<&str> = masked.split('\n').collect();
        let orig_lines: Vec<&str> = text.split('\n').collect();

        for (idx, line) in masked_lines.iter().enumerate() {
            let in_test = is_test_file || line_is_test.get(idx).copied().unwrap_or(false);
            let target_map = if in_test {
                &mut test_refs
            } else {
                &mut prod_refs
            };
            for ident in iter_idents(line) {
                *target_map.entry(ident.to_owned()).or_default() += 1;
            }
        }

        if is_test_file {
            continue;
        }

        // Discover `pub fn` / `pub struct` / `pub enum` declarations in non-test code.
        for (idx, line) in masked_lines.iter().enumerate() {
            if line_is_test.get(idx).copied().unwrap_or(false) {
                continue;
            }
            if let Some((kind, name)) = parse_pub_item(line) {
                if name == "main" || name.starts_with('_') {
                    continue;
                }
                let attrs = collect_preceding_attrs(&orig_lines, idx);
                if allows_dead_code(&attrs) || is_gated_for_other_os(&attrs, host_os) {
                    continue;
                }
                pub_items.push(PubItem {
                    file: rel.clone(),
                    line: idx + 1,
                    kind,
                    name,
                });
            }
        }
    }

    for item in pub_items {
        // An item's own declaration contributes 1 occurrence in `prod_refs`.
        let total_prod = prod_refs.get(&item.name).copied().unwrap_or(0);
        let total_test = test_refs.get(&item.name).copied().unwrap_or(0);
        if total_prod <= 1 {
            let message = if total_test > 0 {
                format!(
                    "The {} `{}` is only used in tests.",
                    item.kind, item.name
                )
            } else {
                format!(
                    "Nothing in this project uses `{}`. If it is meant for others, leave it.",
                    item.name
                )
            };
            findings.push(Finding {
                file: item.file,
                line: item.line,
                rule: "rust_unused_pub".into(),
                name: Some(item.name),
                message,
                action: "show".into(),
            });
        }
    }

    findings.sort_by_key(|f| (f.file.clone(), f.line, f.rule.clone()));
    findings
}

#[derive(Debug)]
struct PubItem {
    file: String,
    line: usize,
    kind: &'static str,
    name: String,
}

fn collect_rust_files(root: &Path, dir: &Path, out: &mut Vec<(String, String)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_symlink() {
            continue;
        }
        if meta.is_dir() {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !SKIP_DIRS.contains(&name) {
                collect_rust_files(root, &path, out);
            }
        } else if meta.is_file()
            && path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("rs"))
            && let Ok(rel) = path.strip_prefix(root)
            && let Ok(text) = std::fs::read_to_string(&path)
        {
            out.push((rel.to_string_lossy().replace('\\', "/"), text));
        }
    }
}

fn is_test_path(rel: &str) -> bool {
    let normalized = rel.replace('\\', "/");
    let file_name = normalized.rsplit('/').next().unwrap_or(&normalized);
    normalized.starts_with("tests/")
        || normalized.contains("/tests/")
        || file_name == "tests.rs"
        || file_name.ends_with("_test.rs")
        || file_name.ends_with("_tests.rs")
}

/// Replaces Rust comments (`//`, nested `/* ... */`), strings, raw strings (`r#"..."#`),
/// byte strings, and char literals with ASCII spaces while preserving `\n` and `\r`.
fn mask_rust_to_spaces(text: &str) -> String {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0usize;

    while i < len {
        let b = bytes[i];
        // Line comment.
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            out.push(' ');
            out.push(' ');
            i += 2;
            while i < len && bytes[i] != b'\n' && bytes[i] != b'\r' {
                let ch = text[i..].chars().next().unwrap();
                push_spaces(&mut out, ch.len_utf8());
                i += ch.len_utf8();
            }
            continue;
        }
        // Nested block comment.
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let mut depth = 1usize;
            out.push(' ');
            out.push(' ');
            i += 2;
            while i < len && depth > 0 {
                if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                    depth += 1;
                    out.push(' ');
                    out.push(' ');
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                    depth -= 1;
                    out.push(' ');
                    out.push(' ');
                    i += 2;
                } else if bytes[i] == b'\n' || bytes[i] == b'\r' {
                    out.push(bytes[i] as char);
                    i += 1;
                } else {
                    let ch = text[i..].chars().next().unwrap();
                    push_spaces(&mut out, ch.len_utf8());
                    i += ch.len_utf8();
                }
            }
            continue;
        }
        // Raw string literal: r"..." / r#"..."# / br#"..."#.
        let raw_start = if b == b'r' {
            Some(i)
        } else if b == b'b' && i + 1 < len && bytes[i + 1] == b'r' {
            Some(i + 1)
        } else {
            None
        };
        if let Some(rs) = raw_start {
            let prev_is_ident = i > 0 && is_ident_continue(bytes[i - 1]);
            if !prev_is_ident {
                let mut j = rs + 1;
                let mut hashes = 0usize;
                while j < len && bytes[j] == b'#' {
                    hashes += 1;
                    j += 1;
                }
                if j < len && bytes[j] == b'"' {
                    push_spaces(&mut out, j + 1 - i);
                    i = j + 1;
                    while i < len {
                        if bytes[i] == b'"'
                            && i + 1 + hashes <= len
                            && bytes[i + 1..i + 1 + hashes].iter().all(|&c| c == b'#')
                        {
                            push_spaces(&mut out, 1 + hashes);
                            i += 1 + hashes;
                            break;
                        }
                        if bytes[i] == b'\n' || bytes[i] == b'\r' {
                            out.push(bytes[i] as char);
                            i += 1;
                        } else {
                            let ch = text[i..].chars().next().unwrap();
                            push_spaces(&mut out, ch.len_utf8());
                            i += ch.len_utf8();
                        }
                    }
                    continue;
                }
            }
        }
        // Regular string literal (or byte string `b"..."`).
        if b == b'"' {
            out.push(' ');
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    let ch = text[i + 1..].chars().next().unwrap();
                    if ch == '\n' {
                        out.push(' ');
                        out.push('\n');
                    } else {
                        push_spaces(&mut out, 1 + ch.len_utf8());
                    }
                    i += 1 + ch.len_utf8();
                    continue;
                }
                if bytes[i] == b'"' {
                    out.push(' ');
                    i += 1;
                    break;
                }
                if bytes[i] == b'\n' || bytes[i] == b'\r' {
                    out.push(bytes[i] as char);
                    i += 1;
                } else {
                    let ch = text[i..].chars().next().unwrap();
                    push_spaces(&mut out, ch.len_utf8());
                    i += ch.len_utf8();
                }
            }
            continue;
        }
        // Char literal (avoid confusing lifetimes like `'a`).
        if b == b'\'' {
            if i + 2 < len && bytes[i + 1] == b'\\' {
                if let Some(close) = find_char_lit_close(bytes, i + 2) {
                    push_spaces(&mut out, close + 1 - i);
                    i = close + 1;
                    continue;
                }
            } else if i + 1 < len {
                let ch = text[i + 1..].chars().next().unwrap();
                let close_idx = i + 1 + ch.len_utf8();
                if close_idx < len && bytes[close_idx] == b'\'' && ch != '\n' && ch != '\r' {
                    push_spaces(&mut out, close_idx + 1 - i);
                    i = close_idx + 1;
                    continue;
                }
            }
        }

        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

fn find_char_lit_close(bytes: &[u8], start: usize) -> Option<usize> {
    let mut k = start;
    while k < bytes.len() && k < start + 10 {
        if bytes[k] == b'\'' {
            return Some(k);
        }
        if bytes[k] == b'\n' || bytes[k] == b'\r' {
            return None;
        }
        k += 1;
    }
    None
}

fn push_spaces(out: &mut String, count: usize) {
    for _ in 0..count {
        out.push(' ');
    }
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn iter_idents(line: &str) -> impl Iterator<Item = &str> {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    std::iter::from_fn(move || {
        while i < bytes.len() && !is_ident_start(bytes[i]) {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        let start = i;
        while i < bytes.len() && is_ident_continue(bytes[i]) {
            i += 1;
        }
        Some(&line[start..i])
    })
}

fn check_dbg_and_todo(file: &str, masked: &str, findings: &mut Vec<Finding>) {
    for (idx, line) in masked.split('\n').enumerate() {
        let line_no = idx + 1;
        if contains_macro_call(line, "dbg") {
            findings.push(Finding {
                file: file.into(),
                line: line_no,
                rule: "rust_dbg".into(),
                name: Some("dbg!".into()),
                message: "`dbg!` was left behind. Remove it before finishing.".into(),
                action: "agent".into(),
            });
        }
        if contains_macro_call(line, "todo") {
            findings.push(Finding {
                file: file.into(),
                line: line_no,
                rule: "rust_todo".into(),
                name: Some("todo!".into()),
                message: "`todo!` was left behind. Finish or remove it.".into(),
                action: "agent".into(),
            });
        }
    }
}

fn contains_macro_call(line: &str, macro_name: &str) -> bool {
    let needle = format!("{macro_name}!");
    let bytes = line.as_bytes();
    let mut search_from = 0usize;
    while let Some(rel) = line[search_from..].find(&needle) {
        let pos = search_from + rel;
        let before_ok = pos == 0 || !is_ident_continue(bytes[pos - 1]);
        let after = pos + needle.len();
        let rest = line[after..].trim_start();
        let after_ok = rest.starts_with('(') || rest.starts_with('[') || rest.starts_with('{');
        if before_ok && after_ok {
            return true;
        }
        search_from = after;
    }
    false
}

fn check_discarded_results(file: &str, masked: &str, findings: &mut Vec<Finding>) {
    let lines: Vec<&str> = masked.split('\n').collect();
    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        let prev_allows = idx > 0 && {
            let p = lines[idx - 1].trim();
            p.contains("allow(") && (p.contains("unused_must_use") || p.contains("dead_code"))
        };
        if prev_allows {
            continue;
        }
        // `let _ = foo(...)`
        if let Some(rest) = trimmed.strip_prefix("let ") {
            let rest = rest.trim_start();
            if let Some(after_under) = rest.strip_prefix('_') {
                let after_under = after_under.trim_start();
                if let Some(rhs) = after_under.strip_prefix('=')
                    && rhs.contains('(')
                {
                    findings.push(Finding {
                        file: file.into(),
                        line: idx + 1,
                        rule: "rust_discarded_result".into(),
                        name: None,
                        message: "A result is thrown away here (`let _ = ...`). Check whether errors should be handled.".into(),
                        action: "show".into(),
                    });
                    continue;
                }
            }
        }
        // `Ok(_name)` pattern binding that discards the value.
        if let Some(binding) = find_discarded_ok_binding(trimmed) {
            findings.push(Finding {
                file: file.into(),
                line: idx + 1,
                rule: "rust_discarded_result".into(),
                name: Some(binding.to_owned()),
                message: format!("The value inside `Ok({binding})` is ignored. Check whether it should be used."),
                action: "show".into(),
            });
        }
    }
}

fn find_discarded_ok_binding(line: &str) -> Option<&str> {
    let bytes = line.as_bytes();
    let mut from = 0usize;
    while let Some(rel) = line[from..].find("Ok(") {
        let pos = from + rel;
        let before_ok = pos == 0 || !is_ident_continue(bytes[pos - 1]);
        if before_ok {
            let inner_start = pos + 3;
            let rest = &line[inner_start..];
            if let Some(close) = rest.find(')') {
                let inner = rest[..close].trim();
                if inner.starts_with('_')
                    && inner.len() > 1
                    && inner.bytes().all(is_ident_continue)
                {
                    return Some(inner);
                }
            }
        }
        from = pos + 3;
    }
    None
}

fn parse_pub_item(line: &str) -> Option<(&'static str, String)> {
    let trimmed = line.trim_start();
    let rest = trimmed.strip_prefix("pub ")?;
    let mut tokens = rest.split_whitespace();
    let mut tok = tokens.next()?;
    while matches!(tok, "async" | "const" | "unsafe") {
        tok = tokens.next()?;
    }
    if tok == "extern" {
        let _abi = tokens.next()?;
        tok = tokens.next()?;
    }
    let kind = match tok {
        "fn" => "function",
        "struct" => "struct",
        "enum" => "enum",
        _ => return None,
    };
    let name_part = tokens.next()?;
    let name: String = name_part
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    if name.is_empty() {
        return None;
    }
    Some((kind, name))
}

fn collect_preceding_attrs(lines: &[&str], item_idx: usize) -> String {
    let mut collected: Vec<String> = Vec::new();
    let mut i = item_idx;
    while i > 0 {
        i -= 1;
        let trimmed = lines[i].trim();
        if trimmed.is_empty() || trimmed.starts_with("///") || trimmed.starts_with("//") {
            continue;
        }
        if trimmed.starts_with("#[") {
            collected.push(trimmed.to_owned());
            continue;
        }
        // Handle multi-line attributes ending with `]`.
        if trimmed.ends_with(")]") || trimmed.ends_with(']') {
            let mut j = i;
            let mut buf = vec![lines[j].trim()];
            let mut found_start = trimmed.starts_with("#[");
            while !found_start && j > 0 {
                j -= 1;
                let t = lines[j].trim();
                buf.push(t);
                if t.starts_with("#[") {
                    found_start = true;
                }
            }
            if found_start {
                buf.reverse();
                collected.push(buf.join(" "));
                i = j;
                continue;
            }
        }
        break;
    }
    collected.reverse();
    collected.join("\n")
}

fn allows_dead_code(attrs: &str) -> bool {
    let compact: String = attrs.chars().filter(|c| !c.is_whitespace()).collect();
    compact.contains("allow(") && compact.contains("dead_code")
        || compact.contains("expect(") && compact.contains("dead_code")
}

/// Returns `true` when `attrs` contains a `#[cfg(...)]` gate targeting a different OS than `host_os`.
fn is_gated_for_other_os(attrs: &str, host_os: &str) -> bool {
    let compact: String = attrs.chars().filter(|c| !c.is_whitespace()).collect();
    let other_windows = host_os != "windows";
    let other_macos = host_os != "macos";
    let other_linux = host_os != "linux";
    let other_unix = host_os == "windows";

    for segment in compact.split("#[cfg(").skip(1) {
        let Some(end) = find_matching_paren(segment) else {
            continue;
        };
        let cond = &segment[..end];
        if cond == "test" {
            return true;
        }
        // Do not skip `any(...)` unless we know none of its branches match; be conservative for `all(...)` and direct gates.
        if cond.starts_with("any(") || cond.starts_with("not(") {
            continue;
        }
        if other_windows && (cond == "windows" || cond.contains("target_os=\"windows\"")) {
            return true;
        }
        if other_macos && cond.contains("target_os=\"macos\"") {
            return true;
        }
        if other_linux && cond.contains("target_os=\"linux\"") {
            return true;
        }
        if other_unix && (cond == "unix" || cond.contains("target_family=\"unix\"")) {
            return true;
        }
    }
    false
}

fn find_matching_paren(s: &str) -> Option<usize> {
    let mut depth = 1usize;
    for (i, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Marks lines inside `#[cfg(test)]` modules or items so references there are tracked as test-only.
fn mark_cfg_test_lines(masked: &str) -> Vec<bool> {
    let lines: Vec<&str> = masked.split('\n').collect();
    let mut is_test = vec![false; lines.len()];
    let mut pending_cfg_test = false;
    let mut active_depth: Option<i32> = None;
    let mut brace_depth = 0i32;

    for (idx, line) in lines.iter().enumerate() {
        let compact: String = line.chars().filter(|c| !c.is_whitespace()).collect();
        if compact.contains("#[cfg(test)]") {
            pending_cfg_test = true;
            is_test[idx] = true;
            continue;
        }
        let opens = line.bytes().filter(|&b| b == b'{').count() as i32;
        let closes = line.bytes().filter(|&b| b == b'}').count() as i32;

        if pending_cfg_test {
            is_test[idx] = true;
            if opens > 0 {
                active_depth = Some(brace_depth);
                pending_cfg_test = false;
            } else if compact.ends_with(';') {
                pending_cfg_test = false;
            }
        } else if active_depth.is_some() {
            is_test[idx] = true;
        }

        brace_depth += opens - closes;
        if let Some(target) = active_depth
            && brace_depth <= target
        {
            active_depth = None;
        }
    }
    is_test
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ks-codesweep-rust-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn rust_checks_and_lookalikes() {
        let dir = temp_dir("checks");
        fs::create_dir_all(dir.join("src")).unwrap();
        let src = r#"// dbg!(1) and todo!() in comments must be ignored
pub fn used_in_prod() {
    let s = "dbg!(2) todo!()";
    let _msg = s;
    let _ = helper_call();
}

pub fn unused_everywhere() {
    dbg!(42);
    todo!();
}

pub fn only_in_test() {}

pub struct UnusedStruct;

pub enum UnusedEnum { A }

#[allow(dead_code, reason = "kept for plugin API")]
pub fn allowed_dead() {}

#[cfg(windows)]
pub fn windows_only() {}

#[cfg(target_os = "macos")]
pub fn macos_only() {}

fn helper_call() -> Result<i32, ()> {
    used_in_prod();
    Ok(1)
}

fn consume() -> Result<(), ()> {
    let Ok(_plan) = helper_call() else { return Err(()); };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn t() {
        only_in_test();
        consume().unwrap();
    }
}
"#;
        fs::write(dir.join("src/lib.rs"), src).unwrap();

        let mac_findings = check_rust_whole_project_for_os(&dir, "macos");
        let has = |findings: &[Finding], rule: &str, name: Option<&str>| {
            findings
                .iter()
                .any(|f| f.rule == rule && f.name.as_deref() == name)
        };

        // dbg! and todo! found on real lines (not comment or string)
        assert!(mac_findings.iter().any(|f| f.rule == "rust_dbg" && f.line == 9 && f.action == "agent"));
        assert!(mac_findings.iter().any(|f| f.rule == "rust_todo" && f.line == 10 && f.action == "agent"));
        assert!(!mac_findings.iter().any(|f| f.rule == "rust_dbg" && (f.line == 1 || f.line == 3)));

        // pub items
        assert!(has(&mac_findings, "rust_unused_pub", Some("unused_everywhere")));
        assert!(has(&mac_findings, "rust_unused_pub", Some("UnusedStruct")));
        assert!(has(&mac_findings, "rust_unused_pub", Some("UnusedEnum")));
        let only_test = mac_findings
            .iter()
            .find(|f| f.rule == "rust_unused_pub" && f.name.as_deref() == Some("only_in_test"))
            .unwrap();
        assert!(only_test.message.contains("only used in tests"));
        assert!(!has(&mac_findings, "rust_unused_pub", Some("used_in_prod")));

        // discarded results
        assert!(mac_findings.iter().any(|f| f.rule == "rust_discarded_result" && f.line == 5 && f.action == "show"));
        assert!(has(&mac_findings, "rust_discarded_result", Some("_plan")));

        // look-alikes respected
        assert!(!has(&mac_findings, "rust_unused_pub", Some("allowed_dead")));
        assert!(!has(&mac_findings, "rust_unused_pub", Some("windows_only")), "cfg(windows) skipped on macOS");
        assert!(has(&mac_findings, "rust_unused_pub", Some("macos_only")), "cfg(macos) checked on macOS");

        let win_findings = check_rust_whole_project_for_os(&dir, "windows");
        assert!(!has(&win_findings, "rust_unused_pub", Some("macos_only")), "cfg(macos) skipped on Windows");
        assert!(has(&win_findings, "rust_unused_pub", Some("windows_only")), "cfg(windows) checked on Windows");

        // Changed mode skips cargo check when target_dir is None or nonexistent.
        assert!(check_rust_project_with_target(&dir, None, Mode::Changed).is_empty());
        assert!(check_rust_project_with_target(&dir, Some(&dir.join("missing-target")), Mode::Changed).is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}
