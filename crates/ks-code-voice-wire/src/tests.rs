use std::time::{Duration, Instant};

use crate::model::{DETECTOR, Model};
use crate::words::{Words, names};

#[test]
fn the_models_are_named_exactly() {
    for file in Model::ALL.map(Model::file).iter().chain([&DETECTOR]) {
        assert!(file.sha256.len() == 64 && file.sha256.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')), "{}", file.name);
        assert!(file.url.starts_with("https://huggingface.co/") && file.url.ends_with(file.name) && !file.url.contains("/main/"), "{}", file.url);
        assert!(file.bytes > 500_000);
    }
}

#[test]
fn a_correction_counts_for_the_prompt_at_once_and_by_itself_after_two() {
    let mut w = Words::default();
    assert_eq!(w.learn("open the cargo tommel, please", "Look here: open the Cargo.toml, please and go on"), 1);
    assert_eq!(w.prompt(&[]), "Cargo.toml");
    assert_eq!(w.correct("a cargo tommel"), "a cargo tommel", "once may be a mistake");
    assert_eq!(w.learn("Cargo tommel", "Cargo.toml"), 1);
    assert_eq!(w.entries().len(), 1);
    assert_eq!(w.correct("See (Cargo tommel).\nThe  cargo tommel!"), "See (Cargo.toml).\nThe  Cargo.toml!");
    assert_eq!(w.correct("my cargo. Tommel came"), "my cargo. Tommel came");
    // Taken back by the person: it was wrong.
    assert_eq!(w.learn("the Cargo.toml is", "the cargo tommel is"), 0);
    assert!(w.entries().is_empty());
}

#[test]
fn hindi_and_both_scripts() {
    let mut w = Words::default();
    for _ in 0..2 {
        assert_eq!(w.learn("यह गिटहब पर है।", "यह GitHub पर है।"), 1);
        assert_eq!(w.learn("मेरा नाम सुमीत है", "मेरा नाम सुमित है"), 1);
    }
    assert_eq!(w.correct("सुमीत, गिटहब।"), "सुमित, GitHub।");
    assert_eq!(w.prompt(&[]), "सुमित, GitHub", "the one used last stands last");
}

#[test]
fn what_is_no_correction_is_not_learnt() {
    for (put, sent) in [
        ("please fix the login page", "rewrite everything in another way"),
        ("send it now", "send it tomorrow"),
        ("hello world", "Hello world"),
        ("the same text", "the same text"),
        ("all of it", ""),
        ("", "typed by hand"),
        ("call 98765 4321", "call 98765 4322"),
        ("key sk abcd", "key sk-abcd1234efgh5678"),
        ("mail sumit at example", "mail sumit@example.org"),
        ("a b", "a c"),
    ] {
        let mut w = Words::default();
        assert_eq!(w.learn(put, sent), 0, "{put} / {sent}: {w:?}");
    }
    // A common word helps the engine, but is never replaced by itself.
    let mut w = Words::default();
    for _ in 0..3 {
        w.learn("give me code now", "give me Coder now");
    }
    assert_eq!((w.entries().len(), w.correct("code")), (1, "code".into()));
}

#[test]
fn the_newest_correction_counts_and_the_list_has_an_end() {
    let mut w = Words::default();
    w.learn("a jeepyui b", "a gpui b");
    w.learn("a jeepyui b", "a jeepui b");
    assert_eq!(w.entries().iter().map(|e| e.word.as_str()).collect::<Vec<_>>(), ["jeepui"]);
    w.remove(&w.entries()[0].clone());
    assert!(w.entries().is_empty());
    assert!(!w.add("") && !w.add("sumit@example.org") && !w.add("one two three four") && w.add(" Kubernetes "));
    let letters = |n: usize| [n / 676 % 26, n / 26 % 26, n % 26, 0].map(|d| (b'a' + d as u8) as char).iter().collect::<String>();
    for n in 0..600 {
        assert!(w.add(&letters(n)));
    }
    assert_eq!(w.entries().len(), 500);
    assert!(w.entries().iter().all(|e| e.word != "Kubernetes"), "the one unused for longest went");
}

/// What the person typed in Settings: it goes to the engine first, puts the way it is written right, and a
/// correction to it counts at once.
#[test]
fn the_persons_own_words() {
    let mut w = Words::default();
    assert_eq!(w.add_typed("Kumar Sumit, कुमार सुमित\nbackend ,बैकएंड, sumit@example.org,,"), ["sumit@example.org"]);
    assert_eq!(w.own(), ["Kumar Sumit", "कुमार सुमित", "backend", "बैकएंड"]);
    for _ in 0..3 {
        w.learn("ask kubernetis now", "ask Kubernetes now");
    }
    let prompt = w.prompt(&["gpui".into()]);
    assert!(prompt.ends_with("Kumar Sumit, कुमार सुमित, backend, बैकएंड") || prompt.ends_with("बैकएंड, backend, कुमार सुमित, Kumar Sumit"), "{prompt}");
    assert!(prompt.starts_with("gpui, Kubernetes"), "{prompt}");
    assert_eq!(w.correct("I am kumar sumit. Backend and the kumarsumit app."), "I am Kumar Sumit. Backend and the Kumar Sumit app.");
    assert_eq!(w.learn("मेरा नाम कुमाद सुमित है", "मेरा नाम कुमार सुमित है"), 1);
    assert_eq!(w.learn("I am Kumasu-mito", "I am Kumar Sumit"), 1);
    assert_eq!(w.correct("नाम कुमाद सुमित, Kumasu-mito."), "नाम कुमार सुमित, Kumar Sumit.", "at the first correction");
    w.remove_own("Kumar Sumit");
    assert_eq!(w.own(), ["कुमार सुमित", "backend", "बैकएंड"]);
    assert_eq!(w.correct("Kumasu-mito"), "Kumasu-mito", "what was learnt for it went too");
}

#[test]
fn the_prompt_is_short_and_has_nothing_secret() {
    let mut w = Words::default();
    w.add("Karya");
    let others: Vec<String> = ["gpui", "sk-abcd1234efgh5678", "Karya", "a\nb"].map(String::from).into_iter().chain((0..500).map(|n| format!("नामनाम{}", "क".repeat(n % 7)))).collect();
    let prompt = w.prompt(&others);
    assert!(prompt.ends_with("gpui, Karya"), "{prompt}");
    assert!(!prompt.contains("sk-") && !prompt.contains('\n'));
    assert!(prompt.chars().filter(|c| !c.is_ascii()).count() < 100, "{prompt}");
}

#[test]
fn names_come_from_code() {
    let code = "fn read_place(text: &str) -> LogPlace { let x = LogPlace::new(); HTTP_PORT; __init__; token_4711_a; Hello }";
    assert_eq!(names(code), ["read_place", "LogPlace", "HTTP_PORT"]);
}

#[test]
fn long_texts_are_compared_in_time() {
    let text = (0..1400).map(|n| format!("w{}x", n % 97)).collect::<Vec<_>>().join(" ");
    let since = Instant::now();
    Words::default().learn(&text, &text.replace("w5x", "other"));
    assert!(since.elapsed() < Duration::from_secs(2));
}
