//! JSON and JSONC validation and text-preserving format (Spec 30 §2, §5):
//! - Comments and trailing commas allowed ONLY for `tsconfig*.json`, `jsconfig.json`,
//!   paths containing a `.vscode` segment, and `*.jsonc`; all other `.json` files are strict.
//! - Replaces comments and trailing commas with spaces (preserving `\n`, `\r`, and UTF-16 columns).
//! - Own key-stack scanner finds duplicate keys at any nesting depth.
//! - Text-preserving formatter keeps exact key order, exact number text, and all comments.

use std::collections::HashSet;
use std::path::Path;

use crate::{Finding, LineRange, format};

/// Returns `true` ONLY for `tsconfig*.json`, `jsconfig.json`, paths containing a `.vscode`
/// directory segment, and `*.jsonc`. All other `.json` files are checked strictly.
pub fn allows_json_comments(path: &Path) -> bool {
    if path.components().any(|c| c.as_os_str() == ".vscode") {
        return true;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".jsonc")
        || lower == "jsconfig.json"
        || (lower.starts_with("tsconfig") && lower.ends_with(".json"))
}

/// Replaces `//` line comments, `/* ... */` block comments, and trailing commas before
/// `}` or `]` outside strings with ASCII spaces, preserving `\n`, `\r`, and UTF-16 column offsets.
pub fn mask_jsonc_to_spaces(text: &str) -> String {
    let mut chars: Vec<char> = text.chars().collect();
    let len = chars.len();
    let mut i = 0usize;

    // Pass 1: mask line and block comments outside strings.
    while i < len {
        let ch = chars[i];
        if ch == '"' {
            i += 1;
            while i < len {
                if chars[i] == '\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if chars[i] == '"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if ch == '/' && i + 1 < len && chars[i + 1] == '/' {
            chars[i] = ' ';
            chars[i + 1] = ' ';
            i += 2;
            while i < len && chars[i] != '\n' && chars[i] != '\r' {
                chars[i] = ' ';
                i += 1;
            }
            continue;
        }
        if ch == '/' && i + 1 < len && chars[i + 1] == '*' {
            chars[i] = ' ';
            chars[i + 1] = ' ';
            i += 2;
            while i < len {
                if chars[i] == '*' && i + 1 < len && chars[i + 1] == '/' {
                    chars[i] = ' ';
                    chars[i + 1] = ' ';
                    i += 2;
                    break;
                }
                if chars[i] != '\n' && chars[i] != '\r' {
                    chars[i] = ' ';
                }
                i += 1;
            }
            continue;
        }
        i += 1;
    }

    // Pass 2: mask trailing commas before `}` or `]` (ignoring whitespace/masked comments),
    // but only after a value (never mask invalid commas after `:`, `{`, `[`, or `,`).
    let mut out = String::with_capacity(text.len());
    let mut j = 0usize;
    let mut in_string = false;
    let mut last_non_ws: Option<char> = None;
    while j < len {
        let ch = chars[j];
        if in_string {
            out.push(ch);
            if ch == '\\' && j + 1 < len {
                out.push(chars[j + 1]);
                j += 2;
                continue;
            }
            if ch == '"' {
                in_string = false;
                last_non_ws = Some('"');
            }
            j += 1;
            continue;
        }
        if ch == '"' {
            in_string = true;
            out.push(ch);
            j += 1;
            continue;
        }
        if ch == ',' {
            let after_value = !matches!(last_non_ws, None | Some(':') | Some('{') | Some('[') | Some(','));
            let mut k = j + 1;
            while k < len && chars[k].is_whitespace() {
                k += 1;
            }
            if after_value && k < len && (chars[k] == '}' || chars[k] == ']') {
                out.push(' ');
                j += 1;
                continue;
            }
        }
        if !ch.is_whitespace() {
            last_non_ws = Some(ch);
        }
        out.push(ch);
        j += 1;
    }

    // Preserve exact UTF-16 column count if non-BMP chars existed in comments:
    // rebuild from original text matching UTF-16 lengths for masked comment spans.
    preserve_utf16_columns(text, &out)
}

fn preserve_utf16_columns(original: &str, masked_chars: &str) -> String {
    if original.len() == masked_chars.len() {
        return masked_chars.to_owned();
    }
    let mut out = String::with_capacity(original.len());
    for (orig, mask) in original.chars().zip(masked_chars.chars()) {
        if orig != mask && mask == ' ' {
            for _ in 0..orig.len_utf16() {
                out.push(' ');
            }
        } else {
            out.push(mask);
        }
    }
    out
}

/// Validates JSON/JSONC syntax and scans for duplicate object keys at any nesting depth.
pub fn check_json(path: &Path, text: &str) -> Vec<Finding> {
    let file_str = path.to_string_lossy().replace('\\', "/");
    let check_text = if allows_json_comments(path) {
        mask_jsonc_to_spaces(text)
    } else {
        text.to_owned()
    };

    if let Err(err) = serde_json::from_str::<serde_json::Value>(&check_text) {
        let line = err.line().max(1);
        return vec![Finding {
            file: file_str,
            line,
            rule: "syntax_error".into(),
            name: None,
            message: format!("This file has a mistake near line {line}."),
            action: "agent".into(),
        }];
    }

    find_duplicate_keys(&file_str, &check_text)
}

enum Container {
    Object {
        seen: HashSet<String>,
        expecting_key: bool,
        pending_colon: bool,
        expecting_value: bool,
    },
    Array,
}

fn find_duplicate_keys(file: &str, json: &str) -> Vec<Finding> {
    let mut findings = Vec::new();
    let bytes = json.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut stack: Vec<Container> = Vec::new();

    while i < len {
        let b = bytes[i];
        match b {
            b'\n' => {
                line += 1;
                i += 1;
            }
            b' ' | b'\t' | b'\r' => {
                i += 1;
            }
            b'{' => {
                if let Some(Container::Object { expecting_value, .. }) = stack.last_mut() {
                    *expecting_value = false;
                }
                stack.push(Container::Object {
                    seen: HashSet::new(),
                    expecting_key: true,
                    pending_colon: false,
                    expecting_value: false,
                });
                i += 1;
            }
            b'}' => {
                stack.pop();
                i += 1;
            }
            b'[' => {
                if let Some(Container::Object { expecting_value, .. }) = stack.last_mut() {
                    *expecting_value = false;
                }
                stack.push(Container::Array);
                i += 1;
            }
            b']' => {
                stack.pop();
                i += 1;
            }
            b':' => {
                if let Some(Container::Object {
                    pending_colon,
                    expecting_value,
                    ..
                }) = stack.last_mut()
                {
                    *pending_colon = false;
                    *expecting_value = true;
                }
                i += 1;
            }
            b',' => {
                if let Some(Container::Object {
                    expecting_key,
                    pending_colon,
                    expecting_value,
                    ..
                }) = stack.last_mut()
                {
                    *expecting_key = true;
                    *pending_colon = false;
                    *expecting_value = false;
                }
                i += 1;
            }
            b'"' => {
                let start = i;
                let key_line = line;
                i += 1;
                while i < len {
                    if bytes[i] == b'\\' && i + 1 < len {
                        if bytes[i + 1] == b'\n' {
                            line += 1;
                        }
                        i += 2;
                        continue;
                    }
                    if bytes[i] == b'"' {
                        i += 1;
                        break;
                    }
                    if bytes[i] == b'\n' {
                        line += 1;
                    }
                    i += 1;
                }
                let raw = &json[start..i];
                if let Some(Container::Object {
                    seen,
                    expecting_key,
                    pending_colon,
                    expecting_value,
                }) = stack.last_mut()
                {
                    if *expecting_key {
                        let key = serde_json::from_str::<String>(raw)
                            .unwrap_or_else(|_| raw.trim_matches('"').to_owned());
                        if !seen.insert(key.clone()) {
                            findings.push(Finding {
                                file: file.into(),
                                line: key_line,
                                rule: "duplicate_key".into(),
                                name: Some(key.clone()),
                                message: format!("The key `{key}` appears more than once."),
                                action: "agent".into(),
                            });
                        }
                        *expecting_key = false;
                        *pending_colon = true;
                    } else if *expecting_value {
                        *expecting_value = false;
                    }
                }
            }
            _ => {
                if let Some(Container::Object { expecting_value, .. }) = stack.last_mut()
                    && *expecting_value
                {
                    *expecting_value = false;
                }
                i += 1;
            }
        }
    }

    findings
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokKind {
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Colon,
    Comma,
    String,
    Scalar,
    LineComment,
    BlockComment,
    Newline,
    Space,
}

#[derive(Debug, Clone)]
struct Token<'a> {
    kind: TokKind,
    text: &'a str,
}

fn tokenize_jsonc(text: &str) -> Vec<Token<'_>> {
    let mut tokens = Vec::new();
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len {
        let b = bytes[i];
        match b {
            b'{' => {
                tokens.push(Token { kind: TokKind::LBrace, text: &text[i..i + 1] });
                i += 1;
            }
            b'}' => {
                tokens.push(Token { kind: TokKind::RBrace, text: &text[i..i + 1] });
                i += 1;
            }
            b'[' => {
                tokens.push(Token { kind: TokKind::LBracket, text: &text[i..i + 1] });
                i += 1;
            }
            b']' => {
                tokens.push(Token { kind: TokKind::RBracket, text: &text[i..i + 1] });
                i += 1;
            }
            b':' => {
                tokens.push(Token { kind: TokKind::Colon, text: &text[i..i + 1] });
                i += 1;
            }
            b',' => {
                tokens.push(Token { kind: TokKind::Comma, text: &text[i..i + 1] });
                i += 1;
            }
            b'\r' => {
                if i + 1 < len && bytes[i + 1] == b'\n' {
                    tokens.push(Token { kind: TokKind::Newline, text: "\n" });
                    i += 2;
                } else {
                    tokens.push(Token { kind: TokKind::Newline, text: "\n" });
                    i += 1;
                }
            }
            b'\n' => {
                tokens.push(Token { kind: TokKind::Newline, text: "\n" });
                i += 1;
            }
            b' ' | b'\t' => {
                let start = i;
                while i < len && matches!(bytes[i], b' ' | b'\t') {
                    i += 1;
                }
                tokens.push(Token { kind: TokKind::Space, text: &text[start..i] });
            }
            b'"' => {
                let start = i;
                i += 1;
                while i < len {
                    if bytes[i] == b'\\' && i + 1 < len {
                        i += 2;
                        continue;
                    }
                    if bytes[i] == b'"' {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                tokens.push(Token { kind: TokKind::String, text: &text[start..i] });
            }
            b'/' if i + 1 < len && bytes[i + 1] == b'/' => {
                let start = i;
                i += 2;
                while i < len && bytes[i] != b'\n' && bytes[i] != b'\r' {
                    i += 1;
                }
                tokens.push(Token { kind: TokKind::LineComment, text: &text[start..i] });
            }
            b'/' if i + 1 < len && bytes[i + 1] == b'*' => {
                let start = i;
                i += 2;
                while i < len {
                    if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                        i += 2;
                        break;
                    }
                    i += 1;
                }
                tokens.push(Token { kind: TokKind::BlockComment, text: &text[start..i] });
            }
            _ => {
                let start = i;
                while i < len
                    && !matches!(
                        bytes[i],
                        b'{' | b'}'
                            | b'['
                            | b']'
                            | b':'
                            | b','
                            | b'"'
                            | b' '
                            | b'\t'
                            | b'\n'
                            | b'\r'
                            | b'/'
                    )
                {
                    i += 1;
                }
                if i == start {
                    i += text[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
                }
                tokens.push(Token { kind: TokKind::Scalar, text: &text[start..i] });
            }
        }
    }

    tokens
}

/// Text-preserving JSON/JSONC formatter:
/// adjusts indentation, spaces after `:` and `,`, trailing spaces, and line ends (`\n`).
/// Keeps exact key order, exact number text (`1.00`, `1e5`), and all comments intact.
/// Returns `None` if the input has a syntax error or is already formatted.
pub fn format_json(
    path: &Path,
    text: &str,
    indent_unit: &str,
    changed_lines: Option<&[LineRange]>,
) -> Option<String> {
    let check_text = if allows_json_comments(path) {
        mask_jsonc_to_spaces(text)
    } else {
        text.to_owned()
    };
    if serde_json::from_str::<serde_json::Value>(&check_text).is_err() {
        return None;
    }

    let unit = if indent_unit.is_empty() { "  " } else { indent_unit };
    let tokens = tokenize_jsonc(text);
    let mut out = String::with_capacity(text.len() + 16);
    let mut depth = 0usize;
    let mut at_line_start = true;
    let mut pending_space = false;

    for (idx, tok) in tokens.iter().enumerate() {
        let next_non_space = tokens[idx + 1..]
            .iter()
            .find(|t| t.kind != TokKind::Space)
            .map(|t| t.kind);

        match tok.kind {
            TokKind::Space => {
                // Spaces are recomputed cleanly based on tokens around them.
            }
            TokKind::Newline => {
                // Trim trailing spaces automatically by dropping pending_space.
                pending_space = false;
                out.push('\n');
                at_line_start = true;
            }
            TokKind::RBrace | TokKind::RBracket => {
                depth = depth.saturating_sub(1);
                if at_line_start {
                    for _ in 0..depth {
                        out.push_str(unit);
                    }
                    at_line_start = false;
                }
                pending_space = false;
                out.push_str(tok.text);
            }
            TokKind::LBrace | TokKind::LBracket => {
                if at_line_start {
                    for _ in 0..depth {
                        out.push_str(unit);
                    }
                    at_line_start = false;
                } else if pending_space {
                    out.push(' ');
                }
                pending_space = false;
                out.push_str(tok.text);
                depth += 1;
            }
            TokKind::Colon => {
                pending_space = false;
                out.push(':');
                if !matches!(next_non_space, Some(TokKind::Newline) | None) {
                    pending_space = true;
                }
            }
            TokKind::Comma => {
                pending_space = false;
                out.push(',');
                if !matches!(next_non_space, Some(TokKind::Newline) | Some(TokKind::RBrace) | Some(TokKind::RBracket) | None) {
                    pending_space = true;
                }
            }
            TokKind::String | TokKind::Scalar => {
                if at_line_start {
                    for _ in 0..depth {
                        out.push_str(unit);
                    }
                    at_line_start = false;
                } else if pending_space {
                    out.push(' ');
                }
                pending_space = false;
                out.push_str(tok.text);
            }
            TokKind::LineComment | TokKind::BlockComment => {
                if at_line_start {
                    for _ in 0..depth {
                        out.push_str(unit);
                    }
                    at_line_start = false;
                } else if !out.ends_with(' ') && !out.ends_with('\n') && !out.is_empty() {
                    out.push(' ');
                }
                pending_space = false;
                if tok.kind == TokKind::BlockComment {
                    // Normalize CRLF inside block comments without losing content.
                    out.push_str(&tok.text.replace("\r\n", "\n").replace('\r', "\n"));
                    // Update line start state if comment had newline? Block comment ends with `*/`.
                    if !matches!(next_non_space, Some(TokKind::Newline) | Some(TokKind::Comma) | Some(TokKind::Colon) | Some(TokKind::RBrace) | Some(TokKind::RBracket) | None) {
                        pending_space = true;
                    }
                } else {
                    out.push_str(tok.text.trim_end_matches([' ', '\t']));
                }
            }
        }
    }

    // Ensure a single trailing newline.
    let trimmed = out.trim_end_matches('\n');
    let mut final_out = if trimmed.is_empty() {
        String::new()
    } else {
        format!("{trimmed}\n")
    };

    if let Some(ranges) = changed_lines {
        final_out = format::merge_changed_lines(text, &final_out, ranges);
    }

    if final_out != text && format::only_whitespace_changed(text, &final_out) {
        Some(final_out)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_and_jsonc_checks_and_format() {
        // Strict JSON rejects comments and trailing commas.
        let strict_path = Path::new("data.json");
        assert!(!allows_json_comments(strict_path));
        let with_comment = "{\n  // not allowed\n  \"a\": 1\n}\n";
        let errs = check_json(strict_path, with_comment);
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0].rule, "syntax_error");

        let with_trailing = "{\n  \"a\": 1,\n}\n";
        let errs_t = check_json(strict_path, with_trailing);
        assert_eq!(errs_t.len(), 1);
        assert_eq!(errs_t[0].rule, "syntax_error");

        // JSONC-allowed files accept comments and trailing commas, keeping exact line numbers.
        for ok_path in [
            "tsconfig.json",
            "tsconfig.app.json",
            "jsconfig.json",
            ".vscode/settings.json",
            "config.jsonc",
        ] {
            assert!(allows_json_comments(Path::new(ok_path)), "{ok_path} should allow JSONC");
        }
        let jsonc = "{\n  // हिंदी 😀 comment\n  \"a\": 1,\n  \"b\": 1.00,\n  \"c\": 1e5,\n  \"a\": 2,\n}\n";
        let dup_findings = check_json(Path::new("tsconfig.json"), jsonc);
        assert_eq!(dup_findings.len(), 1);
        assert_eq!(dup_findings[0].rule, "duplicate_key");
        assert_eq!(dup_findings[0].name.as_deref(), Some("a"));
        assert_eq!(dup_findings[0].line, 6);
        assert_eq!(dup_findings[0].action, "agent");

        // UTF-16 column preservation check for Hindi + emoji inside comment.
        let masked = mask_jsonc_to_spaces(jsonc);
        assert_eq!(
            jsonc.lines().nth(1).unwrap().encode_utf16().count(),
            masked.lines().nth(1).unwrap().encode_utf16().count(),
            "UTF-16 column length must stay exact after masking"
        );
        assert_eq!(jsonc.lines().count(), masked.lines().count());

        // Broken JSONC still reports the exact line number.
        let broken_jsonc = "{\n  // line 2\n  \"a\": ,\n}\n";
        let broken_err = check_json(Path::new("config.jsonc"), broken_jsonc);
        assert_eq!(broken_err.len(), 1);
        assert_eq!(broken_err[0].rule, "syntax_error");
        assert_eq!(broken_err[0].line, 3);

        // Text-preserving format keeps exact key order, exact numbers, and comments.
        let messy = "{\r\n// top comment   \r\n\"z\":1.00 ,\"a\":1e5,   \r\n}";
        let formatted = format_json(Path::new("tsconfig.json"), messy, "  ", None).unwrap();
        assert!(format::only_whitespace_changed(messy, &formatted));
        assert!(formatted.contains("// top comment\n"));
        assert!(formatted.contains("\"z\": 1.00, \"a\": 1e5,\n"));
        assert!(formatted.find("\"z\"").unwrap() < formatted.find("\"a\"").unwrap());
        assert!(!formatted.contains('\r'));
        assert!(formatted.ends_with('\n') && !formatted.ends_with("\n\n"));
    }
}
