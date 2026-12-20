//! `karya-computer --target-app <app> [--exclude-app <app>] [--allow-actions --log <file>]`: an MCP server over its
//! input and output. Started by Karya Code for one answer, and gone with it.
//!
//! `karya-computer --look-at <path>` is for the page in Settings: which app that is, and whether it is one that is
//! never operated. It says so in one line of JSON and ends. No app is started or asked anything.

use ks_code_computer::journal::Journal;
use ks_code_computer::policy::Policy;
use ks_code_computer::server::{Server, Stop};

/// The id to grant an app by, from where it is, and whether it is a browser.
fn app_at(path: &std::path::Path) -> Option<(String, bool)> {
    #[cfg(target_os = "macos")]
    return ks_code_computer::mac::about(path);
    #[cfg(not(target_os = "macos"))]
    return (path.is_absolute() && path.is_file() && path.extension()?.eq_ignore_ascii_case("exe")).then(|| Some((path.to_str()?.to_owned(), false)))?;
}

fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if let [option, path] = &args[..]
        && option == "--look-at"
    {
        let found = app_at(path.as_ref());
        println!("{}", serde_json::json!({ "app": found.as_ref().map(|f| &f.0), "never": found.as_ref().and_then(|(id, browser)| ks_code_computer::policy::refused(id, *browser)) }));
        return;
    }
    let done = Policy::of(std::env::args().skip(1)).and_then(|policy| {
        let journal = policy.log.as_deref().map_or(Ok(Journal::none()), Journal::open).map_err(|e| format!("the log cannot be opened: {e}"))?;
        #[cfg(target_os = "macos")]
        let desktop = {
            use ks_code_computer::mac::{Mac, elevated};
            if elevated() {
                return Err("it does not run as administrator".into());
            }
            Mac::new().ok_or("the system gave no accessibility")?
        };
        #[cfg(not(target_os = "macos"))]
        let desktop = ks_code_computer::desktop::Nowhere;
        Server::new(desktop, policy, journal, Stop::default()).serve(std::io::stdin().lock(), std::io::stdout().lock()).map_err(|e| e.to_string())
    });
    if let Err(why) = done {
        eprintln!("karya-computer: {why}");
        std::process::exit(2);
    }
}
