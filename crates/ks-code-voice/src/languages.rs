//! English, Hindi and Sanskrit in one dictation. Whisper writes one language for all it is given, and words in the prompt
//! pull it towards their script: with "कुमार सुमित" in it, English came out in Devanagari. So the language is
//! found without the prompt, for each stretch between pauses, and the engine is told only the words of that
//! language's script. The app's corrections still use all of them.

use std::ops::Range;

use crate::cutter::RATE;
use crate::protocol::Language;

/// What the loudness is looked at in: 20 ms.
const STEP: usize = RATE / 50;
/// A pause between two sentences, as a person makes it inside one part.
const PAUSE: usize = RATE / 4;
/// Shorter stretches are not given a language of their own: in a second or so the guess is poor.
const SHORTEST: usize = 2 * RATE;
/// More would cost a pass of the engine each.
const MOST: usize = 6;
/// Quieter than this part of the loud speech is a pause.
const QUIET: f32 = 0.1;

/// The prompt's words that are written in the script of this language: Latin for English, Devanagari for Hindi and
/// Sanskrit. Hinglish gets all, as it is written in both, and so does any language, which may be either. The words stand between commas, as `Words::prompt` of `ks-code-voice-wire`
/// gives them.
pub fn words_for(prompt: &str, language: Language) -> String {
    let keep = |word: &&str| match language {
        Language::English => !word.chars().any(is_devanagari),
        Language::Hindi | Language::Sanskrit => word.chars().any(is_devanagari),
        Language::Hinglish | Language::Auto | Language::Any => true,
    };
    prompt.split(',').map(str::trim).filter(|w| !w.is_empty()).filter(keep).collect::<Vec<_>>().join(", ")
}

fn is_devanagari(c: char) -> bool {
    matches!(c, '\u{900}'..='\u{97f}' | '\u{a8e0}'..='\u{a8ff}')
}

/// The stretches of a part between its pauses, each at least [`SHORTEST`] long, together all of it. A pause is a
/// quarter second or more that is much quieter than the speech; it is cut in its middle. The longest pauses go
/// first, as those between sentences are longer than those inside one.
pub fn pieces(sound: &[f32]) -> Vec<Range<usize>> {
    let loud: Vec<f32> = sound.chunks(STEP).map(|s| (s.iter().map(|x| x * x).sum::<f32>() / s.len() as f32).sqrt()).collect();
    let mut sorted = loud.clone();
    sorted.sort_by(f32::total_cmp);
    // The loud speech: most steps of it are softer.
    let speech = sorted.get(sorted.len() * 9 / 10).copied().unwrap_or(0.0);
    let mut cuts = Vec::new();
    let mut quiet = 0;
    for (at, level) in loud.iter().enumerate() {
        if *level < speech * QUIET {
            quiet += 1;
            continue;
        }
        if quiet * STEP >= PAUSE {
            cuts.push(((at - quiet / 2) * STEP, quiet));
        }
        quiet = 0;
    }
    cuts.sort_by_key(|(_, quiet)| std::cmp::Reverse(*quiet));
    let mut chosen = vec![0, sound.len()];
    for (cut, _) in cuts {
        if chosen.len() < MOST + 1 && chosen.iter().all(|c| c.abs_diff(cut) >= SHORTEST) {
            chosen.push(cut);
        }
    }
    chosen.sort_unstable();
    chosen.windows(2).map(|w| w[0]..w[1]).collect()
}

/// Neighbours of the same language become one, so that the engine has as much of a sentence's context as can be.
pub fn runs(found: impl IntoIterator<Item = (Range<usize>, Language)>) -> Vec<(Range<usize>, Language)> {
    let mut runs: Vec<(Range<usize>, Language)> = Vec::new();
    for (piece, language) in found {
        match runs.last_mut() {
            Some((run, l)) if *l == language && run.end == piece.start => run.end = piece.end,
            _ => runs.push((piece, language)),
        }
    }
    runs
}
