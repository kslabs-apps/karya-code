//! `karya-browser`: Chrome starts it with the extension's origin, Karya Code with `--mcp`.

use std::io;
use std::process::ExitCode;

use ks_code_browser::{called_by_ours, host, link, mcp};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os().map(|a| a.to_string_lossy().into_owned()).collect();
    let done = if called_by_ours(&args) {
        link::folder().and_then(|f| host::serve(&mut io::stdin().lock(), io::stdout(), &f))
    } else if args.len() == 2 && args[1] == "--mcp" {
        mcp::serve(io::stdin().lock(), io::stdout().lock(), &|call| link::folder().and_then(|f| link::ask(&f, call)).unwrap_or_else(|_| link::Answer::Refused("no_host".into())))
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
