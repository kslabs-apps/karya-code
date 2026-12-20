//! `karya-computer` (`specs/karya-computer.md`): an optional program of its own, which lets a model see and operate
//! the apps that the person granted. It is never part of Karya Code's start.
//!
//! What decides is here and the same on every system: the protocol, the tools, what is refused, what is hidden.
//! What touches a computer is behind [`desktop::Desktop`]: on macOS reading windows (`mac.rs`), elsewhere nothing
//! yet, and the program says so. The tests use a made-up desktop.

pub mod desktop;
#[cfg(test)]
mod fake;
pub mod journal;
#[cfg(target_os = "macos")]
pub mod mac;
pub mod picture;
pub mod policy;
pub mod server;
#[cfg(test)]
mod tests;
pub mod text;
pub mod tools;
