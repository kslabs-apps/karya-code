//! The command of Karya Code and what the window shares with it: texts, settings, the keys of a person's own
//! models, the way to the log helper and the hand-over between the two. Nothing here draws a window; the
//! window is in `ks-code`, which gives these to gpui. Only `awake`, `clipboard_tags`, `credentials`, `hand_over`, `keychain`,
//! `mac_notify`, `mac_pill`, `server`, `space`, `win_pill` and `win_titlebar` have `unsafe`, for the calls of the systems.
#![deny(unsafe_code)]

pub mod awake;
pub mod cli;
pub mod clipboard_tags;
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
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub mod mac_pill;
pub mod own_key;
pub mod pill;
pub mod place;
pub mod server;
pub mod settings;
pub mod space;
pub mod strings;
pub mod updates;
pub mod view;
pub mod voice;
#[cfg(windows)]
#[allow(unsafe_code)]
pub mod win_pill;
pub mod win_titlebar;
