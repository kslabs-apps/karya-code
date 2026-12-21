//! The file of the dictionary (`exchange.rs`) and the card's model, through what the app sees of them.

use ks_code_voice_wire::exchange::{LARGEST, Refused, Tally};
use ks_code_voice_wire::model::Model;
use ks_code_voice_wire::words::{MOST, Words};

// issue: CD-123
#[test]
fn the_words_file_has_only_words_and_corrections_and_comes_back_whole() {
    use ks_code_voice_wire::exchange::{FORMAT, NAME, VERSION};
    let mut w = Words::default();
    w.add_typed("Karya, कार्य, backend");
    for _ in 0..2 {
        w.learn("open the cargo tommel", "open the Cargo.toml");
    }
    w.learn("यह गिटहब पर है", "यह GitHub पर है");
    let file = w.export();
    assert_eq!(NAME, "karya-voice-words.v1.json");
    let json: serde_json::Value = serde_json::from_str(&file).unwrap();
    assert_eq!((json["format"].as_str(), json["version"].as_u64()), (Some(FORMAT), Some(u64::from(VERSION))));
    assert_eq!(json["words"], serde_json::json!(["Karya", "कार्य", "backend"]));
    assert_eq!(json["corrections"], serde_json::json!([{ "heard": "cargo tommel", "word": "Cargo.toml", "times": 2 }, { "heard": "गिटहब", "word": "GitHub", "times": 1 }]));
    assert_eq!(json.as_object().unwrap().len(), 4, "nothing else: no clock, no use, no text");

    let mut other = Words::default();
    let tally = other.import(file.as_bytes()).unwrap();
    assert_eq!(tally, Tally { new: 5, duplicates: 0, invalid: 0, full: 0 });
    assert_eq!(other.own(), ["Karya", "कार्य", "backend"]);
    assert_eq!(other.correct("a cargo tommel"), "a Cargo.toml", "a sure correction stays sure");
    assert_eq!(other.correct("गिटहब"), "गिटहब", "one that is not sure yet stays so");
    // A second time it is all there.
    assert_eq!(other.import(file.as_bytes()).unwrap(), Tally { new: 0, duplicates: 5, invalid: 0, full: 0 });
}

// issue: CD-123
#[test]
fn an_import_leaves_out_what_is_wrong_and_keeps_what_is_here() {
    let mut w = Words::default();
    w.add("Karya");
    assert_eq!(w.learn("open cargo tommel", "open Cargo.toml"), 1);
    let file = serde_json::json!({
        "format": "karya-voice-words",
        "version": 1,
        "words": ["Karya", "Sumit", "Sumit", "sk-abcd1234efgh5678ijkl", "mail@example.org", 7, "one two three four", ""],
        "corrections": [
            { "heard": "Cargo Tommel", "word": "Cargo.tml", "times": 5 },
            { "heard": "kubernetis", "word": "Kubernetes", "times": 3 },
            { "heard": "hello", "word": "rewrite everything", "times": 1 },
            { "heard": "pass", "word": "pass1234567", "times": 1 },
            { "heard": "kubernetis", "word": "Kubernetes", "times": 0 },
            { "heard": "x", "word": "y", "times": 1, "secret": "no" },
            "nonsense"
        ]
    });
    let before = w.clone();
    let mut tried = w.clone();
    let tally = tried.import(file.to_string().as_bytes()).unwrap();
    assert_eq!(tally, Tally { new: 2, duplicates: 3, invalid: 10, full: 0 });
    assert_eq!(w, before, "a dry run on a copy changes nothing");
    assert_eq!(tried.correct("kubernetis"), "Kubernetes");
    assert_eq!(tried.entries().iter().find(|e| e.heard == "cargo tommel").unwrap().word, "Cargo.toml", "this computer's correction stays");
    // The file as a whole.
    for (bad, why) in [
        ("[]".to_owned(), Refused::NotOurs),
        ("{\"format\":\"other\",\"version\":1,\"words\":[],\"corrections\":[]}".to_owned(), Refused::NotOurs),
        ("{\"format\":\"karya-voice-words\",\"version\":2,\"words\":[],\"corrections\":[],\"later\":1}".to_owned(), Refused::Version(2)),
        ("{\"format\":\"karya-voice-words\",\"version\":1,\"words\":[],\"corrections\":[],\"audio\":\"...\"}".to_owned(), Refused::NotOurs),
        ("{\"format\":\"karya-voice-words\",\"version\":1,\"words\":[]}".to_owned(), Refused::NotOurs),
        (format!("{{\"format\":\"karya-voice-words\",\"version\":1,\"words\":[\"{}\"],\"corrections\":[]}}", "a".repeat(LARGEST)), Refused::TooLarge),
    ] {
        assert_eq!(w.clone().import(bad.as_bytes()), Err(why), "{}", &bad[..bad.len().min(80)]);
    }
    // There is room for so many.
    let mut full = Words::default();
    let many: Vec<String> = (0..MOST + 3).map(|n| format!("word{}", ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"].iter().cycle().skip(n).take(3).cloned().collect::<String>() + &n.to_string())).collect();
    let file = serde_json::json!({ "format": "karya-voice-words", "version": 1, "words": many, "corrections": [] });
    let tally = full.import(file.to_string().as_bytes()).unwrap();
    assert_eq!((tally.new, tally.full, full.entries().len()), (MOST, 3, MOST), "{tally:?}");
}

// issue: CD-124
#[test]
fn the_card_recommends_the_default_and_the_small_model_only_for_a_slow_processor() {
    assert_eq!([Model::recommended(8, true), Model::recommended(1, true), Model::recommended(12, false), Model::recommended(4, false)], [Model::Turbo8; 4]);
    assert_eq!([Model::recommended(2, false), Model::recommended(3, false)], [Model::Small; 2]);
}
