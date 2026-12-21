//! karya-voice (`specs/karya-voice.md`): speech into text on this computer. Here is the program's work that needs no
//! engine and no microphone: where speech is cut into parts, which language each part is in, and the chime.
//!
//! What the app and the program share (messages, models, the dictionary, the link) is in `ks-code-voice-wire`. The
//! app has only that crate; the engine and the microphone are in the program alone.

pub mod chime;
mod cutter;
pub mod languages;
#[cfg(test)]
mod languages_test;
pub mod program;
#[cfg(test)]
mod tests;
pub mod wav;
#[cfg(feature = "engine")]
pub mod whisper;

pub use ks_code_voice_wire::{client, protocol};
