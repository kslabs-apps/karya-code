//! Static checks for JS, TS, JSX, and Python using tree-sitter (Spec 30 §3).
//! Never deletes code by itself; reports plain-word findings with exact UTF-16
//! columns, UTF-8 byte `edit_span`, deterministic `id`, and file fingerprint.

use std::collections::{BTreeMap, BTreeSet};

use tree_sitter::Node;

use crate::{EditSpan, Finding, FindingAction, Lang, fingerprint_bytes, make_finding_id, span_to_range_utf16};

/// Node.js built-in module names (with or without `node:` prefix).
const NODE_BUILTINS: &[&str] = &[
    "assert",
    "async_hooks",
    "buffer",
    "child_process",
    "cluster",
    "console",
    "constants",
    "crypto",
    "dgram",
    "diagnostics_channel",
    "dns",
    "domain",
    "events",
    "fs",
    "http",
    "http2",
    "https",
    "inspector",
    "module",
    "net",
    "os",
    "path",
    "perf_hooks",
    "process",
    "punycode",
    "querystring",
    "readline",
    "repl",
    "stream",
    "string_decoder",
    "sys",
    "test",
    "timers",
    "tls",
    "trace_events",
    "tty",
    "url",
    "util",
    "v8",
    "vm",
    "wasi",
    "worker_threads",
    "zlib",
];

/// Standard JavaScript, browser, and Node.js globals skipped by the JS-only undeclared check.
const JS_GLOBALS: &[&str] = &[
    // JS standard library
    "globalThis",
    "undefined",
    "NaN",
    "Infinity",
    "eval",
    "isFinite",
    "isNaN",
    "parseFloat",
    "parseInt",
    "decodeURI",
    "decodeURIComponent",
    "encodeURI",
    "encodeURIComponent",
    "Object",
    "Function",
    "Boolean",
    "Symbol",
    "Error",
    "AggregateError",
    "EvalError",
    "RangeError",
    "ReferenceError",
    "SyntaxError",
    "TypeError",
    "URIError",
    "Number",
    "BigInt",
    "Math",
    "Date",
    "String",
    "RegExp",
    "Array",
    "Int8Array",
    "Uint8Array",
    "Uint8ClampedArray",
    "Int16Array",
    "Uint16Array",
    "Int32Array",
    "Uint32Array",
    "Float32Array",
    "Float64Array",
    "BigInt64Array",
    "BigUint64Array",
    "Map",
    "Set",
    "WeakMap",
    "WeakSet",
    "ArrayBuffer",
    "SharedArrayBuffer",
    "DataView",
    "JSON",
    "Promise",
    "Reflect",
    "Proxy",
    "Intl",
    "FinalizationRegistry",
    "WeakRef",
    "AbortController",
    "AbortSignal",
    "structuredClone",
    "queueMicrotask",
    "atob",
    "btoa",
    "TextEncoder",
    "TextDecoder",
    "URL",
    "URLSearchParams",
    "Event",
    "EventTarget",
    "CustomEvent",
    "Headers",
    "Request",
    "Response",
    "FormData",
    "Blob",
    "File",
    "FileReader",
    "ReadableStream",
    "WritableStream",
    "TransformStream",
    "WebSocket",
    "MessageChannel",
    "MessagePort",
    "BroadcastChannel",
    "performance",
    "crypto",
    "arguments",
    // Browser globals
    "window",
    "document",
    "navigator",
    "location",
    "history",
    "screen",
    "localStorage",
    "sessionStorage",
    "indexedDB",
    "fetch",
    "XMLHttpRequest",
    "alert",
    "confirm",
    "prompt",
    "requestAnimationFrame",
    "cancelAnimationFrame",
    "getComputedStyle",
    "matchMedia",
    "MutationObserver",
    "IntersectionObserver",
    "ResizeObserver",
    "HTMLElement",
    "Element",
    "Node",
    "Document",
    "Window",
    "CSS",
    "DOMParser",
    "Image",
    "Audio",
    "Notification",
    "Worker",
    "ServiceWorker",
    "caches",
    "self",
    "top",
    "parent",
    "frames",
    "chrome",
    "browser",
    // Node / CommonJS globals
    "console",
    "process",
    "Buffer",
    "global",
    "setTimeout",
    "clearTimeout",
    "setInterval",
    "clearInterval",
    "setImmediate",
    "clearImmediate",
    "require",
    "module",
    "exports",
    "__dirname",
    "__filename",
    // Classic JSX runtime
    "React",
];

/// Returns true when `source` names a Node.js built-in module.
pub fn is_node_builtin(source: &str) -> bool {
    if source.starts_with("node:") {
        return true;
    }
    let root = source.split('/').next().unwrap_or(source);
    NODE_BUILTINS.contains(&root)
}

/// Returns the 1-indexed line number of the first syntax error or missing token, if any.
pub fn first_syntax_error_line(root: Node<'_>) -> Option<usize> {
    first_syntax_error_span(root).map(|(line, _)| line)
}

/// Returns `(1-based line, byte_start..byte_end)` of the first syntax error or missing token, if any.
pub fn first_syntax_error_span(root: Node<'_>) -> Option<(usize, (usize, usize))> {
    if !root.has_error() {
        return None;
    }
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.is_error() || node.is_missing() {
            return Some((
                node.start_position().row + 1,
                (node.start_byte(), node.end_byte()),
            ));
        }
        for i in (0..node.child_count()).rev() {
            if let Some(child) = node.child(i)
                && (child.has_error() || child.is_error() || child.is_missing())
            {
                stack.push(child);
            }
        }
    }
    Some((
        root.start_position().row + 1,
        (root.start_byte(), root.end_byte()),
    ))
}

/// Checks a single parsed JS/TS/JSX or Python file.
pub fn check_file(file: &str, lang: Lang, text: &str, root: Node<'_>) -> Vec<Finding> {
    let fp = fingerprint_bytes(text.as_bytes());
    if lang.is_js_like() {
        check_js(file, lang, text, root, &fp)
    } else if lang == Lang::Python {
        check_python(file, text, root, &fp)
    } else {
        Vec::new()
    }
}

/// Returns true when a finding is an undeclared-name / missing-name diagnostic.
pub fn is_undeclared_finding(f: &Finding) -> bool {
    f.rule == "undeclared"
        || f.message.contains("never declared")
        || f.message.contains("name does not exist")
}

/// Builds a Finding with exact UTF-16 positions, deterministic ID, and fingerprint.
#[allow(clippy::too_many_arguments)]
pub(crate) fn make_finding(
    file: &str,
    text: &str,
    fp: &str,
    byte_start: usize,
    byte_end: usize,
    rule: &str,
    name: Option<String>,
    message: String,
    action: FindingAction,
    edit_span: Option<EditSpan>,
) -> Finding {
    let (line, col, end_line, end_col) = span_to_range_utf16(text, byte_start, byte_end);
    let span_key = edit_span
        .as_ref()
        .map(|s| (s.start, s.end))
        .or(Some((byte_start, byte_end)));
    let id = make_finding_id(file, rule, line, name.as_deref(), span_key);
    Finding {
        id,
        file: file.to_owned(),
        line,
        col: Some(col),
        end_line: Some(end_line),
        end_col: Some(end_col),
        edit_span,
        file_fingerprint: Some(fp.to_owned()),
        rule: rule.to_owned(),
        name,
        message,
        action,
    }
}

/// A JS/TS/JSX exported symbol location (byte offsets in the file as read).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportSite {
    pub name: String,
    pub line: usize,
    pub start_byte: usize,
    pub end_byte: usize,
}

/// Collects exported names (with 1-indexed line and byte span) and referenced/imported
/// identifier names for whole-project unused export analysis on JS/TS/JSX files.
pub fn collect_exports_and_refs(
    text: &str,
    root: Node<'_>,
) -> (Vec<ExportSite>, BTreeSet<String>) {
    let mut exports = Vec::new();
    let mut refs = BTreeSet::new();
    let mut cursor = root.walk();

    for child in root.children(&mut cursor) {
        if child.kind() == "export_statement" {
            collect_export_names(child, text, &mut exports);
            if child.child_by_field_name("source").is_some() {
                collect_export_clause_source_names(child, text, &mut refs);
            }
        }
    }

    walk_nodes(root, &mut |node| match node.kind() {
        "identifier" | "type_identifier" | "shorthand_property_identifier" => {
            if let Some(parent) = node.parent() {
                match parent.kind() {
                    "export_specifier" => {
                        if parent.child_by_field_name("name").map(|n| n.id()) == Some(node.id())
                            && let Some(gp) = parent.parent().and_then(|g| g.parent())
                            && gp.kind() == "export_statement"
                            && gp.child_by_field_name("source").is_some()
                        {
                            refs.insert(slice(text, node).to_owned());
                        }
                        return;
                    }
                    "import_specifier" => {
                        if parent.child_by_field_name("name").map(|n| n.id()) == Some(node.id()) {
                            refs.insert(slice(text, node).to_owned());
                        }
                        return;
                    }
                    "function_declaration"
                    | "generator_function_declaration"
                    | "class_declaration"
                    | "variable_declarator"
                    | "type_alias_declaration"
                    | "interface_declaration"
                    | "enum_declaration"
                        if parent.child_by_field_name("name").map(|n| n.id()) == Some(node.id()) =>
                    {
                        return;
                    }
                    _ => {}
                }
            }
            refs.insert(slice(text, node).to_owned());
        }
        _ => {}
    });

    (exports, refs)
}

fn collect_export_names(
    node: Node<'_>,
    text: &str,
    out: &mut Vec<ExportSite>,
) {
    if node.child_by_field_name("source").is_some() {
        return;
    }
    let mut is_default = false;
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "default" {
            is_default = true;
            continue;
        }
        match child.kind() {
            "function_declaration"
            | "generator_function_declaration"
            | "class_declaration"
            | "type_alias_declaration"
            | "interface_declaration"
            | "enum_declaration" => {
                if is_default {
                    continue;
                }
                if let Some(name_node) = child.child_by_field_name("name") {
                    out.push(ExportSite {
                        name: slice(text, name_node).to_owned(),
                        line: name_node.start_position().row + 1,
                        start_byte: name_node.start_byte(),
                        end_byte: name_node.end_byte(),
                    });
                }
            }
            "lexical_declaration" | "variable_declaration" => {
                let mut inner = child.walk();
                for decl in child.children(&mut inner) {
                    if decl.kind() == "variable_declarator"
                        && let Some(name_node) = decl.child_by_field_name("name")
                        && name_node.kind() == "identifier"
                    {
                        out.push(ExportSite {
                            name: slice(text, name_node).to_owned(),
                            line: name_node.start_position().row + 1,
                            start_byte: name_node.start_byte(),
                            end_byte: name_node.end_byte(),
                        });
                    }
                }
            }
            "export_clause" => {
                let mut inner = child.walk();
                for spec in child.children(&mut inner) {
                    if spec.kind() == "export_specifier" {
                        let exported = spec
                            .child_by_field_name("alias")
                            .or_else(|| spec.child_by_field_name("name"));
                        if let Some(n) = exported {
                            out.push(ExportSite {
                                name: slice(text, n).to_owned(),
                                line: n.start_position().row + 1,
                                start_byte: n.start_byte(),
                                end_byte: n.end_byte(),
                            });
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn collect_export_clause_source_names(node: Node<'_>, text: &str, refs: &mut BTreeSet<String>) {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "export_clause" {
            let mut inner = child.walk();
            for spec in child.children(&mut inner) {
                if spec.kind() == "export_specifier"
                    && let Some(name_node) = spec.child_by_field_name("name")
                {
                    refs.insert(slice(text, name_node).to_owned());
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
struct Decl {
    name: String,
    byte_start: usize,
    byte_end: usize,
    node_id: usize,
    kind: DeclKind,
    exported: bool,
    /// True when the owning declaration statement is a direct child of `program`.
    is_top_level: bool,
    /// For unused functions/classes, ignore recursive reads inside this byte range.
    self_body_range: Option<(usize, usize)>,
    /// For imports: owning `import_statement` byte range and source module path.
    import_stmt_id: Option<usize>,
    import_spec_range: Option<(usize, usize)>,
    import_kind: Option<ImportKind>,
    import_source: Option<String>,
    /// For variables: owning declaration/declarator info for edit_span & call-initializer check.
    var_is_call_like: bool,
    var_edit_span: Option<EditSpan>,
    /// For `let` declarations: byte span of `let` keyword when safe to replace with `const`.
    let_edit_span: Option<EditSpan>,
    /// For `let` statements with multiple declarators, track all declarator names in that statement.
    let_group_names: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeclKind {
    Import,
    Function,
    Class,
    Type,
    Interface,
    Enum,
    ConstVar,
    LetVar,
    VarVar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImportKind {
    Default,
    Namespace,
    Named,
}

#[derive(Debug, Clone)]
struct ImportStmtInfo {
    byte_start: usize,
    byte_end: usize,
    spec_ids: Vec<usize>,
    named_block_range: Option<(usize, usize)>,
}

fn check_js(file: &str, lang: Lang, text: &str, root: Node<'_>, fp: &str) -> Vec<Finding> {
    let mut findings = Vec::new();
    let is_ts = matches!(lang, Lang::Ts | Lang::Tsx);
    let is_module = {
        let mut c = root.walk();
        root.children(&mut c)
            .any(|ch| matches!(ch.kind(), "import_statement" | "export_statement"))
    };

    // Checks that always run, even when eval/with is present.
    check_js_unreachable(file, text, root, fp, &mut findings);
    check_js_faults(file, text, root, fp, &mut findings);

    let mut has_dynamic_scope = false;
    let mut decls: Vec<Decl> = Vec::new();
    let mut import_stmts: BTreeMap<usize, ImportStmtInfo> = BTreeMap::new();
    let mut exported_names: BTreeSet<String> = BTreeSet::new();
    let mut reads: BTreeMap<String, Vec<(usize, usize)>> = BTreeMap::new();
    let mut writes: BTreeSet<String> = BTreeSet::new();
    let mut decl_ids: BTreeSet<usize> = BTreeSet::new();
    let mut all_declared_names: BTreeSet<String> = BTreeSet::new();
    let mut var_stmts: Vec<(usize, usize, Option<String>)> = Vec::new();
    let mut type_param_names: BTreeSet<String> = BTreeSet::new();

    walk_nodes(root, &mut |node| match node.kind() {
        "with_statement" => {
            has_dynamic_scope = true;
        }
        "call_expression" => {
            if let Some(func) = node.child_by_field_name("function")
                && func.kind() == "identifier"
                && slice(text, func) == "eval"
            {
                has_dynamic_scope = true;
            }
        }
        "import_statement" => {
            collect_js_imports(
                node,
                text,
                &mut decls,
                &mut decl_ids,
                &mut all_declared_names,
                &mut import_stmts,
            );
        }
        "function_declaration" | "generator_function_declaration" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = slice(text, name_node).to_owned();
                let exported = is_directly_exported(node);
                if exported {
                    exported_names.insert(name.clone());
                }
                decl_ids.insert(name_node.id());
                all_declared_names.insert(name.clone());
                let self_body_range = node
                    .child_by_field_name("body")
                    .map(|b| (b.start_byte(), b.end_byte()));
                decls.push(Decl {
                    name,
                    byte_start: name_node.start_byte(),
                    byte_end: name_node.end_byte(),
                    node_id: name_node.id(),
                    kind: DeclKind::Function,
                    exported,
                    is_top_level: node.parent().is_some_and(|p| p.kind() == "program"),
                    self_body_range,
                    import_stmt_id: None,
                    import_spec_range: None,
                    import_kind: None,
                    import_source: None,
                    var_is_call_like: false,
                    var_edit_span: None,
                    let_edit_span: None,
                    let_group_names: Vec::new(),
                });
            }
        }
        "function_expression" | "class" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                decl_ids.insert(name_node.id());
                all_declared_names.insert(slice(text, name_node).to_owned());
            }
        }
        "class_declaration" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = slice(text, name_node).to_owned();
                let exported = is_directly_exported(node);
                if exported {
                    exported_names.insert(name.clone());
                }
                decl_ids.insert(name_node.id());
                all_declared_names.insert(name.clone());
                let self_body_range = node
                    .child_by_field_name("body")
                    .map(|b| (b.start_byte(), b.end_byte()));
                decls.push(Decl {
                    name,
                    byte_start: name_node.start_byte(),
                    byte_end: name_node.end_byte(),
                    node_id: name_node.id(),
                    kind: DeclKind::Class,
                    exported,
                    is_top_level: node.parent().is_some_and(|p| p.kind() == "program"),
                    self_body_range,
                    import_stmt_id: None,
                    import_spec_range: None,
                    import_kind: None,
                    import_source: None,
                    var_is_call_like: false,
                    var_edit_span: None,
                    let_edit_span: None,
                    let_group_names: Vec::new(),
                });
            }
        }
        "type_alias_declaration" | "interface_declaration" | "enum_declaration" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = slice(text, name_node).to_owned();
                let exported = is_directly_exported(node);
                if exported {
                    exported_names.insert(name.clone());
                }
                decl_ids.insert(name_node.id());
                all_declared_names.insert(name.clone());
                let kind = match node.kind() {
                    "type_alias_declaration" => DeclKind::Type,
                    "interface_declaration" => DeclKind::Interface,
                    _ => DeclKind::Enum,
                };
                decls.push(Decl {
                    name,
                    byte_start: name_node.start_byte(),
                    byte_end: name_node.end_byte(),
                    node_id: name_node.id(),
                    kind,
                    exported,
                    is_top_level: node.parent().is_some_and(|p| p.kind() == "program"),
                    self_body_range: None,
                    import_stmt_id: None,
                    import_spec_range: None,
                    import_kind: None,
                    import_source: None,
                    var_is_call_like: false,
                    var_edit_span: None,
                    let_edit_span: None,
                    let_group_names: Vec::new(),
                });
            }
        }
        "type_parameter" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                decl_ids.insert(name_node.id());
                type_param_names.insert(slice(text, name_node).to_owned());
            }
        }
        "formal_parameters" => {
            collect_pattern_names_only(node, text, &mut all_declared_names);
        }
        "catch_clause" => {
            if let Some(param) = node.child_by_field_name("parameter") {
                collect_pattern_names_only(param, text, &mut all_declared_names);
            }
        }
        "lexical_declaration" => {
            let kw_node = node.child(0);
            let is_let = kw_node.is_some_and(|c| slice(text, c) == "let");
            let exported = is_directly_exported(node);
            let kind = if is_let {
                DeclKind::LetVar
            } else {
                DeclKind::ConstVar
            };
            let let_edit_span = if is_let && !exported {
                kw_node.map(|kw| EditSpan {
                    start: kw.start_byte(),
                    end: kw.end_byte(),
                    replacement: "const".into(),
                })
            } else {
                None
            };
            let declarators: Vec<Node<'_>> = {
                let mut c = node.walk();
                node.children(&mut c)
                    .filter(|ch| ch.kind() == "variable_declarator")
                    .collect()
            };
            let is_top_level = node.parent().is_some_and(|p| p.kind() == "program");
            let single_declarator = declarators.len() == 1;
            let stmt_del_span = if !exported && single_declarator {
                Some(line_or_node_delete_span(text, node.start_byte(), node.end_byte()))
            } else {
                None
            };
            let mut let_group_names = Vec::new();
            for child in &declarators {
                if let Some(name_node) = child.child_by_field_name("name") {
                    collect_pattern_names_only(name_node, text, &mut all_declared_names);
                    collect_pattern_names_only_vec(name_node, text, &mut let_group_names);
                }
            }
            for (idx, child) in declarators.iter().enumerate() {
                if let Some(name_node) = child.child_by_field_name("name") {
                    let is_call_like = child
                        .child_by_field_name("value")
                        .is_some_and(expr_may_have_side_effect);
                    let edit_span = if exported || is_call_like {
                        None
                    } else if single_declarator {
                        stmt_del_span.clone()
                    } else {
                        declarator_delete_span(text, &declarators, idx)
                    };
                    collect_js_pattern_decls(
                        name_node,
                        text,
                        kind,
                        exported,
                        is_top_level,
                        is_call_like,
                        edit_span,
                        let_edit_span.clone(),
                        let_group_names.clone(),
                        &mut decls,
                        &mut decl_ids,
                        &mut exported_names,
                    );
                }
            }
        }
        "variable_declaration" => {
            let exported = is_directly_exported(node);
            let is_top_level = node.parent().is_some_and(|p| p.kind() == "program");
            let declarators: Vec<Node<'_>> = {
                let mut c = node.walk();
                node.children(&mut c)
                    .filter(|ch| ch.kind() == "variable_declarator")
                    .collect()
            };
            let single_declarator = declarators.len() == 1;
            let stmt_del_span = if !exported && single_declarator {
                Some(line_or_node_delete_span(text, node.start_byte(), node.end_byte()))
            } else {
                None
            };
            let first_name = declarators
                .first()
                .and_then(|d| d.child_by_field_name("name"))
                .filter(|n| n.kind() == "identifier")
                .map(|n| slice(text, n).to_owned());
            var_stmts.push((node.start_byte(), node.end_byte(), first_name));
            for (idx, child) in declarators.iter().enumerate() {
                if let Some(name_node) = child.child_by_field_name("name") {
                    collect_pattern_names_only(name_node, text, &mut all_declared_names);
                    let is_call_like = child
                        .child_by_field_name("value")
                        .is_some_and(expr_may_have_side_effect);
                    let edit_span = if exported || is_call_like {
                        None
                    } else if single_declarator {
                        stmt_del_span.clone()
                    } else {
                        declarator_delete_span(text, &declarators, idx)
                    };
                    collect_js_pattern_decls(
                        name_node,
                        text,
                        DeclKind::VarVar,
                        exported,
                        is_top_level,
                        is_call_like,
                        edit_span,
                        None,
                        Vec::new(),
                        &mut decls,
                        &mut decl_ids,
                        &mut exported_names,
                    );
                }
            }
        }
        "export_statement" => {
            let mut c = node.walk();
            for child in node.children(&mut c) {
                if child.kind() == "export_clause" && node.child_by_field_name("source").is_none() {
                    let mut inner = child.walk();
                    for spec in child.children(&mut inner) {
                        if spec.kind() == "export_specifier"
                            && let Some(n) = spec.child_by_field_name("name")
                        {
                            let name = slice(text, n).to_owned();
                            exported_names.insert(name.clone());
                            reads
                                .entry(name)
                                .or_default()
                                .push((n.start_byte(), n.end_byte()));
                        }
                    }
                }
            }
        }
        "assignment_expression" | "augmented_assignment_expression" => {
            if let Some(left) = node.child_by_field_name("left") {
                collect_js_write_targets(left, text, &mut writes);
            }
        }
        "update_expression" => {
            if let Some(arg) = node.child_by_field_name("argument") {
                collect_js_write_targets(arg, text, &mut writes);
            }
        }
        "for_in_statement" => {
            if let Some(left) = node.child_by_field_name("left") {
                collect_js_write_targets(left, text, &mut writes);
                collect_pattern_names_only(left, text, &mut all_declared_names);
            }
        }
        _ => {}
    });

    // Always report `var` usage.
    let mut reported_var_lines = BTreeSet::new();
    for (s, e, name) in var_stmts {
        let line = byte_line(text, s);
        if reported_var_lines.insert(line) {
            findings.push(make_finding(
                file,
                text,
                fp,
                s,
                e,
                "no_var",
                name,
                "Use `let` or `const` instead of `var`.".into(),
                FindingAction::Agent,
                None,
            ));
        }
    }

    if has_dynamic_scope {
        findings.sort_by_key(|f| (f.line, f.col.unwrap_or(1), f.rule.clone()));
        return findings;
    }

    // Collect true reads (excluding declarations, write LHS, self-update RHS, and parameters).
    let mut reported_undeclared = BTreeSet::new();
    walk_nodes(root, &mut |node| {
        if !matches!(
            node.kind(),
            "identifier" | "type_identifier" | "shorthand_property_identifier"
        ) {
            return;
        }
        if decl_ids.contains(&node.id()) {
            return;
        }
        let is_write_target = is_js_write_target_ident(node);
        if is_js_non_read_identifier(node, text) && !is_write_target {
            return;
        }
        let name = slice(text, node);
        if !is_write_target {
            if is_self_update_read(node, name, text) {
                return;
            }
            reads
                .entry(name.to_owned())
                .or_default()
                .push((node.start_byte(), node.end_byte()));
        }

        // JS/JSX-only undeclared name check (never TS/TSX), including write targets so
        // removing a variable that is written later is caught by the safety guard.
        if !is_ts
            && node.kind() == "identifier"
            && !all_declared_names.contains(name)
            && !type_param_names.contains(name)
            && !JS_GLOBALS.contains(&name)
            && !is_safe_undeclared_position(node, text)
            && reported_undeclared.insert(name.to_owned())
        {
            let msg = if is_write_target {
                format!("`{name}` is assigned, but never declared.")
            } else {
                format!("`{name}` is used, but never declared.")
            };
            findings.push(make_finding(
                file,
                text,
                fp,
                node.start_byte(),
                node.end_byte(),
                "undeclared",
                Some(name.to_owned()),
                msg,
                FindingAction::Agent,
                None,
            ));
        }
    });

    // Helper: is a declaration read anywhere outside its own self_body_range?
    let is_decl_read = |d: &Decl| -> bool {
        let Some(locs) = reads.get(&d.name) else {
            return false;
        };
        if let Some((bs, be)) = d.self_body_range {
            locs.iter().any(|&(rs, re)| !(rs >= bs && re <= be))
        } else {
            !locs.is_empty()
        }
    };

    // Determine which import statements have ALL specifiers unused vs partial.
    let mut unused_import_ids_by_stmt: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for decl in &decls {
        if decl.kind == DeclKind::Import
            && let Some(stmt_id) = decl.import_stmt_id
            && !is_decl_read(decl)
        {
            unused_import_ids_by_stmt
                .entry(stmt_id)
                .or_default()
                .push(decl.node_id);
        }
    }

    for decl in &decls {
        if decl.name.starts_with('_') {
            continue;
        }
        if decl.exported || exported_names.contains(&decl.name) {
            if decl.kind == DeclKind::LetVar && !writes.contains(&decl.name) {
                let safe_let_edit = if decl.let_group_names.iter().all(|n| !writes.contains(n)) {
                    decl.let_edit_span.clone()
                } else {
                    None
                };
                findings.push(make_finding(
                    file,
                    text,
                    fp,
                    decl.byte_start,
                    decl.byte_end,
                    "let_never_reassigned",
                    Some(decl.name.clone()),
                    format!("`{}` never changes. Use `const`.", decl.name),
                    FindingAction::Change,
                    safe_let_edit,
                ));
            }
            continue;
        }

        let is_read = is_decl_read(decl);
        match decl.kind {
            DeclKind::Import => {
                if !is_read {
                    let source = decl.import_source.as_deref().unwrap_or("");
                    let stmt_info = decl.import_stmt_id.and_then(|id| import_stmts.get(&id));
                    let all_unused = stmt_info.is_some_and(|info| {
                        let unused_count = decl
                            .import_stmt_id
                            .and_then(|id| unused_import_ids_by_stmt.get(&id))
                            .map_or(0, Vec::len);
                        unused_count >= info.spec_ids.len()
                    });
                    let (action, edit_span) = if all_unused {
                        if is_node_builtin(source) {
                            let es = stmt_info.map(|info| {
                                line_or_node_delete_span(text, info.byte_start, info.byte_end)
                            });
                            (FindingAction::Remove, es)
                        } else {
                            // Whole non-Node / third-party import goes to Agent.
                            (FindingAction::Agent, None)
                        }
                    } else {
                        // Partial import: remove only this unused specifier.
                        let es = stmt_info.and_then(|info| {
                            let unused_set = decl
                                .import_stmt_id
                                .and_then(|id| unused_import_ids_by_stmt.get(&id));
                            import_specifier_delete_span(text, decl, info, unused_set)
                        });
                        (FindingAction::Remove, es)
                    };
                    findings.push(make_finding(
                        file,
                        text,
                        fp,
                        decl.byte_start,
                        decl.byte_end,
                        "unused_import",
                        Some(decl.name.clone()),
                        format!("`{}` is imported, but not used.", decl.name),
                        action,
                        edit_span,
                    ));
                }
            }
            DeclKind::Function => {
                if !is_read {
                    let (action, msg) = if !is_module && decl.is_top_level {
                        (
                            FindingAction::Show,
                            format!(
                                "The function `{}` is not used in this file. If another script uses it, leave it.",
                                decl.name
                            ),
                        )
                    } else {
                        (
                            FindingAction::Agent,
                            format!(
                                "The function `{}` is never used. Remove it, or call it.",
                                decl.name
                            ),
                        )
                    };
                    findings.push(make_finding(
                        file,
                        text,
                        fp,
                        decl.byte_start,
                        decl.byte_end,
                        "unused_function",
                        Some(decl.name.clone()),
                        msg,
                        action,
                        None,
                    ));
                }
            }
            DeclKind::Class => {
                if !is_read {
                    let (action, msg) = if !is_module && decl.is_top_level {
                        (
                            FindingAction::Show,
                            format!(
                                "The class `{}` is not used in this file. If another script uses it, leave it.",
                                decl.name
                            ),
                        )
                    } else {
                        (
                            FindingAction::Agent,
                            format!("The class `{}` is never used. Remove it, or use it.", decl.name),
                        )
                    };
                    findings.push(make_finding(
                        file,
                        text,
                        fp,
                        decl.byte_start,
                        decl.byte_end,
                        "unused_class",
                        Some(decl.name.clone()),
                        msg,
                        action,
                        None,
                    ));
                }
            }
            DeclKind::Type => {
                if !is_read {
                    findings.push(make_finding(
                        file,
                        text,
                        fp,
                        decl.byte_start,
                        decl.byte_end,
                        "unused_type",
                        Some(decl.name.clone()),
                        format!("The type `{}` is never used. Remove it, or use it.", decl.name),
                        FindingAction::Agent,
                        None,
                    ));
                }
            }
            DeclKind::Interface => {
                if !is_read {
                    findings.push(make_finding(
                        file,
                        text,
                        fp,
                        decl.byte_start,
                        decl.byte_end,
                        "unused_type",
                        Some(decl.name.clone()),
                        format!(
                            "The interface `{}` is never used. Remove it, or use it.",
                            decl.name
                        ),
                        FindingAction::Agent,
                        None,
                    ));
                }
            }
            DeclKind::Enum => {
                if !is_read {
                    findings.push(make_finding(
                        file,
                        text,
                        fp,
                        decl.byte_start,
                        decl.byte_end,
                        "unused_type",
                        Some(decl.name.clone()),
                        format!("The enum `{}` is never used. Remove it, or use it.", decl.name),
                        FindingAction::Agent,
                        None,
                    ));
                }
            }
            DeclKind::ConstVar | DeclKind::VarVar => {
                if !is_read {
                    let (action, msg, es) = if !is_module && decl.is_top_level {
                        (
                            FindingAction::Show,
                            format!(
                                "`{}` is declared at the top level, but nothing in this file reads it. If another script uses it, leave it.",
                                decl.name
                            ),
                            None,
                        )
                    } else if writes.contains(&decl.name) {
                        (
                            FindingAction::Agent,
                            format!(
                                "`{}` is changed here, but nothing reads it. Check whether it should be removed or used.",
                                decl.name
                            ),
                            None,
                        )
                    } else if decl.var_is_call_like {
                        (
                            FindingAction::Agent,
                            format!(
                                "`{}` gets a value from a call, but nothing reads it. Check if the call is needed.",
                                decl.name
                            ),
                            None,
                        )
                    } else {
                        (
                            FindingAction::Remove,
                            format!("`{}` gets a value, but nothing reads it.", decl.name),
                            decl.var_edit_span.clone(),
                        )
                    };
                    findings.push(make_finding(
                        file,
                        text,
                        fp,
                        decl.byte_start,
                        decl.byte_end,
                        "unused_variable",
                        Some(decl.name.clone()),
                        msg,
                        action,
                        es,
                    ));
                }
            }
            DeclKind::LetVar => {
                if !is_read {
                    let (action, msg, es) = if !is_module && decl.is_top_level {
                        (
                            FindingAction::Show,
                            format!(
                                "`{}` is declared at the top level, but nothing in this file reads it. If another script uses it, leave it.",
                                decl.name
                            ),
                            None,
                        )
                    } else if writes.contains(&decl.name) {
                        (
                            FindingAction::Agent,
                            format!(
                                "`{}` is changed here, but nothing reads it. Check whether it should be removed or used.",
                                decl.name
                            ),
                            None,
                        )
                    } else if decl.var_is_call_like {
                        (
                            FindingAction::Agent,
                            format!(
                                "`{}` gets a value from a call, but nothing reads it. Check if the call is needed.",
                                decl.name
                            ),
                            None,
                        )
                    } else {
                        (
                            FindingAction::Remove,
                            format!("`{}` gets a value, but nothing reads it.", decl.name),
                            decl.var_edit_span.clone(),
                        )
                    };
                    findings.push(make_finding(
                        file,
                        text,
                        fp,
                        decl.byte_start,
                        decl.byte_end,
                        "unused_variable",
                        Some(decl.name.clone()),
                        msg,
                        action,
                        es,
                    ));
                } else if !writes.contains(&decl.name) {
                    let safe_let_edit = if decl.let_group_names.iter().all(|n| !writes.contains(n))
                    {
                        decl.let_edit_span.clone()
                    } else {
                        None
                    };
                    findings.push(make_finding(
                        file,
                        text,
                        fp,
                        decl.byte_start,
                        decl.byte_end,
                        "let_never_reassigned",
                        Some(decl.name.clone()),
                        format!("`{}` never changes. Use `const`.", decl.name),
                        FindingAction::Change,
                        safe_let_edit,
                    ));
                }
            }
        }
    }

    // Trailing unused parameters (Show only, never Remove).
    check_js_trailing_params(file, text, root, fp, &mut findings);

    findings.sort_by_key(|f| (f.line, f.col.unwrap_or(1), f.rule.clone()));
    findings
}

fn check_js_faults(
    file: &str,
    text: &str,
    root: Node<'_>,
    fp: &str,
    findings: &mut Vec<Finding>,
) {
    walk_nodes(root, &mut |node| match node.kind() {
        "binary_expression" => {
            if let Some(op) = node.child_by_field_name("operator") {
                let op_text = slice(text, op);
                if matches!(op_text, "==" | "!=") {
                    let left_is_null = node
                        .child_by_field_name("left")
                        .is_some_and(|n| n.kind() == "null");
                    let right_is_null = node
                        .child_by_field_name("right")
                        .is_some_and(|n| n.kind() == "null");
                    if !left_is_null && !right_is_null {
                        let strict = if op_text == "==" { "===" } else { "!==" };
                        findings.push(make_finding(
                            file,
                            text,
                            fp,
                            op.start_byte(),
                            op.end_byte(),
                            "loose_equality",
                            None,
                            format!("Use `{strict}` instead of `{op_text}`."),
                            FindingAction::Agent,
                            None,
                        ));
                    }
                }
            }
        }
        "if_statement" => {
            if let Some(cond) = node.child_by_field_name("condition") {
                let inner = unwrap_parens(cond);
                if inner.kind() == "assignment_expression" {
                    findings.push(make_finding(
                        file,
                        text,
                        fp,
                        inner.start_byte(),
                        inner.end_byte(),
                        "assign_in_condition",
                        None,
                        "This assigns inside `if`. Did you mean `===`?".into(),
                        FindingAction::Agent,
                        None,
                    ));
                } else if is_constant_condition(inner) {
                    findings.push(make_finding(
                        file,
                        text,
                        fp,
                        inner.start_byte(),
                        inner.end_byte(),
                        "constant_condition",
                        None,
                        "This condition is always the same.".into(),
                        FindingAction::Agent,
                        None,
                    ));
                }
            }
        }
        "object" => {
            let mut seen_keys: BTreeSet<(String, &'static str)> = BTreeSet::new();
            let mut c = node.walk();
            for child in node.named_children(&mut c) {
                match child.kind() {
                    "pair" => {
                        if let Some(key_node) = child.child_by_field_name("key")
                            && let Some(key_name) = static_object_key(key_node, text)
                            && !seen_keys.insert((key_name.clone(), "data"))
                        {
                            findings.push(make_finding(
                                file,
                                text,
                                fp,
                                key_node.start_byte(),
                                key_node.end_byte(),
                                "duplicate_key",
                                Some(key_name.clone()),
                                format!("The key `{key_name}` appears twice."),
                                FindingAction::Agent,
                                None,
                            ));
                        }
                    }
                    "method_definition" => {
                        let role = method_accessor_role(child, text);
                        if let Some(name_node) = child.child_by_field_name("name")
                            && let Some(key_name) = static_object_key(name_node, text)
                            && !seen_keys.insert((key_name.clone(), role))
                        {
                            findings.push(make_finding(
                                file,
                                text,
                                fp,
                                name_node.start_byte(),
                                name_node.end_byte(),
                                "duplicate_key",
                                Some(key_name.clone()),
                                format!("The key `{key_name}` appears twice."),
                                FindingAction::Agent,
                                None,
                            ));
                        }
                    }
                    _ => {}
                }
            }
        }
        "switch_body" => {
            let mut seen_cases: BTreeSet<String> = BTreeSet::new();
            let mut seen_default = false;
            let mut c = node.walk();
            for child in node.named_children(&mut c) {
                match child.kind() {
                    "switch_case" => {
                        if let Some(val) = child.child_by_field_name("value") {
                            let val_text = slice(text, val).trim().to_owned();
                            if !seen_cases.insert(val_text.clone()) {
                                findings.push(make_finding(
                                    file,
                                    text,
                                    fp,
                                    val.start_byte(),
                                    val.end_byte(),
                                    "duplicate_case",
                                    Some(val_text.clone()),
                                    format!("The case `{val_text}` appears twice."),
                                    FindingAction::Agent,
                                    None,
                                ));
                            }
                        }
                    }
                    "switch_default" => {
                        if seen_default {
                            findings.push(make_finding(
                                file,
                                text,
                                fp,
                                child.start_byte(),
                                child.end_byte(),
                                "duplicate_case",
                                Some("default".into()),
                                "The case `default` appears twice.".into(),
                                FindingAction::Agent,
                                None,
                            ));
                        }
                        seen_default = true;
                    }
                    _ => {}
                }
            }
        }
        "catch_clause" => {
            if let Some(body) = node.child_by_field_name("body") {
                let mut c = body.walk();
                let has_non_comment = body.named_children(&mut c).any(|ch| ch.kind() != "comment");
                if !has_non_comment {
                    findings.push(make_finding(
                        file,
                        text,
                        fp,
                        body.start_byte(),
                        body.end_byte(),
                        "empty_catch",
                        None,
                        "This `catch` block is empty. Handle the error or explain why it is ignored."
                            .into(),
                        FindingAction::Agent,
                        None,
                    ));
                }
            }
        }
        "debugger_statement" => {
            findings.push(make_finding(
                file,
                text,
                fp,
                node.start_byte(),
                node.end_byte(),
                "debugger",
                None,
                "Remove this `debugger` statement.".into(),
                FindingAction::Agent,
                None,
            ));
        }
        _ => {}
    });
}

fn check_js_trailing_params(
    file: &str,
    text: &str,
    root: Node<'_>,
    fp: &str,
    findings: &mut Vec<Finding>,
) {
    walk_nodes(root, &mut |node| {
        if !matches!(
            node.kind(),
            "function_declaration"
                | "generator_function_declaration"
                | "function_expression"
                | "arrow_function"
                | "method_definition"
        ) {
            return;
        }
        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        let Some(params_node) = node.child_by_field_name("parameters") else {
            return;
        };
        let is_constructor = node.kind() == "method_definition"
            && node
                .child_by_field_name("name")
                .is_some_and(|n| slice(text, n) == "constructor");

        let mut slots: Vec<Option<(String, usize, usize)>> = Vec::new();
        let mut c = params_node.walk();
        for child in params_node.named_children(&mut c) {
            if is_constructor && has_ts_param_property_modifier(child) {
                // Parameter property (`public x: T`) creates a class field — treat as used.
                slots.push(None);
                continue;
            }
            match extract_simple_param(child, text) {
                Some(info) => slots.push(Some(info)),
                None => slots.push(None), // rest or complex destructuring: skip & mark boundary used
            }
        }
        if slots.is_empty() {
            return;
        }

        // Collect all identifier reads in body (and parameter default initializers).
        let mut body_reads: BTreeSet<String> = BTreeSet::new();
        walk_nodes(body, &mut |n| {
            if matches!(
                n.kind(),
                "identifier" | "shorthand_property_identifier"
            ) && !is_js_non_read_identifier(n, text)
            {
                body_reads.insert(slice(text, n).to_owned());
            }
        });
        // Also count reads inside default values of parameters.
        let mut c2 = params_node.walk();
        for child in params_node.named_children(&mut c2) {
            if let Some(val) = child.child_by_field_name("value") {
                walk_nodes(val, &mut |n| {
                    if n.kind() == "identifier" {
                        body_reads.insert(slice(text, n).to_owned());
                    }
                });
            }
            if let Some(right) = child.child_by_field_name("right") {
                walk_nodes(right, &mut |n| {
                    if n.kind() == "identifier" {
                        body_reads.insert(slice(text, n).to_owned());
                    }
                });
            }
        }

        let last_used: Option<usize> = slots.iter().enumerate().rev().find_map(|(i, slot)| {
            match slot {
                None => Some(i), // treat complex/rest patterns conservatively as used
                Some((name, _, _)) => {
                    if body_reads.contains(name) {
                        Some(i)
                    } else {
                        None
                    }
                }
            }
        });

        let start_trailing = last_used.map_or(0, |i| i + 1);
        for slot in slots.into_iter().skip(start_trailing) {
            if let Some((name, s, e)) = slot
                && !name.starts_with('_')
            {
                findings.push(make_finding(
                    file,
                    text,
                    fp,
                    s,
                    e,
                    "unused_parameter",
                    Some(name.clone()),
                    format!("The parameter `{name}` is never used."),
                    FindingAction::Show,
                    None,
                ));
            }
        }
    });
}

fn has_ts_param_property_modifier(node: Node<'_>) -> bool {
    let mut c = node.walk();
    node.children(&mut c)
        .any(|ch| matches!(ch.kind(), "accessibility_modifier" | "readonly"))
}

fn extract_simple_param(node: Node<'_>, text: &str) -> Option<(String, usize, usize)> {
    match node.kind() {
        "identifier" => Some((slice(text, node).to_owned(), node.start_byte(), node.end_byte())),
        "assignment_pattern" => node
            .child_by_field_name("left")
            .and_then(|l| extract_simple_param(l, text)),
        "required_parameter" | "optional_parameter" => node
            .child_by_field_name("pattern")
            .and_then(|p| extract_simple_param(p, text)),
        _ => None, // object_pattern (possibly with rest), array_pattern, rest_pattern
    }
}

fn collect_js_imports(
    import_stmt: Node<'_>,
    text: &str,
    decls: &mut Vec<Decl>,
    decl_ids: &mut BTreeSet<usize>,
    all_declared_names: &mut BTreeSet<String>,
    import_stmts: &mut BTreeMap<usize, ImportStmtInfo>,
) {
    let source = import_stmt
        .child_by_field_name("source")
        .map(|s| slice(text, s).trim_matches(['"', '\'']).to_owned())
        .unwrap_or_default();
    let stmt_id = import_stmt.id();
    let mut spec_ids = Vec::new();
    let mut named_block_range = None;

    let mut c = import_stmt.walk();
    for child in import_stmt.children(&mut c) {
        if child.kind() != "import_clause" {
            continue;
        }
        let mut ic = child.walk();
        for part in child.children(&mut ic) {
            match part.kind() {
                "identifier" => {
                    let name = slice(text, part).to_owned();
                    decl_ids.insert(part.id());
                    all_declared_names.insert(name.clone());
                    spec_ids.push(part.id());
                    decls.push(Decl {
                        name,
                        byte_start: part.start_byte(),
                        byte_end: part.end_byte(),
                        node_id: part.id(),
                        kind: DeclKind::Import,
                        exported: false,
                        is_top_level: true,
                        self_body_range: None,
                        import_stmt_id: Some(stmt_id),
                        import_spec_range: Some((part.start_byte(), part.end_byte())),
                        import_kind: Some(ImportKind::Default),
                        import_source: Some(source.clone()),
                        var_is_call_like: false,
                        var_edit_span: None,
                        let_edit_span: None,
                        let_group_names: Vec::new(),
                    });
                }
                "namespace_import" => {
                    let mut nc = part.walk();
                    for sub in part.children(&mut nc) {
                        if sub.kind() == "identifier" {
                            let name = slice(text, sub).to_owned();
                            decl_ids.insert(sub.id());
                            all_declared_names.insert(name.clone());
                            spec_ids.push(sub.id());
                            decls.push(Decl {
                                name,
                                byte_start: sub.start_byte(),
                                byte_end: sub.end_byte(),
                                node_id: sub.id(),
                                kind: DeclKind::Import,
                                exported: false,
                                is_top_level: true,
                                self_body_range: None,
                                import_stmt_id: Some(stmt_id),
                                import_spec_range: Some((part.start_byte(), part.end_byte())),
                                import_kind: Some(ImportKind::Namespace),
                                import_source: Some(source.clone()),
                                var_is_call_like: false,
                                var_edit_span: None,
                                let_edit_span: None,
                                let_group_names: Vec::new(),
                            });
                        }
                    }
                }
                "named_imports" => {
                    named_block_range = Some((part.start_byte(), part.end_byte()));
                    let mut nc = part.walk();
                    for spec in part.children(&mut nc) {
                        if spec.kind() == "import_specifier" {
                            if let Some(name_node) = spec.child_by_field_name("name") {
                                decl_ids.insert(name_node.id());
                            }
                            let local = spec
                                .child_by_field_name("alias")
                                .or_else(|| spec.child_by_field_name("name"));
                            if let Some(local_node) = local {
                                let name = slice(text, local_node).to_owned();
                                decl_ids.insert(local_node.id());
                                all_declared_names.insert(name.clone());
                                spec_ids.push(local_node.id());
                                decls.push(Decl {
                                    name,
                                    byte_start: local_node.start_byte(),
                                    byte_end: local_node.end_byte(),
                                    node_id: local_node.id(),
                                    kind: DeclKind::Import,
                                    exported: false,
                                    is_top_level: true,
                                    self_body_range: None,
                                    import_stmt_id: Some(stmt_id),
                                    import_spec_range: Some((spec.start_byte(), spec.end_byte())),
                                    import_kind: Some(ImportKind::Named),
                                    import_source: Some(source.clone()),
                                    var_is_call_like: false,
                                    var_edit_span: None,
                                    let_edit_span: None,
                                    let_group_names: Vec::new(),
                                });
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    if !spec_ids.is_empty() {
        import_stmts.insert(
            stmt_id,
            ImportStmtInfo {
                byte_start: import_stmt.start_byte(),
                byte_end: import_stmt.end_byte(),
                spec_ids,
                named_block_range,
            },
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_js_pattern_decls(
    pattern: Node<'_>,
    text: &str,
    kind: DeclKind,
    exported: bool,
    is_top_level: bool,
    var_is_call_like: bool,
    var_edit_span: Option<EditSpan>,
    let_edit_span: Option<EditSpan>,
    let_group_names: Vec<String>,
    decls: &mut Vec<Decl>,
    decl_ids: &mut BTreeSet<usize>,
    exported_names: &mut BTreeSet<String>,
) {
    match pattern.kind() {
        "identifier" => {
            let name = slice(text, pattern).to_owned();
            if exported {
                exported_names.insert(name.clone());
            }
            decl_ids.insert(pattern.id());
            decls.push(Decl {
                name,
                byte_start: pattern.start_byte(),
                byte_end: pattern.end_byte(),
                node_id: pattern.id(),
                kind,
                exported,
                is_top_level,
                self_body_range: None,
                import_stmt_id: None,
                import_spec_range: None,
                import_kind: None,
                import_source: None,
                var_is_call_like,
                var_edit_span,
                let_edit_span,
                let_group_names,
            });
        }
        "object_pattern" => {
            let has_rest = (0..pattern.child_count())
                .filter_map(|i| pattern.child(i))
                .any(|c| c.kind() == "rest_pattern");
            if has_rest {
                // `{ a, ...rest }`: skip sibling names per Spec 30 §3.
                return;
            }
            let mut c = pattern.walk();
            for child in pattern.children(&mut c) {
                match child.kind() {
                    "shorthand_property_identifier_pattern" => {
                        let name = slice(text, child).to_owned();
                        if exported {
                            exported_names.insert(name.clone());
                        }
                        decl_ids.insert(child.id());
                        decls.push(Decl {
                            name,
                            byte_start: child.start_byte(),
                            byte_end: child.end_byte(),
                            node_id: child.id(),
                            kind,
                            exported,
                            is_top_level,
                            self_body_range: None,
                            import_stmt_id: None,
                            import_spec_range: None,
                            import_kind: None,
                            import_source: None,
                            var_is_call_like,
                            var_edit_span: None,
                            let_edit_span: let_edit_span.clone(),
                            let_group_names: let_group_names.clone(),
                        });
                    }
                    "pair_pattern" => {
                        if let Some(value) = child.child_by_field_name("value") {
                            collect_js_pattern_decls(
                                value,
                                text,
                                kind,
                                exported,
                                is_top_level,
                                var_is_call_like,
                                None,
                                let_edit_span.clone(),
                                let_group_names.clone(),
                                decls,
                                decl_ids,
                                exported_names,
                            );
                        }
                    }
                    "assignment_pattern" => {
                        if let Some(left) = child.child_by_field_name("left") {
                            collect_js_pattern_decls(
                                left,
                                text,
                                kind,
                                exported,
                                is_top_level,
                                var_is_call_like,
                                None,
                                let_edit_span.clone(),
                                let_group_names.clone(),
                                decls,
                                decl_ids,
                                exported_names,
                            );
                        }
                    }
                    _ => {}
                }
            }
        }
        "array_pattern" => {
            let mut c = pattern.walk();
            for child in pattern.children(&mut c) {
                if matches!(
                    child.kind(),
                    "identifier" | "object_pattern" | "array_pattern" | "assignment_pattern"
                ) {
                    collect_js_pattern_decls(
                        child,
                        text,
                        kind,
                        exported,
                        is_top_level,
                        var_is_call_like,
                        None,
                        let_edit_span.clone(),
                        let_group_names.clone(),
                        decls,
                        decl_ids,
                        exported_names,
                    );
                }
            }
        }
        "assignment_pattern" => {
            if let Some(left) = pattern.child_by_field_name("left") {
                collect_js_pattern_decls(
                    left,
                    text,
                    kind,
                    exported,
                    is_top_level,
                    var_is_call_like,
                    var_edit_span,
                    let_edit_span,
                    let_group_names,
                    decls,
                    decl_ids,
                    exported_names,
                );
            }
        }
        _ => {}
    }
}

fn collect_pattern_names_only(node: Node<'_>, text: &str, out: &mut BTreeSet<String>) {
    walk_nodes(node, &mut |n| {
        if matches!(
            n.kind(),
            "identifier" | "shorthand_property_identifier_pattern"
        ) && !is_pattern_non_binding(n)
        {
            out.insert(slice(text, n).to_owned());
        }
    });
}

fn collect_pattern_names_only_vec(node: Node<'_>, text: &str, out: &mut Vec<String>) {
    walk_nodes(node, &mut |n| {
        if matches!(
            n.kind(),
            "identifier" | "shorthand_property_identifier_pattern"
        ) && !is_pattern_non_binding(n)
        {
            out.push(slice(text, n).to_owned());
        }
    });
}

fn is_pattern_non_binding(node: Node<'_>) -> bool {
    let mut cur = node;
    while let Some(p) = cur.parent() {
        match p.kind() {
            "type_annotation" | "type_arguments" => return true,
            "pair_pattern" => {
                if p.child_by_field_name("key").map(|k| k.id()) == Some(cur.id()) {
                    return true;
                }
            }
            "assignment_pattern" => {
                if p.child_by_field_name("right").map(|r| r.id()) == Some(cur.id()) {
                    return true;
                }
            }
            "formal_parameters" | "variable_declarator" | "catch_clause" | "for_in_statement" => {
                return false;
            }
            _ => {}
        }
        cur = p;
    }
    false
}

fn collect_js_write_targets(node: Node<'_>, text: &str, writes: &mut BTreeSet<String>) {
    match node.kind() {
        "identifier" => {
            writes.insert(slice(text, node).to_owned());
        }
        "parenthesized_expression" => {
            let mut c = node.walk();
            for child in node.named_children(&mut c) {
                collect_js_write_targets(child, text, writes);
            }
        }
        "object_pattern" | "array_pattern" => {
            walk_nodes(node, &mut |sub| {
                if matches!(
                    sub.kind(),
                    "identifier" | "shorthand_property_identifier_pattern"
                ) {
                    writes.insert(slice(text, sub).to_owned());
                }
            });
        }
        _ => {}
    }
}

/// Returns true when an initializer expression might execute a call/new/function/await/yield
/// and therefore must go to `Agent` instead of automatic removal.
fn expr_may_have_side_effect(node: Node<'_>) -> bool {
    let mut found = false;
    walk_nodes(node, &mut |n| {
        if matches!(
            n.kind(),
            "call_expression"
                | "new_expression"
                | "await_expression"
                | "yield_expression"
                | "tagged_template_expression"
                | "arrow_function"
                | "function_expression"
                | "class"
                | "jsx_element"
                | "jsx_self_closing_element"
                | "jsx_fragment"
        ) {
            found = true;
        }
    });
    found
}

fn is_directly_exported(node: Node<'_>) -> bool {
    node.parent().is_some_and(|p| p.kind() == "export_statement")
}

fn is_js_write_target_ident(node: Node<'_>) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    match parent.kind() {
        "assignment_expression" | "augmented_assignment_expression" => {
            parent.child_by_field_name("left").map(|n| n.id()) == Some(node.id())
        }
        "update_expression" => {
            parent.child_by_field_name("argument").map(|n| n.id()) == Some(node.id())
        }
        _ => false,
    }
}

fn is_js_non_read_identifier(node: Node<'_>, text: &str) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    match parent.kind() {
        "assignment_expression" | "augmented_assignment_expression" => {
            parent.child_by_field_name("left").map(|n| n.id()) == Some(node.id())
        }
        "update_expression" => {
            parent.child_by_field_name("argument").map(|n| n.id()) == Some(node.id())
        }
        "class_declaration"
        | "type_alias_declaration"
        | "interface_declaration"
        | "enum_declaration" => {
            parent.child_by_field_name("name").map(|n| n.id()) == Some(node.id())
        }
        "formal_parameters" | "required_parameter" | "optional_parameter" => {
            parent.child_by_field_name("pattern").map(|n| n.id()) == Some(node.id())
                || parent.kind() == "formal_parameters"
        }
        "import_specifier" => true,
        "export_specifier" => {
            parent.child_by_field_name("alias").map(|n| n.id()) == Some(node.id())
        }
        "labeled_statement" | "break_statement" | "continue_statement" => {
            parent.child_by_field_name("label").map(|n| n.id()) == Some(node.id())
        }
        "member_expression" => {
            parent.child_by_field_name("property").map(|n| n.id()) == Some(node.id())
        }
        "pair" => parent.child_by_field_name("key").map(|n| n.id()) == Some(node.id()),
        "method_definition" => {
            parent.child_by_field_name("name").map(|n| n.id()) == Some(node.id())
        }
        "jsx_attribute" => true,
        "jsx_opening_element" | "jsx_closing_element" | "jsx_self_closing_element" => {
            let name = slice(text, node);
            // Intrinsic HTML elements (`<div>`) start lowercase; React components start uppercase.
            name.chars().next().is_some_and(|ch| ch.is_ascii_lowercase())
        }
        _ => false,
    }
}

fn is_safe_undeclared_position(node: Node<'_>, _text: &str) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    match parent.kind() {
        "unary_expression" => parent
            .child_by_field_name("operator")
            .is_some_and(|op| op.kind() == "typeof"),
        "export_specifier" => parent
            .parent()
            .and_then(|gp| gp.parent())
            .is_some_and(|e| e.kind() == "export_statement" && e.child_by_field_name("source").is_some()),
        "property_identifier" | "shorthand_property_identifier_pattern" | "shorthand_property_identifier" => true,
        "jsx_opening_element" | "jsx_closing_element" | "jsx_self_closing_element" => {
            parent.child_by_field_name("name").map(|n| n.id()) == Some(node.id())
        }
        "function_expression" | "class" => {
            parent.child_by_field_name("name").map(|n| n.id()) == Some(node.id())
        }
        "enum_assignment" | "property_signature" | "method_signature" => true,
        "catch_clause" => parent.child_by_field_name("parameter").map(|p| p.id()) == Some(node.id()),
        _ => false,
    }
}

/// Detects standalone self-modification statements like `x = x + 1;` where `x` is only
/// referenced inside the RHS of an assignment whose own result is discarded.
fn is_self_update_read(node: Node<'_>, name: &str, text: &str) -> bool {
    let mut cur = node.parent();
    while let Some(p) = cur {
        if p.kind() == "assignment_expression"
            && let Some(left) = p.child_by_field_name("left")
            && left.kind() == "identifier"
            && slice(text, left) == name
            && p.parent()
                .is_some_and(|gp| gp.kind() == "expression_statement")
            && let Some(right) = p.child_by_field_name("right")
            && node.start_byte() >= right.start_byte()
            && node.end_byte() <= right.end_byte()
        {
            return true;
        }
        cur = p.parent();
    }
    false
}

fn check_js_unreachable(
    file: &str,
    text: &str,
    root: Node<'_>,
    fp: &str,
    findings: &mut Vec<Finding>,
) {
    walk_nodes(root, &mut |node| {
        if !matches!(
            node.kind(),
            "statement_block" | "program" | "switch_case" | "switch_default"
        ) {
            return;
        }
        let mut terminated = false;
        let mut c = node.walk();
        for child in node.named_children(&mut c) {
            if terminated {
                if matches!(
                    child.kind(),
                    "function_declaration"
                        | "generator_function_declaration"
                        | "comment"
                        | "empty_statement"
                ) {
                    continue;
                }
                let es = line_or_node_delete_span(text, child.start_byte(), child.end_byte());
                findings.push(make_finding(
                    file,
                    text,
                    fp,
                    child.start_byte(),
                    child.end_byte(),
                    "unreachable",
                    None,
                    "This line can never run.".into(),
                    FindingAction::Remove,
                    Some(es),
                ));
                break;
            }
            if matches!(child.kind(), "return_statement" | "throw_statement") {
                terminated = true;
            }
        }
    });
}

fn check_python(file: &str, text: &str, root: Node<'_>, fp: &str) -> Vec<Finding> {
    let mut findings = Vec::new();
    check_python_unreachable(file, text, root, fp, &mut findings);

    let mut skip_unused = file.ends_with("__init__.py");
    let mut decls: Vec<(String, usize, usize, usize, DeclKind, bool)> = Vec::new();
    let mut decl_ids: BTreeSet<usize> = BTreeSet::new();
    let mut reads: BTreeSet<String> = BTreeSet::new();
    let mut globals: BTreeSet<String> = BTreeSet::new();
    let mut all_exports: BTreeSet<String> = BTreeSet::new();
    let mut seen_decls: BTreeMap<String, usize> = BTreeMap::new();

    walk_nodes(root, &mut |node| match node.kind() {
        "with_statement" | "wildcard_import" => {
            skip_unused = true;
        }
        "call" => {
            if let Some(func) = node.child_by_field_name("function")
                && func.kind() == "identifier"
                && slice(text, func) == "eval"
            {
                skip_unused = true;
            }
        }
        "global_statement" => {
            let mut c = node.walk();
            for child in node.named_children(&mut c) {
                if child.kind() == "identifier" {
                    globals.insert(slice(text, child).to_owned());
                }
            }
        }
        "import_statement" => {
            let mut c = node.walk();
            for child in node.named_children(&mut c) {
                match child.kind() {
                    "dotted_name" => {
                        if let Some(first) = child.named_child(0) {
                            decl_ids.insert(first.id());
                            decls.push((
                                slice(text, first).to_owned(),
                                first.start_byte(),
                                first.end_byte(),
                                first.id(),
                                DeclKind::Import,
                                false,
                            ));
                        }
                    }
                    "aliased_import" => {
                        if let Some(orig) = child.child_by_field_name("name") {
                            walk_nodes(orig, &mut |n| {
                                decl_ids.insert(n.id());
                            });
                        }
                        if let Some(alias) = child.child_by_field_name("alias") {
                            decl_ids.insert(alias.id());
                            decls.push((
                                slice(text, alias).to_owned(),
                                alias.start_byte(),
                                alias.end_byte(),
                                alias.id(),
                                DeclKind::Import,
                                false,
                            ));
                        }
                    }
                    _ => {}
                }
            }
        }
        "import_from_statement" => {
            let module = node
                .child_by_field_name("module_name")
                .map(|m| slice(text, m))
                .unwrap_or("");
            if module == "__future__" {
                return;
            }
            let mut c = node.walk();
            for child in node.named_children(&mut c) {
                if Some(child.id()) == node.child_by_field_name("module_name").map(|m| m.id()) {
                    continue;
                }
                match child.kind() {
                    "dotted_name" => {
                        decl_ids.insert(child.id());
                        decls.push((
                            slice(text, child).to_owned(),
                            child.start_byte(),
                            child.end_byte(),
                            child.id(),
                            DeclKind::Import,
                            false,
                        ));
                    }
                    "aliased_import" => {
                        if let Some(orig) = child.child_by_field_name("name") {
                            walk_nodes(orig, &mut |n| {
                                decl_ids.insert(n.id());
                            });
                        }
                        if let Some(alias) = child.child_by_field_name("alias") {
                            decl_ids.insert(alias.id());
                            decls.push((
                                slice(text, alias).to_owned(),
                                alias.start_byte(),
                                alias.end_byte(),
                                alias.id(),
                                DeclKind::Import,
                                false,
                            ));
                        }
                    }
                    _ => {}
                }
            }
        }
        "function_definition" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = slice(text, name_node).to_owned();
                let decorated = node
                    .parent()
                    .is_some_and(|p| p.kind() == "decorated_definition");
                let dunder = name.starts_with("__") && name.ends_with("__");
                decl_ids.insert(name_node.id());
                decls.push((
                    name,
                    name_node.start_byte(),
                    name_node.end_byte(),
                    name_node.id(),
                    DeclKind::Function,
                    decorated || dunder,
                ));
            }
        }
        "assignment" => {
            if let Some(left) = node.child_by_field_name("left")
                && left.kind() == "identifier"
            {
                let name = slice(text, left).to_owned();
                if name == "__all__"
                    && let Some(right) = node.child_by_field_name("right")
                {
                    collect_py_all_strings(right, text, &mut all_exports);
                    decl_ids.insert(left.id());
                    return;
                }
                decl_ids.insert(left.id());
                if !seen_decls.contains_key(&name) {
                    seen_decls.insert(name.clone(), left.start_position().row + 1);
                    decls.push((
                        name,
                        left.start_byte(),
                        left.end_byte(),
                        left.id(),
                        DeclKind::ConstVar,
                        false,
                    ));
                }
            }
        }
        _ => {}
    });

    if skip_unused {
        findings.sort_by_key(|f| (f.line, f.col.unwrap_or(1), f.rule.clone()));
        return findings;
    }

    walk_nodes(root, &mut |node| {
        if node.kind() != "identifier" || decl_ids.contains(&node.id()) {
            return;
        }
        if let Some(parent) = node.parent() {
            match parent.kind() {
                "parameters"
                | "typed_parameter"
                | "default_parameter"
                | "list_splat_pattern"
                | "dictionary_splat_pattern" => return,
                "attribute" => {
                    if parent.child_by_field_name("attribute").map(|n| n.id()) == Some(node.id()) {
                        return;
                    }
                }
                "augmented_assignment" => {
                    if parent.child_by_field_name("left").map(|n| n.id()) == Some(node.id()) {
                        return;
                    }
                }
                "global_statement" => return,
                _ => {}
            }
        }
        reads.insert(slice(text, node).to_owned());
    });

    for (name, s, e, _id, kind, exported) in decls {
        if name.starts_with('_')
            || exported
            || globals.contains(&name)
            || all_exports.contains(&name)
        {
            continue;
        }
        if !reads.contains(&name) {
            match kind {
                DeclKind::Import => findings.push(make_finding(
                    file,
                    text,
                    fp,
                    s,
                    e,
                    "unused_import",
                    Some(name.clone()),
                    format!("`{name}` is imported, but not used."),
                    FindingAction::Remove,
                    None,
                )),
                DeclKind::Function => findings.push(make_finding(
                    file,
                    text,
                    fp,
                    s,
                    e,
                    "unused_function",
                    Some(name.clone()),
                    format!("The function `{name}` is never used. Remove it, or call it."),
                    FindingAction::Agent,
                    None,
                )),
                _ => findings.push(make_finding(
                    file,
                    text,
                    fp,
                    s,
                    e,
                    "unused_variable",
                    Some(name.clone()),
                    format!("`{name}` gets a value, but nothing reads it."),
                    FindingAction::Remove,
                    None,
                )),
            }
        }
    }

    findings.sort_by_key(|f| (f.line, f.col.unwrap_or(1), f.rule.clone()));
    findings
}

fn collect_py_all_strings(node: Node<'_>, text: &str, out: &mut BTreeSet<String>) {
    walk_nodes(node, &mut |n| {
        if n.kind() == "string_content" {
            out.insert(slice(text, n).to_owned());
        }
    });
}

fn check_python_unreachable(
    file: &str,
    text: &str,
    root: Node<'_>,
    fp: &str,
    findings: &mut Vec<Finding>,
) {
    walk_nodes(root, &mut |node| {
        if !matches!(node.kind(), "block" | "module") {
            return;
        }
        let mut terminated = false;
        let mut c = node.walk();
        for child in node.named_children(&mut c) {
            if terminated {
                if child.kind() == "comment" {
                    continue;
                }
                findings.push(make_finding(
                    file,
                    text,
                    fp,
                    child.start_byte(),
                    child.end_byte(),
                    "unreachable",
                    None,
                    "This line can never run.".into(),
                    FindingAction::Remove,
                    None,
                ));
                break;
            }
            if matches!(child.kind(), "return_statement" | "raise_statement") {
                terminated = true;
            }
        }
    });
}

fn unwrap_parens(mut node: Node<'_>) -> Node<'_> {
    while node.kind() == "parenthesized_expression" {
        if let Some(child) = node.named_child(0) {
            node = child;
        } else {
            break;
        }
    }
    node
}

fn is_constant_condition(node: Node<'_>) -> bool {
    match node.kind() {
        "true" | "false" | "null" | "undefined" | "number" | "string" | "regex" => true,
        "template_string" => {
            let mut c = node.walk();
            !node
                .named_children(&mut c)
                .any(|ch| ch.kind() == "template_substitution")
        }
        _ => false,
    }
}

fn static_object_key(node: Node<'_>, text: &str) -> Option<String> {
    match node.kind() {
        "property_identifier" | "number" => Some(slice(text, node).to_owned()),
        "string" => Some(slice(text, node).trim_matches(['"', '\'']).to_owned()),
        _ => None,
    }
}

fn method_accessor_role(node: Node<'_>, text: &str) -> &'static str {
    let mut c = node.walk();
    for ch in node.children(&mut c) {
        if ch.kind() == "get" || slice(text, ch) == "get" {
            return "get";
        }
        if ch.kind() == "set" || slice(text, ch) == "set" {
            return "set";
        }
        if ch.kind() == "property_identifier" {
            break;
        }
    }
    "data"
}

fn line_or_node_delete_span(text: &str, start: usize, end: usize) -> EditSpan {
    let bytes = text.as_bytes();
    // Walk back across spaces/tabs to see if we're at line start.
    let mut line_start = start;
    while line_start > 0 && matches!(bytes[line_start - 1], b' ' | b'\t') {
        line_start -= 1;
    }
    let at_line_start = line_start == 0 || matches!(bytes[line_start - 1], b'\n' | b'\r');

    // Walk forward across spaces/tabs/semicolon to see if we reach line end.
    let mut line_end = end;
    while line_end < bytes.len() && matches!(bytes[line_end], b' ' | b'\t') {
        line_end += 1;
    }
    if at_line_start {
        if line_end < bytes.len() && bytes[line_end] == b'\r' && line_end + 1 < bytes.len() && bytes[line_end + 1] == b'\n' {
            return EditSpan {
                start: line_start,
                end: line_end + 2,
                replacement: String::new(),
            };
        }
        if line_end < bytes.len() && bytes[line_end] == b'\n' {
            return EditSpan {
                start: line_start,
                end: line_end + 1,
                replacement: String::new(),
            };
        }
        if line_end == bytes.len() {
            return EditSpan {
                start: line_start,
                end: line_end,
                replacement: String::new(),
            };
        }
    }
    EditSpan {
        start,
        end,
        replacement: String::new(),
    }
}

fn declarator_delete_span(
    text: &str,
    declarators: &[Node<'_>],
    idx: usize,
) -> Option<EditSpan> {
    let cur = declarators.get(idx)?;
    let bytes = text.as_bytes();
    if idx + 1 < declarators.len() {
        let next = declarators[idx + 1];
        // Delete from cur start through comma + whitespace before next declarator.
        let end = next.start_byte();
        if end >= cur.start_byte() && text[cur.end_byte()..end].contains(',') {
            return Some(EditSpan {
                start: cur.start_byte(),
                end,
                replacement: String::new(),
            });
        }
    } else if idx > 0 {
        let prev = declarators[idx - 1];
        let start = prev.end_byte();
        if cur.end_byte() >= start && text[start..cur.start_byte()].contains(',') {
            let mut s = start;
            while s < cur.start_byte() && matches!(bytes[s], b' ' | b'\t') {
                s += 1;
            }
            return Some(EditSpan {
                start: s,
                end: cur.end_byte(),
                replacement: String::new(),
            });
        }
    }
    None
}

fn import_specifier_delete_span(
    text: &str,
    decl: &Decl,
    stmt_info: &ImportStmtInfo,
    unused_in_stmt: Option<&Vec<usize>>,
) -> Option<EditSpan> {
    let (spec_start, spec_end) = decl.import_spec_range?;
    let bytes = text.as_bytes();
    match decl.import_kind? {
        ImportKind::Default => {
            // `import def, { used } from "pkg"` -> remove `def, `
            let mut e = spec_end;
            while e < bytes.len() && matches!(bytes[e], b' ' | b'\t') {
                e += 1;
            }
            if e < bytes.len() && bytes[e] == b',' {
                e += 1;
                while e < bytes.len() && matches!(bytes[e], b' ' | b'\t') {
                    e += 1;
                }
                return Some(EditSpan {
                    start: spec_start,
                    end: e,
                    replacement: String::new(),
                });
            }
            None
        }
        ImportKind::Namespace => {
            // `import def, * as ns from "pkg"` -> remove `, * as ns`
            let mut s = spec_start;
            while s > 0 && matches!(bytes[s - 1], b' ' | b'\t') {
                s -= 1;
            }
            if s > 0 && bytes[s - 1] == b',' {
                return Some(EditSpan {
                    start: s - 1,
                    end: spec_end,
                    replacement: String::new(),
                });
            }
            None
        }
        ImportKind::Named => {
            // Check if this is the ONLY named specifier inside `import def, { unused } from "pkg"`.
            if let Some((nb_start, nb_end)) = stmt_info.named_block_range {
                let inner = &text[nb_start..nb_end];
                let unused_count = unused_in_stmt.map_or(0, Vec::len);
                if !inner.contains(',') && unused_count >= 1 {
                    let mut s = nb_start;
                    while s > 0 && matches!(bytes[s - 1], b' ' | b'\t') {
                        s -= 1;
                    }
                    if s > 0 && bytes[s - 1] == b',' {
                        return Some(EditSpan {
                            start: s - 1,
                            end: nb_end,
                            replacement: String::new(),
                        });
                    }
                }
            }
            // Trailing comma after this specifier: remove `spec, `
            let mut e = spec_end;
            while e < bytes.len() && matches!(bytes[e], b' ' | b'\t') {
                e += 1;
            }
            if e < bytes.len() && bytes[e] == b',' {
                e += 1;
                while e < bytes.len() && matches!(bytes[e], b' ' | b'\t') {
                    e += 1;
                }
                return Some(EditSpan {
                    start: spec_start,
                    end: e,
                    replacement: String::new(),
                });
            }
            // Preceding comma before this specifier: remove `, spec`
            let mut s = spec_start;
            while s > 0 && matches!(bytes[s - 1], b' ' | b'\t' | b'\r' | b'\n') {
                s -= 1;
            }
            if s > 0 && bytes[s - 1] == b',' {
                return Some(EditSpan {
                    start: s - 1,
                    end: spec_end,
                    replacement: String::new(),
                });
            }
            None
        }
    }
}

fn byte_line(text: &str, byte_offset: usize) -> usize {
    let end = byte_offset.min(text.len());
    text.as_bytes()[..end]
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
        + 1
}

fn slice<'a>(text: &'a str, node: Node<'_>) -> &'a str {
    &text[node.byte_range()]
}

fn walk_nodes<'t>(root: Node<'t>, visit: &mut impl FnMut(Node<'t>)) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        visit(node);
        for i in (0..node.child_count()).rev() {
            if let Some(child) = node.child(i) {
                stack.push(child);
            }
        }
    }
}
