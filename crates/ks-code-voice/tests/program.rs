//! The real program over its input and output.

use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn it_answers_each_line_and_ends_with_its_input() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_karya-voice")).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    input.write_all(b"nonsense\n{\"do\":\"load\",\"model\":\"m\",\"detector\":\"d\"}\n").unwrap();
    // Closed only after both answers are on their way: the end of the input cancels what is not done.
    let mut output = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut lines = [String::new(), String::new()];
    for line in &mut lines {
        std::io::BufRead::read_line(&mut output, line).unwrap();
    }
    drop(input);
    assert!(child.wait().unwrap().success());
    assert_eq!(lines[0], "{\"is\":\"problem\",\"id\":null,\"what\":\"message\"}\n");
    // There is no such file; without an engine it does not even look.
    let what = if cfg!(feature = "engine") { "model" } else { "engine" };
    assert_eq!(lines[1], format!("{{\"is\":\"problem\",\"id\":null,\"what\":\"{what}\"}}\n"));
}

#[test]
fn the_apps_side_starts_it_hears_it_and_ends_it() {
    use ks_code_voice::client::Client;
    use ks_code_voice::protocol::{Command, Language, Problem, Report, Why};

    let (to, said) = std::sync::mpsc::channel();
    let next = || said.recv_timeout(std::time::Duration::from_secs(60)).unwrap();
    let mut client = Client::start(std::path::Path::new(env!("CARGO_BIN_EXE_karya-voice")), move |r| drop(to.send(r))).unwrap();
    client.tell(&Command::Start { id: 1, language: Language::Hindi, words: "कार्य".into() }).unwrap();
    assert_eq!(next(), Some(Report::Problem { id: Some(1), what: Problem::NoModel }));
    assert_eq!(next(), Some(Report::Done { id: 1, why: Why::Failed }));
    drop(client);
    assert_eq!(next(), None);
    assert!(Client::start(std::path::Path::new("/nothing/here"), |_| {}).is_err());
}

/// With `KARYA_VOICE_APP`, a `Karya Voice.app` that was built, and `KARYA_VOICE_MODELS`: the system opens it as an app of
/// its own, it comes to the socket, and loads a model. Nothing listens here, so nobody is asked for the microphone.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "opens an app"]
fn the_system_opens_it_as_an_app() {
    use ks_code_voice::client::Client;
    use ks_code_voice::model::{DETECTOR, Model};
    use ks_code_voice::protocol::{Command, Report};

    let [app, models] = ["KARYA_VOICE_APP", "KARYA_VOICE_MODELS"].map(|v| std::path::PathBuf::from(std::env::var_os(v).expect(v)));
    let (to, said) = std::sync::mpsc::channel();
    let next = || said.recv_timeout(std::time::Duration::from_secs(60)).unwrap();
    let since = std::time::Instant::now();
    let mut client = Client::start(&app.join("Contents/MacOS/karya-voice"), move |r| drop(to.send(r))).unwrap();
    let opened = since.elapsed();
    client.tell(&Command::Load { model: models.join(Model::Turbo.file().name), detector: models.join(DETECTOR.name) }).unwrap();
    assert_eq!(next(), Some(Report::Ready));
    println!("opened in {} ms, ready in {} ms", opened.as_millis(), since.elapsed().as_millis());
    drop(client);
    assert_eq!(next(), None, "it ends with the app");
}
