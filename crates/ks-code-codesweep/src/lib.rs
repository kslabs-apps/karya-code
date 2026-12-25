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
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct FormattedFile {
    pub path: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Finding {
    pub file: String,
    pub line: usize,
    pub rule: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub message: String,
    /// One of: "remove", "change", "agent", "show".
    pub action: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Response {
    pub formatted_files: Vec<FormattedFile>,
    pub findings: Vec<Finding>,
    pub external_formatter_detected: bool,
    pub syntax_errors: Vec<Finding>,
    pub rust_warnings: Vec<Finding>,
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
    let candidate = if p.is_absolute() { p.to_path_buf() } else { folder.join(p) };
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

    let files: Vec<FileRequest> = if request.mode == Mode::WholeProject && request.files.is_empty() {
        collect_project_files(folder)
            .into_iter()
            .map(|path| FileRequest { path, changed_lines: None })
            .collect()
    } else {
        request.files.clone()
    };

    // For whole-project unused export analysis across JS/TS/JSX files.
    let mut js_exports: BTreeMap<String, Vec<(String, usize)>> = BTreeMap::new();
    let mut js_refs_by_file: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    for file_req in &files {
        let Some(full_path) = resolve_file(folder, &file_req.path) else {
            continue;
        };
        let Ok(original) = std::fs::read_to_string(&full_path) else {
            continue;
        };
        let lang = Lang::from_path(&full_path);

        if lang == Lang::Rust {
            if request.format
                && let Some(formatted) = rust_support::format_rust(
                    folder,
                    &full_path,
                    &original,
                    if request.whole_file { None } else { file_req.changed_lines.as_deref() },
                )
                && formatted != original
                && format::only_whitespace_changed(&original, &formatted)
            {
                response.formatted_files.push(FormattedFile {
                    path: file_req.path.clone(),
                    text: formatted,
                });
            }
            continue;
        }

        let tree = lang.parse(&original);
        let mut has_syntax_error = false;

        if let Some(ref t) = tree
            && let Some(err_line) = checks::first_syntax_error_line(t.root_node())
        {
            has_syntax_error = true;
            let finding = Finding {
                file: file_req.path.clone(),
                line: err_line,
                rule: "syntax_error".into(),
                name: None,
                message: format!("This file has a mistake near line {err_line}."),
                action: "agent".into(),
            };
            response.syntax_errors.push(finding.clone());
            response.findings.push(finding);
        }

        if request.check && !has_syntax_error && let Some(ref t) = tree {
            let file_findings = checks::check_file(&file_req.path, lang, &original, t.root_node());
            response.findings.extend(file_findings);

            if request.mode == Mode::WholeProject && lang.is_js_like() {
                let (exports, refs) = checks::collect_exports_and_refs(&original, t.root_node());
                for (name, line) in exports {
                    js_exports.entry(name).or_default().push((file_req.path.clone(), line));
                }
                js_refs_by_file.insert(file_req.path.clone(), refs);
            }
        }

        if request.format && !has_syntax_error && !response.external_formatter_detected {
            let ranges = if request.whole_file { None } else { file_req.changed_lines.as_deref() };
            let formatted = format::format_text(folder, &full_path, lang, &original, tree.as_ref(), ranges);
            if let Some(text) = formatted
                && text != original
                && format::only_whitespace_changed(&original, &text)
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
            for (decl_file, line) in locations {
                let used_elsewhere = js_refs_by_file
                    .iter()
                    .any(|(other_file, refs)| other_file != &decl_file && refs.contains(&name));
                if !used_elsewhere {
                    response.findings.push(Finding {
                        file: decl_file,
                        line,
                        rule: "unused_export".into(),
                        name: Some(name.clone()),
                        message: format!(
                            "Nothing in this project uses `{name}`. If it is meant for others, leave it."
                        ),
                        action: "show".into(),
                    });
                }
            }
        }

        response.rust_warnings = rust_support::check_rust_project(folder);
    }

    response
}

fn collect_project_files(folder: &Path) -> Vec<String> {
    const SKIP_DIRS: &[&str] = &[".git", "target", "node_modules", "dist", "build", ".next", "__pycache__"];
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
                if matches!(lang, Lang::Js | Lang::Jsx | Lang::Ts | Lang::Tsx | Lang::Python | Lang::Rust)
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
