//! karya-voice (`specs/karya-voice.md`): speech into text on this computer. Here is all of it that needs no
//! engine and no microphone: what the app and the program say to each other, where speech is cut into parts,
//! the person's dictionary and the words that the engine is told to expect.
//!
//! The app has this library for the messages, the models and the dictionary. The engine is in the program alone.

pub mod client;
mod cutter;
pub mod languages;
#[cfg(test)]
mod languages_test;
#[cfg(target_os = "macos")]
pub mod door;
pub mod model;
pub mod program;
pub mod protocol;
pub mod words;
#[cfg(test)]
mod tests;
pub mod wav;
#[cfg(feature = "engine")]
pub mod whisper;
