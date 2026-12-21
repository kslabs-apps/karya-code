//! Two computers' dictionaries become one (CD-141).

use super::*;

fn with(own: &[&str], learnt: &[(&str, &str)]) -> Words {
    let mut words = Words::default();
    for w in own {
        assert!(words.add(w), "{w}");
    }
    for (heard, word) in learnt {
        words.learn(heard, word);
        words.learn(heard, word);
    }
    words
}

/// What a computer sends of its dictionary, as the other one reads it.
fn sent(words: &Words) -> (Vec<Entry>, Vec<Gone>) {
    (words.entries().iter().map(|e| Entry::new(e.heard.clone(), e.word.clone(), e.times, e.stamp())).collect(), words.gone().to_vec())
}

fn merge(into: &mut Words, from: &Words) -> bool {
    let (entries, gone) = sent(from);
    into.merge(entries, gone)
}

/// Both merge the other's until nothing changes, as two connected computers do.
fn sync(a: &mut Words, b: &mut Words) {
    for _ in 0..4 {
        let (one, two) = (merge(a, b), merge(b, a));
        if !one && !two {
            return;
        }
    }
    panic!("they never agree");
}

fn set(words: &Words) -> Vec<(String, String, u32)> {
    let mut all: Vec<_> = words.entries().iter().map(|e| (e.heard.clone(), e.word.clone(), e.times)).collect();
    all.sort();
    all
}

// issue: CD-141
#[test]
fn two_dictionaries_become_one_with_each_word_once() {
    let mut mac = with(&["सुमित", "Karya"], &[("ask kubernetis now", "ask Kubernetes now")]);
    let mut pc = with(&["Karya", "rustls"], &[("ask kubernetis now", "ask Kubernetes now"), ("open gitub", "open GitHub")]);
    sync(&mut mac, &mut pc);
    assert_eq!(set(&mac), set(&pc));
    let words: Vec<&str> = mac.entries().iter().map(|e| e.word.as_str()).collect();
    for w in ["सुमित", "Karya", "rustls", "Kubernetes", "GitHub"] {
        assert_eq!(words.iter().filter(|x| **x == w).count(), 1, "{w} once");
    }
    let kube = mac.entries().iter().find(|e| e.word == "Kubernetes").unwrap();
    assert_eq!(kube.times, 2, "the same correction on both is not counted twice");
    assert_eq!(mac.own()[..2], ["सुमित", "Karya"], "own words keep their order here");
    assert!(!merge(&mut mac, &pc.clone()), "merging again changes nothing");
}

#[test]
fn what_is_taken_out_on_one_goes_on_the_other_and_does_not_come_back() {
    let (mut mac, mut pc) = (with(&["Karya", "rustls"], &[]), Words::default());
    sync(&mut mac, &mut pc);
    pc.remove_own("rustls");
    sync(&mut mac, &mut pc);
    assert_eq!((mac.own(), pc.own()), (vec!["Karya"], vec!["Karya"]));
    // Added again later, on either one: then it is there again on both.
    mac.add("rustls");
    sync(&mut mac, &mut pc);
    assert_eq!(pc.own(), vec!["Karya", "rustls"]);
}

#[test]
fn the_newest_correction_of_a_word_counts_on_both() {
    let mut mac = with(&[], &[("ask kubernetis now", "ask Kubernetes now")]);
    let mut pc = Words::default();
    sync(&mut mac, &mut pc);
    pc.learn("ask kubernetis now", "ask Kubernetis2 now");
    pc.learn("ask kubernetis now", "ask Kubernetis2 now");
    sync(&mut mac, &mut pc);
    let corrections = |w: &Words| w.entries().iter().filter(|e| e.heard == "kubernetis").map(|e| e.word.clone()).collect::<Vec<_>>();
    assert_eq!((corrections(&mac), corrections(&pc)), (vec!["Kubernetis2".to_owned()], vec!["Kubernetis2".to_owned()]));
}

#[test]
fn another_computer_brings_nothing_that_could_not_be_learnt_here() {
    let mut words = Words::default();
    let bad = [("", "sk-ant-api03-4711-4711-4711"), ("", "a"), ("", "one two three four"), ("hello", "Kubernetes"), ("", "user@example.com")];
    let changed = words.merge(bad.iter().map(|(h, w)| Entry::new((*h).into(), (*w).into(), 9, 5)), []);
    assert!(!changed && words.entries().is_empty(), "{:?}", words.entries());
    assert!(words.merge([Entry::new(String::new(), "Karya".into(), 1, u64::MAX)], []));
    assert!(words.add("rustls"), "a clock at its end does not stop learning");
}

#[test]
fn a_merge_keeps_the_dictionary_small() {
    let mut mac = Words::default();
    let mut pc = Words::default();
    let word = |n: usize| format!("wort{}", char::from_u32(0x905 + (n % 40) as u32).unwrap().to_string().repeat(1 + n / 40));
    for n in 0..MOST {
        assert!(mac.add(&word(n)) && pc.add(&word(n + MOST)), "{n}");
    }
    sync(&mut mac, &mut pc);
    assert_eq!((mac.entries().len(), pc.entries().len()), (MOST, MOST));
    assert_eq!(set(&mac), set(&pc));
    assert!(mac.gone().len() <= MOST);
}

#[test]
fn an_older_dictionary_without_gone_reads() {
    let old: Words = serde_json::from_str(r#"{"entries":[{"heard":"","word":"Karya","times":1,"used":1}],"clock":1}"#).unwrap();
    assert_eq!(old.own(), vec!["Karya"]);
    assert!(!serde_json::to_string(&old).unwrap().contains("gone"), "nothing new is written while nothing was taken out");
}

/// A computer that was taken over sends the largest stamp there is. It counts as at most `AHEAD` past this clock,
/// so what is changed here afterwards still wins, on this computer and on the others (CD-163).
#[test]
fn a_stamp_of_u64_max_cannot_stop_the_clock() {
    let mut here = with(&["Karya"], &[]);
    let hostile = vec![Entry::new(String::new(), "Karya".into(), 1, u64::MAX)];
    let gone = vec![Gone { heard: String::new(), word: "Griha".into(), at: u64::MAX }];
    here.merge(hostile, gone);
    assert!(here.clock <= AHEAD + 10, "the clock stays near: {}", here.clock);
    assert!(here.entries().iter().all(|e| e.stamp() <= AHEAD + 10));
    assert!(here.gone().iter().all(|g| g.at <= AHEAD + 10));
    // Sent again and again, it can move the clock only by `AHEAD` a merge, never to the end.
    let again = vec![Entry::new(String::new(), "Karya".into(), 1, u64::MAX)];
    here.merge(again, vec![]);
    let clock = here.clock;
    assert!(clock < 3 * AHEAD, "it moves only by AHEAD a merge: {clock}");
    // And a word added here later is newer than all of it.
    assert!(here.add("Neon"));
    assert!(here.entries().iter().any(|e| e.word == "Neon" && e.stamp() > AHEAD));
}
