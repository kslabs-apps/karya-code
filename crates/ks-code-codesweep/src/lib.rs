//! Karya CodeSweep (`specs/karya-codesweep.md`): checks code for unused items and common faults in plain words,
//! and formats changed lines safely while guaranteeing only whitespace changes.

pub mod checks;
pub mod format;
pub mod json_support;
pub mod python_support;
pub mod remove;
pub mod rust_support;
pub mod toml_support;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tree_sitter::{Parser, Tree};

/// The one place holding the display name of this extension.
pub const KARYA_CODESWEEP_NAME: &str = "Karya CodeSweep";

/// Files larger than this are skipped to keep runs fast.
const MAX_FILE_BYTES: u64 = 1 << 20;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Changed,
    WholeProject,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub struct LineRange {
    /// 1-indexed inclusive start line.
    pub start: usize,
    /// 1-indexed inclusive end line.
    pub end: usize,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FileRequest {
    pub path: String,
    #[serde(default)]
    pub changed_lines: Option<Vec<LineRange>>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Request {
    pub folder: String,
    #[serde(default)]
    pub files: Vec<FileRequest>,
    #[serde(default)]
    pub mode: Mode,
    #[serde(default = "default_true")]
    pub check: bool,
    #[serde(default = "default_true")]
    pub format: bool,
    #[serde(default)]
    pub whole_file: bool,
    #[serde(default)]
    pub remove_ids: Vec<String>,
    #[serde(default)]
    pub auto_remove_changed: bool,
    /// Optional host-supplied isolated Cargo target directory (never hardcoded here).
    #[serde(default)]
    pub rust_target_dir: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct FormattedFile {
    pub path: String,
    pub text: String,
}

/// Byte-offset edit span in the file as read (UTF-8 byte offsets).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct EditSpan {
    pub start: usize,
    pub end: usize,
    pub replacement: String,
}

/// Action kind for a finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingAction {
    Remove,
    Change,
    Agent,
    Show,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Finding {
    /// Stable deterministic id derived from file + rule + line + name/span.
    pub id: String,
    pub file: String,
    /// 1-based line number.
    pub line: usize,
    /// 1-based column in UTF-16 code units (as VS Code expects).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub col: Option<usize>,
    /// 1-based end line number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_line: Option<usize>,
    /// 1-based end column in UTF-16 code units (as VS Code expects).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_col: Option<usize>,
    /// Optional safe edit span in UTF-8 byte offsets of the file as read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edit_span: Option<EditSpan>,
    /// Hex fingerprint of the file bytes as read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_fingerprint: Option<String>,
    pub rule: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub message: String,
    pub action: FindingAction,
}

impl Finding {
    /// Convenience constructor for hosts and language modules (e.g. Worker 1b modules on merge).
    pub fn new(
        file: impl Into<String>,
        line: usize,
        rule: impl Into<String>,
        name: Option<String>,
        message: impl Into<String>,
        action: FindingAction,
    ) -> Self {
        let file = file.into();
        let rule = rule.into();
        let id = make_finding_id(&file, &rule, line, name.as_deref(), None);
        Self {
            id,
            file,
            line,
            col: None,
            end_line: None,
            end_col: None,
            edit_span: None,
            file_fingerprint: None,
            rule,
            name,
            message: message.into(),
            action,
        }
    }
}

/// Safe removal/change edit produced for a file during the guarded 5-pass loop.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct AutoEditFile {
    pub path: String,
    pub file_fingerprint: String,
    pub before_text: String,
    pub after_text: String,
    pub applied_ids: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Response {
    pub formatted_files: Vec<FormattedFile>,
    #[serde(default)]
    pub auto_edits: Vec<AutoEditFile>,
    pub findings: Vec<Finding>,
    pub external_formatter_detected: bool,
    pub syntax_errors: Vec<Finding>,
    pub rust_warnings: Vec<Finding>,
}

/// Converts a UTF-8 byte offset in `text` to a 1-based `(line, col_utf16)` pair.
/// Handles LF, CRLF, multi-byte BMP characters (e.g. Hindi Devanagari = 1 UTF-16 unit),
/// and astral-plane characters (e.g. emojis = 2 UTF-16 code units).
pub fn byte_offset_to_line_col_utf16(text: &str, byte_offset: usize) -> (usize, usize) {
    let mut end = byte_offset.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let slice = &text[..end];
    let bytes = slice.as_bytes();
    let mut line = 1usize;
    let mut col_utf16 = 1usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let ch = slice[i..].chars().next().unwrap();
        let next = i + ch.len_utf8();
        if ch == '\r' {
            if next < bytes.len() && bytes[next] == b'\n' {
                // CRLF counts as a single line break.
                line += 1;
                col_utf16 = 1;
                i = next + 1;
                continue;
            }
            if next == bytes.len()
                && text.as_bytes().get(next) == Some(&b'\n')
            {
                // Offset sits between '\r' and '\n' in CRLF: stay on current line.
                col_utf16 += 1;
                i = next;
                continue;
            }
            line += 1;
            col_utf16 = 1;
            i = next;
            continue;
        }
        if ch == '\n' {
            line += 1;
            col_utf16 = 1;
            i = next;
            continue;
        }
        col_utf16 += ch.len_utf16();
        i = next;
    }
    (line, col_utf16)
}

/// Converts a UTF-8 byte span `(start, end)` to 1-based `(line, col_utf16, end_line, end_col_utf16)`.
pub fn span_to_range_utf16(text: &str, start: usize, end: usize) -> (usize, usize, usize, usize) {
    let (line, col) = byte_offset_to_line_col_utf16(text, start);
    let (end_line, end_col) = byte_offset_to_line_col_utf16(text, end.max(start));
    (line, col, end_line, end_col)
}

/// Returns a deterministic 32-char lowercase hex fingerprint of `bytes` (128-bit FNV-1a).
pub fn fingerprint_bytes(bytes: &[u8]) -> String {
    const OFFSET: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;
    let mut hash = OFFSET;
    for &b in bytes {
        hash ^= u128::from(b);
        hash = hash.wrapping_mul(PRIME);
    }
    format!("{hash:032x}")
}

/// Builds a stable deterministic finding ID from file, rule, 1-based line, optional name, and span.
pub fn make_finding_id(
    file: &str,
    rule: &str,
    line: usize,
    name: Option<&str>,
    span: Option<(usize, usize)>,
) -> String {
    let key = match span {
        Some((s, e)) => format!("{file}\0{rule}\0{line}\0{}\0{s}:{e}", name.unwrap_or("")),
        None => format!("{file}\0{rule}\0{line}\0{}\0-", name.unwrap_or("")),
    };
    let hex = fingerprint_bytes(key.as_bytes());
    hex[..16].to_owned()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Js,
    Jsx,
    Ts,
    Tsx,
    Python,
    Rust,
    Markdown,
    Other,
}

impl Lang {
    pub fn from_path(path: &Path) -> Lang {
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            return Lang::Other;
        };
        match ext.to_ascii_lowercase().as_str() {
            "js" | "mjs" | "cjs" => Lang::Js,
            "jsx" => Lang::Jsx,
            "ts" | "mts" | "cts" => Lang::Ts,
            "tsx" => Lang::Tsx,
            "py" => Lang::Python,
            "rs" => Lang::Rust,
            "md" | "markdown" => Lang::Markdown,
            _ => Lang::Other,
        }
    }

    pub fn is_js_like(self) -> bool {
        matches!(self, Lang::Js | Lang::Jsx | Lang::Ts | Lang::Tsx)
    }

    pub fn parse(self, text: &str) -> Option<Tree> {
        let grammar: tree_sitter_language::LanguageFn = match self {
            Lang::Js | Lang::Jsx => tree_sitter_javascript::LANGUAGE,
            Lang::Ts => tree_sitter_typescript::LANGUAGE_TYPESCRIPT,
            Lang::Tsx => tree_sitter_typescript::LANGUAGE_TSX,
            Lang::Python => tree_sitter_python::LANGUAGE,
            _ => return None,
        };
        let mut parser = Parser::new();
        parser.set_language(&grammar.into()).ok()?;
        parser.parse(text, None)
    }
}

/// Checks whether the project configures Prettier, ESLint, or Biome.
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

/// Resolves a requested file path relative to `folder`, rejecting paths escaping `folder`.
fn resolve_file(folder: &Path, rel: &str) -> Option<PathBuf> {
    let p = Path::new(rel);
    let candidate = if p.is_absolute() {
        p.to_path_buf()
    } else {
        folder.join(p)
    };
    let canon_folder = std::fs::canonicalize(folder).ok()?;
    let canon_file = std::fs::canonicalize(&candidate).ok()?;
    if !canon_file.starts_with(&canon_folder) || !canon_file.is_file() {
        return None;
    }
    let meta = std::fs::metadata(&canon_file).ok()?;
    if meta.len() > MAX_FILE_BYTES {
        return None;
    }
    Some(canon_file)
}

/// Runs Karya CodeSweep on a single request and returns the structured response.
pub fn run(request: Request) -> Response {
    let folder = Path::new(&request.folder);
    let mut response = Response {
        external_formatter_detected: detect_external_formatter(folder),
        ..Response::default()
    };

    let files: Vec<FileRequest> = if request.mode == Mode::WholeProject && request.files.is_empty()
    {
        collect_project_files(folder)
            .into_iter()
            .map(|path| FileRequest {
                path,
                changed_lines: None,
            })
            .collect()
    } else {
        request.files.clone()
    };

    // Load all requested files first so safe removal can run before final checks/formatting.
    let mut loaded: Vec<(FileRequest, PathBuf, Lang, String)> = Vec::new();
    for file_req in &files {
        let Some(full_path) = resolve_file(folder, &file_req.path) else {
            continue;
        };
        let Ok(original) = std::fs::read_to_string(&full_path) else {
            continue;
        };
        let lang = Lang::from_path(&full_path);
        loaded.push((file_req.clone(), full_path, lang, original));
    }

    let mut effective_texts: BTreeMap<String, String> = BTreeMap::new();
    if request.auto_remove_changed || !request.remove_ids.is_empty() {
        let buffers: Vec<remove::FileBuffer> = loaded
            .iter()
            .map(|(req, _, lang, text)| remove::FileBuffer {
                path: req.path.clone(),
                lang: *lang,
                original_text: text.clone(),
                changed_lines: req.changed_lines.clone(),
            })
            .collect();
        let edits = remove::apply_safe_removals(
            &buffers,
            request.mode,
            request.auto_remove_changed,
            &request.remove_ids,
        );
        for edit in &edits {
            effective_texts.insert(edit.path.clone(), edit.after_text.clone());
        }
        response.auto_edits = edits;
    }

    // Pre-collect identifier tokens across all project `.py` files when checking any Python file
    // (for both Changed and WholeProject modes).
    let has_python = loaded.iter().any(|(_, _, lang, _)| *lang == Lang::Python);
    let mut py_ident_file_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut py_file_idents: BTreeMap<PathBuf, BTreeSet<String>> = BTreeMap::new();
    if request.check && has_python {
        collect_python_project_idents(folder, &mut py_file_idents, &mut py_ident_file_counts);
    }

    // For whole-project unused export analysis across JS/TS/JSX files.
    struct ProjectExport {
        file: String,
        text: String,
        start_byte: usize,
        end_byte: usize,
        fingerprint: String,
    }
    let mut js_exports: BTreeMap<String, Vec<ProjectExport>> = BTreeMap::new();
    let mut js_refs_by_file: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let entry_files = collect_package_entry_files(folder);

    for (file_req, full_path, lang, original) in &loaded {
        let lang = *lang;
        let current = effective_texts
            .get(&file_req.path)
            .map(String::as_str)
            .unwrap_or(original.as_str());

        if lang == Lang::Rust {
            if request.check {
                response.findings.extend(rust_support::check_rust_file(&file_req.path, current));
            }
            if request.format && !response.external_formatter_detected {
                let ranges = if request.whole_file { None } else { file_req.changed_lines.as_deref() };
                if let Some(text) = rust_support::format_rust(folder, full_path, current, ranges)
                    && text != current
                    && format::only_whitespace_changed(current, &text)
                {
                    response.formatted_files.push(FormattedFile {
                        path: file_req.path.clone(),
                        text,
                    });
                }
            }
            continue;
        }

        let ext_lower = full_path
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        if ext_lower == "json" || ext_lower == "jsonc" {
            let mut has_err = false;
            if request.check {
                let jf = json_support::check_json(full_path, current);
                has_err = jf.iter().any(|f| f.rule == "syntax_error");
                for mut f in jf {
                    f.file = file_req.path.clone();
                    f.file_fingerprint = Some(fingerprint_bytes(current.as_bytes()));
                    if f.rule == "syntax_error" {
                        response.syntax_errors.push(f.clone());
                    }
                    response.findings.push(f);
                }
            }
            if request.format && !has_err && !response.external_formatter_detected {
                let ranges = if request.whole_file { None } else { file_req.changed_lines.as_deref() };
                if let Some(text) = json_support::format_json(full_path, current, "  ", ranges)
                    && text != current
                    && format::only_whitespace_changed(current, &text)
                {
                    response.formatted_files.push(FormattedFile {
                        path: file_req.path.clone(),
                        text,
                    });
                }
            }
            continue;
        }
        if ext_lower == "toml" {
            let mut has_err = false;
            if request.check {
                let tf = toml_support::check_toml(&file_req.path, current);
                has_err = tf.iter().any(|f| f.rule == "syntax_error");
                for mut f in tf {
                    f.file_fingerprint = Some(fingerprint_bytes(current.as_bytes()));
                    if f.rule == "syntax_error" {
                        response.syntax_errors.push(f.clone());
                    }
                    response.findings.push(f);
                }
            }
            if request.format && !has_err && !response.external_formatter_detected {
                let ranges = if request.whole_file { None } else { file_req.changed_lines.as_deref() };
                if let Some(text) = toml_support::format_toml(current, ranges)
                    && text != current
                    && format::only_whitespace_changed(current, &text)
                {
                    response.formatted_files.push(FormattedFile {
                        path: file_req.path.clone(),
                        text,
                    });
                }
            }
            continue;
        }

        let tree = lang.parse(current);
        let mut has_syntax_error = false;
        let fp = fingerprint_bytes(current.as_bytes());

        if let Some(ref t) = tree
            && let Some((err_line, (s, e))) = checks::first_syntax_error_span(t.root_node())
        {
            has_syntax_error = true;
            let finding = checks::make_finding(
                &file_req.path,
                current,
                &fp,
                s,
                e,
                "syntax_error",
                None,
                format!("This file has a mistake near line {err_line}."),
                FindingAction::Agent,
                None,
            );
            response.syntax_errors.push(finding.clone());
            response.findings.push(finding);
        }

        if request.check && !has_syntax_error && let Some(ref t) = tree {
            let file_findings = if lang == Lang::Python {
                let canon = std::fs::canonicalize(full_path).unwrap_or_else(|_| full_path.clone());
                let self_idents = py_file_idents.get(&canon);
                let other_refs: BTreeSet<String> = py_ident_file_counts
                    .iter()
                    .filter(|(tok, count)| {
                        let own = self_idents.is_some_and(|s| s.contains(*tok));
                        **count > usize::from(own)
                    })
                    .map(|(tok, _)| tok.clone())
                    .collect();
                python_support::check_python_tree_with_project_refs(
                    &file_req.path,
                    current,
                    t.root_node(),
                    Some(&other_refs),
                )
                    .into_iter()
                    .map(|mut f| {
                        f.file_fingerprint = Some(fp.clone());
                        f
                    })
                    .collect()
            } else {
                checks::check_file(&file_req.path, lang, current, t.root_node())
            };
            response.findings.extend(file_findings);

            if request.mode == Mode::WholeProject && lang.is_js_like() {
                let (exports, refs) = checks::collect_exports_and_refs(current, t.root_node());
                for site in exports {
                    js_exports.entry(site.name).or_default().push(ProjectExport {
                        file: file_req.path.clone(),
                        text: current.to_owned(),
                        start_byte: site.start_byte,
                        end_byte: site.end_byte,
                        fingerprint: fp.clone(),
                    });
                }
                js_refs_by_file.insert(file_req.path.clone(), refs);
            }
        }

        if request.format && !has_syntax_error && !response.external_formatter_detected {
            let ranges = if request.whole_file {
                None
            } else {
                file_req.changed_lines.as_deref()
            };
            let formatted = format::format_text(
                folder,
                full_path,
                lang,
                current,
                tree.as_ref(),
                ranges,
            );
            if let Some(text) = formatted
                && text != current
                && format::only_whitespace_changed(current, &text)
            {
                response.formatted_files.push(FormattedFile {
                    path: file_req.path.clone(),
                    text,
                });
            }
        }
    }

    if request.check && request.mode == Mode::WholeProject {
        for (name, locations) in js_exports {
            if name.starts_with('_') {
                continue;
            }
            for exp in locations {
                let norm = normalize_rel_path(&exp.file);
                if entry_files.contains(&norm) || is_test_file(&norm) {
                    continue;
                }
                let used_by_non_test = js_refs_by_file.iter().any(|(other_file, refs)| {
                    other_file != &exp.file
                        && !is_test_file(&normalize_rel_path(other_file))
                        && refs.contains(&name)
                });
                if !used_by_non_test {
                    response.findings.push(checks::make_finding(
                        &exp.file,
                        &exp.text,
                        &exp.fingerprint,
                        exp.start_byte,
                        exp.end_byte,
                        "unused_export",
                        Some(name.clone()),
                        format!(
                            "Nothing in this project uses `{name}`. If it is meant for others, leave it."
                        ),
                        FindingAction::Show,
                        None,
                    ));
                }
            }
        }

        let target_dir = request.rust_target_dir.as_deref().map(Path::new);
        response.rust_warnings = rust_support::check_rust_project_with_target(folder, target_dir, request.mode);
        response.rust_warnings.extend(rust_support::check_rust_whole_project(folder));
    }

    if request.check && request.mode == Mode::Changed {
        let target_dir = request.rust_target_dir.as_deref().map(Path::new);
        let has_rust = loaded.iter().any(|(_, _, lang, _)| *lang == Lang::Rust);
        if has_rust && target_dir.is_some_and(Path::exists) {
            response.rust_warnings = rust_support::check_rust_project_with_target(folder, target_dir, request.mode);
        }
    }

    response
}

fn normalize_rel_path(path: &str) -> String {
    let slash = path.replace('\\', "/");
    slash.strip_prefix("./").unwrap_or(&slash).to_owned()
}

fn is_test_file(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    lower.contains(".test.")
        || lower.contains(".spec.")
        || lower.starts_with("test/")
        || lower.starts_with("tests/")
        || lower.starts_with("__tests__/")
        || lower.contains("/test/")
        || lower.contains("/tests/")
        || lower.contains("/__tests__/")
}

fn collect_package_entry_files(folder: &Path) -> BTreeSet<String> {
    let mut entries = BTreeSet::new();
    let pkg_path = folder.join("package.json");
    let Ok(text) = std::fs::read_to_string(pkg_path) else {
        return entries;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) else {
        return entries;
    };
    for field in ["main", "module", "types", "typings"] {
        if let Some(s) = val.get(field).and_then(|v| v.as_str()) {
            entries.insert(normalize_rel_path(s));
        }
    }
    if let Some(bin) = val.get("bin") {
        collect_json_strings(bin, &mut entries);
    }
    if let Some(exports) = val.get("exports") {
        collect_json_strings(exports, &mut entries);
    }
    entries
}

fn collect_json_strings(val: &serde_json::Value, out: &mut BTreeSet<String>) {
    match val {
        serde_json::Value::String(s) => {
            out.insert(normalize_rel_path(s));
        }
        serde_json::Value::Array(arr) => {
            for item in arr {
                collect_json_strings(item, out);
            }
        }
        serde_json::Value::Object(map) => {
            for v in map.values() {
                collect_json_strings(v, out);
            }
        }
        _ => {}
    }
}

fn collect_python_project_idents(
    folder: &Path,
    per_file: &mut BTreeMap<PathBuf, BTreeSet<String>>,
    file_counts: &mut BTreeMap<String, usize>,
) {
    const PY_SKIP_DIRS: &[&str] = &[
        ".git",
        "node_modules",
        "target",
        "__pycache__",
        ".venv",
        "venv",
    ];
    let mut stack = vec![folder.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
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
                if !PY_SKIP_DIRS.contains(&name) {
                    stack.push(path);
                }
            } else if meta.is_file()
                && Lang::from_path(&path) == Lang::Python
                && meta.len() <= MAX_FILE_BYTES
                && let Ok(text) = std::fs::read_to_string(&path)
            {
                let canon = std::fs::canonicalize(&path).unwrap_or(path);
                let toks: BTreeSet<String> = python_support::iter_ident_tokens(&text)
                    .map(str::to_owned)
                    .collect();
                for tok in &toks {
                    *file_counts.entry(tok.clone()).or_default() += 1;
                }
                per_file.insert(canon, toks);
            }
        }
    }
}

fn collect_project_files(folder: &Path) -> Vec<String> {
    const SKIP_DIRS: &[&str] = &[
        ".git",
        "target",
        "node_modules",
        "dist",
        "build",
        ".next",
        "__pycache__",
    ];
    let mut out = Vec::new();
    let mut stack = vec![folder.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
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
                    stack.push(path);
                }
            } else if meta.is_file() {
                let lang = Lang::from_path(&path);
                let ext_ok = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "json" | "jsonc" | "toml"));
                if (matches!(
                    lang,
                    Lang::Js | Lang::Jsx | Lang::Ts | Lang::Tsx | Lang::Python | Lang::Rust
                ) || ext_ok)
                    && let Ok(rel) = path.strip_prefix(folder)
                {
                    out.push(rel.to_string_lossy().replace('\\', "/"));
                }
            }
        }
    }
    out.sort();
    out
}

#[cfg(test)]
mod tests;
