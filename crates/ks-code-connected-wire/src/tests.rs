use super::*;

fn id(text: &str) -> Id {
    Id::try_from(text.to_owned()).unwrap()
}

fn mark(count: u64) -> Mark {
    Mark { count, hash: Bytes32([7; 32]) }
}

fn all() -> Vec<Message> {
    let lease = Lease { number: 2, holder: Bytes32([1; 32]) };
    let offered = |origin| Offered { thread: id("t2"), project: id("p"), origin, end: mark(3), lease };
    vec![
        Message::Offer { projects: vec![Project { id: id("p"), name: "हिन्दी".into() }], threads: vec![offered(None), offered(Some(Origin { thread: id("t"), at: 1 }))], more: false },
        Message::Want { thread: id("t"), known: Mark::START },
        Message::Events { thread: id("t"), after: Mark::START, events: vec![ThreadEvent { at_ms: -1, version: 1, payload: "{\"a\":\"\\u0000\"}".into() }], end: mark(1) },
        Message::Restart { thread: id("t") },
        Message::Live { thread: id("t"), turn: id("r"), from: 4, text: "\u{202e}\n\"".into() },
        Message::Quiet { thread: id("t") },
        Message::Stop { thread: id("t") },
        Message::Do { number: 42, what: Command::Stop { thread: id("t"), turn: id("r") } },
        Message::How { number: 42 },
        Message::Done { number: 42, how: Outcome::Done },
        Message::Done { number: 43, how: Outcome::Unknown },
        Message::Ask { thread: id("t"), number: 1, known: mark(3) },
        Message::Given { thread: id("t"), lease, end: mark(3) },
        Message::Taken { thread: id("t"), number: 2 },
        Message::Refused { thread: id("t"), why: Refusal::Running },
        Message::Refused { thread: id("t"), why: Refusal::Busy },
        Message::Words {
            entries: vec![WordEntry { heard: String::new(), word: "सुमित".into(), times: 1, stamp: 3 }, WordEntry { heard: "kubernetis".into(), word: "Kubernetes".into(), times: 2, stamp: 9 }],
            gone: vec![WordGone { heard: "gitub".into(), word: "GitHub".into(), stamp: 7 }],
        },
    ]
}

#[test]
fn every_message_reads_back_exactly() {
    for message in all() {
        assert_eq!(Message::read(&message.write().unwrap()), Ok(message));
    }
}

#[test]
fn what_is_unknown_or_cannot_be_is_refused() {
    let zeros = "0".repeat(64);
    for bad in [
        String::new(),
        "{}".into(),
        "[]".into(),
        r#"{"say":"run","thread":"t"}"#.into(),
        r#"{"say":"stop"}"#.into(),
        r#"{"say":"stop","thread":"t","also":1}"#.into(),
        r#"{"say":"do","number":1,"what":{"cmd":"stop","thread":"t","turn":"r","extra":1}}"#.into(),
        r#"{"say":"do","number":1,"what":{"cmd":"run","thread":"t","turn":"r"}}"#.into(),
        r#"{"say":"done","number":1,"how":{"done":null}}"#.into(),
        r#"{"say":"how","number":1,"also":2}"#.into(),
        r#"{"thread":"t","say":"stop"}"#.into(),
        r#"{"say":{"stop":null},"thread":"t"}"#.into(),
        r#"{"say":"refused","thread":"t","why":{"unknown":null}}"#.into(),
        r#"["stop",{"thread":"t"}]"#.into(),
        r#"{"say":"stop","say":"stop","thread":"t"}"#.into(),
        r#"{"say":"stop","thread":"t","thread":"t"}"#.into(),
        r#"{"say":"stop","thread":"t"} {}"#.into(),
        r#"{"say":"stop","thread":""}"#.into(),
        r#"{"say":"stop","thread":"../a"}"#.into(),
        r#"{"say":"stop","thread":"T"}"#.into(),
        format!(r#"{{"say":"stop","thread":"{}"}}"#, "a".repeat(65)),
        format!(r#"{{"say":"want","thread":"t","known":{{"count":-1,"hash":"{zeros}"}}}}"#),
        format!(r#"{{"say":"want","thread":"t","known":{{"count":1,"hash":"{}"}}}}"#, "A".repeat(64)),
        format!(r#"{{"say":"want","thread":"t","known":{{"count":1,"hash":"{}"}}}}"#, "0".repeat(63)),
        format!(r#"{{"say":"want","thread":"t","known":{{"count":1,"hash":"{zeros}","x":0}}}}"#),
        "[".repeat(200_000),
    ] {
        assert!(Message::read(bad.as_bytes()).is_err(), "{}", &bad[..bad.len().min(90)]);
    }
}

#[test]
fn numbers_and_sizes_have_limits() {
    let event = ThreadEvent { at_ms: 0, version: 1, payload: "{}".into() };
    let events = |n: usize, after, end| Message::Events { thread: id("t"), after: mark(after), events: vec![event.clone(); n], end: mark(end) };
    assert!(events(MOST_EVENTS, 0, MOST_EVENTS as u64).write().is_ok());
    assert!(events(MOST_EVENTS + 1, 0, MOST_EVENTS as u64 + 1).write().is_err());
    assert!(events(0, 1, 1).write().is_err());
    assert!(events(2, 1, 2).write().is_err(), "miscounted");
    assert!(events(1, u64::MAX, 0).write().is_err(), "no overflow");
    let live = |n| Message::Live { thread: id("t"), turn: id("r"), from: 0, text: "x".repeat(n) };
    assert!(live(LARGEST_MESSAGE - 200).write().is_ok() && live(LARGEST_MESSAGE).write().is_err());
    assert!(Message::read(&vec![b' '; LARGEST_MESSAGE + 1]).is_err());
    let offer = |name: String| Message::Offer { projects: vec![Project { id: id("p"), name }], threads: vec![], more: false };
    assert!(offer("क".repeat(LONGEST_NAME)).write().is_ok() && offer("a".repeat(LONGEST_NAME + 1)).write().is_err());
}

#[test]
fn a_computer_is_called_something_that_can_be_shown() {
    for good in ["Sumit's Mac", "मेरा कंप्यूटर", "क्\u{200d}ष", "مكتب", "💻"] {
        assert!(is_computer_name(good), "{good}");
    }
    for bad in ["", " ", "a\nb", "a\u{0}", "a\u{7f}", "a\u{85}", "\u{202e}caM", "a\u{200f}", "a\u{2066}b", "a\u{2028}b", "a\u{61c}"] {
        assert!(!is_computer_name(bad), "{bad:?}");
    }
    assert!(is_computer_name(&"a".repeat(LONGEST_NAME)) && !is_computer_name(&"a".repeat(LONGEST_NAME + 1)));
}

#[test]
fn hex_has_one_way_to_be_written() {
    assert_eq!(unhex(&hex(&[0, 0x1f, 0xff])), Some(vec![0, 0x1f, 0xff]));
    for bad in ["0", "0g", "AB", " 0", "é"] {
        assert_eq!(unhex(bad), None, "{bad}");
    }
}

#[test]
fn a_secret_is_not_in_what_is_printed() {
    let start = ToProgram::JoinPairing { address: "a:1".into(), pin: Secret::new("471147".into()) };
    assert!(!format!("{start:?}").contains("4711"));
    let way = Way::Connects { address: "a:1".into(), token: Secret::new("471147".into()) };
    assert!(!format!("{way:?}").contains("4711"));
}

#[test]
fn the_app_and_the_program_read_each_other() {
    let key = Bytes32([3; 32]);
    let computer = Computer { key, name: "Mac".into(), way: Way::Waits { token_hash: key } };
    let start = ToProgram::Start { protocol: PROTOCOL, name: "Mac".into(), key: None, listen: Some("127.0.0.1:0".parse().unwrap()), computers: vec![computer.clone()] };
    for said in [start, ToProgram::OpenPairing, ToProgram::Agreed { number: 1, yes: true }, ToProgram::Send { to: key, number: 1, message: all().remove(0) }] {
        let line = serde_json::to_string(&said).unwrap();
        assert!(!line.contains('\n'));
        assert_eq!(serde_json::from_str::<ToProgram>(&line).unwrap(), said);
    }
    for said in [FromProgram::Paired { computer }, FromProgram::Failed { why: Trouble::BadStart }, FromProgram::Got { from: key, message: all().remove(4) }] {
        assert_eq!(serde_json::from_str::<FromProgram>(&serde_json::to_string(&said).unwrap()).unwrap(), said);
    }
}

// issue: CD-141
#[test]
fn the_dictionary_has_limits_and_only_words() {
    let entry = |heard: &str, word: &str| WordEntry { heard: heard.into(), word: word.into(), times: 1, stamp: 1 };
    let words = |entries: Vec<WordEntry>, gone: Vec<WordGone>| Message::Words { entries, gone };
    assert!(words(vec![entry("", "a"); MOST_WORDS], vec![]).write().is_ok());
    assert!(words(vec![entry("", "a"); MOST_WORDS], vec![WordGone { heard: String::new(), word: "a".into(), stamp: 1 }]).write().is_err());
    assert!(words(vec![entry("", &"क".repeat(LONGEST_WORD))], vec![]).write().is_ok());
    for (heard, word) in [("", ""), ("", " "), ("a\nb", "c"), ("a", "b\u{202e}"), (&*"a".repeat(LONGEST_WORD + 1), "b"), ("", &*"a".repeat(LONGEST_WORD + 1))] {
        assert!(words(vec![entry(heard, word)], vec![]).write().is_err(), "{heard:?} {word:?}");
    }
    let many = format!(r#"{{"say":"words","entries":[{}],"gone":[]}}"#, vec![r#"{"heard":"","word":"a","times":1,"stamp":1}"#; MOST_WORDS + 1].join(","));
    assert!(Message::read(many.as_bytes()).is_err());
    assert!(Message::read(br#"{"say":"words","entries":[{"heard":"","word":"a","times":1,"stamp":1,"also":0}],"gone":[]}"#).is_err());
}

#[test]
fn a_stamp_out_of_reach_is_refused_as_from_a_peer_that_breaks_the_rules() {
    let words = |stamp: u64, gone: bool| {
        let (entries, gone) = if gone {
            (vec![], vec![WordGone { heard: String::new(), word: "a".into(), stamp }])
        } else {
            (vec![WordEntry { heard: String::new(), word: "a".into(), times: 1, stamp }], vec![])
        };
        Message::Words { entries, gone }
    };
    for gone in [false, true] {
        assert!(words(u64::MAX / 2, gone).write().is_ok());
        assert!(words(u64::MAX / 2 + 1, gone).write().is_err());
        assert!(words(u64::MAX, gone).write().is_err());
    }
}
