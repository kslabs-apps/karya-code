//! `karya-browser`: Chrome starts it with the extension's origin, Karya Code with `--mcp`.

use std::io;
use std::process::ExitCode;

use ks_code_browser::{called_by_ours, host, link, mcp};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os().map(|a| a.to_string_lossy().into_owned()).collect();
    let done = if called_by_ours(&args) {
        link::folder().and_then(|f| host::serve(&mut io::stdin().lock(), io::stdout(), &f))
    } else if (args.len() == 2 || args.len() == 4 && args[2] == "--answer") && args[1] == "--mcp" {
        // Which answer it belongs to: the app approves a call for one answer alone. Without it every call is refused.
        let answer = args.get(3).map_or("", String::as_str);
        mcp::serve(io::stdin().lock(), io::stdout().lock(), &|call| link::folder().and_then(|f| link::ask(&f, answer, call)).unwrap_or_else(|_| link::Answer::Refused("no_host".into())))
    } else {
        eprintln!("karya-browser is started by Karya Code and by its Chrome extension");
        return ExitCode::from(2);
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("karya-browser: {e}");
            ExitCode::FAILURE
        }
    }
}
