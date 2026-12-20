//! `karya-voice`: commands on the input, reports on the output (`specs/karya-voice.md`).
//!
//! `karya-voice --wav <file> <model> <detector> [auto|english|hindi|hinglish] [words]` writes down what is said in
//! a file instead, and how long it took, without any microphone.

use std::path::Path;
use std::time::Instant;

use ks_code_voice::program::{Cutter, Ear, Engine, Microphone, run};
use ks_code_voice::protocol::{Language, Problem};
use ks_code_voice::wav;

#[cfg(feature = "engine")]
type Built = ks_code_voice::whisper::Whisper;

/// A build without the engine.
#[cfg(not(feature = "engine"))]
#[derive(Default)]
struct Built(());

#[cfg(not(feature = "engine"))]
impl Engine for Built {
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

struct NoMicrophone;

impl Microphone for NoMicrophone {
    fn start(&mut self, _: Ear) -> Result<(), Problem> {
        Err(Problem::NoMicrophone)
    }
    fn stop(&mut self) {}
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let done = match args[..] {
        [] => run(std::io::BufReader::new(std::io::stdin()), std::io::stdout().lock(), &mut Built::default(), &mut NoMicrophone).map_err(|e| e.to_string()),
        ["--wav", file, model, detector, ref more @ ..] => from_file(Path::new(file), Path::new(model), Path::new(detector), more),
        _ => Err("karya-voice is started by Karya Code".into()),
    };
    if let Err(e) = done {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

fn from_file(file: &Path, model: &Path, detector: &Path, more: &[&str]) -> Result<(), String> {
    let said = |p: Problem| format!("{p:?}");
    let language = more.first().map_or(Ok(Language::Auto), |l| serde_json::from_value((*l).into())).map_err(|e| e.to_string())?;
    let words = more.get(1).copied().unwrap_or_default();
    let sound = wav::read(file).map_err(|e| e.to_string())?;
    let mut engine = Built::default();
    let since = Instant::now();
    engine.load(model, detector).map_err(said)?;
    let loaded = since.elapsed();
    engine.begin();
    let (mut cutter, since) = (Cutter::default(), Instant::now());
    let (mut parts, _) = cutter.push(&sound, |frame| engine.speech(frame));
    parts.extend(cutter.take());
    let cut = since.elapsed();
    let since = Instant::now();
    for part in &parts {
        println!("{}", engine.text(part, language, words, &|| false).map_err(said)?);
    }
    eprintln!("load {} ms, cut {} ms, text {} ms, {} parts, {:.1} s of sound", loaded.as_millis(), cut.as_millis(), since.elapsed().as_millis(), parts.len(), sound.len() as f32 / 16000.0);
    Ok(())
}
