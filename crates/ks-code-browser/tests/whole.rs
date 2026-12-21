//! The program as it runs: this test is Chrome and the extension on one side, and Karya Code on the other.

use std::cell::RefCell;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

const A: &str = "https://a.example";
const APP_ID: &str = ks_code_browser::APP_ID;
/// The app's program under its own name in another folder.
const COPY: &str = "copy";

/// A home folder of its own, with a short path: a socket's must not be long.
struct Home(PathBuf, RefCell<Option<App>>);

impl Home {
    fn new() -> Home {
        static LAST: AtomicU32 = AtomicU32::new(0);
        let base = if cfg!(windows) { std::env::temp_dir() } else { "/tmp".into() };
        let path = base.join(format!("kb-{}-{}", std::process::id(), LAST.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir(&path).unwrap();
        Home(path, RefCell::default())
    }

    fn browser(&self) -> PathBuf {
        self.0.join(if cfg!(windows) { "" } else { "Library/Application Support" }).join(ks_code_browser::APP_ID).join("browser")
    }

    fn place(&self) -> Value {
        serde_json::from_slice(&std::fs::read(self.browser().join("host.json")).unwrap()).unwrap()
    }

    /// Says as `who` that the person said yes to this call, and gives what came of it.
    fn approve(&self, who: &str, answer: &str, tool: &str, arguments: &Value) -> String {
        let mut app = self.1.borrow_mut();
        if app.as_ref().is_none_or(|a| a.who != who) {
            *app = Some(App::new(self, who));
        }
        app.as_mut().unwrap().approve(answer, tool, arguments)
    }

    fn yes(&self, answer: &str, tool: &str, arguments: &Value) {
        assert_eq!(self.approve(APP_ID, answer, tool, arguments), "yes");
    }

    fn program(&self, args: &[&str]) -> Child {
        let root = std::env::var_os("SYSTEMROOT").map(|r| ("SYSTEMROOT", r));
        let place = if cfg!(windows) { "LOCALAPPDATA" } else { "HOME" };
        Command::new(self.installed()).args(args).env_clear().envs(root).env(place, &self.0).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap()
    }

    /// The program where the app installs it, and signed as it is when there is no certificate.
    fn installed(&self) -> PathBuf {
        let program = self.browser().with_file_name("extensions").join("karya-browser").join(format!("karya-browser{}", std::env::consts::EXE_SUFFIX));
        if !program.exists() {
            std::fs::create_dir_all(program.parent().unwrap()).unwrap();
            // On another computer than the one that built this, it is somewhere else.
            std::fs::copy(std::env::var_os("KARYA_TEST_PROGRAM").unwrap_or_else(|| env!("CARGO_BIN_EXE_karya-browser").into()), &program).unwrap();
            sign(&program, ks_code_browser::HOST_NAME);
        }
        program
    }

    /// The extension, not yet connected.
    fn chrome(&self) -> Chrome {
        let mut child = self.program(&[&format!("chrome-extension://{}/", ks_code_browser::EXTENSION_ID)]);
        Chrome { input: child.stdin.take(), output: child.stdout.take().unwrap(), child }
    }

    /// The extension with one tab given.
    fn given(&self) -> Chrome {
        let mut chrome = self.chrome();
        chrome.say(json!({ "type": "hello", "v": 1 }));
        assert_eq!(chrome.hear(), Some(json!({ "type": "welcome", "v": 1 })));
        chrome.say(json!({ "type": "state", "sites": [A], "tabs": [{ "id": 7, "site": A, "title": "A page" }], "stopped": false }));
        // The state has no answer. It is there when the tab is listed.
        while !Karya::new(self).call("tabs", json!({})).1.contains("tab 7") {}
        chrome
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        self.1.take();
        assert!(self.0.file_name().unwrap().to_str().unwrap().starts_with("kb-"));
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Chrome {
    child: Child,
    input: Option<ChildStdin>,
    output: ChildStdout,
}

impl Chrome {
    fn raw(&mut self, bytes: &[u8]) {
        let _ = self.input.as_mut().unwrap().write_all(bytes);
    }

    fn say(&mut self, message: Value) {
        let body = message.to_string();
        self.raw(&[&(body.len() as u32).to_ne_bytes(), body.as_bytes()].concat());
    }

    fn hear(&mut self) -> Option<Value> {
        let mut length = [0; 4];
        self.output.read_exact(&mut length).ok()?;
        let mut body = vec![0; u32::from_ne_bytes(length) as usize];
        self.output.read_exact(&mut body).unwrap();
        Some(serde_json::from_slice(&body).unwrap())
    }

    /// Closes the connection as Chrome does, and waits for the program's end.
    fn close(&mut self) -> bool {
        self.input = None;
        self.child.wait().unwrap().success()
    }
}

impl Drop for Chrome {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn sign(program: &Path, name: &str) {
    if cfg!(target_os = "macos") {
        let done = Command::new("/usr/bin/codesign").args(["--force", "--sign", "-", "--options", "runtime", "-i", name]).arg(program).stderr(Stdio::null()).status().unwrap();
        assert!(done.success());
    }
}

/// `examples/app.rs`: the window of Karya Code, after the person's yes. It is signed as `who`, with no certificate,
/// and on Windows it lies where the app is installed, or beside it.
struct App {
    who: String,
    child: Child,
    lines: BufReader<ChildStdout>,
}

impl App {
    fn new(home: &Home, who: &str) -> App {
        let built = std::env::var_os("KARYA_TEST_APP").map_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_karya-browser")).with_file_name("examples").join(format!("app{}", std::env::consts::EXE_SUFFIX)), PathBuf::from);
        let folder = home.0.join(if who == COPY { "elsewhere" } else if !cfg!(windows) { "app" } else if cfg!(feature = "dev") { "Karya Code DEV" } else { "Karya Code" });
        std::fs::create_dir_all(&folder).unwrap();
        let program = folder.join(if cfg!(unix) { who } else if who == APP_ID || who == COPY { "ks-code.exe" } else { "other.exe" });
        if !program.exists() {
            std::fs::copy(built, &program).unwrap();
            sign(&program, who);
        }
        let place = if cfg!(windows) { "LOCALAPPDATA" } else { "HOME" };
        let mut child = Command::new(program).env(place, &home.0).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        App { who: who.into(), lines: BufReader::new(child.stdout.take().unwrap()), child }
    }

    fn approve(&mut self, answer: &str, tool: &str, arguments: &Value) -> String {
        self.say(json!({ "answer": answer, "tool": tool, "arguments": arguments }))
    }

    fn say(&mut self, what: Value) -> String {
        writeln!(self.child.stdin.as_mut().unwrap(), "{what}").unwrap();
        let mut line = String::new();
        self.lines.read_line(&mut line).unwrap();
        line.trim_end().into()
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Karya Code with the program as one of its servers, for one answer. The person says yes to each call.
struct Karya<'a> {
    home: &'a Home,
    child: Child,
    lines: BufReader<ChildStdout>,
}

impl Karya<'_> {
    fn new(home: &Home) -> Karya<'_> {
        Karya::of(home, &["--mcp", "--answer", "one"])
    }

    fn of<'a>(home: &'a Home, args: &[&str]) -> Karya<'a> {
        let mut child = home.program(args);
        Karya { home, lines: BufReader::new(child.stdout.take().unwrap()), child }
    }

    fn send(&mut self, name: &str, arguments: Value) {
        self.home.approve(APP_ID, "one", name, &arguments);
        self.send_alone(name, arguments);
    }

    /// Without a yes.
    fn send_alone(&mut self, name: &str, arguments: Value) {
        writeln!(self.child.stdin.as_mut().unwrap(), "{}", json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": arguments } })).unwrap();
    }

    fn answer(&mut self) -> (bool, String) {
        let mut line = String::new();
        self.lines.read_line(&mut line).unwrap();
        let said: Value = serde_json::from_str(&line).unwrap();
        (said["result"]["isError"] == false, said["result"]["content"][0]["text"].as_str().unwrap().to_owned())
    }

    fn call(&mut self, name: &str, arguments: Value) -> (bool, String) {
        self.send(name, arguments);
        self.answer()
    }

    fn call_alone(&mut self, name: &str, arguments: Value) -> (bool, String) {
        self.send_alone(name, arguments);
        self.answer()
    }
}

impl Drop for Karya<'_> {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
#[cfg_attr(not(any(windows, feature = "dev")), ignore = "only a DEV program believes an app that no certificate signed")]
fn a_page_is_read_from_the_model_to_the_extension_and_back() {
    let home = Home::new();
    let mut karya = Karya::new(&home);
    let (good, text) = karya.call("tabs", json!({}));
    assert!(!good && text.contains("click the Karya Code icon"), "{text}");
    assert!(!home.browser().exists(), "the app's side makes nothing");

    let mut chrome = home.given();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |name: &str| std::fs::metadata(home.browser().join(name)).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(""), mode("host.sock"), mode("host.json")), (0o700, 0o600, 0o600));
    }
    let before = home.place();
    assert_eq!(before["key"].as_str().unwrap().len(), 64);
    let (good, text) = karya.call("tabs", json!({}));
    assert!(good && text.contains(r#"tab 7, site https://a.example, titled "A page""#), "{text}");
    assert_ne!(before["key"], home.place()["key"], "each key is for one call");

    karya.send("read", json!({ "tab": 7, "site": A }));
    let asked = chrome.hear().unwrap();
    assert_eq!(asked["call"], json!({ "tool": "read", "tab": 7, "site": A, "tree": false }));
    chrome.say(json!({ "type": "done", "id": asked["id"], "result": { "text": "नमस्ते\nline", "cut": false } }));
    let (good, text) = karya.answer();
    assert!(good && text.ends_with("\n\nनमस्ते\nline"), "{text}");

    karya.send("read", json!({ "tab": 7, "site": A, "tree": true }));
    let asked = chrome.hear().unwrap();
    chrome.say(json!({ "type": "refused", "id": asked["id"], "why": "person_sign_in" }));
    let (good, text) = karya.answer();
    assert!(!good && text.contains("signing in"), "{text}");

    // What was not given never reaches the extension: the next thing it hears is the call after these.
    for (tab, site) in [(8, A), (7, "https://b.example")] {
        assert!(!karya.call("read", json!({ "tab": tab, "site": site })).0);
    }
    karya.send("read", json!({ "tab": 7, "site": A }));
    assert_eq!(chrome.hear().unwrap()["id"], 3);

    // The person presses Stop: Chrome closes the connection, also while something waits.
    assert!(chrome.close());
    assert!(!karya.answer().0);
    let left: Vec<_> = std::fs::read_dir(home.browser()).unwrap().map(|f| f.unwrap().file_name()).collect();
    assert_eq!(left, ["lock"]);
    assert!(!karya.call("tabs", json!({})).0);
}

#[cfg(unix)]
#[test]
#[cfg_attr(not(any(windows, feature = "dev")), ignore = "only a DEV program believes an app that no certificate signed")]
fn without_the_key_of_now_nothing_is_done() {
    let home = Home::new();
    let mut chrome = home.given();
    let place = home.place();
    let ask = |line: String| {
        let mut stream = std::os::unix::net::UnixStream::connect(place["at"].as_str().unwrap()).unwrap();
        // The host hangs up in the middle of what is too long.
        let _ = stream.write_all(line.as_bytes()).and_then(|()| stream.shutdown(std::net::Shutdown::Write));
        let mut answer = String::new();
        let _ = stream.read_to_string(&mut answer);
        answer
    };
    let read = json!({ "tool": "read", "tab": 7, "site": A });
    let with = |key: &str| format!("{}\n", json!({ "key": key, "answer": "one", "wish": { "call": read } }));
    home.yes("one", "tabs", &json!({}));
    let place = home.place();
    let key = place["key"].as_str().unwrap();
    for line in [with(""), with(&"0".repeat(64)), with(&key[..63]), with(&format!("{key}0"))] {
        assert_eq!(ask(line), "{\"refused\":\"key\"}\n");
    }
    for line in [String::new(), "\n".into(), format!("{}\n", json!({ "answer": "one", "wish": { "call": read } })), with(key).trim_end().into(), "x".repeat(300 << 10)] {
        assert_eq!(ask(line), "");
    }
    assert_eq!(home.place(), place, "a wrong key spends nothing");
    assert_eq!(ask(format!("{}\n", json!({ "key": key, "answer": "one", "wish": { "call": { "tool": "tabs" } } }))).matches("A page").count(), 1);
    assert_eq!(ask(with(key)), "{\"refused\":\"key\"}\n", "the same key a second time");
    // The extension heard of none of it.
    let mut karya = Karya::new(&home);
    karya.send("read", json!({ "tab": 7, "site": A }));
    assert_eq!(chrome.hear().unwrap()["id"], 1);
}

#[test]
#[cfg_attr(not(any(windows, feature = "dev")), ignore = "only a DEV program believes an app that no certificate signed")]
fn many_callers_at_once_each_get_their_own_answer() {
    let home = Home::new();
    let mut chrome = home.given();
    let mut all: Vec<Karya> = (0..12).map(|_| Karya::new(&home)).collect();
    for (i, karya) in all.iter_mut().enumerate() {
        karya.send("read", json!({ "tab": 7, "site": A, "tree": i % 2 == 0 }));
    }
    let mut asked: Vec<Value> = (0..12).map(|_| chrome.hear().unwrap()).collect();
    asked.reverse();
    for call in asked {
        chrome.say(json!({ "type": "done", "id": call["id"], "result": { "text": format!("tree {}", call["call"]["tree"]) } }));
    }
    for (i, karya) in all.iter_mut().enumerate() {
        assert!(karya.answer().1.ends_with(&format!("tree {}", i % 2 == 0)));
    }
}

#[test]
#[cfg_attr(not(any(windows, feature = "dev")), ignore = "only a DEV program believes an app that no certificate signed")]
fn a_caller_that_leaves_takes_its_call_back() {
    let home = Home::new();
    let mut chrome = home.given();
    let mut karya = Karya::new(&home);
    karya.send("read", json!({ "tab": 7, "site": A }));
    let id = chrome.hear().unwrap()["id"].clone();
    drop(karya);
    assert_eq!(chrome.hear().unwrap(), json!({ "type": "cancel", "id": id }));
    chrome.say(json!({ "type": "done", "id": id, "result": {} }));
    assert!(Karya::new(&home).call("tabs", json!({})).0, "a late answer harms nothing");
}

#[test]
#[cfg_attr(not(any(windows, feature = "dev")), ignore = "only a DEV program believes an app that no certificate signed")]
fn one_host_at_a_time_and_what_a_killed_one_left_is_replaced() {
    let home = Home::new();
    let mut first = home.given();
    let mut second = home.chrome();
    second.say(json!({ "type": "hello", "v": 1 }));
    assert_eq!(second.hear(), Some(json!({ "type": "busy" })));
    assert!(second.hear().is_none() && second.close());
    assert!(Karya::new(&home).call("tabs", json!({})).0, "the first one goes on");
    first.child.kill().unwrap();
    first.child.wait().unwrap();
    assert!(home.browser().join("host.sock").exists() == cfg!(unix) && home.browser().join("host.json").exists());
    assert!(!Karya::new(&home).call("tabs", json!({})).0);
    home.given();
}

#[cfg(unix)]
#[test]
fn a_folder_that_others_can_open_is_not_used() {
    let home = Home::new();
    std::fs::create_dir_all(home.browser()).unwrap();
    std::fs::set_permissions(home.browser(), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let mut chrome = home.chrome();
    chrome.say(json!({ "type": "hello", "v": 1 }));
    assert!(chrome.hear().is_none() && !chrome.close());
    assert_eq!(std::fs::read_dir(home.browser()).unwrap().count(), 0);
}

#[test]
#[cfg_attr(not(any(windows, feature = "dev")), ignore = "only a DEV program believes an app that no certificate signed")]
fn another_caller_and_broken_input_end_it() {
    let home = Home::new();
    let mut other = home.program(&["chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/"]);
    assert_eq!(other.wait().unwrap().code(), Some(2));
    assert!(!home.browser().exists(), "it makes nothing");
    for first in [&b"\x02\0\0\0{}"[..], b"\xff\xff\xff\xff", b"\x05\0\0\0{"] {
        let mut chrome = home.chrome();
        chrome.raw(first);
        assert!(!chrome.close());
    }
    let mut chrome = home.given();
    chrome.say(json!({ "type": "state", "sites": [], "tabs": [], "stopped": false, "also": 1 }));
    assert!(chrome.hear().is_none() && !chrome.close());
    assert!(!home.browser().join("host.json").exists());
}

/// Whoever is not the app may start the program, read the key and speak the same lines, and gets nothing: not even the
/// list of tabs. In every build, also one that takes no approval in this test.
#[test]
fn without_the_persons_yes_in_the_app_nothing_is_done() {
    let home = Home::new();
    let mut chrome = home.chrome();
    chrome.say(json!({ "type": "hello", "v": 1 }));
    chrome.hear().unwrap();
    chrome.say(json!({ "type": "state", "sites": [A], "tabs": [{ "id": 7, "site": A, "title": "A page" }], "stopped": false }));
    let refused = |(good, text): (bool, String)| assert!(!good && text.contains("has not approved this call") && text.contains("window"), "{text}");
    let read = json!({ "tab": 7, "site": A });
    for args in [&["--mcp"][..], &["--mcp", "--answer", "one"], &["--mcp", "--answer", ""]] {
        let mut script = Karya::of(&home, args);
        refused(script.call_alone("tabs", json!({})));
        refused(script.call_alone("read", read.clone()));
    }
    // Without a certificate a production program on macOS believes nobody, so the app's side ends it first.
    let no = if cfg!(any(windows, feature = "dev")) { "not_the_app" } else { "not_the_helper" };
    // Another program, one with a name like the app's, and the `karya` command beside it.
    for who in ["other", "com.ks.code.x", "karya", COPY] {
        assert_eq!(home.approve(who, "one", "read", &read), no, "{who}");
    }
    // This test itself, which is signed as whatever the compiler calls it.
    let here = home.browser();
    let call = ks_code_browser::message::call("read", &read).unwrap();
    assert_eq!(ks_code_browser::link::approve(&here, "one", &call).err().unwrap().to_string(), no);
    // The app's name in a signature of nobody's is enough for a DEV program alone.
    let believed = home.approve(APP_ID, "one", "open", &json!({ "tab": 7, "site": A, "url": A }));
    assert_eq!(believed, if cfg!(any(windows, feature = "dev")) { "yes" } else { no });
    refused(Karya::new(&home).call_alone("read", read));
    // The extension heard of none of it.
    assert!(chrome.close() && chrome.hear().is_none());
}

#[test]
#[cfg_attr(not(any(windows, feature = "dev")), ignore = "only a DEV program believes an app that no certificate signed")]
fn an_approval_is_for_one_call_of_one_answer_once_and_while_the_app_is_there() {
    let home = Home::new();
    let mut chrome = home.given();
    let (mut one, mut two) = (Karya::new(&home), Karya::of(&home, &["--mcp", "--answer", "two"]));
    let click = |label: &str| json!({ "tab": 7, "site": A, "target": 1, "label": label });
    let refused = |(good, text): (bool, String)| assert!(!good && text.contains("has not approved this call"), "{text}");

    home.yes("one", "click", &click("Save"));
    refused(two.call_alone("click", click("Save")));
    refused(one.call_alone("click", click("Send")));
    refused(one.call_alone("read", json!({ "tab": 7, "site": A })));
    one.send_alone("click", click("Save"));
    let asked = chrome.hear().unwrap();
    assert_eq!((&asked["id"], &asked["call"]["label"]), (&json!(1), &json!("Save")), "nothing came before it");
    // While it is under way and afterwards: it was used.
    refused(Karya::new(&home).call_alone("click", click("Save")));
    chrome.say(json!({ "type": "done", "id": 1, "result": { "away": false } }));
    assert!(one.answer().0);
    refused(one.call_alone("click", click("Save")));

    // The person presses Stop in between, and the app goes on.
    home.yes("one", "click", &click("Save"));
    assert_eq!(home.1.borrow_mut().as_mut().unwrap().say(json!("stop")), "stopped");
    std::thread::sleep(Duration::from_millis(100));
    refused(one.call_alone("click", click("Save")));

    // The app is ended between the yes and the call.
    home.yes("one", "click", &click("Save"));
    home.1.take();
    std::thread::sleep(Duration::from_millis(500));
    refused(one.call_alone("click", click("Save")));

    // Too late.
    home.yes("one", "click", &click("Save"));
    std::thread::sleep(Duration::from_millis(10_300));
    refused(one.call_alone("click", click("Save")));
    assert!(chrome.close() && chrome.hear().is_none(), "none of these reached the extension");
}

/// Another program of the same person may be there first. It gets no content of what was approved.
#[test]
fn whoever_takes_the_hosts_place_learns_nothing() {
    use ks_code_browser::link;
    let home = Home::new();
    home.installed();
    let other = std::sync::Arc::new(link::Home::open(&home.browser()).unwrap().unwrap());
    let (tell, heard) = std::sync::mpsc::channel();
    let host = other.clone();
    std::thread::spawn(move || {
        let mut app = host.accept().unwrap();
        let Some((answer, link::Wish::Approve(door))) = host.hear(&mut app) else { panic!("not an approval") };
        tell.send((answer, link::approval(&mut app, &door))).unwrap();
    });
    let said = home.approve(APP_ID, "one", "fill", &json!({ "tab": 7, "site": A, "target": 1, "label": "Note", "text": "PRIVATE" }));
    assert_eq!(said, "not_the_helper");
    assert_eq!(heard.recv_timeout(Duration::from_secs(20)).unwrap(), (String::new(), None));
    other.leave();
}
