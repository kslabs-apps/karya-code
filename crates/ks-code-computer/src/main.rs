//! `karya-computer --target-app <app> [--exclude-app <app>] [--allow-actions --log <file>]`: an MCP server over its
//! input and output. Started by Karya Code for one answer, and gone with it.

use ks_code_computer::journal::Journal;
use ks_code_computer::policy::Policy;
use ks_code_computer::server::{Server, Stop};

fn main() {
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
