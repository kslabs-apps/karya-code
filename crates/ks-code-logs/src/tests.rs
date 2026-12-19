use super::*;

/// Notes a wrong example, so that one run shows them all.
fn same(wrong: &mut Vec<String>, file: &str, name: &str, code: &str, wanted: &str) {
    let got = put(file, name, code);
    if got != wanted {
        wrong.push(format!("{file} {name}\n  wanted {wanted:?}\n  got    {got:?}"));
    }
}

/// `name` on the line with `<-`, which is taken out first. The log comes out as `LOG`.
fn put(file: &str, name: &str, code: &str) -> String {
    let line = code.lines().position(|l| l.contains("<-")).unwrap() + 1;
    let text = code.replace("<-", "");
    let language = Language::of(Path::new(file)).unwrap();
    assert_eq!(broken(&language, &text), 0, "the example itself: {text}");
    let Some(done) = with_log(&language, file, &text, line, name) else { return "none".into() };
    let log = logs_of(file, &done).into_iter().find(|l| l.own).expect("it is found again");
    assert!(log.text.contains(&format!("{file}:{} ", log.line)), "the line in the text is right: {log:?}");
    assert!(log.text.contains(&format!("{name}:")), "{log:?}");
    // Away again, the file is as it was.
    let tree = language.parse(&done).unwrap();
    let found = logs(tree.root_node(), &language, &done);
    let (from, to, new) = remove(&language, &done, &found[0]).unwrap();
    let gone = format!("{}{new}{}", &done[..from], &done[to..]);
    assert_eq!(gone.replace([';', ' '], ""), text.replace([';', ' '], ""), "removing it");
    done.replace(&log.text, "LOG")
}

#[test]
fn a_log_goes_on_the_right_line_in_javascript_and_typescript() {
    let mut wrong = Vec::new();
    for (name, code, wanted) in [
        ("a", "const a = 1;<-\nb();\n", "const a = 1;\nLOG\nb();\n"),
        ("a", "const a = 1 // why<-\nb()\n", "const a = 1 // why\nLOG\nb()\n"),
        ("a", "  const a = f(<-\n    1,\n  );\n  b();\n", "  const a = f(\n    1,\n  );\n  LOG\n  b();\n"),
        // Before what leaves the function.
        ("a", "function f(x) {\n  return g(a);<-\n}\n", "function f(x) {\n  LOG\n  return g(a);\n}\n"),
        ("e", "function f(x) {\n  throw e;<-\n}\n", "function f(x) {\n  LOG\n  throw e;\n}\n"),
        ("a", "const f = (b) => b + a;<-\n", "const f = (b) => b + a;\nLOG\n"),
        ("b", "const f = (b) => b + a;<-\n", "none"),
        // What a head makes is there at the start of the body.
        ("x", "function f(x) {<-\n  'use strict';\n  g();\n}\n", "function f(x) {\n  'use strict';\n  LOG\n  g();\n}\n"),
        ("x", "function f(x) {}<-\n", "function f(x) { LOG}\n"),
        ("b", "class A {\n  go({ a, b: [b] }) {<-\n    g();\n  }\n}\n", "class A {\n  go({ a, b: [b] }) {\n    LOG\n    g();\n  }\n}\n"),
        ("x", "for (const x of xs) {<-\n  g();\n}\n", "for (const x of xs) {\n  LOG\n  g();\n}\n"),
        ("xs", "for (const x of xs) {<-\n  g();\n}\n", "LOG\nfor (const x of xs) {\n  g();\n}\n"),
        ("i", "for (let i = 0; i < 3; i++) {<-\n  g();\n}\n", "for (let i = 0; i < 3; i++) {\n  LOG\n  g();\n}\n"),
        ("x", "for (const x of xs) n += x;<-\n", "none"),
        ("n", "for (const x of xs) n += x;<-\n", "for (const x of xs) n += x;\nLOG\n"),
        ("e", "try { g(); } catch (e) {<-\n  h();\n}\n", "try { g(); } catch (e) {\n  LOG\n  h();\n}\n"),
        // Conditions: before, unless it gets its value there.
        ("a", "if (a) {<-\n  g();\n}\n", "LOG\nif (a) {\n  g();\n}\n"),
        ("b", "if (a) {\n  g();\n} else if (b) {<-\n  h();\n}\n", "LOG\nif (a) {\n  g();\n} else if (b) {\n  h();\n}\n"),
        ("m", "while ((m = r.exec(s))) {<-\n  g();\n}\n", "while ((m = r.exec(s))) {\n  LOG\n  g();\n}\n"),
        ("a", "if (c) a = 1;<-\nelse b = 2;\n", "if (c) a = 1;\nelse b = 2;\nLOG\n"),
        ("a", "switch (a) {<-\n  case 1:\n    g();\n}\n", "LOG\nswitch (a) {\n  case 1:\n    g();\n}\n"),
        ("k", "switch (a) {\n  case k:<-\n    g();\n}\n", "LOG\nswitch (a) {\n  case k:\n    g();\n}\n"),
        ("b", "switch (a) {\n  case 1:\n    b = 2;<-\n    break;\n}\n", "switch (a) {\n  case 1:\n    b = 2;\n    LOG\n    break;\n}\n"),
        // In one line with others.
        ("x", "const f = (x) => { return x };<-\n", "const f = (x) => { LOG return x };\n"),
        ("a", "a = 1; b = 2;<-\n", "a = 1; LOG b = 2;\n"),
        ("u.name.first", "save(u.name.first);<-\n", "save(u.name.first);\nLOG\n"),
        ("f().x", "g(f().x);<-\n", "none"),
        ("export_", "export const export_ = 1;<-\n", "export const export_ = 1;\nLOG\n"),
        ("a", "const a = 1;<-", "const a = 1;\nLOG"),
        ("a", "const a = 1;<-\r\nb();\r\n", "const a = 1;\r\nLOG\r\nb();\r\n"),
        ("p", "new Promise((ok) => {\n  g(() => ok(p));<-\n});\n", "new Promise((ok) => {\n  g(() => ok(p));\n  LOG\n});\n"),
        ("नाम", "const नाम = 1;<-\n", "const नाम = 1;\nLOG\n"),
        ("missing", "const a = 1;<-\n", "none"),
    ] {
        same(&mut wrong, "a.js", name, code, wanted);
    }
    for (name, code, wanted) in [
        ("a", "function f(a: string): void {<-\n  g();\n}\n", "function f(a: string): void {\n  LOG\n  g();\n}\n"),
        ("a", "let h: (a: string) => void;<-\n", "none"),
        ("x", "class A {\n  x = 1;<-\n}\n", "none"),
        ("o", "const o = q as T;<-\n", "const o = q as T;\nLOG\n"),
    ] {
        same(&mut wrong, "a.ts", name, code, wanted);
    }
    assert_eq!(put("a.tsx", "u.n", "function A({ u }) {\n  return (\n    <p>{u.n}</p>;<-\n  );\n}\n".replace("</p>;", "</p>").as_str()), "function A({ u }) {\n  LOG\n  return (\n    <p>{u.n}</p>\n  );\n}\n");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_log_goes_on_the_right_line_in_python_and_php() {
    let mut wrong = Vec::new();
    for (name, code, wanted) in [
        ("a", "a = 1  # why<-\nb()\n", "a = 1  # why\nLOG\nb()\n"),
        ("x", "def f(x):<-\n    \"\"\"Says what it does.\"\"\"\n    return x\n", "def f(x):\n    \"\"\"Says what it does.\"\"\"\n    LOG\n    return x\n"),
        ("x", "def f(x):<-\n    return x\n", "def f(x):\n    LOG\n    return x\n"),
        ("x", "def f(x):\n    return x<-\n", "def f(x):\n    LOG\n    return x\n"),
        ("x", "for x in xs:<-\n    g()\n", "for x in xs:\n    LOG\n    g()\n"),
        ("x", "ys = [x for x in xs]<-\n", "none"),
        ("xs", "ys = [x for x in xs]<-\n", "ys = [x for x in xs]\nLOG\n"),
        ("x", "f = lambda x: x + 1<-\n", "none"),
        ("f", "with open(p) as f:<-\n    g()\n", "with open(p) as f:\n    LOG\n    g()\n"),
        ("p", "with open(p) as f:<-\n    g()\n", "LOG\nwith open(p) as f:\n    g()\n"),
        ("e", "try:\n    g()\nexcept E as e:<-\n    h()\n", "try:\n    g()\nexcept E as e:\n    LOG\n    h()\n"),
        ("a", "if a:<-\n    g()\n", "LOG\nif a:\n    g()\n"),
        ("b", "if a:\n    g()\nelif b:<-\n    h()\n", "LOG\nif a:\n    g()\nelif b:\n    h()\n"),
        ("n", "if (n := f()):<-\n    g()\n", "if (n := f()):\n    LOG\n    g()\n"),
        ("a", "if c: a = 1<-\n", "if c: a = 1; LOG\n"),
        ("self.x", "class A:\n    def f(self):\n        self.x = 1<-\n", "class A:\n    def f(self):\n        self.x = 1\n        LOG\n"),
    ] {
        same(&mut wrong, "a.py", name, code, wanted);
    }
    for (name, code, wanted) in [
        ("$a", "<?php\n$a = 1;<-\ng();\n", "<?php\n$a = 1;\nLOG\ng();\n"),
        ("$x", "<?php\nfunction f($x) {<-\n    return $x;\n}\n", "<?php\nfunction f($x) {\n    LOG\n    return $x;\n}\n"),
        ("$v", "<?php\nforeach ($xs as $k => $v) {<-\n    g();\n}\n", "<?php\nforeach ($xs as $k => $v) {\n    LOG\n    g();\n}\n"),
        ("$this->x", "<?php\nclass A {\n    function f() {\n        return $this->x;<-\n    }\n}\n", "<?php\nclass A {\n    function f() {\n        LOG\n        return $this->x;\n    }\n}\n"),
        ("$e", "<?php\ntry { g(); } catch (E $e) {<-\n    h();\n}\n", "<?php\ntry { g(); } catch (E $e) {\n    LOG\n    h();\n}\n"),
        ("$a", "<?php\nif ($a) {<-\n    g();\n}\n", "<?php\nLOG\nif ($a) {\n    g();\n}\n"),
    ] {
        same(&mut wrong, "a.php", name, code, wanted);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

struct Project(PathBuf);

impl Project {
    fn new(name: &str, files: &[(&str, &str)]) -> Project {
        let place = Project(std::env::temp_dir().join(format!("ks-code-logs-{name}-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&place.0);
        std::fs::create_dir_all(place.folder().join("src")).unwrap();
        for (file, text) in files {
            std::fs::write(place.folder().join(file), text).unwrap();
        }
        place
    }

    fn folder(&self) -> PathBuf {
        self.0.join("project")
    }

    fn go(&self, request: Request) -> Answer {
        run(&self.folder(), &self.0.join("data"), request).unwrap()
    }

    fn read(&self, file: &str) -> String {
        std::fs::read_to_string(self.folder().join(file)).unwrap()
    }

    fn git(&self, words: &[&str]) {
        assert!(std::process::Command::new("git").args(words).current_dir(self.folder()).status().unwrap().success());
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const JS: &str = "function total(x) {\n  console.log('x', x);\n  if (x) console.log('yes');\n  try { g(); } catch (e) {\n    console.error('failed', e);\n  }\n  console.log(next());\n  return x;\n}\n";
const PY: &str = "def f(x):\n    print(\n        x,\n    )\n    return x\n\ndef g():\n    print('only')\n";

#[test]
fn logs_are_switched_off_and_on_and_removed_and_every_step_can_be_taken_back() {
    let p = Project::new("change", &[("src/a.js", JS), ("b.py", PY), ("no.txt", "console.log(1)")]);
    for line in [1, 8] {
        assert_eq!(p.go(Request::Add { file: "src/a.js".into(), line: if line == 8 { 9 } else { 1 }, name: "x".into() }).changed, 1);
    }
    let with = p.read("src/a.js");
    assert!(with.contains("[karya 1] a.js:2 total() x:") && with.contains("[karya 2] a.js:9 total() x:"), "{with}");
    let all = p.go(Request::List).logs;
    assert_eq!((all.iter().filter(|l| l.own).count(), all.len()), (2, 7), "{all:?}");
    assert!(!all.iter().any(|l| l.text.contains("console.error")));

    // Only its own, unless the person says all.
    assert_eq!(p.go(Request::Comment { targets: vec![], plain: false }).changed, 2);
    assert_eq!(p.read("b.py"), PY);
    assert_eq!(p.go(Request::List).logs.iter().filter(|l| l.off && l.own).count(), 2);
    assert_eq!(p.go(Request::Uncomment { targets: vec![] }).changed, 2);
    assert_eq!(p.read("src/a.js"), with);

    // With all: what the code needs, or what does more than write, stays.
    let done = p.go(Request::Comment { targets: vec![], plain: true });
    assert_eq!((done.changed, done.left.len()), (4, 3), "{done:?}");
    assert!(p.read("b.py").starts_with("def f(x):\n    #~ print(\n    #~         x,\n    #~     )\n    return x"), "{}", p.read("b.py"));
    assert_eq!(p.go(Request::Uncomment { targets: vec![] }).changed, 4);
    assert_eq!((p.read("src/a.js"), p.read("b.py")), (with.clone(), PY.into()));

    let done = p.go(Request::Remove { targets: vec![Target { file: "src/a.js".into(), line: 2 }], plain: false });
    assert_eq!(done.changed, 1);
    assert!(!p.read("src/a.js").contains("[karya 1]") && p.read("src/a.js").contains("[karya 2]"));
    assert_eq!(p.go(Request::Undo).changed, 1);
    assert_eq!(p.read("src/a.js"), with);
    assert_eq!(p.go(Request::Undo).problem.as_deref(), Some("nothing"), "one step back, not two");

    let done = p.go(Request::Remove { targets: vec![], plain: true });
    assert_eq!(done.left.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["console.log(next());"]);
    assert_eq!(p.read("src/a.js"), "function total(x) {\n  if (x) ;\n  try { g(); } catch (e) {\n    console.error('failed', e);\n  }\n  console.log(next());\n  return x;\n}\n");
    assert_eq!(p.read("b.py"), "def f(x):\n    return x\n\ndef g():\n    pass\n");
    // What the person wrote since is never lost.
    std::fs::write(p.folder().join("b.py"), "new = 1\n").unwrap();
    assert_eq!(p.go(Request::Undo).problem.as_deref(), Some("changed_since"));
    assert_eq!(p.read("b.py"), "new = 1\n");
}

#[test]
fn logs_get_their_numbers_and_lines_anew() {
    let p = Project::new("numbers", &[("a.py", "a = 1\nb = 2\n")]);
    p.go(Request::Add { file: "a.py".into(), line: 2, name: "b".into() });
    p.go(Request::Add { file: "a.py".into(), line: 1, name: "a".into() });
    assert!(p.read("a.py").contains("[karya 2] a.py:2 a:"));
    assert!(p.go(Request::Renumber).changed > 0);
    assert_eq!(p.read("a.py"), "a = 1\nprint(\"[karya 1] a.py:2 a:\", a)\nb = 2\nprint(\"[karya 2] a.py:4 b:\", b)\n");
    assert_eq!(p.go(Request::Renumber).problem.as_deref(), Some("nothing"));
}

#[test]
fn the_check_looks_at_what_is_staged_and_ignored_files_are_left_alone() {
    let p = Project::new("staged", &[("a.js", "const a = 1;\n"), ("src/out.js", "console.log('[karya 1] out.js:1 x:', x);\n"), (".gitignore", "src/out.js\n")]);
    assert_eq!(p.go(Request::Check).problem.as_deref(), Some("no_git"));
    p.git(&["init", "-q"]);
    p.go(Request::Add { file: "a.js".into(), line: 1, name: "a".into() });
    assert!(p.go(Request::Check).logs.is_empty(), "nothing is staged");
    p.git(&["add", "."]);
    p.go(Request::Undo);
    let found = p.go(Request::Check).logs;
    assert!(found.len() == 1 && found[0].file == "a.js", "also when the file is clean again: {found:?}");
    assert!(p.go(Request::List).logs.is_empty());
}

#[test]
fn nothing_outside_the_project_is_touched() {
    let p = Project::new("outside", &[("a.js", "const a = 1;\n")]);
    std::fs::write(p.0.join("other.js"), "const a = 1;\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(p.0.join("other.js"), p.folder().join("link.js")).unwrap();
    for file in ["../other.js", "link.js", p.0.join("other.js").to_str().unwrap()] {
        assert_eq!(p.go(Request::Add { file: file.into(), line: 1, name: "a".into() }).problem.as_deref(), Some("outside"), "{file}");
    }
    assert_eq!(std::fs::read_to_string(p.0.join("other.js")).unwrap(), "const a = 1;\n");
}
