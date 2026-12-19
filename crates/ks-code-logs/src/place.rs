//! Where a log for a name goes: after the statement that gives it a value, before one that leaves the function,
//! at the start of a body whose head makes the name. Where none of these is right there is no place, and
//! nothing is written.

use tree_sitter::Node;

use crate::language::{Kind, Language};

pub enum Place<'t> {
    Before(Node<'t>),
    After(Node<'t>),
    /// In an empty body, behind its opening brace.
    Inside(usize),
}

/// The nodes that are exactly `name` and begin on this line (from 0), in order.
pub fn named<'t>(root: Node<'t>, language: &Language, text: &str, line: usize, name: &str) -> Vec<Node<'t>> {
    let mut out: Vec<Node> = Vec::new();
    visit(root, &mut |node| {
        if node.start_position().row == line && language.is_name(node.kind()) && &text[node.byte_range()] == name && !out.iter().any(|o| o.byte_range() == node.byte_range()) {
            out.push(node);
        }
        node.start_position().row <= line && node.end_position().row >= line
    });
    out
}

/// Every node, parents first; `see` says whether to look inside.
pub fn visit<'t>(node: Node<'t>, see: &mut impl FnMut(Node<'t>) -> bool) {
    if see(node) {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            visit(child, see);
        }
    }
}

fn has_call(node: Node) -> bool {
    let mut found = false;
    visit(node, &mut |n| {
        found |= matches!(n.kind(), "call_expression" | "call" | "function_call_expression" | "member_call_expression" | "scoped_call_expression" | "new_expression" | "await_expression" | "update_expression" | "assignment_expression");
        !found
    });
    found
}

/// The first word of a name: `user` of `user.name`.
fn root_of<'a>(node: Node, text: &'a str) -> &'a str {
    let mut first = node;
    while let Some(child) = first.named_child(0).filter(|_| !matches!(first.kind(), "variable_name" | "identifier")) {
        first = child;
    }
    &text[first.byte_range()]
}

/// Whether the word stands in `node`, outside of `but`.
fn has_word(node: Node, word: &str, text: &str, but: Option<Node>) -> bool {
    let mut found = false;
    visit(node, &mut |n| {
        if but.is_some_and(|b| b.id() == n.id()) {
            return false;
        }
        found |= matches!(n.kind(), "identifier" | "shorthand_property_identifier_pattern" | "variable_name") && &text[n.byte_range()] == word;
        !found
    });
    found
}

fn field<'t>(node: Node<'t>, names: &[&str]) -> Option<Node<'t>> {
    names.iter().find_map(|n| node.child_by_field_name(n))
}

fn is(node: Node, other: Option<Node>) -> bool {
    other.is_some_and(|o| o.id() == node.id())
}

/// The start of a body, behind what has to stay first in it (a docstring, `"use strict"`).
fn at_start<'t>(language: &Language, owner: Node<'t>) -> Option<Place<'t>> {
    let mut cursor = owner.walk();
    let body = field(owner, &["body", "consequence"]).filter(|b| language.is_block(b.kind())).or_else(|| owner.children(&mut cursor).filter(|c| language.is_block(c.kind())).last())?;
    let mut cursor = body.walk();
    let mut last = None;
    for child in body.named_children(&mut cursor).filter(|c| c.kind() != "comment") {
        let first = child.named_child(0).map(|c| c.kind());
        if child.kind() == "expression_statement" && first == Some("string") && language.kind != Kind::Php {
            last = Some(child);
        } else {
            return Some(last.map_or(Place::Before(child), Place::After));
        }
    }
    if let Some(last) = last {
        return Some(Place::After(last));
    }
    body.child(0).filter(|b| b.kind() == "{").map(|b| Place::Inside(b.end_byte()))
}

pub fn find<'t>(language: &Language, text: &str, name: Node<'t>) -> Option<Place<'t>> {
    if has_call(name) {
        return None;
    }
    let root = root_of(name, text);
    let (mut child, mut before, mut assigned, mut alias) = (name, false, false, false);
    while let Some(parent) = child.parent() {
        let kind = parent.kind();
        // `case x:` is no statement of the case.
        if language.is_block(kind) && is(child, parent.child_by_field_name("value")) {
            before = true;
        } else if language.is_block(kind) {
            if matches!(child.kind(), "return_statement" | "throw_statement" | "raise_statement") || child.named_child(0).is_some_and(|c| c.kind() == "throw_expression") {
                before = true;
            }
            return Some(if before { Place::Before(child) } else { Place::After(child) });
        }
        match kind {
            // A class or a type holds no statements.
            "class_body" | "declaration_list" | "enum_declaration_list" | "interface_body" | "object_type" | "type_annotation" | "function_type" | "type_alias_declaration" | "enum_body" => return None,
            "assignment_expression" | "named_expression" | "assignment" => assigned |= is(child, field(parent, &["left", "name"])),
            "as_pattern" => alias |= child.kind() == "as_pattern_target",
            _ if Language::is_function(kind) => {
                if is(child, field(parent, &["parameters", "parameter"])) {
                    return at_start(language, parent);
                }
                if !is(child, parent.child_by_field_name("name")) && field(parent, &["parameters", "parameter"]).is_some_and(|p| has_word(p, root, text, None)) {
                    return None;
                }
            }
            "list_comprehension" | "set_comprehension" | "dictionary_comprehension" | "generator_expression" => {
                let mut cursor = parent.walk();
                if parent.children(&mut cursor).any(|c| c.kind() == "for_in_clause" && c.child_by_field_name("left").is_some_and(|l| has_word(l, root, text, None))) {
                    return None;
                }
            }
            "for_statement" | "for_in_statement" | "foreach_statement" | "catch_clause" | "except_clause" | "case_clause" => {
                let body = field(parent, &["body", "consequence"]);
                if is(child, body) {
                    // A body without braces: behind the loop, what its head made is gone.
                    if has_word(parent, root, text, body) {
                        return None;
                    }
                } else if is(child, parent.child_by_field_name("right")) {
                    before = true;
                } else {
                    return at_start(language, parent);
                }
            }
            "with_statement" if alias => return at_start(language, parent),
            "with_statement" => before = true,
            "if_statement" | "elif_clause" | "else_if_clause" | "while_statement" | "switch_statement" | "match_statement" if is(child, field(parent, &["condition", "value", "subject"])) => {
                if assigned {
                    return at_start(language, parent);
                }
                before = true;
            }
            _ => {}
        }
        child = parent;
    }
    None
}

/// The name of the function that a node is in.
pub fn function_of<'a>(node: Node, text: &'a str) -> &'a str {
    let mut next = Some(node);
    while let Some(n) = next {
        if Language::is_function(n.kind()) {
            let name = n.child_by_field_name("name").or_else(|| {
                let parent = n.parent()?;
                field(parent, &["name", "key", "left"]).filter(|p| p.id() != n.id())
            });
            return name.map_or("", |n| &text[n.byte_range()]).lines().next().unwrap_or("");
        }
        next = n.parent();
    }
    ""
}
