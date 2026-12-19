//! What the log helper knows of each language: its grammar, its logs and the names its tree uses.

use std::path::Path;

use tree_sitter::{Parser, Tree};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// JavaScript and TypeScript.
    Js,
    Python,
    Php,
}

pub struct Language {
    pub kind: Kind,
    grammar: tree_sitter_language::LanguageFn,
}

impl Language {
    pub fn of(file: &Path) -> Option<Language> {
        let (kind, grammar) = match file.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "js" | "mjs" | "cjs" | "jsx" => (Kind::Js, tree_sitter_javascript::LANGUAGE),
            "ts" | "mts" | "cts" => (Kind::Js, tree_sitter_typescript::LANGUAGE_TYPESCRIPT),
            "tsx" => (Kind::Js, tree_sitter_typescript::LANGUAGE_TSX),
            "py" => (Kind::Python, tree_sitter_python::LANGUAGE),
            "php" => (Kind::Php, tree_sitter_php::LANGUAGE_PHP),
            _ => return None,
        };
        Some(Language { kind, grammar })
    }

    pub fn parse(&self, text: &str) -> Option<Tree> {
        let mut parser = Parser::new();
        parser.set_language(&self.grammar.into()).ok()?;
        parser.parse(text, None)
    }

    /// Begins a line that the helper has switched off.
    pub fn off(&self) -> &'static str {
        match self.kind {
            Kind::Python => "#~ ",
            _ => "//~ ",
        }
    }

    /// The functions that only write something for the developer. `console.error` and the like are not among them.
    pub fn writes(&self, function: &str) -> bool {
        match self.kind {
            Kind::Js => matches!(function, "console.log" | "console.debug" | "console.info" | "console.table" | "console.dir" | "console.trace"),
            Kind::Python => matches!(function, "print" | "pprint" | "pprint.pprint"),
            Kind::Php => matches!(function, "var_dump" | "print_r" | "error_log" | "dump" | "dd"),
        }
    }

    /// A file without any of these has no logs, and is not read further.
    pub fn may_have_logs(&self, text: &str) -> bool {
        let words: &[&str] = match self.kind {
            Kind::Js => &["console."],
            Kind::Python => &["print"],
            Kind::Php => &["var_dump", "print_r", "error_log", "dump", "dd("],
        };
        words.iter().any(|w| text.contains(w))
    }

    pub fn log(&self, label: &str, name: &str) -> String {
        match self.kind {
            Kind::Js => format!("console.log(\"{}\", {name});", escaped(label, '"')),
            Kind::Python => format!("print(\"{}\", {name})", escaped(label, '"')),
            Kind::Php => format!("error_log('{} ' . print_r({name}, true));", escaped(label, '\'')),
        }
    }

    /// What may stand alone as a value and is only read: no calls, which would run twice.
    pub fn is_name(&self, kind: &str) -> bool {
        match self.kind {
            Kind::Js => matches!(kind, "identifier" | "shorthand_property_identifier" | "shorthand_property_identifier_pattern" | "member_expression" | "subscript_expression" | "this"),
            Kind::Python => matches!(kind, "identifier" | "attribute" | "subscript"),
            Kind::Php => matches!(kind, "variable_name" | "member_access_expression" | "subscript_expression" | "scoped_property_access_expression"),
        }
    }

    /// Holds statements, one after another.
    pub fn is_block(&self, kind: &str) -> bool {
        match self.kind {
            Kind::Js => matches!(kind, "program" | "statement_block" | "switch_case" | "switch_default" | "class_static_block"),
            Kind::Python => matches!(kind, "module" | "block"),
            Kind::Php => matches!(kind, "program" | "compound_statement" | "colon_block" | "case_statement" | "default_statement"),
        }
    }

    pub fn is_function(kind: &str) -> bool {
        matches!(
            kind,
            "function_declaration" | "function_expression" | "generator_function" | "generator_function_declaration" | "arrow_function" | "method_definition" | "function_definition" | "lambda" | "method_declaration" | "anonymous_function"
        )
    }
}

fn escaped(text: &str, quote: char) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if c == '\\' || c == quote {
            out.push('\\');
        }
        out.push(if c.is_control() { ' ' } else { c });
    }
    out
}
