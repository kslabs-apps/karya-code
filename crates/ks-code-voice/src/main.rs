//! `karya-voice`: commands on the input, reports on the output (`specs/karya-voice.md`).
//!
//! `karya-voice --socket <path>` does the same over a socket where Karya Code waits. The Mac needs that, and there a
//! program in an app bundle, or signed with a certificate, takes nothing else: over its input and output it could not
//! tell who gives the commands.
//!
//! `karya-voice --check` only says that it runs here, and whether it has the engine: Karya Code asks that before it
//! keeps a new program. It reads nothing and opens no microphone, so it needs no check of who asks.
//!
//! `karya-voice --wav <file> <model> <detector> [auto|english|hindi|hinglish|sanskrit|any] [words]` writes down what is said in
//! a file instead, and how long it took, without any microphone.

mod microphone;

use std::path::Path;
use std::time::Instant;

use ks_code_voice::program::{Cutter, Engine, run};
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

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let done = match args[..] {
        #[cfg(target_os = "macos")]
        [] if is_the_app() => Err("karya-voice is opened by Karya Code".into()),
        [] => run(std::io::BufReader::new(std::io::stdin()), std::io::stdout().lock(), &mut Built::default(), &mut microphone::System::default()).map_err(|e| e.to_string()),
        #[cfg(target_os = "macos")]
        ["--socket", path] => over(Path::new(path)).map_err(|e| e.to_string()),
        ["--check"] => {
            println!("karya-voice {}", if cfg!(feature = "engine") { "engine" } else { "no-engine" });
            Ok(())
        }
        ["--wav", file, model, detector, ref more @ ..] => from_file(Path::new(file), Path::new(model), Path::new(detector), more),
        _ => Err("karya-voice is started by Karya Code".into()),
    };
    if let Err(e) = done {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

/// Inside `Karya Voice.app`, or signed as a build of the app's is.
#[cfg(target_os = "macos")]
fn is_the_app() -> bool {
    let bundle = std::env::current_exe().ok().and_then(|p| p.ancestors().nth(3).map(|a| a.extension().is_some_and(|e| e == "app")));
    bundle != Some(false) || ks_code_voice_wire::door::has_certificate()
}

#[cfg(target_os = "macos")]
fn over(socket: &Path) -> std::io::Result<()> {
    let stream = ks_code_voice::client::connect(socket)?;
    run(std::io::BufReader::new(stream.try_clone()?), stream, &mut Built::default(), &mut microphone::System::default())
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
    let first = since.elapsed();
    // Once more, as in the middle of a day: the first time also prepares the graphics chip.
    let since = Instant::now();
    for part in &parts {
        engine.text(part, language, words, &|| false).map_err(said)?;
    }
    eprintln!("load {} ms, cut {} ms, text {} ms, again {} ms, {} parts, {:.1} s of sound", loaded.as_millis(), cut.as_millis(), first.as_millis(), since.elapsed().as_millis(), parts.len(), sound.len() as f32 / 16000.0);
    Ok(())
}
