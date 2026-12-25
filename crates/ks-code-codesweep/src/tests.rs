//! Compact focused tests per Spec 30 §8:
//! 1. JS/TS/JSX checks covering every §3 rule, look-alikes, Hindi+emoji UTF-16 positions,
//!    exact UTF-8 byte `edit_span`, and file fingerprint.
//! 2. Format (only whitespace changed, strings/comments preserved, Python indent preserved,
//!    changed-lines-only).
//! 3. Safe 5-pass cascade removal + discard-on-new-syntax-or-undeclared guard.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use crate::{
    FileRequest, FindingAction, Lang, LineRange, Mode, Request, byte_offset_to_line_col_utf16,
    fingerprint_bytes, format, remove, run,
};

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ks-code-codesweep-{label}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn js_ts_checks_cover_spec30_rules_lookalikes_and_utf16_positions() {
    let dir = temp_dir("checks");

    let js_code = r#"import fs from "node:fs";
import unusedThirdParty from "some-pkg";
import { usedImp, unusedNamed } from "other-pkg";
import "./side-effect";

var oldStyle = 1;
const unusedPlain = 42;
const unusedCall = makeThing();
let neverChanged = 3;
let _ignored = 4;
const { keptProp, ...restProps } = getObj();
let writeOnly = 1;
writeOnly = 2;
let mutated = 5;
mutated = mutated + 1;
let inc = 0;
inc++;
let aug = 0;
aug += 1;
let reassigned = 1;
reassigned = 2;

hoistedFn();
function hoistedFn() {
  return 1;
}

class UnusedClass {}

function unusedFn(param) {
  return param;
  const deadLine = 9;
  function hoistedInside() {
    return 0;
  }
}

function withTrailingParams(first, unusedTail, _ignoredTail) {
  return first;
}

function withMiddleUnused(unusedFirst, second) {
  return second;
}

function withClosure() {
  const captured = 10;
  return () => captured;
}

function faults(a, b) {
  console.log(Math.max(1, 2));
  const checkNull = a == null || b != null;
  const loose = a == b;
  if (a = b) {
    debugger;
  }
  if (true) {
    return checkNull;
  }
  if (0) {
    return loose;
  }
  if ("x") {
    return 0;
  }
  const obj = { k: 1, k: 2 };
  switch (a) {
    case 1:
      break;
    case 1:
      break;
  }
  try {
    missingGlobal();
  } catch (e) {}
  return obj;
}

const msg = "नमस्ते 😀"; let utf16Var = 7;

export function exportedUnused() {
  return [
    usedImp(neverChanged, oldStyle, reassigned, restProps, keptProp),
    withTrailingParams(1, 2, 3),
    withMiddleUnused(1, 2),
    withClosure(),
    faults(1, 2),
  ];
}
"#;
    fs::write(dir.join("app.js"), js_code).unwrap();

    let jsx_code = r#"import { Menu } from "./menu";
export function View() {
  return <Menu />;
}
"#;
    fs::write(dir.join("view.jsx"), jsx_code).unwrap();

    let ts_code = r#"interface UnusedIface { a: number; }
type UnusedType = string;
type UsedType = number;
export function compute(x: UsedType): UsedType {
  return externalTsGlobal(x);
}
"#;
    fs::write(dir.join("types.ts"), ts_code).unwrap();

    // Entry file + test-only caller for whole-project export tracing.
    fs::write(dir.join("package.json"), r#"{"main": "index.js"}"#).unwrap();
    fs::write(dir.join("index.js"), "export function publicEntry() { return 1; }\n").unwrap();
    fs::write(
        dir.join("app.test.js"),
        "import { exportedUnused } from './app.js'; exportedUnused();\n",
    )
    .unwrap();

    let eval_code = "const mightBeUsed = 1;\neval('mightBeUsed');\n";
    fs::write(dir.join("dynamic_eval.js"), eval_code).unwrap();

    let with_code = "const maybeInWith = 1;\nwith (obj) { console.log(maybeInWith); }\n";
    fs::write(dir.join("dynamic_with.js"), with_code).unwrap();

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
            FileRequest { path: "view.jsx".into(), changed_lines: None },
            FileRequest { path: "types.ts".into(), changed_lines: None },
            FileRequest { path: "index.js".into(), changed_lines: None },
            FileRequest { path: "app.test.js".into(), changed_lines: None },
            FileRequest { path: "dynamic_eval.js".into(), changed_lines: None },
            FileRequest { path: "dynamic_with.js".into(), changed_lines: None },
            FileRequest { path: "broken.js".into(), changed_lines: None },
            FileRequest { path: "script.py".into(), changed_lines: None },
        ],
        mode: Mode::WholeProject,
        check: true,
        format: true,
        whole_file: true,
        remove_ids: vec![],
        auto_remove_changed: false,
        rust_target_dir: None,
    });

    assert!(resp.external_formatter_detected);
    assert!(resp.formatted_files.is_empty());

    let find = |file: &str, rule: &str, name: Option<&str>| {
        resp.findings
            .iter()
            .find(|f| f.file == file && f.rule == rule && f.name.as_deref() == name)
    };
    let has = |file: &str, rule: &str, name: Option<&str>| find(file, rule, name).is_some();

    // Imports
    assert_eq!(find("app.js", "unused_import", Some("fs")).unwrap().action, FindingAction::Remove);
    assert_eq!(
        find("app.js", "unused_import", Some("unusedNamed")).unwrap().action,
        FindingAction::Remove
    );
    assert_eq!(
        find("app.js", "unused_import", Some("unusedThirdParty")).unwrap().action,
        FindingAction::Agent
    );
    assert!(!has("app.js", "unused_import", Some("usedImp")));
    assert!(!has("app.js", "unused_import", Some("./side-effect")));

    // Variables & declarations
    assert_eq!(find("app.js", "no_var", Some("oldStyle")).unwrap().action, FindingAction::Agent);
    assert_eq!(
        find("app.js", "unused_variable", Some("unusedPlain")).unwrap().action,
        FindingAction::Remove
    );
    assert_eq!(
        find("app.js", "unused_variable", Some("unusedCall")).unwrap().action,
        FindingAction::Agent
    );
    assert_eq!(
        find("app.js", "let_never_reassigned", Some("neverChanged")).unwrap().action,
        FindingAction::Change
    );
    let let_span = find("app.js", "let_never_reassigned", Some("neverChanged"))
        .unwrap()
        .edit_span
        .as_ref()
        .unwrap();
    assert_eq!(&js_code[let_span.start..let_span.end], "let");
    assert_eq!(let_span.replacement, "const");

    // Skips & hard "used" rules
    assert!(!has("app.js", "unused_variable", Some("_ignored")));
    assert!(!has("app.js", "unused_variable", Some("keptProp")));
    assert!(!has("app.js", "unused_variable", Some("restProps")));
    assert!(!has("app.js", "unused_function", Some("hoistedFn")));
    assert!(!has("app.js", "unused_variable", Some("captured")));
    assert!(!has("view.jsx", "unused_import", Some("Menu")));
    assert!(!has("types.ts", "unused_type", Some("UsedType")));

    // Write-only & self-update are NOT counted as used
    assert!(!has("app.js", "let_never_reassigned", Some("reassigned")));
    assert!(!has("app.js", "unused_variable", Some("reassigned")));
    assert!(has("app.js", "unused_variable", Some("writeOnly")));
    assert!(has("app.js", "unused_variable", Some("mutated")));
    assert!(has("app.js", "unused_variable", Some("inc")));
    assert!(has("app.js", "unused_variable", Some("aug")));

    // Unused function/class/type/interface
    let fn_finding = find("app.js", "unused_function", Some("unusedFn")).unwrap();
    assert_eq!(fn_finding.action, FindingAction::Agent);
    assert_eq!(fn_finding.message, "The function `unusedFn` is never used. Remove it, or call it.");
    assert_eq!(find("app.js", "unused_class", Some("UnusedClass")).unwrap().action, FindingAction::Agent);
    assert_eq!(find("types.ts", "unused_type", Some("UnusedIface")).unwrap().action, FindingAction::Agent);
    assert_eq!(find("types.ts", "unused_type", Some("UnusedType")).unwrap().action, FindingAction::Agent);

    // Unreachable (hoisted function declaration inside block is NOT flagged)
    let unreachable_hits: Vec<_> = resp
        .findings
        .iter()
        .filter(|f| f.file == "app.js" && f.rule == "unreachable")
        .collect();
    assert_eq!(unreachable_hits.len(), 1);
    assert_eq!(unreachable_hits[0].action, FindingAction::Remove);

    // Trailing unused parameters (Show only; middle unused param NOT flagged)
    assert_eq!(
        find("app.js", "unused_parameter", Some("unusedTail")).unwrap().action,
        FindingAction::Show
    );
    assert!(!has("app.js", "unused_parameter", Some("_ignoredTail")));
    assert!(!has("app.js", "unused_parameter", Some("unusedFirst")));

    // Faults
    assert_eq!(find("app.js", "loose_equality", None).unwrap().action, FindingAction::Agent);
    assert_eq!(
        resp.findings.iter().filter(|f| f.file == "app.js" && f.rule == "loose_equality").count(),
        1,
        "comparisons with null must be skipped"
    );
    assert!(has("app.js", "assign_in_condition", None));
    assert_eq!(
        resp.findings
            .iter()
            .filter(|f| f.file == "app.js" && f.rule == "constant_condition")
            .count(),
        3
    );
    assert!(has("app.js", "duplicate_key", Some("k")));
    assert!(has("app.js", "duplicate_case", Some("1")));
    assert!(has("app.js", "empty_catch", None));
    assert!(has("app.js", "debugger", None));

    // Undeclared: JS fires (globals skipped); TS skips undeclared check completely.
    assert!(has("app.js", "undeclared", Some("missingGlobal")));
    assert!(!has("app.js", "undeclared", Some("console")));
    assert!(!has("app.js", "undeclared", Some("Math")));
    assert!(!has("types.ts", "undeclared", Some("externalTsGlobal")));

    // Whole-project exports: entry file skipped, test-only caller still reported as Show.
    assert!(!has("index.js", "unused_export", Some("publicEntry")));
    assert_eq!(
        find("app.js", "unused_export", Some("exportedUnused")).unwrap().action,
        FindingAction::Show
    );

    // Hindi Devanagari + emoji UTF-16 column, UTF-8 byte edit_span, and file_fingerprint.
    let utf16_f = find("app.js", "unused_variable", Some("utf16Var")).unwrap();
    let expected_fp = fingerprint_bytes(js_code.as_bytes());
    assert_eq!(utf16_f.file_fingerprint.as_deref(), Some(expected_fp.as_str()));
    assert!(!utf16_f.id.is_empty());
    let target_line = js_code.lines().nth(utf16_f.line - 1).unwrap();
    let name_byte_in_line = target_line.find("utf16Var").unwrap();
    let expected_col_utf16 = target_line[..name_byte_in_line]
        .chars()
        .map(char::len_utf16)
        .sum::<usize>()
        + 1;
    assert_eq!(utf16_f.col, Some(expected_col_utf16));
    assert_eq!(utf16_f.end_col, Some(expected_col_utf16 + "utf16Var".len()));
    let es = utf16_f.edit_span.as_ref().unwrap();
    assert_eq!(&js_code[es.start..es.end], "let utf16Var = 7;");
    assert_eq!(es.replacement, "");
    // CRLF check on helper.
    assert_eq!(byte_offset_to_line_col_utf16("a\r\nनमस्ते 😀 x", 27), (2, 11));

    // eval/with skip ALL unused findings.
    assert!(!has("dynamic_eval.js", "unused_variable", Some("mightBeUsed")));
    assert!(!has("dynamic_with.js", "unused_variable", Some("maybeInWith")));

    // Syntax error is reported.
    assert_eq!(resp.syntax_errors.len(), 1);
    assert_eq!(resp.syntax_errors[0].file, "broken.js");
    assert_eq!(resp.syntax_errors[0].action, FindingAction::Agent);
    assert!(resp.syntax_errors[0].message.starts_with("This file has a mistake near line "));

    // Python checks still work.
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
        remove_ids: vec![],
        auto_remove_changed: false,
        rust_target_dir: None,
    });

    assert!(!resp.external_formatter_detected);
    let js_after = &resp.formatted_files.iter().find(|f| f.path == "calc.js").unwrap().text;
    assert!(format::only_whitespace_changed(js_before, js_after));
    assert!(js_after.contains("function add(a, b)"));
    assert!(js_after.contains("  const msg = \"a+b,c\";"));
    assert!(js_after.contains("  const tpl = `x=1,y=2`;"));
    assert!(js_after.contains("  // comment a+b,c"));
    assert!(js_after.contains("  return a + b;"));
    assert!(!js_after.contains("\n\n\n"));
    assert!(js_after.ends_with('\n') && !js_after.ends_with("\n\n"));

    let py_after = &resp.formatted_files.iter().find(|f| f.path == "greet.py").unwrap().text;
    assert!(format::only_whitespace_changed(py_before, py_after));
    assert!(py_after.contains("    if name:\n        return name\n"));
    assert!(!py_after.contains("   \n"));
    assert!(!py_after.contains("\n\n\n"));
    assert!(py_after.ends_with('\n') && !py_after.ends_with("\n\n"));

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
        remove_ids: vec![],
        auto_remove_changed: false,
        rust_target_dir: None,
    });
    let js_partial = &partial.formatted_files[0].text;
    assert!(format::only_whitespace_changed(js_before, js_partial));
    assert!(js_partial.contains("const msg=\"a+b,c\";"));
    assert!(js_partial.contains("  return a + b;"));
    assert!(!format::only_whitespace_changed("const a = 1;", "const a = 2;"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn safe_removal_cascades_and_rejects_broken_or_undeclared_edits() {
    // 1. Multi-pass cascade: removing `const dead = path;` on changed line 2
    //    exposes `import path from "node:path";` on line 1, removed on pass 2.
    let cascade_src = "import path from \"node:path\";\nconst dead = path;\nlet kept = 1;\nconsole.log(kept);\n";
    let cascade_file = remove::FileBuffer {
        path: "cascade.js".into(),
        lang: Lang::Js,
        original_text: cascade_src.into(),
        changed_lines: Some(vec![LineRange { start: 2, end: 3 }]),
    };

    let edits = remove::apply_safe_removals(std::slice::from_ref(&cascade_file), Mode::Changed, true, &[]);
    assert_eq!(edits.len(), 1);
    let edit = &edits[0];
    assert_eq!(edit.file_fingerprint, fingerprint_bytes(cascade_src.as_bytes()));
    assert!(!edit.after_text.contains("const dead = path;"));
    assert!(!edit.after_text.contains("import path from \"node:path\";"));
    assert!(edit.after_text.contains("const kept = 1;"));
    assert!(edit.applied_ids.len() >= 3);

    // 2. Explicit `remove_ids` works in WholeProject mode.
    let tree = Lang::Js.parse(cascade_src).unwrap();
    let initial = crate::checks::check_file("cascade.js", Lang::Js, cascade_src, tree.root_node());
    let dead_id = initial
        .iter()
        .find(|f| f.name.as_deref() == Some("dead"))
        .unwrap()
        .id
        .clone();
    let by_id = remove::apply_safe_removals(
        std::slice::from_ref(&cascade_file),
        Mode::WholeProject,
        false,
        &[dead_id],
    );
    assert_eq!(by_id.len(), 1);
    assert!(!by_id[0].after_text.contains("const dead = path;"));
    assert!(!by_id[0].after_text.contains("import path from \"node:path\";"));
    assert!(by_id[0].after_text.contains("let kept = 1;"));

    // 3. Mandatory safety guard rejects syntax errors and newly undeclared names.
    let before_undeclared = BTreeSet::new();
    let guard_src = "const alpha = 1;\nconsole.log(alpha);\n";
    let guard_file = remove::FileBuffer {
        path: "guard.js".into(),
        lang: Lang::Js,
        original_text: guard_src.into(),
        changed_lines: None,
    };
    assert!(!remove::passes_safety_guard(
        &guard_file,
        "const alpha = ;\nconsole.log(alpha);\n",
        &before_undeclared
    ));
    assert!(!remove::passes_safety_guard(
        &guard_file,
        "console.log(alpha);\n",
        &before_undeclared
    ));
    assert!(remove::passes_safety_guard(
        &guard_file,
        "const beta = 2;\nconsole.log(beta);\n",
        &before_undeclared
    ));
}

#[test]
fn point1_written_vars_never_auto_removed_and_plain_scripts_show_only() {
    // (1a) + (1b): write-only vars in a module emit Agent with no edit_span AND safety guard
    // catches undeclared writes if the declaration were dropped.
    let samples = [
        (
            "count",
            "export function f() {\n  let count = 0;\n  count = count + 1;\n}\n",
            "export function f() {\n  count = count + 1;\n}\n",
        ),
        (
            "n",
            "export function f() {\n  let n = 0;\n  n++;\n}\n",
            "export function f() {\n  n++;\n}\n",
        ),
        (
            "total",
            "export function f(v) {\n  let total = 0;\n  total += v;\n}\n",
            "export function f(v) {\n  total += v;\n}\n",
        ),
        (
            "last",
            "export function f(url) {\n  let last;\n  last = fetch(url);\n}\n",
            "export function f(url) {\n  last = fetch(url);\n}\n",
        ),
    ];

    for (name, before, after_deleted) in samples {
        let tree = Lang::Js.parse(before).unwrap();
        let findings = crate::checks::check_file("m.js", Lang::Js, before, tree.root_node());
        let var_f = findings
            .iter()
            .find(|f| f.rule == "unused_variable" && f.name.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("missing unused_variable for {name}: {findings:?}"));
        assert_eq!(var_f.action, FindingAction::Agent, "{name} must NOT be Remove");
        assert!(var_f.edit_span.is_none(), "{name} must NOT carry edit_span");

        let buf = remove::FileBuffer {
            path: "m.js".into(),
            lang: Lang::Js,
            original_text: before.into(),
            changed_lines: None,
        };
        let auto = remove::apply_safe_removals(std::slice::from_ref(&buf), Mode::Changed, true, &[]);
        assert!(auto.is_empty(), "{name} must never be auto-removed: {auto:?}");
        assert!(
            !remove::passes_safety_guard(&buf, after_deleted, &BTreeSet::new()),
            "safety guard must reject removing {name} because of undeclared write"
        );
    }

    // (1c): plain script (no import/export) -> top-level unused var/fn/class emit Show only.
    let page_js = "const API_BASE = \"https://example.com\";\nfunction helper() {}\nclass Widget {}\n";
    let tree = Lang::Js.parse(page_js).unwrap();
    let findings = crate::checks::check_file("page.js", Lang::Js, page_js, tree.root_node());
    for (rule, name) in [
        ("unused_variable", "API_BASE"),
        ("unused_function", "helper"),
        ("unused_class", "Widget"),
    ] {
        let f = findings
            .iter()
            .find(|x| x.rule == rule && x.name.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("missing {rule} for {name}: {findings:?}"));
        assert_eq!(f.action, FindingAction::Show, "plain script {name} must be Show");
        assert!(f.edit_span.is_none(), "plain script {name} must have no edit_span");
    }
    let buf = remove::FileBuffer {
        path: "page.js".into(),
        lang: Lang::Js,
        original_text: page_js.into(),
        changed_lines: None,
    };
    assert!(remove::apply_safe_removals(&[buf], Mode::Changed, true, &[]).is_empty());
}

#[test]
fn point3_python_cross_file_refs_suppress_warnings_in_changed_and_whole_project() {
    let dir = temp_dir("py-cross");
    let lib1 = "def helper():\n    return 1\n\nclass Box:\n    count = 1\n";
    let main1 = "from lib1 import helper, Box\nprint(helper(), Box.count)\n";
    let solo = "def standalone_fn():\n    return 2\n\nclass Solo:\n    field = 3\n";
    fs::write(dir.join("lib1.py"), lib1).unwrap();
    fs::write(dir.join("main1.py"), main1).unwrap();
    fs::write(dir.join("solo.py"), solo).unwrap();

    for mode in [Mode::Changed, Mode::WholeProject] {
        let files = if mode == Mode::Changed {
            vec![
                FileRequest { path: "lib1.py".into(), changed_lines: None },
                FileRequest { path: "solo.py".into(), changed_lines: None },
            ]
        } else {
            vec![]
        };
        let resp = run(Request {
            folder: dir.to_string_lossy().into_owned(),
            files,
            mode,
            check: true,
            format: false,
            whole_file: false,
            remove_ids: vec![],
            auto_remove_changed: false,
            rust_target_dir: None,
        });
        assert!(
            !resp.findings.iter().any(|f| f.file == "lib1.py"
                && matches!(f.name.as_deref(), Some("helper" | "Box" | "count"))),
            "mode {mode:?} must not warn on cross-file Python symbols: {:?}",
            resp.findings
        );
        for (rule, name) in [
            ("unused_function", "standalone_fn"),
            ("unused_class", "Solo"),
            ("unused_variable", "field"),
        ] {
            let f = resp
                .findings
                .iter()
                .find(|x| x.file == "solo.py" && x.rule == rule && x.name.as_deref() == Some(name))
                .unwrap_or_else(|| panic!("missing {rule} for {name} in {mode:?}: {:?}", resp.findings));
            assert_eq!(f.action, FindingAction::Show, "solo Python {name} must be Show, never Agent");
        }
    }

    let _ = fs::remove_dir_all(&dir);
}
