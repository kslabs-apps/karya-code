//! Pure-Rust, zero-dependency HTML → Markdown stripper (`Spec 81 §2.2`, clean-room MIT).
//!
//! Designed for web-doc fetches inside Karya Code:
//! - Bounded input (`DEFAULT_MAX_HTML_BYTES = 2 MiB`) to prevent OOM or pathological scans.
//! - Drops `<script>`, `<style>`, `<noscript>`, `<svg>`, `<nav>`, `<footer>`, `<header>`, `<aside>`,
//!   `<iframe>`, `<form>`, and HTML comments.
//! - Preserves headings (`#`..`######`), paragraphs, line breaks, inline bold/italic/code, fenced
//!   code blocks (`<pre><code>` with optional language class), lists, blockquotes, tables, and
//!   safe links (blocking `javascript:`, `vbscript:`, and `data:` URIs).

/// Default maximum HTML input bytes processed per conversion.
pub const DEFAULT_MAX_HTML_BYTES: usize = 2 * 1024 * 1024;

/// Heuristic check for whether `text` is an HTML document/fragment rather than plain text or code.
pub fn looks_like_html(text: &str) -> bool {
    let trimmed = text.trim_start_matches('\u{feff}').trim_start();
    if trimmed.is_empty() || !trimmed.contains('<') {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("<!doctype html") {
        return true;
    }
    const STRONG_TAGS: &[&str] = &["html", "head", "body", "script", "style"];
    if STRONG_TAGS.iter().any(|tag| has_open_html_tag(&lower, tag)) {
        return true;
    }
    const STRUCT_TAGS: &[&str] = &[
        "div", "p", "h1", "h2", "h3", "h4", "h5", "h6", "nav", "main", "article", "section",
        "header", "footer", "aside", "table", "tr", "td", "th", "ul", "ol", "li", "pre",
        "blockquote", "iframe", "form", "br", "a",
    ];
    let mut hits = 0usize;
    for tag in STRUCT_TAGS {
        if has_open_html_tag(&lower, tag) {
            hits += 1;
            if hits >= 2 {
                return true;
            }
        }
    }
    false
}

fn has_open_html_tag(lower: &str, tag: &str) -> bool {
    let bytes = lower.as_bytes();
    let tag_bytes = tag.as_bytes();
    let mut pos = 0usize;
    while let Some(rel) = lower[pos..].find('<') {
        let start = pos + rel + 1;
        let end = start + tag_bytes.len();
        if end < bytes.len() && &bytes[start..end] == tag_bytes {
            let next = bytes[end];
            if next == b'>' || next == b'/' || next.is_ascii_whitespace() {
                return true;
            }
        }
        pos = start;
    }
    false
}

/// Output of [`html_to_markdown`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlToMdResult {
    pub markdown: String,
    pub truncated: bool,
    pub input_bytes: usize,
    pub output_bytes: usize,
}

impl HtmlToMdResult {
    /// Byte reduction ratio (`0.0..=1.0`); `0.0` for empty input.
    pub fn reduction_ratio(&self) -> f64 {
        if self.input_bytes == 0 {
            return 0.0;
        }
        let saved = self.input_bytes.saturating_sub(self.output_bytes);
        saved as f64 / self.input_bytes as f64
    }
}

/// Converts HTML into compact Markdown with [`DEFAULT_MAX_HTML_BYTES`] input cap.
pub fn html_to_markdown(html: &str) -> HtmlToMdResult {
    html_to_markdown_bounded(html, DEFAULT_MAX_HTML_BYTES)
}

/// Converts HTML into compact Markdown, truncating input cleanly on a UTF-8 boundary at `max_bytes`.
pub fn html_to_markdown_bounded(html: &str, max_bytes: usize) -> HtmlToMdResult {
    let truncated = html.len() > max_bytes;
    let slice = if truncated {
        &html[..html.floor_char_boundary(max_bytes)]
    } else {
        html
    };
    let input_bytes = slice.len();
    let mut converter = Converter::default();
    converter.run(slice);
    let markdown = collapse_blank_lines(&converter.out);
    let output_bytes = markdown.len();
    HtmlToMdResult {
        markdown,
        truncated,
        input_bytes,
        output_bytes,
    }
}

const SKIP_TAGS: &[&str] = &[
    "script", "style", "noscript", "svg", "nav", "footer", "header", "aside", "iframe", "form",
    "template", "canvas", "head",
];

#[derive(Default)]
struct Converter {
    out: String,
    skip_stack: Vec<String>,
    in_pre: bool,
    in_code: bool,
    list_stack: Vec<ListKind>,
    pending_href: Option<String>,
    link_text: String,
    in_table_row: bool,
    table_row_cells: Vec<String>,
    cell_buf: String,
    in_cell: bool,
    table_header_emitted: bool,
    last_ws: bool,
}

#[derive(Clone, Copy)]
enum ListKind {
    Unordered,
    Ordered(usize),
}

impl Converter {
    fn run(&mut self, html: &str) {
        let bytes = html.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] == b'<' {
                if html[i..].starts_with("<!--") {
                    i = match html[i + 4..].find("-->") {
                        Some(off) => i + 4 + off + 3,
                        None => bytes.len(),
                    };
                    continue;
                }
                if let Some(end_rel) = find_tag_end(&html[i..]) {
                    let raw_tag = &html[i + 1..i + end_rel];
                    self.handle_tag(raw_tag);
                    i += end_rel + 1;
                    continue;
                }
            }
            let next_lt = html[i..].find('<').map_or(bytes.len(), |off| i + off);
            let text = &html[i..next_lt];
            if self.skip_stack.is_empty() {
                self.push_text(text);
            }
            i = next_lt;
        }
        if self.in_pre {
            self.out.push_str("\n```\n");
        }
    }

    fn handle_tag(&mut self, raw: &str) {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('!') || trimmed.starts_with('?') {
            return;
        }
        let closing = trimmed.starts_with('/');
        let inner = if closing { trimmed[1..].trim() } else { trimmed };
        let self_closing = !closing && inner.ends_with('/');
        let inner = if self_closing {
            inner[..inner.len() - 1].trim()
        } else {
            inner
        };
        let (name_raw, attrs) = match inner.find(|c: char| c.is_ascii_whitespace()) {
            Some(pos) => (&inner[..pos], &inner[pos..]),
            None => (inner, ""),
        };
        let name = name_raw.to_ascii_lowercase();

        if !self.skip_stack.is_empty() {
            if closing && self.skip_stack.last().is_some_and(|t| t == &name) {
                self.skip_stack.pop();
            }
            return;
        }
        if !closing && SKIP_TAGS.contains(&name.as_str()) {
            if !self_closing {
                self.skip_stack.push(name);
            }
            return;
        }

        match (closing, name.as_str()) {
            (false, "h1" | "h2" | "h3" | "h4" | "h5" | "h6") => {
                let level = (name.as_bytes()[1] - b'0') as usize;
                self.ensure_blank_line();
                for _ in 0..level {
                    self.write_raw("#");
                }
                self.write_raw(" ");
                self.last_ws = true;
            }
            (true, "h1" | "h2" | "h3" | "h4" | "h5" | "h6") => {
                self.ensure_blank_line();
            }
            (false, "p" | "div" | "section" | "article" | "main") => {
                self.ensure_newline();
            }
            (true, "p" | "div" | "section" | "article" | "main") => {
                if name == "p" {
                    self.ensure_blank_line();
                } else {
                    self.ensure_newline();
                }
            }
            (false, "br") => {
                if self.in_cell {
                    self.cell_buf.push(' ');
                } else {
                    self.out.push('\n');
                    self.last_ws = true;
                }
            }
            (false, "hr") => {
                self.ensure_blank_line();
                self.write_raw("---");
                self.ensure_blank_line();
            }
            (false, "pre") => {
                self.ensure_blank_line();
                self.in_pre = true;
                self.write_raw("```");
                self.last_ws = false;
            }
            (true, "pre") => {
                if self.in_pre {
                    if !self.out.ends_with('\n') {
                        self.out.push('\n');
                    }
                    self.out.push_str("```\n\n");
                    self.in_pre = false;
                    self.last_ws = true;
                }
            }
            (false, "code") => {
                if self.in_pre {
                    if let Some(lang) = extract_code_lang(attrs) {
                        self.out.push_str(&lang);
                    }
                    if !self.out.ends_with('\n') {
                        self.out.push('\n');
                    }
                } else {
                    self.in_code = true;
                    self.write_raw("`");
                }
            }
            (true, "code") => {
                if !self.in_pre && self.in_code {
                    self.in_code = false;
                    self.write_raw("`");
                }
            }
            (false, "strong" | "b") if !self.in_pre => self.write_raw("**"),
            (true, "strong" | "b") if !self.in_pre => self.write_raw("**"),
            (false, "em" | "i") if !self.in_pre => self.write_raw("*"),
            (true, "em" | "i") if !self.in_pre => self.write_raw("*"),
            (false, "blockquote") => {
                self.ensure_blank_line();
                self.write_raw("> ");
                self.last_ws = true;
            }
            (true, "blockquote") => {
                self.ensure_blank_line();
            }
            (false, "ul") => {
                self.ensure_newline();
                self.list_stack.push(ListKind::Unordered);
            }
            (false, "ol") => {
                self.ensure_newline();
                self.list_stack.push(ListKind::Ordered(1));
            }
            (true, "ul" | "ol") => {
                self.list_stack.pop();
                if self.list_stack.is_empty() {
                    self.ensure_blank_line();
                } else {
                    self.ensure_newline();
                }
            }
            (false, "li") => {
                self.ensure_newline();
                let indent = "  ".repeat(self.list_stack.len().saturating_sub(1));
                match self.list_stack.last_mut() {
                    Some(ListKind::Ordered(n)) => {
                        let marker = format!("{indent}{n}. ");
                        *n += 1;
                        self.write_raw(&marker);
                    }
                    _ => {
                        self.write_raw(&format!("{indent}- "));
                    }
                }
                self.last_ws = true;
            }
            (true, "li") => self.ensure_newline(),
            (false, "a") => {
                if let Some(href) = extract_attr(attrs, "href").and_then(sanitize_href) {
                    self.pending_href = Some(href);
                    self.link_text.clear();
                }
            }
            (true, "a") => {
                if let Some(href) = self.pending_href.take() {
                    let label = self.link_text.trim().to_owned();
                    self.link_text.clear();
                    let rendered = if label.is_empty() {
                        href
                    } else {
                        format!("[{label}]({href})")
                    };
                    self.write_raw(&rendered);
                }
            }
            (false, "table") => {
                self.ensure_blank_line();
                self.table_header_emitted = false;
            }
            (true, "table") => {
                self.ensure_blank_line();
                self.table_header_emitted = false;
            }
            (false, "tr") => {
                self.in_table_row = true;
                self.table_row_cells.clear();
            }
            (true, "tr") => {
                if self.in_table_row && !self.table_row_cells.is_empty() {
                    let cells = std::mem::take(&mut self.table_row_cells);
                    self.out.push_str("| ");
                    self.out.push_str(&cells.join(" | "));
                    self.out.push_str(" |\n");
                    if !self.table_header_emitted {
                        self.out.push_str("| ");
                        self.out
                            .push_str(&vec!["---"; cells.len()].join(" | "));
                        self.out.push_str(" |\n");
                        self.table_header_emitted = true;
                    }
                }
                self.in_table_row = false;
                self.in_cell = false;
            }
            (false, "th" | "td") if self.in_table_row => {
                self.in_cell = true;
                self.cell_buf.clear();
            }
            (true, "th" | "td") if self.in_table_row => {
                let text = std::mem::take(&mut self.cell_buf)
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .replace('|', "\\|");
                self.table_row_cells.push(text);
                self.in_cell = false;
            }
            _ => {}
        }
    }

    fn write_raw(&mut self, s: &str) {
        if self.pending_href.is_some() {
            self.link_text.push_str(s);
        } else if self.in_cell {
            self.cell_buf.push_str(s);
        } else {
            self.out.push_str(s);
            if let Some(last) = s.chars().last() {
                self.last_ws = last.is_whitespace();
            }
        }
    }

    fn push_text(&mut self, raw: &str) {
        let decoded = decode_entities(raw);
        if self.in_pre {
            self.write_raw(&decoded);
            return;
        }
        for ch in decoded.chars() {
            if ch.is_whitespace() {
                if self.pending_href.is_some() {
                    if !self.link_text.ends_with(' ') && !self.link_text.is_empty() {
                        self.link_text.push(' ');
                    }
                } else if self.in_cell {
                    if !self.cell_buf.ends_with(' ') && !self.cell_buf.is_empty() {
                        self.cell_buf.push(' ');
                    }
                } else if !self.last_ws && !self.out.is_empty() {
                    self.out.push(' ');
                    self.last_ws = true;
                }
            } else if self.pending_href.is_some() {
                self.link_text.push(ch);
            } else if self.in_cell {
                self.cell_buf.push(ch);
            } else {
                self.out.push(ch);
                self.last_ws = false;
            }
        }
    }

    fn ensure_newline(&mut self) {
        if self.in_pre || self.in_cell || self.pending_href.is_some() {
            return;
        }
        while self.out.ends_with(' ') {
            self.out.pop();
        }
        if !self.out.is_empty() && !self.out.ends_with('\n') {
            self.out.push('\n');
        }
        self.last_ws = true;
    }

    fn ensure_blank_line(&mut self) {
        if self.in_pre || self.in_cell || self.pending_href.is_some() {
            return;
        }
        while self.out.ends_with(' ') {
            self.out.pop();
        }
        if self.out.is_empty() {
            self.last_ws = true;
            return;
        }
        if self.out.ends_with("\n\n") {
            self.last_ws = true;
            return;
        }
        if self.out.ends_with('\n') {
            self.out.push('\n');
        } else {
            self.out.push_str("\n\n");
        }
        self.last_ws = true;
    }
}

fn find_tag_end(s: &str) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (i, b) in s.bytes().enumerate().skip(1) {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if matches!(b, b'"' | b'\'') => quote = Some(b),
            None if b == b'>' => return Some(i),
            None => {}
        }
    }
    None
}

fn extract_attr(attrs: &str, name: &str) -> Option<String> {
    let lower = attrs.to_ascii_lowercase();
    let needle = format!("{name}=");
    let mut search_from = 0usize;
    while let Some(rel) = lower[search_from..].find(&needle) {
        let pos = search_from + rel;
        let boundary_ok = pos == 0
            || lower.as_bytes()[pos - 1].is_ascii_whitespace();
        if !boundary_ok {
            search_from = pos + needle.len();
            continue;
        }
        let rest = attrs[pos + needle.len()..].trim_start();
        if let Some(after_q) = rest.strip_prefix('"') {
            return after_q.find('"').map(|e| decode_entities(&after_q[..e]));
        }
        if let Some(after_q) = rest.strip_prefix('\'') {
            return after_q.find('\'').map(|e| decode_entities(&after_q[..e]));
        }
        let end = rest
            .find(|c: char| c.is_ascii_whitespace() || c == '>')
            .unwrap_or(rest.len());
        return Some(decode_entities(&rest[..end]));
    }
    None
}

fn extract_code_lang(attrs: &str) -> Option<String> {
    let class = extract_attr(attrs, "class")?;
    for token in class.split_whitespace() {
        if let Some(lang) = token
            .strip_prefix("language-")
            .or_else(|| token.strip_prefix("lang-"))
        {
            let clean: String = lang
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '#' | '-' | '_'))
                .take(24)
                .collect();
            if !clean.is_empty() {
                return Some(clean);
            }
        }
    }
    None
}

fn sanitize_href(raw: String) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control()) {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("javascript:")
        || lower.starts_with("vbscript:")
        || lower.starts_with("data:")
    {
        return None;
    }
    Some(trimmed.to_owned())
}

fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let Some(semi) = rest.find(';').filter(|&p| p <= 12) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..semi];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" | "#39" => Some('\''),
            "nbsp" => Some(' '),
            _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                u32::from_str_radix(&entity[2..], 16).ok().and_then(char::from_u32)
            }
            _ if entity.starts_with('#') => entity[1..].parse::<u32>().ok().and_then(char::from_u32),
            _ => None,
        };
        match decoded {
            Some(ch) => {
                out.push(ch);
                rest = &rest[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn collapse_blank_lines(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut blanks = 0usize;
    let mut in_fence = false;
    for raw_line in input.lines() {
        let line = if in_fence { raw_line } else { raw_line.trim_end() };
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            blanks = 0;
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(line);
            continue;
        }
        if !in_fence && line.is_empty() {
            blanks += 1;
            if blanks > 1 || out.is_empty() {
                continue;
            }
            out.push('\n');
        } else {
            blanks = 0;
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(line);
        }
    }
    out.trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_boilerplate_tags_and_preserves_structure_and_safe_links() {
        let html = r#"
<!doctype html>
<html>
  <head><title>Ignored</title><style>body { color: red; }</style></head>
  <body>
    <header><div class="brand">Site Header</div></header>
    <nav><a href="/home">Home</a> <a href="/docs">Docs</a></nav>
    <!-- secret html comment -->
    <main>
      <h1>Guide Title</h1>
      <p>Read the <a href="https://example.org/spec">Spec &amp; Notes</a> or call <code>run()</code>.</p>
      <p><a href="javascript:alert(1)">Bad link</a></p>
      <pre><code class="language-rust">fn main() {
    println!("hi &lt;world&gt;");
}</code></pre>
      <ul>
        <li>First item</li>
        <li>Second item</li>
      </ul>
      <table>
        <tr><th>Name</th><th>Value</th></tr>
        <tr><td>MLX</td><td>62.4</td></tr>
      </table>
    </main>
    <script>window.__DATA__ = {"huge":"noise"};</script>
    <footer>Copyright 2027</footer>
  </body>
</html>
"#;
        let res = html_to_markdown(html);
        assert!(!res.truncated);
        let md = &res.markdown;
        assert!(md.contains("# Guide Title"), "{md}");
        assert!(md.contains("[Spec & Notes](https://example.org/spec)"), "{md}");
        assert!(md.contains("`run()`"), "{md}");
        assert!(md.contains("```rust\nfn main() {\n    println!(\"hi <world>\");\n}\n```"), "{md}");
        assert!(md.contains("- First item\n- Second item"), "{md}");
        assert!(md.contains("| Name | Value |\n| --- | --- |\n| MLX | 62.4 |"), "{md}");
        assert!(!md.contains("javascript:"), "{md}");
        assert!(!md.contains("Site Header"), "{md}");
        assert!(!md.contains("Copyright"), "{md}");
        assert!(!md.contains("window.__DATA__"), "{md}");
        assert!(!md.contains("color: red"), "{md}");
        assert!(!md.contains("secret html comment"), "{md}");
    }

    #[test]
    fn achieves_60_to_85_percent_plus_token_reduction_on_doc_page() {
        let nav_links: String = (0..30)
            .map(|i| format!(r#"<li class="nav-item"><a href="/docs/page-{i}">Documentation Section {i}</a></li>"#))
            .collect();
        let script_blob = "const _bundle = '" .to_owned() + &"a1b2c3d4e5".repeat(250) + "';";
        let style_blob = ".btn{padding:8px 16px;border-radius:6px;margin:4px;}".repeat(40);
        let doc = format!(
            r#"<html><head><style>{style_blob}</style></head><body>
            <nav><ul>{nav_links}</ul></nav>
            <aside><div class="promo">Subscribe to our newsletter for updates and offers.</div></aside>
            <main>
              <h1>Local Server API</h1>
              <p>Connect to the loopback endpoint for fast local inference.</p>
              <pre><code class="language-json">{{"model":"local","stream":true}}</code></pre>
              <ul><li>Zero cloud upload</li><li>Measured tok/s telemetry</li></ul>
            </main>
            <script>{script_blob}</script>
            <footer>Terms · Privacy · Cookies · Sitemap · Status</footer>
            </body></html>"#
        );
        let res = html_to_markdown(&doc);
        let ratio = res.reduction_ratio();
        assert!(
            ratio >= 0.60,
            "expected >= 60% reduction, got {:.1}% (in={} out={})",
            ratio * 100.0,
            res.input_bytes,
            res.output_bytes
        );
        assert!(res.markdown.contains("# Local Server API"));
        assert!(res.markdown.contains("Zero cloud upload"));
    }

    #[test]
    fn respects_input_byte_bound_and_utf8_boundaries() {
        let mut html = String::from("<p>");
        html.push_str(&"नमस्ते ".repeat(200));
        html.push_str("</p>");
        let res = html_to_markdown_bounded(&html, 100);
        assert!(res.truncated);
        assert!(res.input_bytes <= 100);
        assert!(!res.markdown.is_empty());
    }
}
