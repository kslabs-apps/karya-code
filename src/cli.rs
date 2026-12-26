//! `karya` on macOS: the app's own program under another name, so that the Keychain, which ties an entry to the
//! exact build, never asks again after an update. The command itself is in `ks-code-cli`; this asks gpui for the
//! ledger's key, and that needs no window. Windows has a small program of its own (`crates/ks-code-cli`).

use gpui::{App, AsyncApp, WindowingRequest};
use ks_code_cli::cli::{Opened, begin, failed, language, start, talk};

pub use ks_code_cli::cli::{is_command, said};

use crate::keys::{Keys, NoKey};

pub fn run() -> ! {
    let wish = start();
    // The system's key store is asked through gpui, as the app does; it needs no window for that.
    let app = gpui_platform::application();
    let app = if cfg!(target_os = "macos") { app.with_windowing(WindowingRequest::Headless) } else { app };
    app.run(move |cx: &mut App| {
        cx.spawn(async move |cx| {
            let l = language();
            match open(cx).await {
                // Away from this thread: the system may want something from it meanwhile.
                Ok(opened) => drop(std::thread::spawn(move || std::process::exit(talk(opened, wish, l)))),
                Err(wrong) => failed(l, wrong),
            }
        })
        .detach();
    });
    std::process::exit(0)
}

async fn open(cx: &AsyncApp) -> Result<Opened, (&'static str, String)> {
    let begun = begin()?;
    let asking = async || eprintln!("{}", language().text("key.asking"));
    let key = Keys::System.key_for(&begun.locked, asking, cx).await.map_err(NoKey::said)?;
    let opened = begun.open(&key)?;
    Keys::System.opened(&opened.ledger, key)();
    Ok(opened)
}
