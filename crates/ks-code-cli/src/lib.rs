//! The command of Karya Code and what the window shares with it: texts, settings, the keys of a person's own
//! models, the way to the log helper and the hand-over between the two. Nothing here draws a window; the
//! window is in `ks-code`, which gives these to gpui. Only `awake`, `credentials`, `hand_over`, `keychain`,
//! `server`, `space` and `win_titlebar` have `unsafe`, for the calls of the systems.
#![deny(unsafe_code)]

pub mod awake;
pub mod cli;
pub mod credentials;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub mod hand_over;
pub mod handoff;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub mod keychain;
pub mod keys;
pub mod logs;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub mod mac_notify;
pub mod own_key;
pub mod place;
pub mod server;
pub mod settings;
pub mod space;
pub mod strings;
pub mod updates;
pub mod view;
pub mod voice;
pub mod win_titlebar;
