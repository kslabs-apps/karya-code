//! The program as it runs: this test is Chrome and the extension on one side, and Karya Code on the other.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::{Value, json};

const A: &str = "https://a.example";

/// A home folder of its own, with a short path: a socket's must not be long.
struct Home(PathBuf);

impl Home {
    fn new() -> Home {
        static LAST: AtomicU32 = AtomicU32::new(0);
        let base = if cfg!(windows) { std::env::temp_dir() } else { "/tmp".into() };
        let path = base.join(format!("kb-{}-{}", std::process::id(), LAST.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir(&path).unwrap();
        Home(path)
    }

    fn browser(&self) -> PathBuf {
        self.0.join(if cfg!(windows) { "" } else { "Library/Application Support" }).join(ks_code_browser::APP_ID).join("browser")
    }

    fn place(&self) -> Value {
        serde_json::from_slice(&std::fs::read(self.browser().join("host.json")).unwrap()).unwrap()
    }

    fn program(&self, arg: &str) -> Child {
        let root = std::env::var_os("SYSTEMROOT").map(|r| ("SYSTEMROOT", r));
        let place = if cfg!(windows) { "LOCALAPPDATA" } else { "HOME" };
        // On another computer than the one that built this, the program is somewhere else.
        let program = std::env::var_os("KARYA_TEST_PROGRAM").unwrap_or_else(|| env!("CARGO_BIN_EXE_karya-browser").into());
        Command::new(program).arg(arg).env_clear().envs(root).env(place, &self.0).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap()
    }

    /// The extension, not yet connected.
    fn chrome(&self) -> Chrome {
        let mut child = self.program(&format!("chrome-extension://{}/", ks_code_browser::EXTENSION_ID));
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

/// Karya Code with the program as one of its servers.
struct Karya {
    child: Child,
    lines: BufReader<ChildStdout>,
}

impl Karya {
    fn new(home: &Home) -> Karya {
        let mut child = home.program("--mcp");
        Karya { lines: BufReader::new(child.stdout.take().unwrap()), child }
    }

    fn send(&mut self, name: &str, arguments: Value) {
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
}

impl Drop for Karya {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn a_page_is_read_from_the_model_to_the_extension_and_back() {
    let home = Home::new();
    let mut karya = Karya::new(&home);
    let (good, text) = karya.call("tabs", json!({}));
    assert!(!good && text.contains("click the Karya Code icon"), "{text}");
    assert_eq!(std::fs::read_dir(&home.0).unwrap().count(), 0, "the app's side makes nothing");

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
    let with = |key: &str| format!("{}\n", json!({ "key": key, "call": read }));
    let key = place["key"].as_str().unwrap();
    for line in [with(""), with(&"0".repeat(64)), with(&key[..63]), with(&format!("{key}0"))] {
        assert_eq!(ask(line), "{\"refused\":\"key\"}\n");
    }
    for line in [String::new(), "\n".into(), format!("{}\n", json!({ "call": read })), with(key).trim_end().into(), "x".repeat(300 << 10)] {
        assert_eq!(ask(line), "");
    }
    assert_eq!(home.place(), place, "a wrong key spends nothing");
    assert_eq!(ask(format!("{}\n", json!({ "key": key, "call": { "tool": "tabs" } }))).matches("A page").count(), 1);
    assert_eq!(ask(with(key)), "{\"refused\":\"key\"}\n", "the same key a second time");
    // The extension heard of none of it.
    let mut karya = Karya::new(&home);
    karya.send("read", json!({ "tab": 7, "site": A }));
    assert_eq!(chrome.hear().unwrap()["id"], 1);
}

#[test]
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
fn another_caller_and_broken_input_end_it() {
    let home = Home::new();
    let mut other = home.program("chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/");
    assert_eq!(other.wait().unwrap().code(), Some(2));
    assert_eq!(std::fs::read_dir(&home.0).unwrap().count(), 0);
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
