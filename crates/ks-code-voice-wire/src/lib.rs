//! What dictation (`specs/karya-voice.md`) shares between Karya Code and its program `karya-voice`: the messages
//! ([`protocol`], one JSON text a line), the model files and the person's choice of one ([`model`]), the
//! dictionary that the app keeps and learns ([`words`]), its file for export and import ([`exchange`]), and the link
//! that both ends open ([`client`]; on the Mac [`door`], which proves who is at each end).
//!
//! No engine, no microphone and no sound: those are in `ks-code-voice`, which the app does not have. What the
//! other end sends is checked while it is read; an unknown word is an error, never a guess.

pub mod client;
#[cfg(target_os = "macos")]
pub mod door;
pub mod exchange;
pub mod model;
pub mod protocol;
pub mod words;
#[cfg(test)]
mod tests;
