//! TOML validation and light format (Spec 30 §2):
//! - Validates syntax with `toml::from_str::<toml::Value>` and reports exact 1-based line
//! - Light formats by trimming trailing spaces (outside multiline strings) and ensuring a single final `\n`

use crate::{Finding, LineRange, format};

/// Validates TOML syntax and returns a `syntax_error` finding with the exact 1-based line on error.
pub fn check_toml(file: &str, text: &str) -> Vec<Finding> {
    match toml::from_str::<toml::Value>(text) {
        Ok(_) => Vec::new(),
        Err(err) => {
            let line = err
                .span()
                .map(|span| byte_offset_to_line(text, span.start))
                .unwrap_or(1);
            vec![Finding {
                file: file.into(),
                line,
                rule: "syntax_error".into(),
                name: None,
                message: format!("This file has a mistake near line {line}."),
                action: "agent".into(),
            }]
        }
    }
}

fn byte_offset_to_line(text: &str, offset: usize) -> usize {
    let clamped = offset.min(text.len());
    text.as_bytes()[..clamped]
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
        + 1
}

/// Light-formats valid TOML (trim trailing spaces outside multiline strings + single final newline).
/// Returns `None` if invalid, unchanged, or if the whitespace-only safety check fails.
pub fn format_toml(text: &str, changed_lines: Option<&[LineRange]>) -> Option<String> {
    if toml::from_str::<toml::Value>(text).is_err() {
        return None;
    }
    let trimmed_body = text.trim_end_matches(['\r', '\n']);
    if trimmed_body.is_empty() {
        return None;
    }
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };

    let mut out_lines: Vec<String> = Vec::new();
    let mut in_basic_multiline = false;
    let mut in_literal_multiline = false;

    for (idx, raw_line) in trimmed_body.split('\n').enumerate() {
        let line_no = idx + 1;
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let in_ranges = changed_lines
            .is_none_or(|rs| rs.iter().any(|r| line_no >= r.start && line_no <= r.end));

        let was_in_multiline = in_basic_multiline || in_literal_multiline;
        if !was_in_multiline && in_ranges {
            out_lines.push(line.trim_end_matches([' ', '\t']).to_owned());
        } else {
            out_lines.push(line.to_owned());
        }

        // Track triple-quote multiline strings across lines so we never trim inside them.
        update_multiline_state(line, &mut in_basic_multiline, &mut in_literal_multiline);
    }

    let mut candidate = out_lines.join(eol);
    candidate.push_str(eol);

    if candidate != text && format::only_whitespace_changed(text, &candidate) {
        Some(candidate)
    } else {
        None
    }
}

fn update_multiline_state(line: &str, in_basic: &mut bool, in_literal: &mut bool) {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    while i < len {
        if *in_basic {
            if bytes[i] == b'\\' && i + 1 < len {
                i += 2;
                continue;
            }
            if i + 2 < len && &bytes[i..i + 3] == b"\"\"\"" {
                *in_basic = false;
                i += 3;
                continue;
            }
            i += 1;
            continue;
        }
        if *in_literal {
            if i + 2 < len && &bytes[i..i + 3] == b"'''" {
                *in_literal = false;
                i += 3;
                continue;
            }
            i += 1;
            continue;
        }
        // Outside multiline strings.
        if bytes[i] == b'#' {
            break;
        }
        if i + 2 < len && &bytes[i..i + 3] == b"\"\"\"" {
            *in_basic = true;
            i += 3;
            continue;
        }
        if i + 2 < len && &bytes[i..i + 3] == b"'''" {
            *in_literal = true;
            i += 3;
            continue;
        }
        if bytes[i] == b'"' {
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
            continue;
        }
        if bytes[i] == b'\'' {
            i += 1;
            while i < len {
                if bytes[i] == b'\'' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        i += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_check_and_light_format() {
        let valid = "[package]   \nname = \"demo\"  \n\ndesc = \"\"\"\nkeep space   \n\"\"\"";
        assert!(check_toml("Cargo.toml", valid).is_empty());

        let formatted = format_toml(valid, None).unwrap();
        assert!(format::only_whitespace_changed(valid, &formatted));
        assert!(formatted.contains("[package]\nname = \"demo\"\n"));
        assert!(formatted.contains("keep space   \n"), "multiline string content untouched");
        assert!(formatted.ends_with('\n') && !formatted.ends_with("\n\n"));

        let broken = "[package]\nname = \"demo\"\nversion = \n";
        let errs = check_toml("Cargo.toml", broken);
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0].rule, "syntax_error");
        assert_eq!(errs[0].line, 3);
        assert_eq!(errs[0].action, "agent");
        assert!(format_toml(broken, None).is_none());
    }
}
