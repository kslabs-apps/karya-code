//! `karya-codesweep`: one-shot JSON CLI. Reads a request on stdin, writes the response on stdout, and exits.
//! With `--check`, prints its name and version and exits immediately (used by extension installation).

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--check") {
        println!("karya-codesweep {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let done = serde_json::from_reader(std::io::stdin().lock())
        .map_err(std::io::Error::other)
        .and_then(|req| {
            let resp = ks_code_codesweep::run(req);
            serde_json::to_string(&resp).map_err(std::io::Error::other)
        });
    match done {
        Ok(json) => println!("{json}"),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}
