//! `karya-logs <folder for its data>`: one request on the input, one answer on the output, both JSON, for the
//! project in the current folder.

use std::path::PathBuf;

fn main() {
    let Some(data) = std::env::args_os().nth(1).map(PathBuf::from) else {
        eprintln!("karya-logs is started by Karya Code");
        std::process::exit(2);
    };
    let done = serde_json::from_reader(std::io::stdin().lock())
        .map_err(std::io::Error::other)
        .and_then(|request| ks_code_logs::run(&std::env::current_dir()?, &data, request))
        .and_then(|answer| Ok(serde_json::to_string(&answer)?));
    match done {
        Ok(answer) => println!("{answer}"),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}
