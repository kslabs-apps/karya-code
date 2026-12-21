use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

const ROLE: &str = "KARYA_TEST_ROLE";
const SOCKET: &str = "KARYA_TEST_SOCKET";

#[test]
fn without_a_certificate_only_a_dev_program_takes_a_name() {
    let leaf = "a".repeat(40);
    let with = format!("identifier \"com.ks.code\" and certificate leaf = H\"{leaf}\"");
    assert_eq!((requirement("com.ks.code", Some(&leaf), true), requirement("com.ks.code", Some(&leaf), false)), (Some(with.clone()), Some(with)));
    assert_eq!((requirement("com.ks.code", None, false), requirement("com.ks.code.dev", None, true)), (None, Some("identifier \"com.ks.code.dev\"".into())));
    assert_eq!(requirement("a\" or anchor apple or identifier \"b", Some(&leaf), false), None, "a name is only a name");
}

#[test]
fn both_know_the_others_name() {
    for (app, voice) in [("com.ks.code", "com.ks.code.voice"), ("com.ks.code.dev", "com.ks.code.voice.dev")] {
        assert_eq!(voice_of(app), voice);
        assert_eq!(app_of(voice).as_deref(), Some(app));
    }
    assert_eq!(app_of("com.ks.code"), None);
    assert_eq!(app_of("com.ks.code.dev"), None);
}

#[test]
fn the_longest_name_passes_and_nothing_without_a_name() {
    let (one, two) = (Door::open().unwrap(), Door::open().unwrap());
    let mut line = vec![b'x'; LONGEST];
    line[LONGEST - 1] = b'y';
    let at = two.name().to_owned();
    std::thread::scope(|s| {
        s.spawn(|| one.send(&at, &line).unwrap());
        assert_eq!(two.hear(Some("!anchor apple")).map(|(l, _)| l.len()), Some(LONGEST));
    });
    assert!(one.send("karya-voice-nobody", b"x").is_err());
    drop(two);
    assert!(one.send(&at, b"x").is_err(), "a name goes with its door");
}

/// The token that the system writes behind a message is the one that the socket names for the same process.
#[test]
fn the_socket_and_the_door_name_the_same_process() {
    let (one, two) = UnixStream::pair().unwrap();
    let (a, b) = (Door::open().unwrap(), Door::open().unwrap());
    a.send(b.name(), b"x").unwrap();
    let (_, token) = b.hear(Some("!anchor apple")).unwrap();
    assert_eq!(peer(&one).unwrap(), token);
    assert_eq!(peer(&two).unwrap(), token);
}

/// A copy of this test program, signed ad hoc with a name, as a DEV build without a certificate is.
fn signed(name: &str) -> PathBuf {
    let here = std::env::current_exe().unwrap();
    let copy = std::env::temp_dir().join(format!("kv-door-{}-{name}", std::process::id()));
    std::fs::copy(&here, &copy).unwrap();
    let done = Command::new("/usr/bin/codesign").args(["-f", "-s", "-", "-o", "runtime", "-i", name]).arg(&copy).stderr(Stdio::null()).status().unwrap();
    assert!(done.success());
    copy
}

fn role_command(program: &Path, role: &str, socket: &Path) -> Command {
    let name = "door::tests::each_side_believes_only_the_other";
    let mut command = Command::new(program);
    command.args(["--exact", name, "--nocapture", "--test-threads", "1"]).env(ROLE, role).env(SOCKET, socket).stdout(Stdio::piped()).stderr(Stdio::null());
    command
}

fn role(program: &Path, role: &str, socket: &Path) -> Child {
    role_command(program, role, socket).spawn().unwrap()
}

/// What a role says from `wanted` on, in the first line that has it: the test's own words may stand before it.
fn says(child: &mut Child, wanted: &str) -> String {
    let mut lines = BufReader::new(child.stdout.as_mut().unwrap()).lines();
    lines.find_map(|l| l.ok().and_then(|l| l.find(wanted).map(|at| l[at..].to_owned()))).unwrap_or_default()
}

/// What each role does, in a program of its own.
fn act(role: &str, socket: &Path) {
    match role {
        "app" => {
            let waits = UnixListener::bind(socket).unwrap();
            println!("WAITING");
            let (mut stream, _) = waits.accept().unwrap();
            println!("APP {}", app_side(&mut stream).map_or_else(|e| e.to_string(), |()| "OK".into()));
            let _ = stream.read(&mut [0]);
        }
        "voice" => {
            let stream = UnixStream::connect(socket).unwrap();
            println!("VOICE {}", voice_side(&stream).map_or_else(|e| e.to_string(), |()| "OK".into()));
        }
        // Goes to the app itself and lets a genuine karya-voice answer at the app's door from a socket of its own.
        "relay" => {
            let mut app = UnixStream::connect(socket).unwrap();
            let mut line = Vec::new();
            BufReader::new(&mut app).read_until(b'\n', &mut line).unwrap();
            let own = socket.with_extension("relay");
            let waits = UnixListener::bind(&own).unwrap();
            let mut voice = self::role(Path::new(&std::env::var_os("KARYA_TEST_VOICE").unwrap()), "voice", &own);
            let (mut to, _) = waits.accept().unwrap();
            to.write_all(&line).unwrap();
            println!("{}", says(&mut voice, "VOICE"));
            voice.wait().unwrap();
        }
        _ => unreachable!(),
    }
}

/// The app and karya-voice, each a copy of this program signed with its name: they work together. Another program in
/// either place is refused, and so is a genuine karya-voice that answers for a program in the middle.
#[test]
fn each_side_believes_only_the_other() {
    if let Ok(role) = std::env::var(ROLE) {
        act(&role, Path::new(&std::env::var_os(SOCKET).unwrap()));
        std::process::exit(0);
    }
    let [app, voice, other] = ["com.ks.code.dev", "com.ks.code.voice.dev", "com.ks.other.dev"].map(signed);
    let unsigned = std::env::current_exe().unwrap();
    let folder = std::env::temp_dir().join(format!("kv-door-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let _gone = Gone(vec![app.clone(), voice.clone(), other.clone(), folder.clone()]);
    for (n, (as_app, as_voice, relay, app_said, voice_said)) in [
        (&app, &voice, false, "APP OK", "VOICE OK"),
        (&app, &other, false, "APP this is not karya-voice", ""),
        (&app, &unsigned, false, "APP this is not karya-voice", ""),
        (&app, &app, false, "APP this is not karya-voice", ""),
        (&other, &voice, false, "", "VOICE this is not Karya Code"),
        (&unsigned, &voice, false, "", "VOICE this is not Karya Code"),
        (&app, &voice, true, "APP this is not karya-voice", "VOICE this is not Karya Code"),
    ]
    .into_iter()
    .enumerate()
    {
        let socket = folder.join(format!("{n}"));
        let mut a = role(as_app, "app", &socket);
        assert_eq!(says(&mut a, "WAITING"), "WAITING");
        let mut v = if relay {
            // The relay is no app, and it starts the genuine karya-voice behind it.
            let mut relay = role_command(&unsigned, "relay", &socket);
            relay.env("KARYA_TEST_VOICE", as_voice).spawn().unwrap()
        } else {
            role(as_voice, "voice", &socket)
        };
        let said_voice = says(&mut v, "VOICE");
        v.wait().unwrap();
        let said_app = says(&mut a, "APP");
        a.kill().unwrap();
        a.wait().unwrap();
        // A side that refused first leaves the other waiting in vain, which then says no more than that.
        if !app_said.is_empty() {
            assert_eq!(said_app, app_said, "case {n}");
        }
        if !voice_said.is_empty() {
            assert_eq!(said_voice, voice_said, "case {n}");
        }
        assert!(!(said_app == "APP OK" && said_voice == "VOICE OK") || n == 0, "case {n}: {said_app}, {said_voice}");
    }
}

/// What a test made goes, also when it fails.
struct Gone(Vec<PathBuf>);

impl Drop for Gone {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = std::fs::remove_file(path).or_else(|_| std::fs::remove_dir_all(path));
        }
    }
}
