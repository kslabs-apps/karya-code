//! Only 2 focused tests as specified in Spec 30 §8:
//! 1. Checks (unused fn/var/import, `let` -> `const`, `var`, unreachable, `_`-skip, syntax error, external formatter)
//! 2. Format (only whitespace changed, strings/comments preserved, Python indent preserved, changed-lines-only)

use std::fs;
use std::path::PathBuf;

use crate::{FileRequest, LineRange, Mode, Request, format, run};

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ks-code-codesweep-{label}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn checks_find_issues_and_skip_lookalikes() {
    let dir = temp_dir("checks");

    let js_code = r#"import unusedImp from "mod";
import { usedImp } from "mod2";
import "./side-effect";

var oldStyle = 1;
const unusedVal = 2;
let neverChanged = 3;
let _ignored = 4;
let mutated = 5;
mutated = mutated + 1;

function unusedFn(param) {
  return param;
  const deadLine = 9;
}

export function exportedUnused() {
  return usedImp(neverChanged, oldStyle, mutated);
}
"#;
    fs::write(dir.join("app.js"), js_code).unwrap();

    let eval_code = "const mightBeUsed = 1;\neval('mightBeUsed');\n";
    fs::write(dir.join("dynamic.js"), eval_code).unwrap();

    let broken_code = "function broken( {\n  return 1;\n";
    fs::write(dir.join("broken.js"), broken_code).unwrap();

    let py_code = r#"import os
import sys

def helper(param):
    return sys.version
    x = 1

_keep = 42
unused_py = 99
helper(1)
"#;
    fs::write(dir.join("script.py"), py_code).unwrap();

    // External formatter config disables formatting while keeping checks running.
    fs::write(dir.join(".prettierrc"), "{}").unwrap();

    let resp = run(Request {
        folder: dir.to_string_lossy().into_owned(),
        files: vec![
            FileRequest { path: "app.js".into(), changed_lines: None },
            FileRequest { path: "dynamic.js".into(), changed_lines: None },
            FileRequest { path: "broken.js".into(), changed_lines: None },
            FileRequest { path: "script.py".into(), changed_lines: None },
        ],
        mode: Mode::WholeProject,
        check: true,
        format: true,
        whole_file: true,
    });

    assert!(resp.external_formatter_detected);
    assert!(resp.formatted_files.is_empty(), "external formatter must disable our formatting");

    let has = |file: &str, rule: &str, name: Option<&str>| {
        resp.findings
            .iter()
            .any(|f| f.file == file && f.rule == rule && f.name.as_deref() == name)
    };

    // JS checks
    assert!(has("app.js", "unused_import", Some("unusedImp")));
    assert!(!has("app.js", "unused_import", Some("usedImp")));
    assert!(has("app.js", "no_var", Some("oldStyle")));
    assert!(has("app.js", "unused_variable", Some("unusedVal")));
    assert!(has("app.js", "let_never_reassigned", Some("neverChanged")));
    assert!(!has("app.js", "unused_variable", Some("_ignored")));
    assert!(!has("app.js", "let_never_reassigned", Some("mutated")));
    assert!(has("app.js", "unused_function", Some("unusedFn")));
    assert!(!has("app.js", "unused_variable", Some("param")));
    assert!(has("app.js", "unreachable", None));
    assert!(has("app.js", "unused_export", Some("exportedUnused")));

    // Check plain sentence wording.
    let fn_finding = resp
        .findings
        .iter()
        .find(|f| f.file == "app.js" && f.rule == "unused_function" && f.name.as_deref() == Some("unusedFn"))
        .unwrap();
    assert_eq!(fn_finding.message, "The function `unusedFn` is never used. Remove it, or call it.");

    // `eval` file skips unused checks.
    assert!(!has("dynamic.js", "unused_variable", Some("mightBeUsed")));

    // Syntax error is reported and stops formatting.
    assert_eq!(resp.syntax_errors.len(), 1);
    assert_eq!(resp.syntax_errors[0].file, "broken.js");
    assert!(resp.syntax_errors[0].message.starts_with("This file has a mistake near line "));

    // Python checks
    assert!(has("script.py", "unused_import", Some("os")));
    assert!(!has("script.py", "unused_import", Some("sys")));
    assert!(has("script.py", "unused_variable", Some("unused_py")));
    assert!(!has("script.py", "unused_variable", Some("_keep")));
    assert!(has("script.py", "unreachable", None));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn format_changes_only_spaces_and_preserves_python_indent() {
    let dir = temp_dir("format");

    let js_before = "function add(a,b){   \nconst msg=\"a+b,c\";\nconst tpl=`x=1,y=2`;\n// comment a+b,c\nreturn a+b;\n\n\n}";
    fs::write(dir.join("calc.js"), js_before).unwrap();

    let py_before = "def greet(name):   \n    if name:\n        return name   \n\n\n    return 'world'";
    fs::write(dir.join("greet.py"), py_before).unwrap();

    // Whole file format.
    let resp = run(Request {
        folder: dir.to_string_lossy().into_owned(),
        files: vec![
            FileRequest { path: "calc.js".into(), changed_lines: None },
            FileRequest { path: "greet.py".into(), changed_lines: None },
        ],
        mode: Mode::Changed,
        check: false,
        format: true,
        whole_file: true,
    });

    assert!(!resp.external_formatter_detected);
    let js_after = &resp
        .formatted_files
        .iter()
        .find(|f| f.path == "calc.js")
        .unwrap()
        .text;
    assert!(format::only_whitespace_changed(js_before, js_after));
    assert!(js_after.contains("function add(a, b)"));
    assert!(js_after.contains("  const msg = \"a+b,c\";"));
    assert!(js_after.contains("  const tpl = `x=1,y=2`;"));
    assert!(js_after.contains("  // comment a+b,c"));
    assert!(js_after.contains("  return a + b;"));
    assert!(!js_after.contains("\n\n\n"));
    assert!(js_after.ends_with('\n') && !js_after.ends_with("\n\n"));

    let py_after = &resp
        .formatted_files
        .iter()
        .find(|f| f.path == "greet.py")
        .unwrap()
        .text;
    assert!(format::only_whitespace_changed(py_before, py_after));
    assert!(py_after.contains("    if name:\n        return name\n"));
    assert!(!py_after.contains("   \n"));
    assert!(!py_after.contains("\n\n\n"));
    assert!(py_after.ends_with('\n') && !py_after.ends_with("\n\n"));

    // Changed-lines-only leaves untouched lines as written.
    let partial = run(Request {
        folder: dir.to_string_lossy().into_owned(),
        files: vec![FileRequest {
            path: "calc.js".into(),
            changed_lines: Some(vec![LineRange { start: 5, end: 5 }]),
        }],
        mode: Mode::Changed,
        check: false,
        format: true,
        whole_file: false,
    });
    let js_partial = &partial.formatted_files[0].text;
    assert!(format::only_whitespace_changed(js_before, js_partial));
    assert!(js_partial.contains("const msg=\"a+b,c\";"), "line 2 was not in changed_lines");
    assert!(js_partial.contains("  return a + b;"), "line 5 was in changed_lines");

    // Sanity check on the verifier itself.
    assert!(!format::only_whitespace_changed("const a = 1;", "const a = 2;"));

    let _ = fs::remove_dir_all(&dir);
}
