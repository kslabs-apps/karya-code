use crate::cutter::{Cutter, FRAME, RATE};
use crate::languages::{pieces, runs, words_for};
use crate::protocol::Language;

const OWN: &str = "Kumar Sumit, कुमार सुमित, backend, बैकएंड, loadThreads";

fn speech(seconds: f32) -> Vec<f32> {
    (0..(seconds * RATE as f32) as usize).map(|i| 0.3 * (i as f32 * 0.07).sin()).collect()
}

fn silence(seconds: f32) -> Vec<f32> {
    vec![0.0; (seconds * RATE as f32) as usize]
}

// issue: CD-024
#[test]
fn english_is_told_only_latin_words_and_hindi_only_devanagari() {
    let english = words_for(OWN, Language::English);
    assert_eq!(english, "Kumar Sumit, backend, loadThreads");
    assert!(!english.chars().any(|c| ('\u{900}'..='\u{97f}').contains(&c)));
    let hindi = words_for(OWN, Language::Hindi);
    assert_eq!(hindi, "कुमार सुमित, बैकएंड");
    assert!(!hindi.chars().any(|c| c.is_ascii_alphabetic()));
    // Hinglish is written in both scripts.
    assert_eq!(words_for(OWN, Language::Hinglish), OWN);
    assert_eq!(words_for("", Language::Hindi), "");
    assert_eq!(words_for("backend", Language::Hindi), "");
}

// issue: CD-121
#[test]
fn sanskrit_is_told_devanagari_words_and_any_language_all_of_them() {
    assert_eq!(words_for(OWN, Language::Sanskrit), "कुमार सुमित, बैकएंड");
    assert_eq!(words_for(OWN, Language::Any), OWN);
}

// issue: CD-024
#[test]
fn english_then_hindi_in_one_part_get_a_language_each() {
    // As the owner said them: a sentence, a short pause that does not end the part, another sentence.
    let sound = [speech(3.8), silence(0.4), speech(4.5), silence(0.3)].concat();
    let found = pieces(&sound);
    assert_eq!(found.len(), 2);
    assert_eq!((found[0].start, found[1].end), (0, sound.len()));
    assert_eq!(found[0].end, found[1].start);
    let cut = found[0].end as f32 / RATE as f32;
    assert!((3.8..4.2).contains(&cut), "{cut}");
    // Different languages stay apart; the same one is joined again.
    let languages = runs([(found[0].clone(), Language::English), (found[1].clone(), Language::Hindi)]);
    assert_eq!(languages, vec![(found[0].clone(), Language::English), (found[1].clone(), Language::Hindi)]);
    let one = runs([(found[0].clone(), Language::Hindi), (found[1].clone(), Language::Hindi)]);
    assert_eq!(one, vec![(0..sound.len(), Language::Hindi)]);
}

// issue: CD-024
#[test]
fn short_stretches_and_breaths_are_no_pieces_of_their_own() {
    // A pause too short, and one with too little speech after it.
    assert_eq!(pieces(&[speech(3.0), silence(0.15), speech(3.0)].concat()).len(), 1);
    assert_eq!(pieces(&[speech(3.0), silence(0.5), speech(1.0)].concat()).len(), 1);
    assert_eq!(pieces(&silence(2.0)), vec![0..2 * RATE]);
    assert_eq!(pieces(&[]).len(), 1);
    // Never more than six engine passes to find the languages.
    let many: Vec<f32> = (0..10).flat_map(|_| [speech(2.5), silence(0.5)].concat()).collect();
    let found = pieces(&many);
    assert_eq!(found.len(), 6);
    assert_eq!(found.last().map(|r| r.end), Some(many.len()));
}

// issue: CD-024
#[test]
fn the_silence_after_the_last_word_is_not_given_to_the_engine() {
    let mut cutter = Cutter::default();
    let heard = |frame: &[f32]| if frame.iter().any(|s| s.abs() > 0.01) { 0.9 } else { 0.0 };
    let (parts, _) = cutter.push(&[speech(2.0), silence(0.6)].concat(), heard);
    assert!(parts.is_empty());
    let part = cutter.take().expect("speech");
    let after = part.iter().rposition(|s| s.abs() > 0.01).map_or(0, |at| part.len() - at);
    // A quarter second is kept, not the whole 0.6 s.
    assert!(after <= RATE / 4 + FRAME, "{after}");
    // A part cut at a pause keeps no more either.
    let (parts, _) = cutter.push(&[speech(2.0), silence(1.0)].concat(), heard);
    assert_eq!(parts.len(), 1);
    let after = parts[0].iter().rposition(|s| s.abs() > 0.01).map_or(0, |at| parts[0].len() - at);
    assert!(after <= RATE / 4 + FRAME, "{after}");
}
