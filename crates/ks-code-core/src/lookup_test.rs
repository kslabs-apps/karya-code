use super::*;
use crate::ledger::{Mode, ModelRef, TurnOutcome};
use serde_json::json;

fn tool(l: &mut Ledger, t: &ThreadId, name: &str, input: Value) -> Said {
    of_chats(l, t, &Use { id: "u".into(), name: name.into(), input }).unwrap().unwrap()
}

fn say(l: &mut Ledger, t: &ThreadId, question: &str, answer: &str) {
    let model = ModelRef::new("a", "m");
    let turn = l.begin_turn(t, question, &model, Mode::Quick).unwrap();
    l.end_turn(t, &turn, &model, answer, TurnOutcome::Done, "").unwrap();
}

/// Everything a model in `t` can get to see, however it asks.
fn seen(l: &mut Ledger, t: &ThreadId, others: &[&ThreadId]) -> String {
    let mut all = vec![tool(l, t, "read_notes", json!({})).1];
    for words in ["planted", "title", "गुप्त", "a"] {
        all.push(tool(l, t, "search_chats", json!({ "words": words })).1);
    }
    for other in others {
        all.push(tool(l, t, "read_chat", json!({ "id": other.as_str() })).1);
    }
    all.join("\n")
}

#[test]
fn chats_and_notes_of_the_project_are_found_and_read() {
    let mut l = Ledger::in_memory().unwrap();
    let (p, q) = (l.add_project("p", None).unwrap(), l.add_project("q", None).unwrap());
    let (one, two, foreign) = (l.start_thread(&p, None).unwrap(), l.start_thread(&p, None).unwrap(), l.start_thread(&q, None).unwrap());
    say(&mut l, &one, "title one", "The planted port is 4711.");
    say(&mut l, &foreign, "title foreign", "planted elsewhere");
    assert_eq!(tool(&mut l, &one, "add_note", json!({ "text": "We use port 4711." })), (true, "Noted.".into()));
    let all = seen(&mut l, &two, &[&one, &foreign]);
    assert!(all.contains("- We use port 4711.") && all.contains("Person: title one") && all.contains("Model: The planted port is 4711."), "{all}");
    assert!(!all.contains("elsewhere") && !all.contains("foreign") && all.contains("There is no such chat."), "{all}");
    assert!(!tool(&mut l, &one, "add_note", json!({ "text": "x".repeat(LONGEST_NOTE + 1) })).0);
    // A long chat comes in parts, the end first.
    for n in 0..6 {
        say(&mut l, &one, &format!("q{n}"), &"long ".repeat(1500));
    }
    let (_, end) = tool(&mut l, &two, "read_chat", json!({ "id": one.as_str() }));
    assert!(end.starts_with("[There are earlier messages.]") && end.contains("q5") && !end.contains("q0"));
    let first: i64 = end[end.find("\n\n[").unwrap() + 3..].split(']').next().unwrap().parse().unwrap();
    let (_, before) = tool(&mut l, &two, "read_chat", json!({ "id": one.as_str(), "before": first }));
    assert!(!before.contains("q5") && before.contains(&format!("q{}", 5 - end.matches("Person: q").count())), "{}", &before[..200]);
}

#[test]
fn nothing_of_a_private_chat_reaches_another_chat() {
    let mut l = Ledger::in_memory().unwrap();
    let p = l.add_project("p", None).unwrap();
    let (secret, other) = (l.start_thread(&p, None).unwrap(), l.start_thread(&p, None).unwrap());
    say(&mut l, &secret, "title planted गुप्त", "planted answer");
    tool(&mut l, &secret, "add_note", json!({ "text": "planted note" }));
    let at = l.entries(&secret).unwrap()[0].seq;
    let branch = l.branch(&secret, at).unwrap();
    assert!(seen(&mut l, &other, &[&secret, &branch]).contains("planted"), "the search itself works");
    l.set_private(&secret, true).unwrap();
    let all = seen(&mut l, &other, &[&secret, &branch]);
    assert!(!all.contains("planted") && !all.contains("गुप्त") && !all.contains(secret.as_str()), "also when it became private later: {all}");
    // Not after a question in another thread that names it either, and what it has itself stays.
    say(&mut l, &other, "b", "c");
    assert!(!seen(&mut l, &other, &[&secret, &branch]).contains("planted"));
    assert!(tool(&mut l, &secret, "read_notes", json!({})).1.contains("planted note"));
    // A branch of a private chat is private from its start.
    let later = l.branch(&secret, at).unwrap();
    assert!(l.thread(&later).unwrap().unwrap().private);
    l.set_private(&secret, false).unwrap();
    assert!(seen(&mut l, &other, &[&secret]).contains("planted note"));
}

// issue: CD-005
#[test]
fn code_is_read_in_parts_and_never_what_git_ignores_or_a_key() {
    let here = std::env::temp_dir().join(format!("ks-code-lines-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&here);
    std::fs::create_dir_all(here.join("src")).unwrap();
    let long: String = (1..=3000).map(|n| format!("line {n} मदद\n")).collect();
    for (file, text) in [("src/tea.py", "STEEP = 4\nprint(STEEP)\n"), ("long.txt", &long), ("empty.txt", ""), (".gitignore", "ignored.txt\n"), ("ignored.txt", "planted"), (".env", "planted"), ("src/my.KEY", "planted"), ("wide.txt", &"w".repeat(LONGEST * 2))] {
        std::fs::write(here.join(file), text).unwrap();
    }
    let read = |path: &str, from: u64| of_files(&here, "read_lines", &json!({ "path": path, "from": from }));
    let hidden = [".env", "src/my.KEY", "src/../.env"];
    for in_git in [false, true] {
        if in_git {
            git(&here, &["init", "-q"]).unwrap();
            git(&here, &["add", "-f", ".env", "src/my.KEY"]).unwrap();
            assert!(!read("ignored.txt", 1).0 && !read(".git/config", 1).0);
        }
        assert_eq!(of_files(&here, "read_lines", &json!({ "path": "src/tea.py" })), (true, "src/tea.py, lines 1 to 2 of 2\n\nSTEEP = 4\nprint(STEEP)\n".into()));
        assert_eq!(read("src/tea.py", 2).1, "src/tea.py, lines 2 to 2 of 2\n\nprint(STEEP)\n");
        assert_eq!(read("src/tea.py", 3), (false, "src/tea.py has 2 lines.".into()));
        assert!(!read("empty.txt", 1).0 && !read("src", 1).0 && !read("none.txt", 1).0);
        assert!(read("wide.txt", 1).1.len() <= LONGEST);
        for path in hidden {
            let (good, said) = read(path, 1);
            assert!(!good && !said.contains("planted"), "{path}: {said}");
        }
        // Every line of a long file comes once, in order.
        let (mut from, mut whole) = (1, String::new());
        loop {
            let (good, said) = read("long.txt", from);
            assert!(good && said.len() <= LONGEST, "{said}");
            let body = said.split_once("\n\n").unwrap().1;
            let Some((part, rest)) = body.split_once("[It goes on: from ") else {
                whole.push_str(body);
                break;
            };
            whole.push_str(part);
            from = rest.trim_end_matches(".]").parse().unwrap();
        }
        assert_eq!(whole, long);
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(here.join(".env"), here.join("link.txt")).unwrap();
        assert!(!read("link.txt", 1).0, "a link does not lead to it");
    }
    std::fs::remove_dir_all(here).unwrap();
}

#[test]
fn documents_come_in_small_pieces_and_nothing_from_outside() {
    let folder = std::env::temp_dir().join(format!("ks-code-lookup-{}", std::process::id()));
    std::fs::create_dir_all(folder.join("in/src/deep")).unwrap();
    std::fs::write(folder.join("secret.md"), "# planted\n").unwrap();
    let here = folder.join("in");
    std::fs::write(here.join("README.md"), "# App\ntext\n```\n# no heading\n```\n## Keys\none\n### More\ntwo\n## मदद ##\nthree\n").unwrap();
    for file in ["src/a.rs", "src/deep/b.rs"] {
        std::fs::write(here.join(file), "x").unwrap();
    }
    let ask = |name: &str, input: Value| of_files(&here, name, &input);
    assert_eq!(ask("read_index", json!({})).1, "README.md, 11 lines\n\n# App (5 lines)\n## Keys (2 lines)\n### More (2 lines)\n## मदद (2 lines)");
    assert_eq!(ask("read_section", json!({ "path": "README.md", "heading": "## keys" })), (true, "## Keys\none\n### More\ntwo".into()));
    assert_eq!(ask("read_section", json!({ "path": "README.md", "heading": "मदद" })).1, "## मदद ##\nthree");
    assert!(!ask("read_section", json!({ "path": "README.md", "heading": "no heading" })).0);
    assert_eq!(ask("repo_map", json!({})).1, "src/ 2 files\nREADME.md");
    assert_eq!(ask("repo_map", json!({ "folder": "src" })).1, "deep/ 1 files: b.rs\na.rs");
    #[cfg(unix)]
    std::os::unix::fs::symlink(folder.join("secret.md"), here.join("link.md")).unwrap();
    for bad in ["../secret.md", "link.md", "/etc/hosts", folder.join("secret.md").to_str().unwrap()] {
        let (good, said) = ask("read_index", json!({ "path": bad }));
        assert!(!good && !said.contains("planted"), "{bad}: {said}");
    }
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn code_is_searched_within_bounds_and_never_in_secrets_links_or_ignored_files() {
    let here = std::env::temp_dir().join(format!("ks-code-search-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&here);
    std::fs::create_dir_all(here.join("src")).unwrap();
    std::fs::create_dir_all(here.join("out")).unwrap();
    let outside = std::env::temp_dir().join(format!("ks-code-search-out-{}.txt", std::process::id()));
    std::fs::write(&outside, "needle outside").unwrap();
    let many: String = (0..300).map(|n| format!("needle {n}\n")).collect();
    for (file, text) in [("src/a.rs", "let Needle = 1;\nlet needles = 2;\n"), ("b.txt", "no\nthe needle here\n"), ("many.txt", &many), (".gitignore", "out/\n"), ("out/x.txt", "needle planted"), (".env", "needle planted"), ("src/my.pem", "needle planted"), ("bin.dat", "needle\0planted")] {
        std::fs::write(here.join(file), text).unwrap();
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, here.join("link.txt")).unwrap();
    let ask = |input: Value| of_files(&here, "search_code", &input);
    git(&here, &["init", "-q"]).unwrap();
    git(&here, &["add", "-f", ".env", "src/my.pem"]).unwrap();
    let (good, said) = ask(json!({ "text": "NEEDLE", "folder": "src" }));
    assert!(good && said.starts_with("src/a.rs:1: let Needle = 1;\nsrc/a.rs:2: let needles = 2;\n"), "{said}");
    assert!(!said.contains("planted") && !said.contains("outside"), "{said}");
    let (_, whole) = ask(json!({ "text": "needle", "word": true, "folder": "src" }));
    assert!(whole.starts_with("src/a.rs:1:") && !whole.contains("a.rs:2"), "{whole}");
    let (_, all) = ask(json!({ "text": "needle" }));
    assert!(all.contains("b.txt:2: the needle here") && all.contains("many.txt:1: needle 0") && !all.contains("planted") && !all.contains("outside"), "{all}");
    assert!(all.len() <= LONGEST && all.contains("[Cut: it found as many matches as it shows;"), "{}", &all[all.len() - 100..]);
    let (good, none) = ask(json!({ "text": "absent" }));
    assert!(good && none.starts_with("Nothing found in 5 of "), "{none}");
    assert!(!ask(json!({ "text": "" })).0 && !ask(json!({ "text": "x", "folder": "../" })).0 && !ask(json!({ "text": "x", "folder": "/etc" })).0);
    // A line is cut, and the other bounds say what stopped it.
    std::fs::write(here.join("wide.txt"), format!("needle {}\n", "w".repeat(1000))).unwrap();
    let wide = search(&here, "needle", false, "", &Limits { matches: 1000, ..Limits::USUAL }).unwrap();
    assert!(wide.lines().all(|l| l.len() < 300), "{wide}");
    let few = search(&here, "needle", false, "", &Limits { files: 1, ..Limits::USUAL }).unwrap();
    assert!(few.contains("[Cut: it looked at as many files as it may;"), "{few}");
    let small = search(&here, "needle", false, "", &Limits { bytes: 10, ..Limits::USUAL }).unwrap();
    assert!(small.contains("it read as much as it may"), "{small}");
    let slow = search(&here, "needle", false, "", &Limits { time: Duration::ZERO, ..Limits::USUAL }).unwrap();
    assert!(slow.contains("it took as long as it may") || slow.contains("it looked"), "{slow}");
    std::fs::remove_dir_all(here).unwrap();
    std::fs::remove_file(outside).unwrap();
}

// issue: CD-018
#[test]
fn a_file_with_keys_is_not_read_by_its_headings_either() {
    let here = std::env::temp_dir().join(format!("ks-code-lookup-headings-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&here);
    std::fs::create_dir_all(here.join("docs")).unwrap();
    for with_git in [false, true] {
        if with_git {
            git(&here, &["init", "-q"]).unwrap();
        }
        // In such a file a remark looks like a heading.
        for (file, text) in [(".env", "# Keys\nTOKEN=planted\n"), (".gitignore", "own.md\n"), ("own.md", "# Keys\nplanted\n"), ("docs/index.md", "# Keys\nopen\n")] {
            std::fs::write(here.join(file), text).unwrap();
        }
        for file in [".env", "docs/../.env"].into_iter().chain(with_git.then_some("own.md")) {
            assert!(index(&here, file).is_err() && section(&here, file, "Keys").is_err(), "{file}");
        }
        assert!(index(&here, "").unwrap().contains("open") && section(&here, "docs/index.md", "Keys").unwrap().contains("open"));
    }
    let _ = std::fs::remove_dir_all(here);
}
