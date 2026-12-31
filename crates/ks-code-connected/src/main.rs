//! `karya-connected`: one JSON text a line from the app, one a line back. The end of the input is the end
//! of the program.
#![forbid(unsafe_code)]

use std::io::{BufRead, Read, Write, stdin, stdout};
use std::process::ExitCode;

use ks_code_connected::node::{Node, Pace};
use ks_code_connected_wire::{FromProgram, LARGEST_MESSAGE, ToProgram, Trouble};
use zeroize::Zeroize;

/// A message of the largest size, and the words around it.
const LONGEST_LINE: u64 = LARGEST_MESSAGE as u64 + 4096;

fn say(said: FromProgram) {
    let Ok(mut line) = serde_json::to_vec(&said) else { return };
    line.push(b'\n');
    let mut out = stdout().lock();
    let written = out.write_all(&line).and_then(|()| out.flush());
    line.zeroize();
    if written.is_err() {
        std::process::exit(0); // the app is gone
    }
}

/// The next line, none at the end of the input.
fn line(input: &mut impl BufRead) -> Result<Option<ToProgram>, Trouble> {
    let mut line = Vec::new();
    let read = input.take(LONGEST_LINE).read_until(b'\n', &mut line);
    let said = match read {
        Ok(0) | Err(_) => Ok(None),
        Ok(_) => serde_json::from_slice(&line).map(Some).map_err(|_| Trouble::BadStart),
    };
    line.zeroize();
    said
}

fn run(app_v2: bool) -> Result<(), Trouble> {
    if app_v2 {
        say(FromProgram::Talks { version: 2 });
    }
    let mut input = stdin().lock();
    let Some(first) = line(&mut input)? else { return Ok(()) };
    let node = Node::start_app(first, Pace::default(), app_v2, Box::new(say))?;
    while let Some(said) = line(&mut input)? {
        node.hear(said)?;
    }
    node.end();
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // The app's look at a program it has just installed (src/extensions.rs): its name and version, and nothing else.
    if args.first().is_some_and(|a| a == "--check") {
        println!("karya-connected {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    let app_v2 = args.iter().any(|a| a == "--app=2");
    match run(app_v2) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            say(FromProgram::Failed { why });
            ExitCode::FAILURE
        }
    }
}
