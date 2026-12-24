//! Concise, human-readable summaries for tool calls, with safe fallback to raw input.

use serde_json::Value;

use crate::diff;
use crate::provider::plainly;

/// Maximum characters shown in a single summary snippet or command preview.
const MAX_LINE_CHARS: usize = 120;

/// A file path (and optional 1-based line number) that a summary line can link to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileTarget {
    pub path: String,
    pub line: Option<usize>,
}

/// Human-readable form of one tool call, or the raw input when it cannot be summarized.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolSummary {
    /// One concise line plus an optional clickable file target and expandable diff or detail text.
    Readable {
        line: String,
        target: Option<FileTarget>,
        detail: Option<String>,
    },
    /// Unknown tool name or malformed JSON: keep the original input unchanged.
    Raw {
        tool: String,
        input: String,
    },
}

impl ToolSummary {
    /// The single line to show in the tool row.
    pub fn line(&self) -> &str {
        match self {
            ToolSummary::Readable { line, .. } => line,
            ToolSummary::Raw { input, .. } => input,
        }
    }

    /// Optional clickable file target for this call.
    pub fn target(&self) -> Option<&FileTarget> {
        match self {
            ToolSummary::Readable { target, .. } => target.as_ref(),
            ToolSummary::Raw { .. } => None,
        }
    }

    /// Optional expandable diff or detail text for this call.
    pub fn detail(&self) -> Option<&str> {
        match self {
            ToolSummary::Readable { detail, .. } => detail.as_deref(),
            ToolSummary::Raw { .. } => None,
        }
    }
}

/// Parses a `path` or `path:line` string into a [`FileTarget`].
///
/// Windows drive prefixes like `C:\foo.rs` are preserved rather than split on the drive colon.
pub fn parse_file_target(raw: &str) -> Option<FileTarget> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (path_part, line) = match trimmed.rsplit_once(':') {
        Some((prefix, suffix))
            if !prefix.is_empty()
                && !is_windows_drive(prefix)
                && !suffix.is_empty()
                && suffix.bytes().all(|b| b.is_ascii_digit()) =>
        {
            match suffix.parse::<usize>() {
                Ok(n) if n > 0 => (prefix, Some(n)),
                _ => (trimmed, None),
            }
        }
        _ => (trimmed, None),
    };
    let clean_path = single_line(path_part, usize::MAX);
    if clean_path.is_empty() {
        return None;
    }
    Some(FileTarget { path: clean_path, line })
}

/// Formats a known tool call into one concise readable line, or returns [`ToolSummary::Raw`]
/// for unknown tool names, malformed JSON, or missing required fields.
pub fn summarize_tool_call(name: &str, input: &str) -> ToolSummary {
    let raw = || ToolSummary::Raw {
        tool: plainly(name),
        input: input.to_owned(),
    };
    let Ok(value) = serde_json::from_str::<Value>(input) else {
        return raw();
    };
    if !value.is_object() {
        return raw();
    }
    match name {
        "Edit" | "edit" | "MultiEdit" | "StrReplace" | "str_replace" | "apply_patch" => {
            summarize_edit(&value).unwrap_or_else(raw)
        }
        "Write" | "write" | "Create" | "create" | "write_file" => {
            summarize_write(&value).unwrap_or_else(raw)
        }
        "Read" | "read" | "read_file" | "read_lines" | "read_section" | "read_index"
        | "read_chat" | "view_file" => summarize_read(&value).unwrap_or_else(raw),
        "Bash" | "PowerShell" | "command" | "execute" | "shell" | "run_command" | "bash"
        | "powershell" => summarize_command(&value).unwrap_or_else(raw),
        "Grep" | "grep" | "Search" | "search" | "search_code" | "search_chats" | "Glob"
        | "glob" | "web_search" | "find" => summarize_search(&value).unwrap_or_else(raw),
        "LS" | "ls" | "List" | "list" | "list_dir" | "repo_map" => {
            summarize_list(&value).unwrap_or_else(raw)
        }
        _ => raw(),
    }
}

fn summarize_edit(value: &Value) -> Option<ToolSummary> {
    if let Some(changes) = value.get("changes").and_then(Value::as_array) {
        return summarize_change_list(changes);
    }
    let raw_path = first_str(value, &["file_path", "path"])?;
    let mut target = parse_file_target(raw_path)?;
    if target.line.is_none() {
        target.line = first_line_number(value, &["line", "start_line"]);
    }

    let (diff_text, added, removed) = if let Some(edits) = value.get("edits").and_then(Value::as_array)
    {
        let mut combined = String::new();
        let (mut total_add, mut total_rem) = (0usize, 0usize);
        for edit in edits {
            let old = first_str(edit, &["old_string", "old_str", "old", "before"]).unwrap_or("");
            let new = first_str(edit, &["new_string", "new_str", "new", "after"]).unwrap_or("");
            let part = diff::lines(old, new);
            let (a, r) = diff_counts(&part);
            total_add += a;
            total_rem += r;
            if !part.is_empty() {
                if !combined.is_empty() {
                    combined.push('\n');
                }
                combined.push_str(&part);
            }
        }
        (combined, total_add, total_rem)
    } else if let Some(patch) = first_str(value, &["diff", "patch"]) {
        let (a, r) = diff_counts(patch);
        (patch.to_owned(), a, r)
    } else {
        let old = first_str(value, &["old_string", "old_str", "old", "before"]);
        let new = first_str(value, &["new_string", "new_str", "new", "after"]);
        match (old, new) {
            (Some(old), Some(new)) => {
                let d = diff::lines(old, new);
                let (a, r) = diff_counts(&d);
                (d, a, r)
            }
            (None, Some(new)) => {
                let d = diff::lines("", new);
                let (a, r) = diff_counts(&d);
                (d, a, r)
            }
            _ => (String::new(), 0, 0),
        }
    };

    let shown_path = short(&target.path);
    let line = if added > 0 || removed > 0 {
        format!("Changed {shown_path} +{added} -{removed}")
    } else {
        format!("Changed {shown_path}")
    };
    let detail = (!diff_text.is_empty()).then(|| plainly(&diff_text));
    Some(ToolSummary::Readable { line, target: Some(target), detail })
}

fn summarize_change_list(changes: &[Value]) -> Option<ToolSummary> {
    let first = changes.first()?;
    let raw_path = first_str(first, &["path", "file_path"])?;
    let target = parse_file_target(raw_path)?;
    let (mut added, mut removed) = (0usize, 0usize);
    let mut combined = String::new();
    for item in changes {
        if let Some(d) = first_str(item, &["diff", "patch"]) {
            let (a, r) = diff_counts(d);
            added += a;
            removed += r;
            if !combined.is_empty() {
                combined.push('\n');
            }
            if changes.len() > 1
                && let Some(p) = first_str(item, &["path", "file_path"])
            {
                combined.push_str(p);
                combined.push('\n');
            }
            combined.push_str(d);
        }
    }
    let shown_path = short(&target.path);
    let extra = changes.len().saturating_sub(1);
    let mut line = if extra > 0 {
        format!("Changed {shown_path} (+{extra} more)")
    } else {
        format!("Changed {shown_path}")
    };
    if added > 0 || removed > 0 {
        line.push_str(&format!(" +{added} -{removed}"));
    }
    let detail = (!combined.is_empty()).then(|| plainly(&combined));
    Some(ToolSummary::Readable { line, target: Some(target), detail })
}

fn summarize_write(value: &Value) -> Option<ToolSummary> {
    let raw_path = first_str(value, &["file_path", "path"])?;
    let target = parse_file_target(raw_path)?;
    let shown_path = short(&target.path);
    let detail = first_str(value, &["content", "text"])
        .filter(|c| !c.is_empty())
        .map(plainly);
    Some(ToolSummary::Readable {
        line: format!("Created {shown_path}"),
        target: Some(target),
        detail,
    })
}

fn summarize_read(value: &Value) -> Option<ToolSummary> {
    let raw_path = first_str(value, &["file_path", "path", "id"])?;
    let mut target = parse_file_target(raw_path)?;
    if target.line.is_none() {
        target.line = first_line_number(value, &["line", "from", "offset", "start_line"]);
    }
    let shown = match target.line {
        Some(n) => format!("Read {}:{n}", short(&target.path)),
        None => format!("Read {}", short(&target.path)),
    };
    let detail = first_str(value, &["heading"]).map(plainly);
    Some(ToolSummary::Readable { line: shown, target: Some(target), detail })
}

fn summarize_command(value: &Value) -> Option<ToolSummary> {
    let raw_cmd = first_str(value, &["command", "cmd"])?;
    if raw_cmd.trim().is_empty() {
        return None;
    }
    let preview = single_line(raw_cmd, MAX_LINE_CHARS);
    let full = plainly(raw_cmd);
    let detail = (full != preview || raw_cmd.contains('\n')).then_some(full);
    Some(ToolSummary::Readable {
        line: format!("Ran {preview}"),
        target: None,
        detail,
    })
}

fn summarize_search(value: &Value) -> Option<ToolSummary> {
    let raw_query = first_str(value, &["pattern", "text", "query", "words"])?;
    if raw_query.trim().is_empty() {
        return None;
    }
    let query = single_line(raw_query, MAX_LINE_CHARS);
    let detail = first_str(value, &["path", "folder"])
        .filter(|s| !s.trim().is_empty())
        .map(plainly);
    Some(ToolSummary::Readable {
        line: format!("Searched '{query}'"),
        target: None,
        detail,
    })
}

fn summarize_list(value: &Value) -> Option<ToolSummary> {
    let raw_dir = first_str(value, &["path", "folder", "dir"]).unwrap_or(".");
    let mut dir = single_line(raw_dir, MAX_LINE_CHARS);
    if dir.is_empty() {
        dir = ".".to_owned();
    }
    if dir != "." && !dir.ends_with('/') && !dir.ends_with('\\') {
        dir.push('/');
    }
    Some(ToolSummary::Readable {
        line: format!("Listed {dir}"),
        target: None,
        detail: None,
    })
}

fn first_str<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| value.get(*k).and_then(Value::as_str))
}

fn first_line_number(value: &Value, keys: &[&str]) -> Option<usize> {
    keys.iter()
        .find_map(|k| value.get(*k).and_then(Value::as_u64))
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| *n > 0)
}

fn is_windows_drive(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() == 1 && bytes[0].is_ascii_alphabetic()
}

fn diff_counts(diff_text: &str) -> (usize, usize) {
    let (mut added, mut removed) = (0usize, 0usize);
    for line in diff_text.lines() {
        if line.starts_with("+ ") || (line.starts_with('+') && !line.starts_with("+++")) {
            added += 1;
        } else if line.starts_with("- ") || (line.starts_with('-') && !line.starts_with("---")) {
            removed += 1;
        }
    }
    (added, removed)
}

fn single_line(raw: &str, max_chars: usize) -> String {
    let collapsed = raw
        .replace(['\r', '\n', '\t'], " ")
        .split(' ')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let safe = plainly(&collapsed);
    short_to(&safe, max_chars)
}

fn short(text: &str) -> String {
    short_to(text, MAX_LINE_CHARS)
}

fn short_to(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}...")
    } else {
        collected
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarizes_edit_with_line_counts_and_diff_detail() {
        let old = (1..=4).map(|n| format!("old {n}")).collect::<Vec<_>>().join("\n");
        let new = (1..=12).map(|n| format!("new {n}")).collect::<Vec<_>>().join("\n");
        let input = serde_json::json!({
            "file_path": "src/date.rs",
            "old_string": old,
            "new_string": new,
        })
        .to_string();

        let summary = summarize_tool_call("Edit", &input);
        assert_eq!(summary.line(), "Changed src/date.rs +12 -4");
        assert_eq!(
            summary.target(),
            Some(&FileTarget { path: "src/date.rs".into(), line: None })
        );
        let detail = summary.detail().expect("diff detail");
        assert!(detail.contains("- old 1"));
        assert!(detail.contains("+ new 12"));
    }

    #[test]
    fn summarizes_multi_edit_and_codex_file_change_list() {
        let multi = serde_json::json!({
            "file_path": "src/app.rs:15",
            "edits": [
                { "old_string": "a", "new_string": "b\nc" },
                { "old_string": "x\ny", "new_string": "z" }
            ]
        })
        .to_string();
        let summary = summarize_tool_call("MultiEdit", &multi);
        assert_eq!(summary.line(), "Changed src/app.rs +3 -3");
        assert_eq!(
            summary.target(),
            Some(&FileTarget { path: "src/app.rs".into(), line: Some(15) })
        );

        let codex = serde_json::json!({
            "changes": [
                { "path": "src/a.rs", "diff": "--- a/src/a.rs\n+++ b/src/a.rs\n+one\n-two" },
                { "path": "src/b.rs", "diff": "+three" }
            ]
        })
        .to_string();
        let codex_summary = summarize_tool_call("edit", &codex);
        assert_eq!(codex_summary.line(), "Changed src/a.rs (+1 more) +2 -1");
        assert_eq!(
            codex_summary.target(),
            Some(&FileTarget { path: "src/a.rs".into(), line: None })
        );
    }

    #[test]
    fn summarizes_read_write_command_search_and_list() {
        let read = summarize_tool_call("Read", r#"{"file_path":"src/shell.rs"}"#);
        assert_eq!(read.line(), "Read src/shell.rs");
        assert_eq!(read.target(), Some(&FileTarget { path: "src/shell.rs".into(), line: None }));

        let read_line = summarize_tool_call("read_lines", r#"{"path":"src/shell.rs","from":42}"#);
        assert_eq!(read_line.line(), "Read src/shell.rs:42");
        assert_eq!(
            read_line.target(),
            Some(&FileTarget { path: "src/shell.rs".into(), line: Some(42) })
        );

        let write = summarize_tool_call("Write", r#"{"file_path":"foo.rs","content":"fn main() {}"}"#);
        assert_eq!(write.line(), "Created foo.rs");
        assert_eq!(write.target(), Some(&FileTarget { path: "foo.rs".into(), line: None }));
        assert_eq!(write.detail(), Some("fn main() {}"));

        let ran = summarize_tool_call("Bash", r#"{"command":"cargo test"}"#);
        assert_eq!(ran.line(), "Ran cargo test");
        assert_eq!(ran.target(), None);

        let searched = summarize_tool_call("Grep", r#"{"pattern":"foo","path":"src"}"#);
        assert_eq!(searched.line(), "Searched 'foo'");
        assert_eq!(searched.detail(), Some("src"));

        let listed = summarize_tool_call("LS", r#"{"path":"src"}"#);
        assert_eq!(listed.line(), "Listed src/");
    }

    #[test]
    fn falls_back_to_raw_for_unknown_tool_or_malformed_json() {
        let unknown_input = r#"{"mystery":true}"#;
        let unknown = summarize_tool_call("mystery_tool", unknown_input);
        assert_eq!(
            unknown,
            ToolSummary::Raw {
                tool: "mystery_tool".into(),
                input: unknown_input.into(),
            }
        );
        assert_eq!(unknown.line(), unknown_input);
        assert_eq!(unknown.target(), None);

        let broken_input = "{not valid json";
        let broken = summarize_tool_call("Read", broken_input);
        assert_eq!(
            broken,
            ToolSummary::Raw {
                tool: "Read".into(),
                input: broken_input.into(),
            }
        );

        let missing = r#"{"wrong_key":"src/a.rs"}"#;
        let missing_summary = summarize_tool_call("Read", missing);
        assert!(matches!(missing_summary, ToolSummary::Raw { .. }));
    }

    #[test]
    fn parses_file_line_targets_including_windows_paths() {
        assert_eq!(
            parse_file_target("src/date.rs:42"),
            Some(FileTarget { path: "src/date.rs".into(), line: Some(42) })
        );
        assert_eq!(
            parse_file_target(r"C:\repo\src\main.rs:10"),
            Some(FileTarget { path: r"C:\repo\src\main.rs".into(), line: Some(10) })
        );
        assert_eq!(
            parse_file_target(r"C:\repo\src\main.rs"),
            Some(FileTarget { path: r"C:\repo\src\main.rs".into(), line: None })
        );
        assert_eq!(parse_file_target("src/date.rs:0"), Some(FileTarget { path: "src/date.rs:0".into(), line: None }));
        assert_eq!(parse_file_target("   "), None);
    }

    #[test]
    fn sanitizes_invisible_and_bidi_characters_with_plainly() {
        let evil = "src/\u{202E}rs.date\u{200B}.rs";
        let read_input = serde_json::json!({ "file_path": evil }).to_string();
        let summary = summarize_tool_call("Read", &read_input);
        assert!(!summary.line().contains('\u{202E}'));
        assert!(!summary.line().contains('\u{200B}'));
        assert!(summary.line().contains("\\u{202e}"));
        assert!(summary.line().contains("\\u{200b}"));

        let cmd_input = serde_json::json!({ "command": "echo hi\u{0007}\nnext line" }).to_string();
        let cmd = summarize_tool_call("Bash", &cmd_input);
        assert_eq!(cmd.line(), "Ran echo hi\\u{7} next line");
        assert!(cmd.detail().is_some_and(|d| d.contains("\\u{7}")));
    }

    #[test]
    fn raw_summary_sanitizes_tool_name_and_keeps_input_unchanged() {
        let input = "{\"a\":1}";
        let summary = summarize_tool_call("bad\u{202E}name", input);
        assert_eq!(
            summary,
            ToolSummary::Raw {
                tool: "bad\\u{202e}name".into(),
                input: input.into(),
            }
        );
    }
}
