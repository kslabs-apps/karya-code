//! The dictionary of dictation goes along with the threads (CD-141). Which words win is the app's merge
//! (`ks-code-cli/src/voice.rs`); here only what is carried, when, and that a disconnected computer gets nothing.

use super::*;

fn entry(heard: &str, word: &str, stamp: u64) -> WordEntry {
    WordEntry { heard: heard.into(), word: word.into(), times: 1, stamp }
}

fn words_in(messages: &[Message]) -> Vec<&Message> {
    messages.iter().filter(|m| matches!(m, Message::Words { .. })).collect()
}

fn heard_words(side: &mut Side) -> Vec<Vec<WordEntry>> {
    side.notices.drain(..).filter_map(|n| if let Notice::Words { entries, .. } = n { Some(entries) } else { None }).collect()
}

// issue: CD-141
#[test]
fn the_dictionary_goes_along_once_for_each_change_and_each_connection() {
    let (mut w, ..) = two("words-along");
    w.a.con().tell_words(vec![entry("", "सुमित", 1)], vec![]).unwrap();
    assert!(w.a.poll(ROOM).unwrap().is_empty(), "nothing goes out before a connection");

    let said = w.meet();
    assert_eq!(words_in(&said).len(), 1, "only A has one");
    assert_eq!(heard_words(&mut w.b), vec![vec![entry("", "सुमित", 1)]]);
    assert!(words_in(&w.run()).is_empty(), "not twice on one connection");

    w.a.con().tell_words(vec![entry("", "सुमित", 1), entry("kubernetis", "Kubernetes", 2)], vec![]).unwrap();
    assert_eq!(words_in(&w.run()).len(), 1, "a change goes out");
    assert_eq!(heard_words(&mut w.b)[0].len(), 2);

    w.a.con().disconnected(B);
    w.b.con().disconnected(A);
    assert!(words_in(&w.a.poll(ROOM).unwrap()).is_empty(), "nothing while disconnected");
    assert_eq!(words_in(&w.meet()).len(), 1, "again at the next connection");
    assert_eq!(heard_words(&mut w.b).len(), 1);

    w.a.con().forget_words();
    w.a.con().connected(B).unwrap();
    assert!(words_in(&w.run()).is_empty(), "no dictation, no dictionary");
}

#[test]
fn a_dictionary_that_could_not_be_read_there_is_not_sent() {
    let (mut w, ..) = two("words-bad");
    assert!(w.a.con().tell_words(vec![entry("", "a\nb", 1)], vec![]).is_err());
    assert!(w.a.con().tell_words(vec![entry("", "a", 1); ks_code_connected_wire::MOST_WORDS + 1], vec![]).is_err());
    assert!(words_in(&w.meet()).is_empty());
}
