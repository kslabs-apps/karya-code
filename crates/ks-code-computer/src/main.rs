//! `karya-computer --target-app <app> [--exclude-app <app>] [--allow-actions --log <file>] [--language en|hi]`: an
//! MCP server over its input and output. Started by Karya Code for one answer, and gone with it.
//!
//! `karya-computer --look-at <path>` is for the page in Settings: which app that is, and whether it is one that is
//! never operated. It says so in one line of JSON and ends. No app is started or asked anything.
//! `karya-computer --permission [--target-app <app>]` says in the same way whether the system permits it, and for which
//! of these apps.

use ks_code_computer::policy;

/// The id of an app, from where it is, and whether it is a browser.
fn app_at(path: &std::path::Path) -> Option<(String, bool)> {
    #[cfg(target_os = "macos")]
    return ks_code_computer::mac::about(path);
    #[cfg(not(target_os = "macos"))]
    return (path.is_absolute() && path.is_file() && path.extension()?.eq_ignore_ascii_case("exe")).then(|| Some((path.to_str()?.to_owned(), false)))?;
}

/// What to grant it by: the id, and on the Mac who signed it, because anybody can write an id into an app.
fn chosen(id: &str, path: &std::path::Path) -> String {
    #[cfg(target_os = "macos")]
    if let Some(signer) = ks_code_computer::mac_peer::signer_at(path) {
        return format!("{id}@{signer}");
    }
    let _ = path;
    id.to_owned()
}

fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if let [option, path] = &args[..]
        && option == "--look-at"
    {
        let found = app_at(path.as_ref());
        println!("{}", serde_json::json!({ "app": found.as_ref().map(|f| chosen(&f.0, path.as_ref())), "never": found.as_ref().and_then(|(id, browser)| policy::refused(id, *browser)) }));
        return;
    }
    if let Err(why) = run() {
        eprintln!("karya-computer: {why}");
        std::process::exit(2);
    }
}

#[cfg(not(target_os = "macos"))]
fn run() -> Result<(), String> {
    // Windows asks the person for none.
    if std::env::args().nth(1).is_some_and(|a| a == "--permission") {
        println!("{}", serde_json::json!({ "permission": cfg!(windows), "apps": {} }));
        return Ok(());
    }
    use ks_code_computer::journal::Journal;
    use ks_code_computer::server::{Server, Stop};

    let policy = policy::Policy::of(std::env::args().skip(1))?;
    let (journal, stop) = (Journal::of(&policy)?, Stop::default());
    #[cfg(windows)]
    let desktop = {
        if ks_code_computer::win::elevated() {
            return Err("it does not run as administrator".into());
        }
        ks_code_computer::win::Win::new(stop.clone(), policy.language)?
    };
    #[cfg(not(windows))]
    let desktop = ks_code_computer::desktop::Nowhere;
    Server::new(desktop, policy, journal, stop).serve(std::io::stdin().lock(), std::io::stdout().lock()).map_err(|e| e.to_string())
}

#[cfg(target_os = "macos")]
fn run() -> Result<(), String> {
    ks_code_computer::mac_app::run(std::env::args().skip(1).collect())
}
