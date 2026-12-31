//! The window of Karya Code on `gpui`. What it shows and stores is in `ks-code-core`.
#![forbid(unsafe_code)]

/// A key with the main modifier of the system: Command on macOS, Ctrl on Windows.
macro_rules! main_key {
    ($key:literal) => {
        if cfg!(target_os = "macos") { concat!("cmd-", $key) } else { concat!("ctrl-", $key) }
    };
}

pub mod agni_popup_view;
pub mod app;
pub mod beside_view;
pub mod birds_view;
pub mod btw_view;
pub mod changes_view;
pub mod chain_view;
pub mod cli;
pub mod compact_view;
pub mod extensions;
pub mod failed_report;
pub mod field;
pub mod icons;
pub use ks_code_cli::handoff;
pub mod journal_card_view;
mod keys;
pub use ks_code_cli::logs;
pub mod markdown;
pub mod mention_view;
pub mod notice;
pub mod own_command;
pub mod peer_review_view;
pub mod pictures_view;
pub mod place;
pub mod project_form_view;
pub mod queue_view;
pub mod selectable_text;
pub mod settings;
pub mod shell;
pub mod sound;
pub mod strings;
pub mod theme;
pub mod undo_view;
mod unpack;
pub mod updates;
pub mod utilities_palette;
pub mod wide_view;
