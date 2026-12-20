//! `karya-voice`: commands on the input, reports on the output (`specs/karya-voice.md`). The engine and the
//! microphones are not built yet, so every model is refused.

use std::path::Path;

use ks_code_voice::program::{Ear, Engine, Microphone, run};
use ks_code_voice::protocol::{Language, Problem};

struct NotYet;

impl Engine for NotYet {
    fn load(&mut self, _: &Path, _: &Path) -> Result<(), Problem> {
        Err(Problem::Engine)
    }
    fn speech(&mut self, _: &[f32]) -> f32 {
        0.0
    }
    fn text(&mut self, _: &[f32], _: Language, _: &str, _: &dyn Fn() -> bool) -> Result<String, Problem> {
        Err(Problem::Engine)
    }
}

struct None;

impl Microphone for None {
    fn start(&mut self, _: Ear) -> Result<(), Problem> {
        Err(Problem::NoMicrophone)
    }
    fn stop(&mut self) {}
}

fn main() {
    if let Err(e) = run(std::io::BufReader::new(std::io::stdin()), std::io::stdout().lock(), &mut NotYet, &mut None) {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
