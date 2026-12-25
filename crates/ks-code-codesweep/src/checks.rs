//! Static checks for JS, TS, JSX, and Python using tree-sitter (Spec 30 §3).
//! Never deletes code by itself; reports plain-word findings.

use std::collections::{BTreeMap, BTreeSet};

use tree_sitter::Node;

use crate::{Finding, Lang};

/// Returns the 1-indexed line number of the first syntax error or missing token, if any.
pub fn first_syntax_error_line(root: Node<'_>) -> Option<usize> {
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

/// Checks a single parsed JS/TS/JSX or Python file.
pub fn check_file(file: &str, lang: Lang, text: &str, root: Node<'_>) -> Vec<Finding> {
    if lang.is_js_like() {
        check_js(file, text, root)
    } else if lang == Lang::Python {
        check_python(file, text, root)
    } else {
        Vec::new()
    }
}

/// Collects exported names (with 1-indexed line) and referenced/imported identifier names
/// for whole-project unused export analysis on JS/TS/JSX files.
pub fn collect_exports_and_refs(text: &str, root: Node<'_>) -> (Vec<(String, usize)>, BTreeSet<String>) {
    let mut exports = Vec::new();
    let mut refs = BTreeSet::new();
    let mut cursor = root.walk();

    for child in root.children(&mut cursor) {
        if child.kind() == "export_statement" {
            collect_export_names(child, text, &mut exports);
            // Still record imported/re-exported source references from `export { a } from './x'`.
            if child.child_by_field_name("source").is_some() {
                collect_export_clause_source_names(child, text, &mut refs);
            }
        }
    }

    // Collect every identifier / type_identifier / JSX / shorthand ref outside declaration-only export sites.
    walk_nodes(root, &mut |node| match node.kind() {
        "identifier" | "type_identifier" | "shorthand_property_identifier" => {
            if let Some(parent) = node.parent() {
                match parent.kind() {
                    "export_specifier" => {
                        if parent.child_by_field_name("name").map(|n| n.id()) == Some(node.id()) {
                            // Local re-export counts as a reference only when from another module.
                            if let Some(gp) = parent.parent().and_then(|g| g.parent())
                                && gp.kind() == "export_statement"
                                && gp.child_by_field_name("source").is_some()
                            {
                                refs.insert(slice(text, node).to_owned());
                            }
                        }
                        return;
                    }
                    "import_specifier" => {
                        if parent.child_by_field_name("name").map(|n| n.id()) == Some(node.id()) {
                            refs.insert(slice(text, node).to_owned());
                        }
                        return;
                    }
                    "function_declaration" | "generator_function_declaration" | "class_declaration"
                    | "variable_declarator" | "type_alias_declaration" | "interface_declaration"
                        if parent.child_by_field_name("name").map(|n| n.id()) == Some(node.id()) => {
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

fn collect_export_names(node: Node<'_>, text: &str, out: &mut Vec<(String, usize)>) {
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
            "function_declaration" | "generator_function_declaration" | "class_declaration"
            | "type_alias_declaration" | "interface_declaration" | "enum_declaration" => {
                if is_default {
                    continue;
                }
                if let Some(name_node) = child.child_by_field_name("name") {
                    out.push((slice(text, name_node).to_owned(), name_node.start_position().row + 1));
                }
            }
            "lexical_declaration" | "variable_declaration" => {
                let mut inner = child.walk();
                for decl in child.children(&mut inner) {
                    if decl.kind() == "variable_declarator"
                        && let Some(name_node) = decl.child_by_field_name("name")
                        && name_node.kind() == "identifier"
                    {
                        out.push((slice(text, name_node).to_owned(), name_node.start_position().row + 1));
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
                            out.push((slice(text, n).to_owned(), n.start_position().row + 1));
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
    line: usize,
    node_id: usize,
    kind: DeclKind,
    exported: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeclKind {
    Import,
    Function,
    ConstVar,
    LetVar,
    VarVar,
}

fn check_js(file: &str, text: &str, root: Node<'_>) -> Vec<Finding> {
    let mut findings = Vec::new();

    // Unreachable code checks run even if eval/with is present.
    check_js_unreachable(file, root, &mut findings);

    // Check for `var` declarations regardless of eval/with.
    let mut has_dynamic_scope = false;
    let mut decls: Vec<Decl> = Vec::new();
    let mut exported_names: BTreeSet<String> = BTreeSet::new();
    let mut reads: BTreeSet<String> = BTreeSet::new();
    let mut writes: BTreeSet<String> = BTreeSet::new();
    let mut decl_ids: BTreeSet<usize> = BTreeSet::new();
    let mut var_lines: Vec<(usize, String)> = Vec::new();

    walk_nodes(root, &mut |node| {
        match node.kind() {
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
                collect_js_imports(node, text, &mut decls, &mut decl_ids);
            }
            "function_declaration" | "generator_function_declaration" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let name = slice(text, name_node).to_owned();
                    let exported = is_directly_exported(node);
                    if exported {
                        exported_names.insert(name.clone());
                    }
                    decl_ids.insert(name_node.id());
                    decls.push(Decl {
                        name,
                        line: name_node.start_position().row + 1,
                        node_id: name_node.id(),
                        kind: DeclKind::Function,
                        exported,
                    });
                }
            }
            "lexical_declaration" => {
                let is_let = node
                    .child(0)
                    .is_some_and(|c| slice(text, c) == "let");
                let exported = is_directly_exported(node);
                let kind = if is_let { DeclKind::LetVar } else { DeclKind::ConstVar };
                let mut c = node.walk();
                for child in node.children(&mut c) {
                    if child.kind() == "variable_declarator"
                        && let Some(name_node) = child.child_by_field_name("name")
                    {
                        collect_js_pattern_decls(name_node, text, kind, exported, &mut decls, &mut decl_ids, &mut exported_names);
                    }
                }
            }
            "variable_declaration" => {
                let exported = is_directly_exported(node);
                let line = node.start_position().row + 1;
                let mut c = node.walk();
                for child in node.children(&mut c) {
                    if child.kind() == "variable_declarator"
                        && let Some(name_node) = child.child_by_field_name("name")
                    {
                        if name_node.kind() == "identifier" {
                            var_lines.push((line, slice(text, name_node).to_owned()));
                        } else {
                            var_lines.push((line, String::new()));
                        }
                        collect_js_pattern_decls(name_node, text, DeclKind::VarVar, exported, &mut decls, &mut decl_ids, &mut exported_names);
                    }
                }
            }
            "export_statement" => {
                // `export { foo }` or `export default foo` marks `foo` as used/exported.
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
                                reads.insert(name);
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
                }
            }
            _ => {}
        }
    });

    // Always report `var` usage.
    let mut reported_var_lines = BTreeSet::new();
    for (line, name) in var_lines {
        if reported_var_lines.insert(line) {
            findings.push(Finding {
                file: file.into(),
                line,
                rule: "no_var".into(),
                name: if name.is_empty() { None } else { Some(name) },
                message: "Use `let` or `const` instead of `var`.".into(),
                action: "agent".into(),
            });
        }
    }

    if has_dynamic_scope {
        findings.sort_by_key(|f| (f.line, f.rule.clone()));
        return findings;
    }

    // Second pass: collect true reads (excluding declarations, write LHS, self-update RHS, and parameters).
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
        if is_js_non_read_identifier(node, text) {
            return;
        }
        let name = slice(text, node);
        if is_self_update_read(node, name, text) {
            return;
        }
        reads.insert(name.to_owned());
    });

    // Handle `export { a }` / `export default a`: already in reads or exported_names.
    for decl in decls {
        let _ = decl.node_id;
        if decl.name.starts_with('_') {
            continue;
        }
        if decl.exported || exported_names.contains(&decl.name) {
            if decl.kind == DeclKind::LetVar && !writes.contains(&decl.name) {
                findings.push(Finding {
                    file: file.into(),
                    line: decl.line,
                    rule: "let_never_reassigned".into(),
                    name: Some(decl.name.clone()),
                    message: format!("`{}` never changes. Use `const`.", decl.name),
                    action: "change".into(),
                });
            }
            continue;
        }

        let is_read = reads.contains(&decl.name);
        match decl.kind {
            DeclKind::Import => {
                if !is_read {
                    findings.push(Finding {
                        file: file.into(),
                        line: decl.line,
                        rule: "unused_import".into(),
                        name: Some(decl.name.clone()),
                        message: format!("`{}` is imported, but not used.", decl.name),
                        action: "remove".into(),
                    });
                }
            }
            DeclKind::Function => {
                if !is_read {
                    findings.push(Finding {
                        file: file.into(),
                        line: decl.line,
                        rule: "unused_function".into(),
                        name: Some(decl.name.clone()),
                        message: format!(
                            "The function `{}` is never used. Remove it, or call it.",
                            decl.name
                        ),
                        action: "agent".into(),
                    });
                }
            }
            DeclKind::ConstVar | DeclKind::VarVar => {
                if !is_read {
                    findings.push(Finding {
                        file: file.into(),
                        line: decl.line,
                        rule: "unused_variable".into(),
                        name: Some(decl.name.clone()),
                        message: format!("`{}` gets a value, but nothing reads it.", decl.name),
                        action: "remove".into(),
                    });
                }
            }
            DeclKind::LetVar => {
                if !is_read {
                    findings.push(Finding {
                        file: file.into(),
                        line: decl.line,
                        rule: "unused_variable".into(),
                        name: Some(decl.name.clone()),
                        message: format!("`{}` gets a value, but nothing reads it.", decl.name),
                        action: "remove".into(),
                    });
                } else if !writes.contains(&decl.name) {
                    findings.push(Finding {
                        file: file.into(),
                        line: decl.line,
                        rule: "let_never_reassigned".into(),
                        name: Some(decl.name.clone()),
                        message: format!("`{}` never changes. Use `const`.", decl.name),
                        action: "change".into(),
                    });
                }
            }
        }
    }

    findings.sort_by_key(|f| (f.line, f.rule.clone()));
    findings
}

fn collect_js_imports(
    import_stmt: Node<'_>,
    text: &str,
    decls: &mut Vec<Decl>,
    decl_ids: &mut BTreeSet<usize>,
) {
    let mut c = import_stmt.walk();
    for child in import_stmt.children(&mut c) {
        if child.kind() != "import_clause" {
            continue;
        }
        let mut ic = child.walk();
        for part in child.children(&mut ic) {
            match part.kind() {
                "identifier" => {
                    decl_ids.insert(part.id());
                    decls.push(Decl {
                        name: slice(text, part).to_owned(),
                        line: part.start_position().row + 1,
                        node_id: part.id(),
                        kind: DeclKind::Import,
                        exported: false,
                    });
                }
                "namespace_import" => {
                    let mut nc = part.walk();
                    for sub in part.children(&mut nc) {
                        if sub.kind() == "identifier" {
                            decl_ids.insert(sub.id());
                            decls.push(Decl {
                                name: slice(text, sub).to_owned(),
                                line: sub.start_position().row + 1,
                                node_id: sub.id(),
                                kind: DeclKind::Import,
                                exported: false,
                            });
                        }
                    }
                }
                "named_imports" => {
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
                                decl_ids.insert(local_node.id());
                                decls.push(Decl {
                                    name: slice(text, local_node).to_owned(),
                                    line: local_node.start_position().row + 1,
                                    node_id: local_node.id(),
                                    kind: DeclKind::Import,
                                    exported: false,
                                });
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

fn collect_js_pattern_decls(
    pattern: Node<'_>,
    text: &str,
    kind: DeclKind,
    exported: bool,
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
                line: pattern.start_position().row + 1,
                node_id: pattern.id(),
                kind,
                exported,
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
                            line: child.start_position().row + 1,
                            node_id: child.id(),
                            kind,
                            exported,
                        });
                    }
                    "pair_pattern" => {
                        if let Some(value) = child.child_by_field_name("value") {
                            collect_js_pattern_decls(value, text, kind, exported, decls, decl_ids, exported_names);
                        }
                    }
                    "assignment_pattern" => {
                        if let Some(left) = child.child_by_field_name("left") {
                            collect_js_pattern_decls(left, text, kind, exported, decls, decl_ids, exported_names);
                        }
                    }
                    _ => {}
                }
            }
        }
        "array_pattern" => {
            let mut c = pattern.walk();
            for child in pattern.children(&mut c) {
                if matches!(child.kind(), "identifier" | "object_pattern" | "array_pattern" | "assignment_pattern") {
                    collect_js_pattern_decls(child, text, kind, exported, decls, decl_ids, exported_names);
                }
            }
        }
        "assignment_pattern" => {
            if let Some(left) = pattern.child_by_field_name("left") {
                collect_js_pattern_decls(left, text, kind, exported, decls, decl_ids, exported_names);
            }
        }
        _ => {}
    }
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
                if matches!(sub.kind(), "identifier" | "shorthand_property_identifier_pattern") {
                    writes.insert(slice(text, sub).to_owned());
                }
            });
        }
        _ => {}
    }
}

fn is_directly_exported(node: Node<'_>) -> bool {
    node.parent().is_some_and(|p| p.kind() == "export_statement")
}

fn is_js_non_read_identifier(node: Node<'_>, _text: &str) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    match parent.kind() {
        // LHS of assignment / augmented assignment / update is a write, not a read.
        "assignment_expression" | "augmented_assignment_expression" => {
            parent.child_by_field_name("left").map(|n| n.id()) == Some(node.id())
        }
        "update_expression" => {
            parent.child_by_field_name("argument").map(|n| n.id()) == Some(node.id())
        }
        // Class / type / interface names at their declarations.
        "class_declaration" | "type_alias_declaration" | "interface_declaration" | "enum_declaration" => {
            parent.child_by_field_name("name").map(|n| n.id()) == Some(node.id())
        }
        // Parameter names are not reads.
        "formal_parameters" | "required_parameter" | "optional_parameter" => {
            parent.child_by_field_name("pattern").map(|n| n.id()) == Some(node.id())
                || parent.kind() == "formal_parameters"
        }
        // Import/export specifier alias names.
        "import_specifier" => true,
        "export_specifier" => {
            parent.child_by_field_name("alias").map(|n| n.id()) == Some(node.id())
        }
        // Label names.
        "labeled_statement" | "break_statement" | "continue_statement" => {
            parent.child_by_field_name("label").map(|n| n.id()) == Some(node.id())
        }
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
            && p.parent().is_some_and(|gp| gp.kind() == "expression_statement")
        {
            // Ensure we were in the RHS of this assignment.
            if let Some(right) = p.child_by_field_name("right")
                && node.start_byte() >= right.start_byte()
                && node.end_byte() <= right.end_byte()
            {
                return true;
            }
        }
        cur = p.parent();
    }
    false
}

fn check_js_unreachable(file: &str, root: Node<'_>, findings: &mut Vec<Finding>) {
    walk_nodes(root, &mut |node| {
        if !matches!(node.kind(), "statement_block" | "program") {
            return;
        }
        let mut terminated = false;
        let mut c = node.walk();
        for child in node.named_children(&mut c) {
            if terminated {
                // Function declarations are hoisted and remain reachable.
                if matches!(
                    child.kind(),
                    "function_declaration" | "generator_function_declaration" | "comment" | "empty_statement"
                ) {
                    continue;
                }
                findings.push(Finding {
                    file: file.into(),
                    line: child.start_position().row + 1,
                    rule: "unreachable".into(),
                    name: None,
                    message: "This line can never run.".into(),
                    action: "remove".into(),
                });
                break;
            }
            if matches!(child.kind(), "return_statement" | "throw_statement") {
                terminated = true;
            }
        }
    });
}

fn check_python(file: &str, text: &str, root: Node<'_>) -> Vec<Finding> {
    let mut findings = Vec::new();
    check_python_unreachable(file, root, &mut findings);

    let mut skip_unused = file.ends_with("__init__.py");
    let mut decls: Vec<Decl> = Vec::new();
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
                            let name = slice(text, first).to_owned();
                            decl_ids.insert(first.id());
                            decls.push(Decl {
                                name,
                                line: first.start_position().row + 1,
                                node_id: first.id(),
                                kind: DeclKind::Import,
                                exported: false,
                            });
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
                            decls.push(Decl {
                                name: slice(text, alias).to_owned(),
                                line: alias.start_position().row + 1,
                                node_id: alias.id(),
                                kind: DeclKind::Import,
                                exported: false,
                            });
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
                        let name = slice(text, child).to_owned();
                        decl_ids.insert(child.id());
                        decls.push(Decl {
                            name,
                            line: child.start_position().row + 1,
                            node_id: child.id(),
                            kind: DeclKind::Import,
                            exported: false,
                        });
                    }
                    "aliased_import" => {
                        if let Some(orig) = child.child_by_field_name("name") {
                            walk_nodes(orig, &mut |n| {
                                decl_ids.insert(n.id());
                            });
                        }
                        if let Some(alias) = child.child_by_field_name("alias") {
                            decl_ids.insert(alias.id());
                            decls.push(Decl {
                                name: slice(text, alias).to_owned(),
                                line: alias.start_position().row + 1,
                                node_id: alias.id(),
                                kind: DeclKind::Import,
                                exported: false,
                            });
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
                decls.push(Decl {
                    name,
                    line: name_node.start_position().row + 1,
                    node_id: name_node.id(),
                    kind: DeclKind::Function,
                    exported: decorated || dunder,
                });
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
                    decls.push(Decl {
                        name,
                        line: left.start_position().row + 1,
                        node_id: left.id(),
                        kind: DeclKind::ConstVar,
                        exported: false,
                    });
                }
            }
        }
        _ => {}
    });

    if skip_unused {
        findings.sort_by_key(|f| (f.line, f.rule.clone()));
        return findings;
    }

    walk_nodes(root, &mut |node| {
        if node.kind() != "identifier" || decl_ids.contains(&node.id()) {
            return;
        }
        if let Some(parent) = node.parent() {
            match parent.kind() {
                "parameters" | "typed_parameter" | "default_parameter" | "list_splat_pattern"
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

    for decl in decls {
        let _ = decl.node_id;
        if decl.name.starts_with('_')
            || decl.exported
            || globals.contains(&decl.name)
            || all_exports.contains(&decl.name)
        {
            continue;
        }
        if !reads.contains(&decl.name) {
            match decl.kind {
                DeclKind::Import => findings.push(Finding {
                    file: file.into(),
                    line: decl.line,
                    rule: "unused_import".into(),
                    name: Some(decl.name.clone()),
                    message: format!("`{}` is imported, but not used.", decl.name),
                    action: "remove".into(),
                }),
                DeclKind::Function => findings.push(Finding {
                    file: file.into(),
                    line: decl.line,
                    rule: "unused_function".into(),
                    name: Some(decl.name.clone()),
                    message: format!(
                        "The function `{}` is never used. Remove it, or call it.",
                        decl.name
                    ),
                    action: "agent".into(),
                }),
                DeclKind::ConstVar | DeclKind::LetVar | DeclKind::VarVar => findings.push(Finding {
                    file: file.into(),
                    line: decl.line,
                    rule: "unused_variable".into(),
                    name: Some(decl.name.clone()),
                    message: format!("`{}` gets a value, but nothing reads it.", decl.name),
                    action: "remove".into(),
                }),
            }
        }
    }

    findings.sort_by_key(|f| (f.line, f.rule.clone()));
    findings
}

fn collect_py_all_strings(node: Node<'_>, text: &str, out: &mut BTreeSet<String>) {
    walk_nodes(node, &mut |n| {
        if n.kind() == "string_content" {
            out.insert(slice(text, n).to_owned());
        }
    });
}

fn check_python_unreachable(file: &str, root: Node<'_>, findings: &mut Vec<Finding>) {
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
                findings.push(Finding {
                    file: file.into(),
                    line: child.start_position().row + 1,
                    rule: "unreachable".into(),
                    name: None,
                    message: "This line can never run.".into(),
                    action: "remove".into(),
                });
                break;
            }
            if matches!(child.kind(), "return_statement" | "raise_statement") {
                terminated = true;
            }
        }
    });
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
