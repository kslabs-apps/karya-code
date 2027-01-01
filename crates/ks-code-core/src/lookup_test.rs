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

/// The search of Karya Code 1.8.0, word for word, to compare with.
fn search_until_1_8_0(folder: &Path, text: &str, whole: bool, within: &str, limit: &Limits) -> io::Result<String> {
    if text.is_empty() {
        return Err(io::Error::other("Say what to look for."));
    }
    let (start, root) = (Instant::now(), folder.canonicalize()?);
    let prefix = match within.trim_matches('/') {
        "" | "." => String::new(),
        part => format!("{}/", inside(folder, part)?.strip_prefix(&root).map_err(|_| io::Error::other("This is not in the project."))?.to_string_lossy().replace('\\', "/")),
    };
    let mut all: Vec<String> = files(&root).into_iter().filter(|f| f.starts_with(&prefix)).collect();
    all.sort_unstable();
    let (wanted, mut out, mut found, mut looked, mut read) = (text.to_lowercase(), String::new(), 0, 0, 0);
    let mut stopped = None;
    for file in &all {
        let path = root.join(file);
        let name = file.rsplit('/').next().unwrap_or(file);
        let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
        if !meta.is_file() || meta.len() > LARGEST_FILE || file.split('/').any(may_be_secret) || name.is_empty() {
            continue;
        }
        stopped = if looked >= limit.files {
            Some("it looked at as many files as it may")
        } else if read + meta.len() > limit.bytes {
            Some("it read as much as it may")
        } else if start.elapsed() > limit.time {
            Some("it took as long as it may")
        } else {
            None
        };
        if stopped.is_some() {
            break;
        }
        looked += 1;
        read += meta.len();
        let Ok(content) = std::fs::read(&path).map_err(drop).and_then(|b| if b.contains(&0) { Err(()) } else { String::from_utf8(b).map_err(drop) }) else { continue };
        for (n, line) in content.lines().enumerate() {
            if !has(&line.to_lowercase(), &wanted, whole) {
                continue;
            }
            let shown = line.trim();
            let shown = &shown[..shown.floor_char_boundary(limit.line)];
            out.push_str(&format!("{file}:{}: {shown}\n", n + 1));
            found += 1;
            if found >= limit.matches || out.len() > LONGEST - 400 {
                stopped = Some("it found as many matches as it shows");
                break;
            }
        }
        if stopped.is_some() {
            break;
        }
    }
    let (searched, cut) = (format!("{looked} of {} files", all.len()), stopped.map(|why| format!("[Cut: {why}; narrow it with folder or other words.]")));
    Ok(match (found, cut) {
        (0, None) => format!("Nothing found in {searched}."),
        (0, Some(cut)) => format!("Nothing found in {searched}.\n{cut}"),
        (_, None) => format!("{out}[{found} matches in {searched}.]"),
        (_, Some(cut)) => format!("{out}{cut}"),
    })
}

/// The same answer to the letter, whatever stops it. Only the time is left out: by the clock no two runs are the same.
#[test]
fn the_search_by_blocks_says_exactly_what_the_one_by_lines_said() {
    let here = std::env::temp_dir().join(format!("ks-code-search-same-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&here);
    let mut state = 0x4B61_7279_6131_3930u64;
    let mut roll = |sides: usize| {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        (state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % sides
    };
    let words = ["needle", "Needle", "NEEDLES", "a_needle", "\u{212A}elvin", "kelvin", "\u{130}stanbul", "i\u{307}stanbul", "ΟΔΟΣ", "οδος", "ςς", "फ़ाइल", "ß", "x", " ", "\t", "\r", "\r\n", "\n", "\n", "\n"];
    for n in 0..200 {
        let folder = here.join(["", "src", "src/deep", "Zed"][roll(4)]);
        std::fs::create_dir_all(&folder).unwrap();
        let mut text: Vec<u8> = (0..roll(120)).flat_map(|_| words[if roll(3) == 0 { roll(words.len()) } else { 13 + roll(8) }].bytes()).collect();
        match roll(25) {
            0 => text.push(0),
            1 => text.push(0xFF),
            2 => text.extend("needle ".repeat(400).bytes()),
            _ => {}
        }
        std::fs::write(folder.join(format!("{}{n}.{}", ["a", "B", "z"][roll(3)], ["rs", "txt", "pem", "md"][roll(4)])), text).unwrap();
    }
    let forever = Limits { time: Duration::from_secs(3600), ..Limits::USUAL };
    let all = Limits { matches: usize::MAX, ..forever };
    let (mut cut, mut whole_answers) = (0, 0);
    for text in ["needle", "NEEDLE", "kelvin", "k", "istanbul", "\u{130}", "i", "οδος", "ΟΔΟΣ", "ς", "σ", "फ़ाइल", "ss", "x x", "e\nn", "\r", "absent"] {
        for whole in [false, true] {
            for within in ["", "src", "src/deep/"] {
                for limit in [&forever, &all, &Limits { files: 7, ..forever }, &Limits { files: 300, ..forever }, &Limits { files: 0, ..forever }, &Limits { bytes: 9000, ..forever }, &Limits { bytes: 0, ..forever }, &Limits { matches: 1, ..forever }, &Limits { matches: 0, ..forever }, &Limits { matches: 13, line: 9, ..forever }] {
                    let (old, new) = (search_until_1_8_0(&here, text, whole, within, limit).unwrap(), search(&here, text, whole, within, limit).unwrap());
                    assert_eq!(new, old, "{text:?} whole {whole} in {within:?}");
                    cut += usize::from(old.contains("[Cut:"));
                    whole_answers += usize::from(old.contains(" matches in "));
                }
            }
        }
    }
    assert!(cut > 50 && whole_answers > 50, "{cut} {whole_answers}");
    std::fs::remove_dir_all(here).unwrap();
}

#[test]
fn multi_folder_lookup_scopes_reads_searches_and_refuses_escapes() {
    let base = std::env::temp_dir().join(format!("ks-code-multi-lookup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let app = base.join("app");
    let lib = base.join("lib");
    let outside = base.join("outside");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::create_dir_all(lib.join("src")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();

    std::fs::write(app.join("README.md"), "# App\n\nUses shared token.\n").unwrap();
    std::fs::write(app.join("src/main.rs"), "pub fn entry() { let x = \"NEEDLE_MULTI\"; }\n").unwrap();
    std::fs::write(app.join(".env"), "SECRET_APP=nope\n").unwrap();
    std::fs::write(lib.join("src/util.rs"), "pub fn helper() { let y = \"NEEDLE_MULTI\"; }\n").unwrap();
    std::fs::write(outside.join("secret.txt"), "OUTSIDE_SECRET").unwrap();

    let mut ws = crate::workspaces::WorkspaceRoots::single(&app);
    ws.add_root(&lib, Some("lib"), false).unwrap();

    // Multi-root index & repo_map list both roots cleanly.
    let (ok_idx, idx_out) = of_workspaces(&ws, "read_index", &json!({}));
    assert!(ok_idx, "{idx_out}");
    assert!(idx_out.contains("app/ (can edit): README.md"), "{idx_out}");
    assert!(idx_out.contains("lib/ (Only read): no index"), "{idx_out}");

    let (ok_map, map_out) = of_workspaces(&ws, "repo_map", &json!({}));
    assert!(ok_map, "{map_out}");
    assert!(map_out.contains("app/ "), "{map_out}");
    assert!(map_out.contains("lib/ ") && map_out.contains("(Only read)"), "{map_out}");

    // Cross-root search prefixes hits with root labels.
    let (ok_all, all_hits) = of_workspaces(&ws, "search_code", &json!({ "text": "NEEDLE_MULTI" }));
    assert!(ok_all, "{all_hits}");
    assert!(all_hits.contains("app/src/main.rs:1:"), "{all_hits}");
    assert!(all_hits.contains("lib/src/util.rs:1:"), "{all_hits}");

    // Scoped search only returns hits from the named root.
    let (ok_lib, lib_hits) = of_workspaces(&ws, "search_code", &json!({ "text": "NEEDLE_MULTI", "folder": "lib" }));
    assert!(ok_lib, "{lib_hits}");
    assert!(lib_hits.contains("lib/src/util.rs:1:"), "{lib_hits}");
    assert!(!lib_hits.contains("app/"), "{lib_hits}");

    // Scoped read_lines works with and without leading `@`.
    let (ok_read, read_out) = of_workspaces(&ws, "read_lines", &json!({ "path": "lib/src/util.rs" }));
    assert!(ok_read && read_out.contains("NEEDLE_MULTI"), "{read_out}");
    let (ok_mention, mention_out) = of_workspaces(&ws, "read_lines", &json!({ "path": "@lib/src/util.rs" }));
    assert!(ok_mention && mention_out.contains("NEEDLE_MULTI"), "{mention_out}");

    // Secret files and traversal escapes remain strictly refused.
    assert!(!of_workspaces(&ws, "read_lines", &json!({ "path": "app/.env" })).0);
    assert!(!of_workspaces(&ws, "read_lines", &json!({ "path": "lib/../outside/secret.txt" })).0);
    assert!(!of_workspaces(&ws, "search_code", &json!({ "text": "OUTSIDE", "folder": "../outside" })).0);

    // Single-folder mode delegates unchanged (no [label] prefix).
    let single = crate::workspaces::WorkspaceRoots::single(&app);
    let (ok_s, s_out) = of_workspaces(&single, "read_lines", &json!({ "path": "src/main.rs" }));
    assert!(ok_s && s_out.starts_with("src/main.rs, lines 1 to 1"), "{s_out}");

    let _ = std::fs::remove_dir_all(&base);
}

/// The look through the whole file must never say no where a line would say yes: only two letters outside of ASCII
/// have a small one in ASCII. If a later Unicode adds a third, this fails.
#[test]
fn no_other_letter_becomes_a_small_one_of_ascii() {
    let found: Vec<char> = ('\u{80}'..=char::MAX).filter(|c| c.to_lowercase().any(|l| l.is_ascii())).collect();
    assert_eq!(found, ['\u{130}', '\u{212A}']);
}

/// `KS_BENCH_FOLDER=... cargo test --release -p ks-code-core --lib -- --ignored --nocapture --exact lookup::tests::time_of_a_search`
#[test]
#[ignore = "a measurement, not a test"]
fn time_of_a_search() {
    let Some(folder) = std::env::var_os("KS_BENCH_FOLDER").map(PathBuf::from) else { return };
    let whole = Limits { files: usize::MAX, bytes: u64::MAX, matches: usize::MAX, line: 200, time: Duration::from_secs(3600) };
    let took = |what: &dyn Fn() -> String| {
        let mut all: Vec<_> = (0..7).map(|_| { let start = Instant::now(); let said = what(); (start.elapsed().as_secs_f64() * 1e3, said) }).collect();
        all.sort_by(|a, b| a.0.total_cmp(&b.0));
        (all[3].0, all[0].0, all.swap_remove(0).1)
    };
    for (what, text) in [("common", "self"), ("rare", "ledger"), ("missing", "zqxjkvbzqx")] {
        for (name, limit) in [("no limits", &whole), ("usual limits", &Limits::USUAL)] {
            let old = took(&|| search_until_1_8_0(&folder, text, false, "", limit).unwrap());
            let new = took(&|| search(&folder, text, false, "", limit).unwrap());
            let last = new.2.lines().last().unwrap_or_default();
            println!("{what}, {name}: old median {:.0} ms (best {:.0}), new {:.0} ms (best {:.0}), same {}; {last}", old.0, old.1, new.0, new.1, old.2 == new.2);
        }
    }
}
