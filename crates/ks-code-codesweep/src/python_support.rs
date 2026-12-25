//! Python checks and hard "used" rules using `tree-sitter-python` (Spec 30 §2, §3).

use std::collections::{BTreeMap, BTreeSet};

use tree_sitter::{Node, Parser};

use crate::{Finding, FindingAction};

/// Python stdlib top-level modules: unused imports from these are safe to `"remove"`.
/// Whole unused imports from third-party/unknown modules go to `"agent"`.
const STDLIB_MODULES: &[&str] = &[
    "abc", "aifc", "argparse", "array", "ast", "asynchat", "asyncio", "asyncore", "atexit",
    "audioop", "base64", "bdb", "binascii", "bisect", "builtins", "bz2", "calendar", "cgi",
    "cgitb", "chunk", "cmath", "cmd", "code", "codecs", "codeop", "collections", "colorsys",
    "compileall", "concurrent", "configparser", "contextlib", "contextvars", "copy", "copyreg",
    "cProfile", "csv", "ctypes", "curses", "dataclasses", "datetime", "dbm", "decimal", "difflib",
    "dis", "doctest", "email", "encodings", "enum", "errno", "faulthandler", "fcntl", "filecmp",
    "fileinput", "fnmatch", "fractions", "ftplib", "functools", "gc", "getopt", "getpass",
    "gettext", "glob", "graphlib", "grp", "gzip", "hashlib", "heapq", "hmac", "html", "http",
    "imaplib", "imghdr", "imp", "importlib", "inspect", "io", "ipaddress", "itertools", "json",
    "keyword", "linecache", "locale", "logging", "lzma", "mailbox", "mailcap", "marshal", "math",
    "mimetypes", "mmap", "modulefinder", "multiprocessing", "netrc", "nis", "nntplib", "numbers",
    "operator", "optparse", "os", "pathlib", "pdb", "pickle", "pickletools", "pipes", "pkgutil",
    "platform", "plistlib", "poplib", "posix", "posixpath", "pprint", "profile", "pstats", "pty",
    "pwd", "py_compile", "pyclbr", "pydoc", "queue", "quopri", "random", "re", "readline",
    "reprlib", "resource", "rlcompleter", "runpy", "sched", "secrets", "select", "selectors",
    "shelve", "shlex", "shutil", "signal", "site", "smtplib", "sndhdr", "socket", "socketserver",
    "spwd", "sqlite3", "ssl", "stat", "statistics", "string", "stringprep", "struct", "subprocess",
    "sunau", "symtable", "sys", "sysconfig", "syslog", "tabnanny", "tarfile", "telnetlib",
    "tempfile", "termios", "test", "textwrap", "threading", "time", "timeit", "tkinter", "token",
    "tokenize", "tomllib", "trace", "traceback", "tracemalloc", "tty", "turtle", "types", "typing",
    "unicodedata", "unittest", "urllib", "uu", "uuid", "venv", "warnings", "wave", "weakref",
    "webbrowser", "winreg", "winsound", "wsgiref", "xdrlib", "xml", "xmlrpc", "zipapp", "zipfile",
    "zipimport", "zlib", "zoneinfo",
];

const BUILTINS: &[&str] = &[
    "abs", "aiter", "all", "anext", "any", "ascii", "bin", "bool", "breakpoint", "bytearray",
    "bytes", "callable", "chr", "classmethod", "compile", "complex", "delattr", "dict", "dir",
    "divmod", "enumerate", "eval", "exec", "filter", "float", "format", "frozenset", "getattr",
    "globals", "hasattr", "hash", "help", "hex", "id", "input", "int", "isinstance", "issubclass",
    "iter", "len", "list", "locals", "map", "max", "memoryview", "min", "next", "object", "oct",
    "open", "ord", "pow", "print", "property", "range", "repr", "reversed", "round", "set",
    "setattr", "slice", "sorted", "staticmethod", "str", "sum", "super", "tuple", "type", "vars",
    "zip", "__import__", "True", "False", "None", "Ellipsis", "NotImplemented", "self", "cls",
    "__name__", "__file__", "__doc__", "__package__", "__spec__", "__loader__", "__cached__",
    "__all__", "__builtins__", "__debug__",
    // Common built-in exceptions & warnings
    "BaseException", "Exception", "ArithmeticError", "AssertionError", "AttributeError",
    "BlockingIOError", "BrokenPipeError", "BufferError", "BytesWarning", "ChildProcessError",
    "ConnectionAbortedError", "ConnectionError", "ConnectionRefusedError", "ConnectionResetError",
    "DeprecationWarning", "EOFError", "EnvironmentError", "FileExistsError", "FileNotFoundError",
    "FloatingPointError", "FutureWarning", "GeneratorExit", "IOError", "ImportError",
    "ImportWarning", "IndentationError", "IndexError", "InterruptedError", "IsADirectoryError",
    "KeyError", "KeyboardInterrupt", "LookupError", "MemoryError", "ModuleNotFoundError",
    "NameError", "NotADirectoryError", "NotImplementedError", "OSError", "OverflowError",
    "PendingDeprecationWarning", "PermissionError", "ProcessLookupError", "RecursionError",
    "ReferenceError", "ResourceWarning", "RuntimeError", "RuntimeWarning", "StopAsyncIteration",
    "StopIteration", "SyntaxError", "SyntaxWarning", "SystemError", "SystemExit", "TabError",
    "TimeoutError", "TypeError", "UnboundLocalError", "UnicodeDecodeError", "UnicodeEncodeError",
    "UnicodeError", "UnicodeTranslateError", "UnicodeWarning", "UserWarning", "ValueError",
    "Warning", "ZeroDivisionError",
];

fn is_stdlib(module: &str) -> bool {
    let top = module.split('.').next().unwrap_or(module);
    STDLIB_MODULES.contains(&top)
}

fn is_builtin(name: &str) -> bool {
    BUILTINS.contains(&name)
}

fn is_init_py(file: &str) -> bool {
    let normalized = file.replace('\\', "/");
    normalized == "__init__.py" || normalized.ends_with("/__init__.py")
}

/// Parses `text` with `tree-sitter-python` and runs all Spec 30 §3 Python checks.
pub fn check_python(file: &str, text: &str) -> Vec<Finding> {
    let mut parser = Parser::new();
    if parser
        .set_language(&tree_sitter_python::LANGUAGE.into())
        .is_err()
    {
        return Vec::new();
    }
    let Some(tree) = parser.parse(text, None) else {
        return Vec::new();
    };
    check_python_tree(file, text, tree.root_node())
}

/// Runs all Spec 30 §3 Python checks on an already-parsed syntax tree.
pub fn check_python_tree(file: &str, text: &str, root: Node<'_>) -> Vec<Finding> {
    check_python_tree_with_project_refs(file, text, root, None)
}

/// Runs all Spec 30 §3 Python checks, suppressing top-level unused function/class/class-field
/// findings when the name appears in another `.py` file of the project (`other_file_refs`).
pub fn check_python_tree_with_project_refs(
    file: &str,
    text: &str,
    root: Node<'_>,
    other_file_refs: Option<&BTreeSet<String>>,
) -> Vec<Finding> {
    if let Some(err_line) = first_syntax_error_line(root) {
        return vec![Finding::new(file, err_line, "syntax_error", None, format!("This file has a mistake near line {err_line}."), FindingAction::Agent)];
    }

    let mut findings = Vec::new();
    check_unreachable(file, root, &mut findings);
    check_duplicate_dict_keys(file, text, root, &mut findings);
    check_empty_except(file, root, &mut findings);
    check_breakpoint_calls(file, text, root, &mut findings);
    check_is_literal_comparison(file, text, root, &mut findings);

    let mut skip_unused = is_init_py(file);
    let mut has_wildcard_import = false;
    let mut decls: Vec<PyDecl> = Vec::new();
    let mut decl_ids: BTreeSet<usize> = BTreeSet::new();
    let mut bound_names: BTreeSet<String> = BTreeSet::new();
    let mut reads: BTreeSet<String> = BTreeSet::new();
    let mut globals: BTreeSet<String> = BTreeSet::new();
    let mut all_exports: BTreeSet<String> = BTreeSet::new();
    let mut seen_vars: BTreeMap<String, usize> = BTreeMap::new();

    walk_nodes(root, &mut |node| match node.kind() {
        "with_statement" => {
            skip_unused = true;
        }
        "wildcard_import" => {
            skip_unused = true;
            has_wildcard_import = true;
        }
        "call" => {
            if let Some(func) = node.child_by_field_name("function")
                && func.kind() == "identifier"
                && slice(text, func) == "eval"
            {
                skip_unused = true;
            }
        }
        "global_statement" | "nonlocal_statement" => {
            let mut c = node.walk();
            for child in node.named_children(&mut c) {
                if child.kind() == "identifier" {
                    let name = slice(text, child).to_owned();
                    if node.kind() == "global_statement" {
                        globals.insert(name.clone());
                    }
                    bound_names.insert(name);
                    decl_ids.insert(child.id());
                }
            }
        }
        "import_statement" => {
            collect_import_stmt(node, text, &mut decls, &mut decl_ids, &mut bound_names);
        }
        "future_import_statement" => {
            walk_nodes(node, &mut |n| {
                decl_ids.insert(n.id());
            });
        }
        "import_from_statement" => {
            collect_import_from_stmt(
                node,
                text,
                &mut decls,
                &mut decl_ids,
                &mut bound_names,
                &mut has_wildcard_import,
            );
        }
        "function_definition" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = slice(text, name_node).to_owned();
                let owner = if node.parent().is_some_and(|p| p.kind() == "decorated_definition") {
                    node.parent().and_then(|p| p.parent())
                } else {
                    node.parent()
                };
                let is_top_level = owner.is_some_and(|p| p.kind() == "module");
                let is_class_method = owner.is_some_and(|p| {
                    p.kind() == "block"
                        && p.parent().is_some_and(|gp| gp.kind() == "class_definition")
                });
                let decorated = node
                    .parent()
                    .is_some_and(|p| p.kind() == "decorated_definition");
                let dunder = name.starts_with("__") && name.ends_with("__");
                bound_names.insert(name.clone());
                decl_ids.insert(name_node.id());
                if !is_class_method {
                    decls.push(PyDecl {
                        name,
                        line: name_node.start_position().row + 1,
                        kind: PyDeclKind::Function,
                        exported: decorated || dunder,
                        is_top_level,
                        is_class_field: false,
                    });
                }
            }
            if let Some(params) = node.child_by_field_name("parameters") {
                collect_pattern_bindings(params, text, &mut bound_names, &mut decl_ids);
            }
        }
        "lambda" => {
            if let Some(params) = node.child_by_field_name("parameters") {
                collect_pattern_bindings(params, text, &mut bound_names, &mut decl_ids);
            }
        }
        "class_definition" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = slice(text, name_node).to_owned();
                let owner = if node.parent().is_some_and(|p| p.kind() == "decorated_definition") {
                    node.parent().and_then(|p| p.parent())
                } else {
                    node.parent()
                };
                let is_top_level = owner.is_some_and(|p| p.kind() == "module");
                let decorated = node
                    .parent()
                    .is_some_and(|p| p.kind() == "decorated_definition");
                bound_names.insert(name.clone());
                decl_ids.insert(name_node.id());
                decls.push(PyDecl {
                    name,
                    line: name_node.start_position().row + 1,
                    kind: PyDeclKind::Class,
                    exported: decorated,
                    is_top_level,
                    is_class_field: false,
                });
            }
        }
        "assignment" => {
            if let Some(left) = node.child_by_field_name("left") {
                let right = node.child_by_field_name("right");
                let is_class_field = node
                    .parent()
                    .filter(|p| p.kind() == "expression_statement")
                    .and_then(|p| p.parent())
                    .filter(|p| p.kind() == "block")
                    .and_then(|p| p.parent())
                    .is_some_and(|p| p.kind() == "class_definition");
                if left.kind() == "identifier" {
                    let name = slice(text, left).to_owned();
                    bound_names.insert(name.clone());
                    decl_ids.insert(left.id());
                    if name == "__all__" {
                        if let Some(r) = right {
                            collect_all_strings(r, text, &mut all_exports);
                        }
                        return;
                    }
                    if is_class_field {
                        let is_plain = right.is_none_or(is_plain_value);
                        decls.push(PyDecl {
                            name,
                            line: left.start_position().row + 1,
                            kind: if is_plain {
                                PyDeclKind::PlainVar
                            } else {
                                PyDeclKind::CallVar
                            },
                            exported: false,
                            is_top_level: false,
                            is_class_field: true,
                        });
                        return;
                    }
                    if !seen_vars.contains_key(&name) {
                        seen_vars.insert(name.clone(), left.start_position().row + 1);
                        let is_plain = right.is_none_or(is_plain_value);
                        decls.push(PyDecl {
                            name,
                            line: left.start_position().row + 1,
                            kind: if is_plain {
                                PyDeclKind::PlainVar
                            } else {
                                PyDeclKind::CallVar
                            },
                            exported: false,
                            is_top_level: node
                                .parent()
                                .filter(|p| p.kind() == "expression_statement")
                                .and_then(|p| p.parent())
                                .is_some_and(|p| p.kind() == "module"),
                            is_class_field: false,
                        });
                    }
                } else {
                    collect_pattern_bindings(left, text, &mut bound_names, &mut decl_ids);
                }
            }
        }
        "augmented_assignment" => {
            if let Some(left) = node.child_by_field_name("left") {
                collect_pattern_bindings(left, text, &mut bound_names, &mut decl_ids);
            }
            if let Some(right) = node.child_by_field_name("right")
                && let Some(left) = node.child_by_field_name("left")
                && left.kind() == "identifier"
            {
                let name = slice(text, left).to_owned();
                if name == "__all__" {
                    collect_all_strings(right, text, &mut all_exports);
                }
            }
        }
        "named_expression" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                collect_pattern_bindings(name_node, text, &mut bound_names, &mut decl_ids);
            }
        }
        "for_statement" | "for_in_clause" => {
            if let Some(left) = node.child_by_field_name("left") {
                collect_pattern_bindings(left, text, &mut bound_names, &mut decl_ids);
            }
        }
        "as_pattern_target" => {
            collect_pattern_bindings(node, text, &mut bound_names, &mut decl_ids);
        }
        "except_clause" => {
            // `except Exc as err:`
            let mut c = node.walk();
            for child in node.named_children(&mut c) {
                if child.kind() == "as_pattern"
                    && let Some(alias) = child.child_by_field_name("alias")
                {
                    collect_pattern_bindings(alias, text, &mut bound_names, &mut decl_ids);
                }
            }
            // In tree-sitter-python `except Exc as err:` may expose `identifier` directly after `as`.
            let count = node.child_count();
            for idx in 0..count {
                if let Some(child) = node.child(idx)
                    && child.kind() == "as"
                    && let Some(next) = node.child(idx + 1)
                {
                    collect_pattern_bindings(next, text, &mut bound_names, &mut decl_ids);
                }
            }
        }
        "case_clause" => {
            let mut c = node.walk();
            for child in node.named_children(&mut c) {
                if child.kind() == "case_pattern" {
                    collect_case_pattern_bindings(child, text, &mut bound_names, &mut decl_ids);
                }
            }
        }
        _ => {}
    });

    // Collect reads (including identifier tokens inside quoted type annotations) and undeclared names.
    let mut reported_undeclared: BTreeSet<(String, usize)> = BTreeSet::new();
    walk_nodes(root, &mut |node| {
        if node.kind() == "string_content" && is_inside_type_annotation_only(node) {
            for tok in iter_ident_tokens(slice(text, node)) {
                reads.insert(tok.to_owned());
            }
            return;
        }
        if node.kind() != "identifier" || decl_ids.contains(&node.id()) {
            return;
        }
        if is_non_read_identifier(node, text) {
            return;
        }
        let name = slice(text, node);
        if is_self_update_read(node, name, text) {
            return;
        }
        reads.insert(name.to_owned());

        if !has_wildcard_import
            && !is_builtin(name)
            && !bound_names.contains(name)
            && !is_inside_type_annotation_only(node)
        {
            let line = node.start_position().row + 1;
            if reported_undeclared.insert((name.to_owned(), line)) {
                findings.push(Finding::new(file, line, "undeclared_name", Some(name.to_owned()), format!("`{name}` is used here, but was never defined."), FindingAction::Agent));
            }
        }
    });

    if !skip_unused {
        for decl in decls {
            if decl.name.starts_with('_')
                || decl.exported
                || globals.contains(&decl.name)
                || all_exports.contains(&decl.name)
            {
                continue;
            }
            if reads.contains(&decl.name) {
                continue;
            }
            let cross_file_item = decl.is_class_field
                || (decl.is_top_level && matches!(decl.kind, PyDeclKind::Function | PyDeclKind::Class));
            if cross_file_item
                && other_file_refs.is_some_and(|refs| refs.contains(&decl.name))
            {
                continue;
            }
            match decl.kind {
                PyDeclKind::Import { stdlib } => findings.push(Finding::new(file, decl.line, "unused_import", Some(decl.name.clone()), format!("`{}` is imported, but not used.", decl.name), if stdlib { FindingAction::Remove } else { FindingAction::Agent })),
                PyDeclKind::PlainVar if decl.is_class_field => findings.push(Finding::new(file, decl.line, "unused_variable", Some(decl.name.clone()), format!("`{}` is not read in this file. If other code uses it, leave it.", decl.name), FindingAction::Show)),
                PyDeclKind::CallVar if decl.is_class_field => findings.push(Finding::new(file, decl.line, "unused_variable", Some(decl.name.clone()), format!("`{}` is not read in this file. If other code uses it, leave it.", decl.name), FindingAction::Show)),
                PyDeclKind::PlainVar => findings.push(Finding::new(file, decl.line, "unused_variable", Some(decl.name.clone()), format!("`{}` gets a value, but nothing reads it.", decl.name), FindingAction::Remove)),
                PyDeclKind::CallVar => findings.push(Finding::new(file, decl.line, "unused_variable", Some(decl.name.clone()), format!(
                        "`{}` gets a value from a call, but nothing reads it. Check whether the call is still needed.",
                        decl.name
                    ), FindingAction::Agent)),
                PyDeclKind::Function if decl.is_top_level => findings.push(Finding::new(file, decl.line, "unused_function", Some(decl.name.clone()), format!(
                        "The function `{}` is not used in this file. If other code uses it, leave it.",
                        decl.name
                    ), FindingAction::Show)),
                PyDeclKind::Function => findings.push(Finding::new(file, decl.line, "unused_function", Some(decl.name.clone()), format!(
                        "The function `{}` is never used. Remove it, or call it.",
                        decl.name
                    ), FindingAction::Agent)),
                PyDeclKind::Class if decl.is_top_level => findings.push(Finding::new(file, decl.line, "unused_class", Some(decl.name.clone()), format!(
                        "The class `{}` is not used in this file. If other code uses it, leave it.",
                        decl.name
                    ), FindingAction::Show)),
                PyDeclKind::Class => findings.push(Finding::new(file, decl.line, "unused_class", Some(decl.name.clone()), format!(
                        "The class `{}` is never used. Remove it, or use it.",
                        decl.name
                    ), FindingAction::Agent)),
            }
        }
    }

    findings.sort_by_key(|f| (f.line, f.rule.clone()));
    findings
}

#[derive(Debug)]
struct PyDecl {
    name: String,
    line: usize,
    kind: PyDeclKind,
    exported: bool,
    is_top_level: bool,
    is_class_field: bool,
}

#[derive(Debug, Clone, Copy)]
enum PyDeclKind {
    Import { stdlib: bool },
    PlainVar,
    CallVar,
    Function,
    Class,
}

fn collect_import_stmt(
    node: Node<'_>,
    text: &str,
    decls: &mut Vec<PyDecl>,
    decl_ids: &mut BTreeSet<usize>,
    bound_names: &mut BTreeSet<String>,
) {
    let mut c = node.walk();
    for child in node.named_children(&mut c) {
        match child.kind() {
            "dotted_name" => {
                if let Some(first) = child.named_child(0) {
                    let mod_name = slice(text, child);
                    let name = slice(text, first).to_owned();
                    walk_nodes(child, &mut |n| {
                        decl_ids.insert(n.id());
                    });
                    bound_names.insert(name.clone());
                    decls.push(PyDecl {
                        name,
                        line: first.start_position().row + 1,
                        kind: PyDeclKind::Import {
                            stdlib: is_stdlib(mod_name),
                        },
                        exported: false,
                        is_top_level: false,
                        is_class_field: false,
                    });
                }
            }
            "aliased_import" => {
                let mut mod_name = "";
                if let Some(orig) = child.child_by_field_name("name") {
                    mod_name = slice(text, orig);
                    walk_nodes(orig, &mut |n| {
                        decl_ids.insert(n.id());
                    });
                }
                if let Some(alias) = child.child_by_field_name("alias") {
                    let name = slice(text, alias).to_owned();
                    decl_ids.insert(alias.id());
                    bound_names.insert(name.clone());
                    decls.push(PyDecl {
                        name,
                        line: alias.start_position().row + 1,
                        kind: PyDeclKind::Import {
                            stdlib: is_stdlib(mod_name),
                        },
                        exported: false,
                        is_top_level: false,
                        is_class_field: false,
                    });
                }
            }
            _ => {}
        }
    }
}

fn collect_import_from_stmt(
    node: Node<'_>,
    text: &str,
    decls: &mut Vec<PyDecl>,
    decl_ids: &mut BTreeSet<usize>,
    bound_names: &mut BTreeSet<String>,
    has_wildcard_import: &mut bool,
) {
    let module_node = node.child_by_field_name("module_name");
    let module_text = module_node.map(|m| slice(text, m)).unwrap_or("");
    if module_text == "__future__" {
        walk_nodes(node, &mut |n| {
            decl_ids.insert(n.id());
        });
        return;
    }
    if let Some(m) = module_node {
        walk_nodes(m, &mut |n| {
            decl_ids.insert(n.id());
        });
    }
    let is_relative = module_text.starts_with('.');
    let stdlib = !is_relative && !module_text.is_empty() && is_stdlib(module_text);

    let mut c = node.walk();
    for child in node.named_children(&mut c) {
        if module_node.map(|m| m.id()) == Some(child.id()) {
            continue;
        }
        match child.kind() {
            "wildcard_import" => {
                *has_wildcard_import = true;
            }
            "dotted_name" => {
                let name = slice(text, child).to_owned();
                walk_nodes(child, &mut |n| {
                    decl_ids.insert(n.id());
                });
                bound_names.insert(name.clone());
                decls.push(PyDecl {
                    name,
                    line: child.start_position().row + 1,
                    kind: PyDeclKind::Import { stdlib },
                    exported: false,
                    is_top_level: false,
                    is_class_field: false,
                });
            }
            "aliased_import" => {
                if let Some(orig) = child.child_by_field_name("name") {
                    walk_nodes(orig, &mut |n| {
                        decl_ids.insert(n.id());
                    });
                }
                if let Some(alias) = child.child_by_field_name("alias") {
                    let name = slice(text, alias).to_owned();
                    decl_ids.insert(alias.id());
                    bound_names.insert(name.clone());
                    decls.push(PyDecl {
                        name,
                        line: alias.start_position().row + 1,
                        kind: PyDeclKind::Import { stdlib },
                        exported: false,
                        is_top_level: false,
                        is_class_field: false,
                    });
                }
            }
            _ => {}
        }
    }
}

fn is_plain_value(node: Node<'_>) -> bool {
    match node.kind() {
        "integer" | "float" | "string" | "concatenated_string" | "bytes" | "true" | "false"
        | "none" => true,
        "unary_operator" => node.child_by_field_name("argument").is_some_and(is_plain_value),
        "list" | "tuple" | "set" => {
            let mut c = node.walk();
            node.named_children(&mut c).all(is_plain_value)
        }
        "dictionary" => {
            let mut c = node.walk();
            node.named_children(&mut c).all(|item| {
                item.kind() == "pair"
                    && item.child_by_field_name("key").is_some_and(is_plain_value)
                    && item.child_by_field_name("value").is_some_and(is_plain_value)
            })
        }
        "parenthesized_expression" => {
            let mut c = node.walk();
            node.named_children(&mut c).all(is_plain_value)
        }
        _ => false,
    }
}

fn collect_pattern_bindings(
    node: Node<'_>,
    text: &str,
    bound_names: &mut BTreeSet<String>,
    decl_ids: &mut BTreeSet<usize>,
) {
    match node.kind() {
        "identifier" => {
            bound_names.insert(slice(text, node).to_owned());
            decl_ids.insert(node.id());
        }
        "typed_parameter" | "default_parameter" | "typed_default_parameter" => {
            if let Some(name) = node.child_by_field_name("name") {
                collect_pattern_bindings(name, text, bound_names, decl_ids);
            } else if let Some(first) = node.named_child(0)
                && first.kind() == "identifier"
            {
                bound_names.insert(slice(text, first).to_owned());
                decl_ids.insert(first.id());
            }
        }
        "list_splat_pattern" | "dictionary_splat_pattern" | "pattern_list" | "tuple_pattern"
        | "list_pattern" | "parameters" | "lambda_parameters" | "as_pattern_target" => {
            let mut c = node.walk();
            for child in node.named_children(&mut c) {
                collect_pattern_bindings(child, text, bound_names, decl_ids);
            }
        }
        _ => {}
    }
}

fn collect_case_pattern_bindings(
    node: Node<'_>,
    text: &str,
    bound_names: &mut BTreeSet<String>,
    decl_ids: &mut BTreeSet<usize>,
) {
    walk_nodes(node, &mut |n| {
        if n.kind() == "dotted_name"
            && n.named_child_count() == 1
            && let Some(id) = n.named_child(0)
        {
            bound_names.insert(slice(text, id).to_owned());
            decl_ids.insert(id.id());
        } else if n.kind() == "identifier" {
            bound_names.insert(slice(text, n).to_owned());
            decl_ids.insert(n.id());
        }
    });
}

fn collect_all_strings(node: Node<'_>, text: &str, out: &mut BTreeSet<String>) {
    walk_nodes(node, &mut |n| {
        if n.kind() == "string_content" {
            out.insert(slice(text, n).to_owned());
        }
    });
}

fn is_non_read_identifier(node: Node<'_>, _text: &str) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    match parent.kind() {
        "keyword_argument" => parent.child_by_field_name("name").map(|n| n.id()) == Some(node.id()),
        "attribute" => parent.child_by_field_name("attribute").map(|n| n.id()) == Some(node.id()),
        "parameters" | "lambda_parameters" | "list_splat_pattern" | "dictionary_splat_pattern" => true,
        "typed_parameter" | "default_parameter" | "typed_default_parameter" => {
            parent.child_by_field_name("name").map(|n| n.id()) == Some(node.id())
                || parent.named_child(0).map(|n| n.id()) == Some(node.id())
        }
        "augmented_assignment" => parent.child_by_field_name("left").map(|n| n.id()) == Some(node.id()),
        "global_statement" | "nonlocal_statement" => true,
        "import_statement" | "import_from_statement" | "future_import_statement" | "aliased_import" | "dotted_name" => {
            let mut cur = Some(parent);
            while let Some(p) = cur {
                if matches!(p.kind(), "import_statement" | "import_from_statement" | "future_import_statement") {
                    return true;
                }
                if !matches!(p.kind(), "aliased_import" | "dotted_name") {
                    break;
                }
                cur = p.parent();
            }
            false
        }
        _ => false,
    }
}

fn is_inside_type_annotation_only(node: Node<'_>) -> bool {
    let mut cur = node.parent();
    while let Some(p) = cur {
        if p.kind() == "type" {
            return true;
        }
        if matches!(p.kind(), "block" | "module" | "call") {
            return false;
        }
        cur = p.parent();
    }
    false
}

/// Detects standalone self-update statements like `x = x + 1` or `x += 1`.
fn is_self_update_read(node: Node<'_>, name: &str, text: &str) -> bool {
    let mut cur = node.parent();
    while let Some(p) = cur {
        if p.kind() == "assignment"
            && let Some(left) = p.child_by_field_name("left")
            && left.kind() == "identifier"
            && slice(text, left) == name
            && p.parent().is_some_and(|gp| gp.kind() == "expression_statement")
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

fn first_syntax_error_line(root: Node<'_>) -> Option<usize> {
    if !root.has_error() {
        return None;
    }
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.is_error() || node.is_missing() {
            return Some(node.start_position().row + 1);
        }
        for i in (0..node.child_count()).rev() {
            if let Some(child) = node.child(i)
                && (child.has_error() || child.is_error() || child.is_missing())
            {
                stack.push(child);
            }
        }
    }
    Some(root.start_position().row + 1)
}

fn check_unreachable(file: &str, root: Node<'_>, findings: &mut Vec<Finding>) {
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
                findings.push(Finding::new(file, child.start_position().row + 1, "unreachable", None, "This line can never run.", FindingAction::Remove));
                break;
            }
            if matches!(child.kind(), "return_statement" | "raise_statement") {
                terminated = true;
            }
        }
    });
}

fn check_duplicate_dict_keys(file: &str, text: &str, root: Node<'_>, findings: &mut Vec<Finding>) {
    walk_nodes(root, &mut |node| {
        if node.kind() != "dictionary" {
            return;
        }
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut c = node.walk();
        for child in node.named_children(&mut c) {
            if child.kind() != "pair" {
                continue;
            }
            let Some(key_node) = child.child_by_field_name("key") else {
                continue;
            };
            let Some(canonical) = canonical_dict_key(key_node, text) else {
                continue;
            };
            if !seen.insert(canonical.clone()) {
                let display = canonical.split_once(':').map(|(_, v)| v).unwrap_or(&canonical);
                findings.push(Finding::new(file, key_node.start_position().row + 1, "duplicate_key", Some(display.to_owned()), format!("The key `{display}` appears more than once."), FindingAction::Agent));
            }
        }
    });
}

fn canonical_dict_key(node: Node<'_>, text: &str) -> Option<String> {
    match node.kind() {
        "string" => {
            let mut content = String::new();
            let mut c = node.walk();
            for child in node.named_children(&mut c) {
                if child.kind() == "string_content" {
                    content.push_str(slice(text, child));
                }
            }
            Some(format!("str:{content}"))
        }
        "integer" | "float" | "true" | "false" | "none" => {
            Some(format!("{}:{}", node.kind(), slice(text, node)))
        }
        _ => None,
    }
}

fn check_empty_except(file: &str, root: Node<'_>, findings: &mut Vec<Finding>) {
    walk_nodes(root, &mut |node| {
        if node.kind() != "except_clause" {
            return;
        }
        let mut c = node.walk();
        for child in node.named_children(&mut c) {
            if child.kind() == "block" {
                let mut bc = child.walk();
                let stmts: Vec<Node<'_>> = child
                    .named_children(&mut bc)
                    .filter(|n| n.kind() != "comment")
                    .collect();
                if stmts.len() == 1 && stmts[0].kind() == "pass_statement" {
                    findings.push(Finding::new(file, node.start_position().row + 1, "empty_except", None, "This except block does nothing and hides errors.", FindingAction::Agent));
                }
            }
        }
    });
}

fn check_breakpoint_calls(file: &str, text: &str, root: Node<'_>, findings: &mut Vec<Finding>) {
    walk_nodes(root, &mut |node| {
        if node.kind() == "call"
            && let Some(func) = node.child_by_field_name("function")
            && func.kind() == "identifier"
            && slice(text, func) == "breakpoint"
        {
            findings.push(Finding::new(file, node.start_position().row + 1, "breakpoint_call", Some("breakpoint".into()), "`breakpoint()` was left behind. Remove it before finishing.", FindingAction::Agent));
        }
    });
}

fn check_is_literal_comparison(file: &str, text: &str, root: Node<'_>, findings: &mut Vec<Finding>) {
    walk_nodes(root, &mut |node| {
        if node.kind() != "comparison_operator" {
            return;
        }
        let mut c = node.walk();
        let children: Vec<Node<'_>> = node.children(&mut c).collect();
        let has_is_op = children
            .iter()
            .any(|ch| matches!(ch.kind(), "is" | "is not") || matches!(slice(text, *ch), "is" | "is not"));
        if !has_is_op {
            return;
        }
        let has_non_singleton_literal = children.iter().any(|ch| {
            matches!(
                ch.kind(),
                "string" | "concatenated_string" | "bytes" | "integer" | "float"
            )
        });
        if has_non_singleton_literal {
            findings.push(Finding::new(file, node.start_position().row + 1, "is_literal_comparison", None, "Use `==` or `!=` instead of `is` with a text or number.", FindingAction::Agent));
        }
    });
}

/// Yields ASCII identifier tokens from text (used for quoted type annotations and cross-file refs).
pub fn iter_ident_tokens(text: &str) -> impl Iterator<Item = &str> {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    std::iter::from_fn(move || {
        while i < bytes.len() && !(bytes[i].is_ascii_alphabetic() || bytes[i] == b'_') {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        let start = i;
        while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
            i += 1;
        }
        Some(&text[start..i])
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_checks_and_lookalikes() {
        let code = r#"import os
import requests
from collections import deque

__all__ = ["exported_fn"]

def exported_fn():
    return deque([1])

@some_decorator
def decorated_fn():
    return 1

def unused_fn():
    return 2
    after_ret = 3

class UnusedClass:
    pass

def some_decorator(fn):
    return fn

def use_checks(x):
    global shared_val
    shared_val = 1
    plain_unused = [1, 2, 3]
    call_unused = len([1])
    _ignored = 4
    self_mod = 0
    self_mod = self_mod + 1
    d = {"a": 1, "a": 2}
    if x is "hi":
        breakpoint()
    if x is None:
        return missing_name
    try:
        return d
    except Exception:
        pass
"#;
        let findings = check_python("app.py", code);
        let find = |rule: &str, name: Option<&str>| {
            findings
                .iter()
                .find(|f| f.rule == rule && f.name.as_deref() == name)
        };

        // Imports: stdlib -> remove, third-party -> agent
        assert_eq!(find("unused_import", Some("os")).unwrap().action, FindingAction::Remove);
        assert_eq!(find("unused_import", Some("requests")).unwrap().action, FindingAction::Agent);
        assert!(find("unused_import", Some("deque")).is_none());

        // Plain var -> remove, call var -> agent, self-mod -> unused (remove), _ignored -> skipped
        assert_eq!(find("unused_variable", Some("plain_unused")).unwrap().action, FindingAction::Remove);
        assert_eq!(find("unused_variable", Some("call_unused")).unwrap().action, FindingAction::Agent);
        assert!(find("unused_variable", Some("self_mod")).is_some());
        assert!(find("unused_variable", Some("_ignored")).is_none());

        // Functions & classes
        assert!(find("unused_function", Some("exported_fn")).is_none(), "__all__ counts as used");
        assert!(find("unused_function", Some("decorated_fn")).is_none(), "decorated counts as used");
        assert!(find("unused_variable", Some("shared_val")).is_none(), "global counts as used");
        assert_eq!(find("unused_function", Some("unused_fn")).unwrap().action, FindingAction::Show);
        assert_eq!(find("unused_class", Some("UnusedClass")).unwrap().action, FindingAction::Show);

        // Unreachable, undeclared, dup key, empty except, breakpoint, is literal
        assert_eq!(find("unreachable", None).unwrap().action, FindingAction::Remove);
        assert_eq!(find("undeclared_name", Some("missing_name")).unwrap().action, FindingAction::Agent);
        assert_eq!(find("duplicate_key", Some("a")).unwrap().action, FindingAction::Agent);
        assert_eq!(find("empty_except", None).unwrap().action, FindingAction::Agent);
        assert_eq!(find("breakpoint_call", Some("breakpoint")).unwrap().action, FindingAction::Agent);
        let is_findings: Vec<_> = findings.iter().filter(|f| f.rule == "is_literal_comparison").collect();
        assert_eq!(is_findings.len(), 1, "`is None` must NOT be flagged");

        // Syntax error stops other checks
        let broken = check_python("broken.py", "def bad(:\n    pass\n");
        assert_eq!(broken.len(), 1);
        assert_eq!(broken[0].rule, "syntax_error");

        // eval(, with , import * skip ALL unused findings
        for dyn_src in [
            "import os\nx = 1\neval('x')\n",
            "import os\nx = 1\nwith open('a') as f:\n    pass\n",
            "from other import *\nimport os\nx = 1\n",
        ] {
            let f = check_python("dyn.py", dyn_src);
            assert!(
                !f.iter().any(|x| x.rule.starts_with("unused_")),
                "expected no unused findings for:\n{dyn_src}\ngot: {f:?}"
            );
        }
    }

    #[test]
    fn python_future_annotations_and_quoted_types_and_methods() {
        let code = r#"from __future__ import annotations

class Bar:
    def method_only(self) -> "Baz":
        return Baz()

class Baz:
    count = 1

def take(x: "Bar", items: "list[Baz]") -> int:
    return len(items) if x else 0

_ = take
"#;
        let findings = check_python("types.py", code);
        assert!(
            !findings.iter().any(|f| f.rule == "undeclared_name" && f.name.as_deref() == Some("annotations")),
            "from __future__ import annotations must not flag annotations: {findings:?}"
        );
        assert!(
            !findings.iter().any(|f| f.rule == "unused_class" && matches!(f.name.as_deref(), Some("Bar" | "Baz"))),
            "quoted type annotations must count as reads: {findings:?}"
        );
        assert!(
            !findings.iter().any(|f| f.rule == "unused_function" && f.name.as_deref() == Some("method_only")),
            "class methods must not be flagged as bare unused functions: {findings:?}"
        );
        let count_f = findings.iter().find(|f| f.rule == "unused_variable" && f.name.as_deref() == Some("count"));
        assert_eq!(count_f.map(|f| f.action), Some(FindingAction::Show));
    }
}
