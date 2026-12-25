//! Safe code formatter for Spec 30 §4.
//! Guarantees by construction that only whitespace changes: any candidate edit failing
//! [`only_whitespace_changed`] is rejected and the original text is returned unchanged.

use std::collections::BTreeMap;
use std::path::Path;

use tree_sitter::{Node, Tree};

use crate::{Lang, LineRange};

/// Returns true when stripping all whitespace from `before` and `after` yields the exact same sequence.
pub fn only_whitespace_changed(before: &str, after: &str) -> bool {
    before
        .chars()
        .filter(|c| !c.is_whitespace())
        .eq(after.chars().filter(|c| !c.is_whitespace()))
}

/// Checks whether the project configures Prettier, ESLint, or Biome.
/// When detected, formatting stays off while checks continue to run.
pub fn detect_external_formatter(folder: &Path) -> bool {
    const CONFIG_FILES: &[&str] = &[
        ".prettierrc",
        ".prettierrc.json",
        ".prettierrc.yml",
        ".prettierrc.yaml",
        ".prettierrc.js",
        ".prettierrc.cjs",
        ".prettierrc.mjs",
        ".prettierrc.toml",
        "prettier.config.js",
        "prettier.config.cjs",
        "prettier.config.mjs",
        "prettier.config.ts",
        ".eslintrc",
        ".eslintrc.json",
        ".eslintrc.yml",
        ".eslintrc.yaml",
        ".eslintrc.js",
        ".eslintrc.cjs",
        "eslint.config.js",
        "eslint.config.mjs",
        "eslint.config.cjs",
        "eslint.config.ts",
        "biome.json",
        "biome.jsonc",
    ];
    if CONFIG_FILES.iter().any(|name| folder.join(name).is_file()) {
        return true;
    }
    let pkg = folder.join("package.json");
    if let Ok(text) = std::fs::read_to_string(pkg)
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&text)
        && (val.get("prettier").is_some() || val.get("eslintConfig").is_some())
    {
        return true;
    }
    false
}

/// Returns `true` for extensions that receive light formatting (trim trailing spaces + final newline).
pub fn is_light_format_extension(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "kt" | "kts"
            | "sh"
            | "bash"
            | "zsh"
            | "yml"
            | "yaml"
            | "xml"
            | "c"
            | "cc"
            | "cpp"
            | "h"
            | "hpp"
            | "css"
            | "html"
            | "toml"
    )
}

fn is_markdown_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "md" | "markdown"))
}

#[derive(Debug, Clone, Default)]
struct EditorConfig {
    indent_style: Option<IndentStyle>,
    indent_size: Option<usize>,
    trim_trailing_whitespace: Option<bool>,
    insert_final_newline: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IndentStyle {
    Tab,
    Space,
}

/// Reads `.editorconfig` files from `file`'s parent up to `root_folder`.
fn load_editorconfig(root_folder: &Path, file: &Path) -> EditorConfig {
    let mut dirs = Vec::new();
    let mut cur = file.parent();
    while let Some(dir) = cur {
        dirs.push(dir.to_path_buf());
        if dir == root_folder {
            break;
        }
        cur = dir.parent();
    }

    let mut cfg = EditorConfig::default();
    let file_name = file.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let file_ext = file.extension().and_then(|e| e.to_str()).unwrap_or("");

    // Apply from furthest ancestor down so closer `.editorconfig` files win.
    for dir in dirs.into_iter().rev() {
        let path = dir.join(".editorconfig");
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        let mut section_matches = false;
        let mut in_section = false;
        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                in_section = true;
                section_matches = editorconfig_glob_matches(&line[1..line.len() - 1], file_name, file_ext);
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_ascii_lowercase();
            if !in_section {
                if key == "root" && val == "true" {
                    cfg = EditorConfig::default();
                }
                continue;
            }
            if !section_matches {
                continue;
            }
            match key.as_str() {
                "indent_style" if val == "tab" => cfg.indent_style = Some(IndentStyle::Tab),
                "indent_style" if val == "space" => cfg.indent_style = Some(IndentStyle::Space),
                "indent_size" => {
                    if let Ok(n) = val.parse::<usize>()
                        && n > 0
                        && n <= 8
                    {
                        cfg.indent_size = Some(n);
                    }
                }
                "trim_trailing_whitespace" if val == "true" => cfg.trim_trailing_whitespace = Some(true),
                "trim_trailing_whitespace" if val == "false" => cfg.trim_trailing_whitespace = Some(false),
                "insert_final_newline" if val == "true" => cfg.insert_final_newline = Some(true),
                "insert_final_newline" if val == "false" => cfg.insert_final_newline = Some(false),
                _ => {}
            }
        }
    }
    cfg
}

fn editorconfig_glob_matches(pattern: &str, file_name: &str, file_ext: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    if let Some(inner) = pattern.strip_prefix("*.{").and_then(|s| s.strip_suffix('}')) {
        return inner.split(',').any(|ext| ext.trim().eq_ignore_ascii_case(file_ext));
    }
    if let Some(ext) = pattern.strip_prefix("*.") {
        return ext.eq_ignore_ascii_case(file_ext);
    }
    pattern == file_name
}

/// Detects the indent unit string (tabs or spaces) from `.editorconfig` or file majority.
fn detect_indent_unit(text: &str, cfg: &EditorConfig) -> String {
    if let Some(style) = cfg.indent_style {
        return match style {
            IndentStyle::Tab => "\t".into(),
            IndentStyle::Space => " ".repeat(cfg.indent_size.unwrap_or(2)),
        };
    }
    let mut tab_lines = 0usize;
    let mut space_lines = 0usize;
    let mut space_widths: BTreeMap<usize, usize> = BTreeMap::new();
    let mut prev_spaces = 0usize;

    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        if line.starts_with('\t') {
            tab_lines += 1;
            prev_spaces = 0;
        } else {
            let spaces = line.bytes().take_while(|b| *b == b' ').count();
            if spaces > 0 {
                space_lines += 1;
                if spaces > prev_spaces {
                    let delta = spaces - prev_spaces;
                    if matches!(delta, 2 | 4) {
                        *space_widths.entry(delta).or_default() += 1;
                    }
                }
            }
            prev_spaces = spaces;
        }
    }

    if tab_lines > space_lines {
        return "\t".into();
    }
    let width = cfg
        .indent_size
        .or_else(|| {
            space_widths
                .into_iter()
                .max_by_key(|&(w, count)| (count, std::cmp::Reverse(w)))
                .map(|(w, _)| w)
        })
        .unwrap_or(2);
    " ".repeat(width)
}

/// Formats `original` according to language rules and optional changed line ranges.
/// Returns `None` if formatting is skipped (e.g., Markdown) or refused by safety verification.
pub fn format_text(
    root_folder: &Path,
    file: &Path,
    lang: Lang,
    original: &str,
    tree: Option<&Tree>,
    changed_lines: Option<&[LineRange]>,
) -> Option<String> {
    if lang == Lang::Markdown || is_markdown_path(file) {
        return None;
    }

    let cfg = load_editorconfig(root_folder, file);
    let trim_trailing = cfg.trim_trailing_whitespace.unwrap_or(true);
    let final_newline = cfg.insert_final_newline.unwrap_or(true);

    let candidate = if lang.is_js_like() {
        let protected = tree
            .map(|t| collect_protected_ranges(t.root_node()))
            .unwrap_or_default();
        let unit = detect_indent_unit(original, &cfg);
        let spaced = if let Some(t) = tree {
            apply_js_spacing(original, t.root_node(), changed_lines)
        } else {
            original.to_owned()
        };
        let re_protected = lang.parse(&spaced).map(|t| collect_protected_ranges(t.root_node())).unwrap_or(protected);
        let indented = reindent_js(&spaced, &unit, &re_protected, changed_lines);
        light_format(&indented, &re_protected, trim_trailing, true, final_newline, changed_lines)
    } else if lang == Lang::Python {
        let protected = tree
            .map(|t| collect_protected_ranges(t.root_node()))
            .unwrap_or_default();
        light_format(original, &protected, trim_trailing, true, final_newline, changed_lines)
    } else if is_light_format_extension(file) {
        if file
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("toml"))
        {
            return crate::toml_support::format_toml(original, changed_lines);
        }
        light_format(original, &[], trim_trailing, false, final_newline, changed_lines)
    } else {
        return None;
    };

    if only_whitespace_changed(original, &candidate) {
        Some(candidate)
    } else {
        None
    }
}

/// Merges `formatted` onto `original`, keeping only lines inside `changed_lines` (1-indexed).
pub fn merge_changed_lines(original: &str, formatted: &str, changed_lines: &[LineRange]) -> String {
    let orig_lines: Vec<&str> = original.split('\n').collect();
    let fmt_lines: Vec<&str> = formatted.split('\n').collect();
    if orig_lines.len() != fmt_lines.len() {
        // Line counts differ (e.g., blank line collapsing): return original if unsafe to merge line-by-line.
        return original.to_owned();
    }
    let mut out = Vec::with_capacity(orig_lines.len());
    for (idx, (orig, fmt)) in orig_lines.iter().zip(fmt_lines.iter()).enumerate() {
        let line_no = idx + 1;
        if line_in_ranges(line_no, Some(changed_lines)) {
            out.push(*fmt);
        } else {
            out.push(*orig);
        }
    }
    out.join("\n")
}

fn line_in_ranges(line_no: usize, ranges: Option<&[LineRange]>) -> bool {
    match ranges {
        None => true,
        Some(rs) => rs.iter().any(|r| line_no >= r.start && line_no <= r.end),
    }
}

/// Collects byte ranges of strings, templates, comments, regexes, and JSX text so they are never modified.
fn collect_protected_ranges(root: Node<'_>) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if matches!(
            node.kind(),
            "string" | "string_fragment" | "template_string" | "template_chars" | "comment" | "regex" | "jsx_text"
        ) {
            ranges.push((node.start_byte(), node.end_byte()));
            continue;
        }
        for i in (0..node.child_count()).rev() {
            if let Some(child) = node.child(i) {
                stack.push(child);
            }
        }
    }
    ranges.sort_unstable();
    ranges
}

fn inside_protected(byte: usize, protected: &[(usize, usize)]) -> bool {
    protected.iter().any(|&(s, e)| byte > s && byte < e)
}

/// Applies spaces around JS/TS binary/assignment/arrow operators and after commas,
/// strictly using tree-sitter syntax nodes and leaving strings/comments/JSX text untouched.
fn apply_js_spacing(text: &str, root: Node<'_>, changed_lines: Option<&[LineRange]>) -> String {
    // Collect edits as (start_byte, end_byte, replacement_str) where every edit replaces whitespace ONLY.
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let bytes = text.as_bytes();

    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        let line_no = node.start_position().row + 1;
        if matches!(
            node.kind(),
            "string" | "template_string" | "comment" | "regex" | "jsx_text"
        ) {
            continue;
        }
        match node.kind() {
            "binary_expression" | "assignment_expression" | "augmented_assignment_expression" => {
                if line_in_ranges(line_no, changed_lines)
                    && let Some(op) = node.child_by_field_name("operator")
                {
                    ensure_space_before(bytes, op.start_byte(), &mut edits);
                    ensure_space_after(bytes, op.end_byte(), &mut edits);
                }
            }
            "variable_declarator" | "assignment_pattern" => {
                if line_in_ranges(line_no, changed_lines) {
                    let mut c = node.walk();
                    for child in node.children(&mut c) {
                        if child.kind() == "=" {
                            ensure_space_before(bytes, child.start_byte(), &mut edits);
                            ensure_space_after(bytes, child.end_byte(), &mut edits);
                            break;
                        }
                    }
                }
            }
            "ternary_expression" => {
                if line_in_ranges(line_no, changed_lines) {
                    let mut c = node.walk();
                    for child in node.children(&mut c) {
                        if matches!(child.kind(), "?" | ":") {
                            ensure_space_before(bytes, child.start_byte(), &mut edits);
                            ensure_space_after(bytes, child.end_byte(), &mut edits);
                        }
                    }
                }
            }
            "arrow_function" => {
                if line_in_ranges(line_no, changed_lines) {
                    let mut c = node.walk();
                    for child in node.children(&mut c) {
                        if child.kind() == "=>" {
                            ensure_space_before(bytes, child.start_byte(), &mut edits);
                            ensure_space_after(bytes, child.end_byte(), &mut edits);
                            break;
                        }
                    }
                }
            }
            "," if line_in_ranges(line_no, changed_lines) => {
                trim_space_before(bytes, node.start_byte(), &mut edits);
                ensure_space_after_comma(bytes, node.end_byte(), &mut edits);
            }
            _ => {}
        }
        for i in (0..node.child_count()).rev() {
            if let Some(child) = node.child(i) {
                stack.push(child);
            }
        }
    }

    // Apply non-overlapping edits from right to left.
    edits.sort_by_key(|e| (std::cmp::Reverse(e.0), std::cmp::Reverse(e.1)));
    let mut out = text.to_owned();
    let mut last_start = usize::MAX;
    for (s, e, rep) in edits {
        if e > last_start || s > e || e > out.len() {
            continue;
        }
        if !out.is_char_boundary(s) || !out.is_char_boundary(e) {
            continue;
        }
        if out[s..e] == *rep {
            last_start = s;
            continue;
        }
        // Only ever replace whitespace with whitespace.
        if out[s..e].chars().all(|c| c.is_whitespace()) && rep.chars().all(|c| c.is_whitespace()) {
            out.replace_range(s..e, &rep);
            last_start = s;
        }
    }
    out
}

fn ensure_space_before(bytes: &[u8], pos: usize, edits: &mut Vec<(usize, usize, String)>) {
    let mut s = pos;
    while s > 0 && (bytes[s - 1] == b' ' || bytes[s - 1] == b'\t') {
        s -= 1;
    }
    if s > 0 && bytes[s - 1] == b'\n' {
        return;
    }
    edits.push((s, pos, " ".into()));
}

fn ensure_space_after(bytes: &[u8], pos: usize, edits: &mut Vec<(usize, usize, String)>) {
    let mut e = pos;
    while e < bytes.len() && (bytes[e] == b' ' || bytes[e] == b'\t') {
        e += 1;
    }
    if e < bytes.len() && (bytes[e] == b'\n' || bytes[e] == b'\r') {
        return;
    }
    edits.push((pos, e, " ".into()));
}

fn trim_space_before(bytes: &[u8], pos: usize, edits: &mut Vec<(usize, usize, String)>) {
    let mut s = pos;
    while s > 0 && (bytes[s - 1] == b' ' || bytes[s - 1] == b'\t') {
        s -= 1;
    }
    if s < pos && s > 0 && bytes[s - 1] != b'\n' {
        edits.push((s, pos, String::new()));
    }
}

fn ensure_space_after_comma(bytes: &[u8], pos: usize, edits: &mut Vec<(usize, usize, String)>) {
    let mut e = pos;
    while e < bytes.len() && (bytes[e] == b' ' || bytes[e] == b'\t') {
        e += 1;
    }
    if e >= bytes.len() || matches!(bytes[e], b'\n' | b'\r' | b')' | b']' | b'}') {
        return;
    }
    edits.push((pos, e, " ".into()));
}

/// Indents JS/TS/JSX lines by brace/bracket/paren depth outside protected literals/comments/JSX text.
fn reindent_js(
    text: &str,
    unit: &str,
    protected: &[(usize, usize)],
    changed_lines: Option<&[LineRange]>,
) -> String {
    let mut depth = 0usize;
    let mut out = String::with_capacity(text.len());
    let mut offset = 0usize;
    let parts: Vec<&str> = text.split('\n').collect();

    for (idx, raw_line) in parts.iter().enumerate() {
        let line_no = idx + 1;
        let line_start = offset;
        offset += raw_line.len() + 1;

        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let cr = if raw_line.ends_with('\r') { "\r" } else { "" };
        let trimmed = line.trim_start_matches([' ', '\t']);

        // Never reindent lines that start inside a multiline string/template/comment/JSX text.
        let starts_protected = inside_protected(line_start, protected);

        // Dedent before a line that begins with closing delimiters.
        let mut leading_closes = 0usize;
        if !starts_protected {
            for ch in trimmed.chars() {
                if matches!(ch, '}' | ']' | ')') {
                    leading_closes += 1;
                } else {
                    break;
                }
            }
        }
        let effective_depth = depth.saturating_sub(leading_closes);

        if starts_protected || trimmed.is_empty() || !line_in_ranges(line_no, changed_lines) {
            out.push_str(raw_line);
        } else {
            for _ in 0..effective_depth {
                out.push_str(unit);
            }
            out.push_str(trimmed);
            out.push_str(cr);
        }

        if idx + 1 < parts.len() {
            out.push('\n');
        }

        // Update depth by scanning non-protected delimiters on this line.
        for (bi, ch) in line.char_indices() {
            if inside_protected(line_start + bi, protected) {
                continue;
            }
            match ch {
                '{' | '[' | '(' => depth += 1,
                '}' | ']' | ')' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
    }

    out
}

/// Applies the light formatting rules:
/// 1. Trim trailing spaces on lines (outside protected ranges)
/// 2. Optionally collapse multiple blank lines to at most one in a row (outside protected ranges)
/// 3. Single trailing newline at end of file
fn light_format(
    text: &str,
    protected: &[(usize, usize)],
    trim_trailing: bool,
    collapse_blank_lines: bool,
    final_newline: bool,
    changed_lines: Option<&[LineRange]>,
) -> String {
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut result_lines: Vec<String> = Vec::new();
    let mut blank_run = 0usize;
    let mut offset = 0usize;

    let raw_without_trailing_nl = text.trim_end_matches(['\r', '\n']);
    if raw_without_trailing_nl.is_empty() {
        return text.to_owned();
    }

    for (idx, raw_line) in raw_without_trailing_nl.split('\n').enumerate() {
        let line_no = idx + 1;
        let line_start = offset;
        let line_end = line_start + raw_line.len();
        offset = line_end + 1;

        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let in_protected = inside_protected(line_start, protected)
            || inside_protected(line_end.saturating_sub(1), protected);
        let is_blank = line.trim().is_empty();
        let editable = !in_protected && line_in_ranges(line_no, changed_lines);

        if is_blank && !in_protected {
            blank_run += 1;
            if collapse_blank_lines && editable && blank_run > 1 {
                continue;
            }
            result_lines.push(if editable && trim_trailing {
                String::new()
            } else {
                line.to_owned()
            });
        } else {
            blank_run = 0;
            if editable && trim_trailing {
                result_lines.push(line.trim_end_matches([' ', '\t']).to_owned());
            } else {
                result_lines.push(line.to_owned());
            }
        }
    }

    let mut out = result_lines.join(eol);
    if final_newline {
        out.push_str(eol);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_spaces_changed_across_languages() {
        let root = std::env::temp_dir().join(format!("ks-codesweep-fmt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        // JS/TS
        let js = "function f(a,b){  \nconst s=\"a+b,c\";\nreturn a+b;\n\n\n}";
        let js_tree = Lang::Js.parse(js).unwrap();
        let js_out = format_text(&root, &root.join("a.js"), Lang::Js, js, Some(&js_tree), None).unwrap();
        assert!(only_whitespace_changed(js, &js_out));
        assert!(js_out.contains("function f(a, b)"));
        assert!(js_out.contains("  const s = \"a+b,c\";"));
        assert!(!js_out.contains("\n\n\n"));

        // Python preserves indent and applies only the last 3 rules
        let py = "def f():   \n    if True:\n        return 1   \n\n\n    return 2";
        let py_tree = Lang::Python.parse(py).unwrap();
        let py_out = format_text(&root, &root.join("a.py"), Lang::Python, py, Some(&py_tree), None).unwrap();
        assert!(only_whitespace_changed(py, &py_out));
        assert!(py_out.contains("    if True:\n        return 1\n"));
        assert!(!py_out.contains("\n\n\n"));
        assert!(py_out.ends_with('\n') && !py_out.ends_with("\n\n"));

        // Light-format extensions trim trailing spaces and add single final newline
        for ext in ["kt", "kts", "sh", "bash", "zsh", "yml", "yaml", "xml", "c", "cc", "cpp", "h", "hpp", "css", "html", "toml"] {
            let sample = if ext == "toml" {
                "a = 1   \n\nb = 2  "
            } else {
                "line1   \n\n\nline2  "
            };
            let path = root.join(format!("sample.{ext}"));
            let out = format_text(&root, &path, Lang::Other, sample, None, None)
                .unwrap_or_else(|| panic!("expected light format for .{ext}"));
            assert!(only_whitespace_changed(sample, &out), "failed for .{ext}");
            assert!(!out.contains("  \n"), "trailing spaces left for .{ext}");
            assert!(out.ends_with('\n') && !out.ends_with("\n\n"), "bad final newline for .{ext}");
        }

        // Markdown is untouched
        let md = "# Title   \n\n\nBody  ";
        assert!(format_text(&root, &root.join("README.md"), Lang::Markdown, md, None, None).is_none());
        assert!(format_text(&root, &root.join("NOTES.markdown"), Lang::Other, md, None, None).is_none());

        // External formatter detection
        assert!(!detect_external_formatter(&root));
        std::fs::write(root.join("biome.json"), "{}").unwrap();
        assert!(detect_external_formatter(&root));

        let _ = std::fs::remove_dir_all(&root);
    }
}
