//! `karya-computer` (`specs/karya-computer.md`): an optional program of its own, which lets a model see and operate
//! the apps that the person granted. It is never part of Karya Code's start.
//!
//! What decides is here and the same on every system: the protocol, the tools, what is refused, what is hidden.
//! What touches a computer is behind [`desktop::Desktop`]: `mac.rs` and
//! `win.rs`. On another system the program says that it cannot. The tests use a made-up desktop.

pub mod desktop;
#[cfg(any(target_os = "macos", test))]
pub mod editing;
#[cfg(test)]
mod fake;
pub mod journal;
pub mod keys;
#[cfg(target_os = "macos")]
pub mod mac;
#[cfg(target_os = "macos")]
pub mod mac_app;
#[cfg(target_os = "macos")]
mod mac_door;
#[cfg(target_os = "macos")]
mod mac_panel;
#[cfg(target_os = "macos")]
pub mod mac_peer;
pub mod panel;
pub mod picture;
pub mod policy;
pub mod rows;
pub mod server;
#[cfg(test)]
mod panel_test;
#[cfg(test)]
mod tests;
pub mod text;
pub mod tools;
#[path = "../../ks-code-core/src/ui_settle.rs"]
pub mod ui_settle;
#[cfg(any(target_os = "macos", windows, test))]
mod walk;
#[cfg(windows)]
pub mod win;
#[cfg(windows)]
mod win_panel;
