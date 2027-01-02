//! Karya Code's browser helper (`specs/karya-browser.md`): the messages between it and its Chrome extension, and
//! the rules that both keep. One program in two parts, which find each other through a file of the user's:
//! `host`, which Chrome starts, and `mcp`, which the app starts for an answer. Only `link` has `unsafe`, for a few
//! calls of the system that `std` does not offer.

#![deny(unsafe_code)]

mod approvals;
pub mod frame;
pub mod host;
#[path = "../../ks-code-core/src/html_to_md.rs"]
pub mod html_to_md;
pub mod link;
pub mod mcp;
pub mod message;
pub mod policy;

/// What a lock guards here is whole at any moment, so a thread that panicked leaves nothing half done.
pub(crate) fn lock<T>(guarded: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    guarded.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The app's name for the system, as `settings.rs` of the app has it. The DEV variant is apart in everything: its
/// folder, its name for Chrome and its extension.
pub const APP_ID: &str = if cfg!(feature = "dev") { "com.ks.code.dev" } else { "com.ks.code" };
/// The extension's ID, which the public `key` in `extensions/chrome/manifest.json` fixes, or that in `dev.json`.
pub const EXTENSION_ID: &str = if cfg!(feature = "dev") { "mclcnfhpodjbidgcnahcnoefhjogijkc" } else { "ehlgbakgofnhhpojcepfiaphbcfkocaj" };
/// The name under which Chrome knows the program.
pub const HOST_NAME: &str = if cfg!(feature = "dev") { "com.ks.code.dev.browser" } else { "com.ks.code.browser" };

/// Whether Chrome started this program for our own extension. `args` is the whole command line. To be asked before
/// anything is read: Chrome gives the caller's origin as the first argument, and on Windows a window after it.
/// `black_box`: the ID stays in the program as text, by which `scripts/pack-archives.mjs` tells the variants apart.
pub fn called_by_ours(args: &[String]) -> bool {
    args.get(1).and_then(|a| a.strip_prefix("chrome-extension://")).and_then(|a| a.strip_suffix('/')) == Some(std::hint::black_box(EXTENSION_ID))
}

/// The file that tells Chrome where the program is and that only our extension may start it.
pub fn host_manifest(program: &str) -> serde_json::Value {
    serde_json::json!({
        "name": HOST_NAME,
        "description": "Karya Code: browser helper",
        "path": program,
        "type": "stdio",
        "allowed_origins": [format!("chrome-extension://{EXTENSION_ID}/")],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_extension_may_start_it() {
        let ours = format!("chrome-extension://{EXTENSION_ID}/");
        let called = |args: &[&str]| called_by_ours(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>());
        assert!(called(&["karya-browser", &ours]) && called(&["karya-browser", &ours, "--parent-window=0"]));
        let other = format!("chrome-extension://{}/", "a".repeat(32));
        for args in [&["karya-browser"][..], &["karya-browser", &other], &["karya-browser", "--parent-window=0", &ours], &["karya-browser", &format!("{ours}x")], &["karya-browser", ours.trim_end_matches('/')], &[]] {
            assert!(!called(args), "{args:?}");
        }
        assert_eq!(host_manifest("/x/karya-browser")["allowed_origins"], serde_json::json!([ours]));
    }
}
