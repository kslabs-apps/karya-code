//! The command of Karya Code and what the window shares with it: texts, settings, the keys of a person's own
//! models, the way to the log helper and the hand-over between the two. Nothing here draws a window; the
//! window is in `ks-code`, which gives these to gpui. Only `credentials`, `server` and `space` have `unsafe`,
//! for the calls of the systems that they declare by hand.
#![deny(unsafe_code)]

pub mod cli;
pub mod credentials;
pub mod handoff;
pub mod keys;
pub mod logs;
pub mod place;
pub mod server;
pub mod settings;
pub mod space;
pub mod strings;
pub mod updates;
pub mod view;
pub mod voice;
