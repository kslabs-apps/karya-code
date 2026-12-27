//! Fast, zero-dependency Markdown renderer and 5-colour syntax highlighter (`Spec 42` wins 1 & 2).
//!
//! Strictly linear-time scanning with zero regex/backtracking so strange input can never hang.
//! Copy and cross-message selection ALWAYS preserve the original raw markdown text.

use std::ops::Range;

use gpui::{
    AnyElement, ElementId, FontWeight, HighlightStyle, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, StyledText, div, px, relative,
};

use crate::theme::{BODY_LINE, COMPACT_LINE, Colors, code_font};

/// Code blocks longer than this stay plain (`Spec 42` "How to stay fast").
const MAX_HIGHLIGHT_LINES: usize = 2_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    Heading { level: u8, text: String },
    Paragraph(String),
    ListItem { ordered: Option<usize>, text: String },
    Quote(String),
    Table { headers: Vec<String>, rows: Vec<Vec<String>> },
    Code { lang: String, code: String, range: Range<usize> },
}

fn is_table_sep(line: &str) -> bool {
    let t = line.trim();
    if !t.contains('|') && !t.contains('-') {
        return false;
    }
    let cells: Vec<&str> = t.trim_matches('|').split('|').collect();
    !cells.is_empty()
        && cells.iter().all(|c| {
            let s = c.trim();
            !s.is_empty() && s.bytes().all(|b| b == b'-' || b == b':') && s.contains('-')
        })
}

fn split_table_row(line: &str) -> Vec<String> {
    line.trim()
        .trim_matches('|')
        .split('|')
        .map(|s| s.trim().to_owned())
        .collect()
}

/// Parses markdown into display blocks in a single linear pass. Never panics or hangs.
pub fn parse_blocks(input: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let lines: Vec<(usize, &str)> = {
        let mut out = Vec::new();
        let mut off = 0;
        for chunk in input.split_inclusive('\n') {
            let stripped = chunk.strip_suffix('\n').unwrap_or(chunk);
            let stripped = stripped.strip_suffix('\r').unwrap_or(stripped);
            out.push((off, stripped));
            off += chunk.len();
        }
        if out.is_empty() && !input.is_empty() {
            out.push((0, input));
        }
        out
    };

    let mut i = 0;
    let mut para = Vec::<&str>::new();
    let flush_para = |para: &mut Vec<&str>, blocks: &mut Vec<Block>| {
        if !para.is_empty() {
            blocks.push(Block::Paragraph(para.join("\n")));
            para.clear();
        }
    };

    while i < lines.len() {
        let (off, raw) = lines[i];
        let trimmed = raw.trim_start();

        // Fenced code block.
        if let Some(after_fence) = trimmed.strip_prefix("```") {
            flush_para(&mut para, &mut blocks);
            let lang = after_fence.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
            let code_start = off + raw.len() + usize::from(input[off + raw.len()..].starts_with('\n'));
            let mut j = i + 1;
            let mut code_lines = Vec::new();
            let mut code_end = input.len();
            while j < lines.len() {
                let (j_off, j_raw) = lines[j];
                if j_raw.trim_start().starts_with("```") {
                    code_end = j_off;
                    j += 1;
                    break;
                }
                code_lines.push(j_raw);
                j += 1;
            }
            let code = code_lines.join("\n");
            if !code.is_empty() {
                blocks.push(Block::Code {
                    lang,
                    code,
                    range: code_start.min(code_end)..code_end,
                });
            }
            i = j;
            continue;
        }

        // Empty line flushes paragraph.
        if trimmed.is_empty() {
            flush_para(&mut para, &mut blocks);
            i += 1;
            continue;
        }

        // ATX Heading (`#` .. `####`).
        let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes) && trimmed.as_bytes().get(hashes) == Some(&b' ') {
            flush_para(&mut para, &mut blocks);
            blocks.push(Block::Heading {
                level: hashes as u8,
                text: trimmed[hashes + 1..].trim().to_owned(),
            });
            i += 1;
            continue;
        }

        // Table: header line + separator line.
        if trimmed.contains('|') && i + 1 < lines.len() && is_table_sep(lines[i + 1].1) {
            flush_para(&mut para, &mut blocks);
            let headers = split_table_row(raw);
            let mut rows = Vec::new();
            i += 2;
            while i < lines.len() {
                let row_raw = lines[i].1;
                if row_raw.trim().is_empty() || !row_raw.contains('|') {
                    break;
                }
                rows.push(split_table_row(row_raw));
                i += 1;
            }
            blocks.push(Block::Table { headers, rows });
            continue;
        }

        // Blockquote (`> ...`).
        if let Some(q) = trimmed.strip_prefix("> ").or_else(|| trimmed.strip_prefix('>')) {
            flush_para(&mut para, &mut blocks);
            blocks.push(Block::Quote(q.trim().to_owned()));
            i += 1;
            continue;
        }

        // Unordered list item (`- ` or `* `).
        if let Some(item) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) {
            flush_para(&mut para, &mut blocks);
            blocks.push(Block::ListItem {
                ordered: None,
                text: item.to_owned(),
            });
            i += 1;
            continue;
        }

        // Ordered list item (`1. `).
        let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits > 0
            && digits <= 4
            && trimmed[digits..].starts_with(". ")
            && let Ok(num) = trimmed[..digits].parse::<usize>()
        {
            flush_para(&mut para, &mut blocks);
            blocks.push(Block::ListItem {
                ordered: Some(num),
                text: trimmed[digits + 2..].to_owned(),
            });
            i += 1;
            continue;
        }

        para.push(raw);
        i += 1;
    }
    flush_para(&mut para, &mut blocks);
    blocks
}

/// Flattens inline markdown (`**bold**`, `*italic*`, `` `code` ``, `[label](url)`) into plain
/// display text plus GPUI `HighlightStyle` byte ranges.
pub fn style_inline(raw: &str, c: Colors) -> (SharedString, Vec<(Range<usize>, HighlightStyle)>) {
    let mut out = String::with_capacity(raw.len());
    let mut styles = Vec::new();
    let bytes = raw.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        // Inline code: `...`
        if bytes[i] == b'`'
            && let Some(end_rel) = raw[i + 1..].find('`')
        {
            let inner = &raw[i + 1..i + 1 + end_rel];
            let start = out.len();
            out.push_str(inner);
            let end = out.len();
            if start < end {
                styles.push((
                    start..end,
                    HighlightStyle {
                        color: Some(c.syn_name),
                        background_color: Some(c.raised),
                        ..Default::default()
                    },
                ));
            }
            i += end_rel + 2;
            continue;
        }

        // Bold: **...**
        if bytes[i] == b'*'
            && bytes.get(i + 1) == Some(&b'*')
            && let Some(end_rel) = raw[i + 2..].find("**")
            && end_rel > 0
        {
            let inner = &raw[i + 2..i + 2 + end_rel];
            let start = out.len();
            out.push_str(inner);
            let end = out.len();
            styles.push((
                start..end,
                HighlightStyle {
                    font_weight: Some(FontWeight::SEMIBOLD),
                    ..Default::default()
                },
            ));
            i += end_rel + 4;
            continue;
        }

        // Italic: *...*
        if bytes[i] == b'*'
            && bytes.get(i + 1).is_some_and(|&b| b != b' ' && b != b'*')
            && let Some(end_rel) = raw[i + 1..].find('*')
            && end_rel > 0
        {
            let inner = &raw[i + 1..i + 1 + end_rel];
            let start = out.len();
            out.push_str(inner);
            let end = out.len();
            styles.push((
                start..end,
                HighlightStyle {
                    font_style: Some(gpui::FontStyle::Italic),
                    ..Default::default()
                },
            ));
            i += end_rel + 2;
            continue;
        }

        // Link: [label](url)
        if bytes[i] == b'['
            && let Some(mid_rel) = raw[i + 1..].find("](")
            && let Some(end_rel) = raw[i + 1 + mid_rel + 2..].find(')')
        {
            let label = &raw[i + 1..i + 1 + mid_rel];
            let url = &raw[i + 1 + mid_rel + 2..i + 1 + mid_rel + 2 + end_rel];
            if url.starts_with("https://") || url.starts_with("http://") {
                let start = out.len();
                out.push_str(label);
                let end = out.len();
                styles.push((
                    start..end,
                    HighlightStyle {
                        color: Some(c.accent),
                        underline: Some(gpui::UnderlineStyle {
                            color: Some(c.accent),
                            thickness: px(1.),
                            wavy: false,
                        }),
                        ..Default::default()
                    },
                ));
                i += mid_rel + 2 + end_rel + 2;
                continue;
            }
        }

        // Copy one UTF-8 char.
        let ch = raw[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }

    (SharedString::from(out), styles)
}

fn keywords_for(lang: &str) -> &'static [&'static str] {
    match lang {
        "rust" | "rs" => &[
            "fn", "pub", "let", "mut", "const", "struct", "enum", "impl", "trait", "for", "while",
            "loop", "if", "else", "match", "return", "use", "mod", "where", "async", "await",
            "move", "ref", "type", "true", "false", "self", "Self", "super", "crate", "in", "as",
        ],
        "kotlin" | "kt" => &[
            "fun", "val", "var", "class", "object", "interface", "data", "sealed", "if", "else",
            "when", "for", "while", "return", "import", "package", "private", "public", "internal",
            "override", "suspend", "true", "false", "null", "in", "is", "as",
        ],
        "javascript" | "js" | "jsx" | "typescript" | "ts" | "tsx" => &[
            "function", "const", "let", "var", "return", "if", "else", "for", "while", "switch",
            "case", "break", "import", "export", "from", "default", "class", "async", "await",
            "try", "catch", "throw", "new", "true", "false", "null", "undefined", "type",
            "interface",
        ],
        "python" | "py" => &[
            "def", "class", "return", "if", "elif", "else", "for", "while", "in", "not", "and",
            "or", "import", "from", "as", "with", "try", "except", "raise", "pass", "True",
            "False", "None", "async", "await", "yield", "lambda",
        ],
        "shell" | "sh" | "bash" | "zsh" => &[
            "if", "then", "else", "elif", "fi", "for", "do", "done", "while", "case", "esac",
            "export", "local", "return", "exit", "function", "true", "false", "echo", "set",
        ],
        "json" | "toml" => &["true", "false", "null"],
        _ => &[],
    }
}

/// Lightweight linear-time 5-colour syntax highlighter (`Spec 42` win 2).
/// Supports Rust, Kotlin, JS/TS, Python, shell, JSON, TOML; other languages or >2,000 lines stay plain.
pub fn highlight_code(code: &str, lang: &str, c: Colors) -> Vec<(Range<usize>, HighlightStyle)> {
    let kw = keywords_for(lang);
    let supported = !kw.is_empty();
    if !supported || code.lines().count() > MAX_HIGHLIGHT_LINES {
        return Vec::new();
    }
    let hash_comments = matches!(lang, "python" | "py" | "shell" | "sh" | "bash" | "zsh" | "toml");
    let slash_comments = matches!(
        lang,
        "rust" | "rs" | "kotlin" | "kt" | "javascript" | "js" | "jsx" | "typescript" | "ts" | "tsx"
    );

    let mut runs = Vec::new();
    let bytes = code.as_bytes();
    let n = bytes.len();
    let mut i = 0;
    let color = |col| HighlightStyle { color: Some(col), ..Default::default() };

    while i < n {
        let b = bytes[i];
        // Line comment (`//` or `#`).
        if (slash_comments && b == b'/' && bytes.get(i + 1) == Some(&b'/'))
            || (hash_comments && b == b'#')
        {
            let start = i;
            while i < n && bytes[i] != b'\n' {
                i += 1;
            }
            runs.push((start..i, color(c.syn_com)));
            continue;
        }
        // String literal (`"..."` or `'...'`).
        if b == b'"' || (b == b'\'' && !matches!(lang, "rust" | "rs")) {
            let quote = b;
            let start = i;
            i += 1;
            while i < n {
                if bytes[i] == b'\\' && i + 1 < n {
                    i += 2;
                    continue;
                }
                let ch = bytes[i];
                i += 1;
                if ch == quote {
                    break;
                }
            }
            runs.push((start..i, color(c.syn_str)));
            continue;
        }
        // Number literal.
        if b.is_ascii_digit() {
            let start = i;
            while i < n && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'.' || bytes[i] == b'_') {
                i += 1;
            }
            runs.push((start..i, color(c.syn_num)));
            continue;
        }
        // Identifier / keyword / capitalized type name.
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < n && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &code[start..i];
            if kw.contains(&word) {
                runs.push((start..i, color(c.syn_kw)));
            } else if word.as_bytes()[0].is_ascii_uppercase() || bytes.get(i) == Some(&b'(') {
                runs.push((start..i, color(c.syn_name)));
            }
            continue;
        }
        // Advance one UTF-8 char.
        let ch = code[i..].chars().next().unwrap_or(' ');
        i += ch.len_utf8();
    }
    runs
}

/// Renders a markdown message with headings, lists, quotes, tables, inline formatting, and
/// 5-colour highlighted code blocks (preserving copy buttons!).
pub fn render_message(
    entry_idx: usize,
    raw: &str,
    copy_label: SharedString,
    c: Colors,
) -> AnyElement {
    let blocks = parse_blocks(raw);
    let mut col = div().flex().flex_col().gap_1p5();

    for (bi, block) in blocks.into_iter().enumerate() {
        let el: AnyElement = match block {
            Block::Heading { level, text } => {
                let sz = match level {
                    1 => 18.0,
                    2 => 16.0,
                    _ => 15.0,
                };
                let (shown, spans) = style_inline(&text, c);
                div()
                    .pt_1()
                    .text_size(px(sz))
                    .line_height(relative(COMPACT_LINE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c.text)
                    .child(StyledText::new(shown).with_highlights(spans))
                    .into_any_element()
            }
            Block::Paragraph(text) => {
                let (shown, spans) = style_inline(&text, c);
                div()
                    .text_size(px(14.0))
                    .line_height(relative(BODY_LINE))
                    .text_color(c.text)
                    .child(StyledText::new(shown).with_highlights(spans))
                    .into_any_element()
            }
            Block::ListItem { ordered, text } => {
                let marker: SharedString = match ordered {
                    Some(n) => format!("{n}.").into(),
                    None => "\u{2022}".into(),
                };
                let (shown, spans) = style_inline(&text, c);
                div()
                    .pl_2()
                    .flex()
                    .items_start()
                    .gap_2()
                    .text_size(px(14.0))
                    .line_height(relative(BODY_LINE))
                    .child(div().flex_none().min_w(px(14.)).text_color(c.subtle).child(marker))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(c.text)
                            .child(StyledText::new(shown).with_highlights(spans)),
                    )
                    .into_any_element()
            }
            Block::Quote(text) => {
                let (shown, spans) = style_inline(&text, c);
                div()
                    .pl_3()
                    .border_l_2()
                    .border_color(c.border)
                    .text_size(px(14.0))
                    .line_height(relative(BODY_LINE))
                    .text_color(c.subtle)
                    .child(StyledText::new(shown).with_highlights(spans))
                    .into_any_element()
            }
            Block::Table { headers, rows } => {
                let mut tbl = div().flex().flex_col().w_full().min_w(px(260.));
                let header_row = div()
                    .flex()
                    .items_center()
                    .border_b_1()
                    .border_color(c.border)
                    .py_1()
                    .children(headers.iter().map(|h| {
                        let (shown, spans) = style_inline(h, c);
                        div()
                            .flex_1()
                            .min_w(px(80.))
                            .pr_2()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.subtle)
                            .child(StyledText::new(shown).with_highlights(spans))
                    }));
                tbl = tbl.child(header_row);
                for r in rows {
                    tbl = tbl.child(
                        div()
                            .flex()
                            .items_center()
                            .border_b_1()
                            .border_color(c.hairline)
                            .py_1()
                            .children(r.into_iter().map(|cell| {
                                let (shown, spans) = style_inline(&cell, c);
                                div()
                                    .flex_1()
                                    .min_w(px(80.))
                                    .pr_2()
                                    .text_size(px(13.0))
                                    .text_color(c.text)
                                    .child(StyledText::new(shown).with_highlights(spans))
                            })),
                    );
                }
                div()
                    .id(ElementId::Name(format!("md-tbl-{entry_idx}-{bi}").into()))
                    .my_1()
                    .w_full()
                    .overflow_x_scroll()
                    .child(tbl)
                    .into_any_element()
            }
            Block::Code { lang, code, .. } => {
                let runs = highlight_code(&code, &lang, c);
                let copied = code.clone();
                let header_label: SharedString = if lang.is_empty() {
                    SharedString::from("code")
                } else {
                    SharedString::from(lang)
                };
                div()
                    .my_1()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(c.hairline)
                    .bg(c.surface)
                    .overflow_hidden()
                    .child(
                        div()
                            .px_3()
                            .py_1()
                            .border_b_1()
                            .border_color(c.hairline)
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(px(11.5))
                            .font(code_font())
                            .text_color(c.subtle)
                            .child(header_label)
                            .child(
                                crate::icons::icon_button(
                                    ElementId::Name(format!("code-copy-{entry_idx}-{bi}").into()),
                                    crate::icons::Icon::Copy,
                                    copy_label.clone(),
                                    c,
                                )
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(copied.clone()));
                                }),
                            ),
                    )
                    .child(
                        div()
                            .id(ElementId::Name(format!("code-body-{entry_idx}-{bi}").into()))
                            .p_3()
                            .overflow_x_scroll()
                            .font(code_font())
                            .text_size(px(12.5))
                            .line_height(relative(1.5))
                            .text_color(c.text)
                            .child(StyledText::new(SharedString::from(code)).with_highlights(runs)),
                    )
                    .into_any_element()
            }
        };
        col = col.child(el);
    }

    col.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_headings_lists_quotes_tables_and_code_blocks() {
        let md = "# Title\n\nSome **bold** and `code`.\n\n- one\n- two\n\n> note\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\n```rust\n// c\nfn f() { let x = 42; }\n```";
        let blocks = parse_blocks(md);
        assert!(matches!(&blocks[0], Block::Heading { level: 1, text } if text == "Title"));
        assert!(matches!(&blocks[1], Block::Paragraph(_)));
        assert!(matches!(&blocks[2], Block::ListItem { ordered: None, text } if text == "one"));
        assert!(matches!(&blocks[3], Block::ListItem { ordered: None, text } if text == "two"));
        assert!(matches!(&blocks[4], Block::Quote(q) if q == "note"));
        assert!(matches!(&blocks[5], Block::Table { headers, rows } if headers.len() == 2 && rows.len() == 1));
        assert!(matches!(&blocks[6], Block::Code { lang, .. } if lang == "rust"));
    }

    #[test]
    fn syntax_highlighter_colours_keywords_comments_strings_numbers_and_skips_huge_blocks() {
        let c = Colors::new(true);
        let code = "// comment\npub fn demo() { let s = \"hi\"; let n = 42; }";
        let runs = highlight_code(code, "rust", c);
        assert!(runs.iter().any(|(_, st)| st.color == Some(c.syn_com)));
        assert!(runs.iter().any(|(_, st)| st.color == Some(c.syn_kw)));
        assert!(runs.iter().any(|(_, st)| st.color == Some(c.syn_str)));
        assert!(runs.iter().any(|(_, st)| st.color == Some(c.syn_num)));
        assert!(runs.iter().any(|(_, st)| st.color == Some(c.syn_name)));

        let huge: String = "let x = 1;\n".repeat(MAX_HIGHLIGHT_LINES + 5);
        assert!(highlight_code(&huge, "rust", c).is_empty());
        assert!(highlight_code(code, "unknown", c).is_empty());
    }

    #[test]
    fn inline_parser_never_hangs_on_unclosed_markers() {
        let c = Colors::new(false);
        let weird = format!("{}{}{}", "*".repeat(500), "`".repeat(500), "[a](b".repeat(200));
        let (shown, _) = style_inline(&weird, c);
        assert!(!shown.is_empty());
    }
}
