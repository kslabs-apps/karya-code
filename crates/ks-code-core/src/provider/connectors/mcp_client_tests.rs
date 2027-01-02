//! With a small server of our own, a script for the shell.

use super::*;
use std::path::PathBuf;

const QUICK: Limits = Limits { start: Duration::from_secs(20), list: Duration::from_millis(1500), call: Duration::from_millis(1500) };

struct Stand(PathBuf);

impl Stand {
    /// `steps` run after the greeting. `get` reads a line into `$l` and the log, `say` answers the last request.
    fn new(name: &str, steps: &str) -> Stand {
        Stand::greets(name, "2025-06-18", steps)
    }

    fn greets(name: &str, version: &str, steps: &str) -> Stand {
        let folder = std::env::temp_dir().join(format!("ks-code-server-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let script = format!(
            r#"log='{0}/sent.txt'; env > '{0}/env.txt'; pwd > '{0}/stood.txt'
get() {{ read -r l || exit 0; printf '%s\n' "$l" >> "$log"; id=$(printf '%s' "$l" | sed -n 's/.*"id":\([0-9]*\).*/\1/p'); }}
line() {{ printf '%s\n' "$1"; }}
say() {{ line '{{"jsonrpc":"2.0","id":'$id',"result":'"$1"'}}'; }}
get; echo a remark; say '{{"protocolVersion":"{version}","capabilities":{{"tools":{{}}}},"serverInfo":{{"name":"x","version":"1"}}}}'; get
{steps}
"#,
            folder.display()
        );
        std::fs::write(folder.join("server.sh"), script).unwrap();
        Stand(folder)
    }

    fn server(&self) -> Server {
        Server { name: "x".into(), command: "/bin/sh".into(), args: vec![self.0.join("server.sh").to_str().unwrap().into()], pass_env: Vec::new(), enabled: true }
    }

    fn start(&self) -> Client {
        Client::with(&self.server(), &Shared::default(), QUICK).unwrap()
    }

    fn read(&self, file: &str) -> String {
        std::fs::read_to_string(self.0.join(file)).unwrap_or_default()
    }
}

impl Drop for Stand {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const TOOLS: &str = r#"get; say '{"tools":[{"name":"look","description":"Looks.","inputSchema":{"type":"object"}},{"name":"no good","inputSchema":{"type":"object"}},{"name":"none"}],"nextCursor":"2"}'
get; say '{"tools":[{"name":"look","description":"Another one.","inputSchema":{"type":"object"}},{"name":"write","inputSchema":{"type":"object"}}]}'
"#;

#[test]
fn a_server_is_started_listed_called_and_stopped() {
    let stand = Stand::new(
        "whole",
        &format!(
            r#"{TOOLS}get; call=$id
line '{{"jsonrpc":"2.0","id":7,"method":"ping"}}'; get
line '{{"jsonrpc":"2.0","id":8,"method":"sampling/createMessage","params":{{}}}}'; get
line '{{"jsonrpc":"2.0","method":"notifications/message","params":{{"data":"x"}}}}'
id=$call; say '{{"content":[{{"type":"text","text":"one"}},{{"type":"image","data":"AAAA"}},{{"type":"resource","resource":{{"text":"two"}}}}]}}'
get; say '{{"content":[{{"type":"text","text":"not there"}}],"isError":true}}'
get; line '{{"jsonrpc":"2.0","id":'$id',"error":{{"code":-32602,"message":"bad number"}}}}'
get; say '{{"structuredContent":{{"a":1}}}}'
cat > /dev/null; echo ended > '/dev/null'"#
        ),
    );
    let mut client = stand.start();
    assert_eq!(client.call("look", &json!({})), Err(Failed::NoTool), "only what was listed");
    assert_eq!(client.name(), "shared-x");
    let tools = client.list().unwrap();
    assert_eq!(tools.iter().map(|t| (&*t.name, &*t.about)).collect::<Vec<_>>(), [("look", "Looks."), ("write", "")]);
    let ask = client.question("1", "c", "look", &json!({ "at": "\u{202e}x" }));
    assert_eq!((ask.kind, &*ask.what, &*ask.detail, ask.files), (AskKind::Other, "shared-x: look", "{\"at\":\"\\u{202e}x\"}", false));
    assert_eq!(client.call("look", &json!({ "at": 1 })), Ok((true, "one\n[image is not shown]\ntwo".into())));
    assert_eq!(client.call("look", &Value::Null), Ok((false, "not there".into())));
    assert_eq!(client.call("look", &json!({})), Err(Failed::Said("bad number".into())));
    assert_eq!(client.call("write", &json!({})), Ok((true, r#"{"a":1}"#.into())));
    assert_eq!(client.call("no good", &json!({})), Err(Failed::NoTool));
    drop(client);
    let sent: Vec<Value> = stand.read("sent.txt").lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!((&sent[0]["method"], &sent[0]["params"]["protocolVersion"], &sent[0]["params"]["capabilities"]), (&json!("initialize"), &json!("2025-11-25"), &json!({})));
    assert_eq!(sent[1], json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    assert_eq!(sent[3]["params"]["cursor"], "2");
    assert_eq!(sent[4]["params"], json!({ "name": "look", "arguments": { "at": 1 } }));
    assert_eq!((&sent[5]["result"], &sent[6]["error"]["code"]), (&json!({}), &json!(-32601)), "it gets nothing of the app");
    assert_eq!(sent[7]["params"]["arguments"], json!({}));
}

#[test]
fn it_stands_apart_and_knows_only_the_variables_that_are_named() {
    // Cargo gives every test these.
    assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some() && std::env::var_os("CARGO_PKG_NAME").is_some());
    let stand = Stand::new("apart", "cat > /dev/null");
    let client = Client::with(&Server { pass_env: vec!["CARGO_PKG_NAME".into(), "KS_CODE_NOT_SET".into()], ..stand.server() }, &Shared::default(), QUICK).unwrap();
    let env = stand.read("env.txt");
    assert!(env.contains("CARGO_PKG_NAME=ks-code-core") && env.contains("HOME=") && !env.contains("CARGO_MANIFEST_DIR") && !env.contains("KS_CODE_NOT_SET"), "{env}");
    assert_eq!(PathBuf::from(stand.read("stood.txt").trim_end()).canonicalize().unwrap(), mcp::place().canonicalize().unwrap());
    drop(client);
    assert_eq!(Client::start_in(&Server { enabled: false, ..stand.server() }, &Shared::default()).err(), Some(Failed::NoProgram), "one that is off never starts");
    assert_eq!(Client::start_in(&Server { command: "/nowhere/x".into(), ..stand.server() }, &Shared::default()).err(), Some(Failed::NoProgram));
}

#[test]
fn what_is_too_long_is_cut_and_too_many_tools_are_left_out() {
    let many: Vec<Value> = (0..150).map(|n| json!({ "name": format!("t{n}"), "description": "ह".repeat(1000), "inputSchema": { "type": "object", "x": if n == 0 { "y".repeat(LONGEST_SCHEMA) } else { String::new() } } })).collect();
    let long = json!({ "content": [{ "type": "text", "text": "ह".repeat(20_000) }] });
    let stand = Stand::new("long", "get; say \"$(cat \"$(dirname \"$log\")/tools.json\")\"; get; say \"$(cat \"$(dirname \"$log\")/long.json\")\"; cat > /dev/null");
    std::fs::write(stand.0.join("tools.json"), json!({ "tools": many, "nextCursor": "more" }).to_string()).unwrap();
    std::fs::write(stand.0.join("long.json"), long.to_string()).unwrap();
    let mut client = stand.start();
    let tools = client.list().unwrap();
    assert!(tools.len() == MOST_TOOLS && tools[0].name == "t1" && tools.iter().all(|t| t.about.len() <= LONGEST_ABOUT && t.about.ends_with('ह')));
    let (good, text) = client.call("t1", &json!({})).unwrap();
    assert!(good && text.len() < LONGEST_RESULT + 100 && text.ends_with("of 60000 bytes are shown.]"), "{}", text.len());
}

#[test]
fn a_silent_server_and_one_that_never_stops_talking_run_out_of_time() {
    for (name, steps) in [("silent", "cat > /dev/null"), ("talks", "while :; do line '{\"jsonrpc\":\"2.0\",\"method\":\"notifications/x\"}' || exit; done"), ("pages", "n=0; while :; do n=$((n+1)); get; say '{\"tools\":[],\"nextCursor\":\"a\"}'; sleep 0.1; done")] {
        let stand = Stand::new(name, steps);
        let mut client = stand.start();
        let began = Instant::now();
        assert_eq!(client.list().err(), Some(Failed::Slow), "{name}");
        assert!(began.elapsed() < Duration::from_secs(5), "{name}");
    }
}

/// The late answer to a call is not taken for the answer to the next one.
#[test]
fn a_late_answer_is_nobodys() {
    let stand = Stand::new("late", &format!("{TOOLS}get; late=$id; get; get; new=$id; id=$late; say '{{\"content\":[{{\"type\":\"text\",\"text\":\"old\"}}]}}'; id=$new; say '{{\"content\":[{{\"type\":\"text\",\"text\":\"new\"}}]}}'; cat > /dev/null"));
    let mut client = stand.start();
    client.list().unwrap();
    assert_eq!(client.call("look", &json!({})), Err(Failed::Slow));
    assert_eq!(client.call("look", &json!({})), Ok((true, "new".into())));
    assert!(stand.read("sent.txt").contains("notifications/cancelled"));
}

#[test]
fn what_is_no_mcp_or_ends_is_said_so() {
    for (name, version, steps, failed) in [("version", "1999-01-01", "cat > /dev/null", Failed::Broken), ("gone", "2025-06-18", "echo a key >&2; exit 3", Failed::Ended)] {
        let stand = Stand::greets(name, version, steps);
        let end = Client::with(&stand.server(), &Shared::default(), QUICK).and_then(|mut c| c.list().map(|_| ()));
        assert_eq!(end, Err(failed), "{name}");
    }
    let stand = Stand::new("strange", "get; say '{\"tools\":1}'; cat > /dev/null");
    assert_eq!(stand.start().list().err(), Some(Failed::Broken));
}

/// The end of a turn, and Stop while a call waits: the server and what it started are gone.
#[test]
fn a_server_ends_with_what_it_started() {
    for stopped in [true, false] {
        let stand = Stand::new(&format!("ends-{stopped}"), &format!("sleep 300 & echo $! > \"$(dirname \"$log\")/child.txt\"\n{TOOLS}get; wait"));
        let place = Shared::default();
        let mut client = Client::with(&stand.server(), &place, Limits { call: Duration::from_secs(100), ..QUICK }).unwrap();
        client.list().unwrap();
        let child = stand.read("child.txt").trim().to_owned();
        let alive = || Command::new("/bin/kill").args(["-0", &child]).stderr(std::process::Stdio::null()).status().unwrap().success();
        assert!(alive());
        let began = Instant::now();
        if stopped {
            let stopper = stopper_of(&place);
            let waiting = std::thread::spawn(move || client.call("look", &json!({})));
            std::thread::sleep(Duration::from_millis(100));
            stopper.stop();
            assert_eq!(waiting.join().unwrap(), Err(Failed::Ended));
        } else {
            drop(client);
        }
        while alive() {
            assert!(began.elapsed() < Duration::from_secs(5), "what it started still runs");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn silent_mcp_server_timeout_writes_shell_helper_timeout_fault_journal() {
    let stand = Stand::new("timeout-fault-journal", "cat > /dev/null");
    crate::offline_ledger::configure(stand.0.clone(), true);

    let mut client = Client::with(
        &stand.server(),
        &Shared::default(),
        Limits { start: Duration::from_secs(10), list: Duration::from_millis(200), call: Duration::from_millis(200) },
    )
    .unwrap();
    assert_eq!(client.list().err(), Some(Failed::Slow));

    let journal_path = crate::offline_ledger::fault_journal_path(&stand.0);
    let raw = std::fs::read_to_string(&journal_path)
        .expect("real MCP timeout should write fault-journal.jsonl");
    assert!(
        raw.contains("SHELL_HELPER_TIMEOUT"),
        "expected SHELL_HELPER_TIMEOUT in fault-journal.jsonl, got: {raw}"
    );
}

// issue: CD-180
#[test]
fn mcp_text_of_compacts_html_pages_and_preserves_plain_text() {
    let html = "<!doctype html><html><head><style>.x{color:red}</style></head><body>\
                <nav><a href=\"/home\">Nav Noise</a></nav>\
                <main><h1>Docs Title</h1><p>Useful content.</p></main>\
                <script>window.__NOISE__ = 'huge';</script>\
                </body></html>";
    let compacted = text_of(&json!({ "content": [{ "type": "text", "text": html }] }));
    assert!(compacted.contains("# Docs Title"), "{compacted}");
    assert!(compacted.contains("Useful content."), "{compacted}");
    assert!(!compacted.contains("window.__NOISE__"), "{compacted}");
    assert!(!compacted.contains("color:red"), "{compacted}");
    assert!(!compacted.contains("Nav Noise"), "{compacted}");

    let mime_html = text_of(&json!({
        "content": [{ "type": "resource", "resource": { "mimeType": "text/html; charset=utf-8", "text": "<p>Hello <b>world</b></p><script>bad()</script>" } }]
    }));
    assert!(mime_html.contains("Hello **world**"), "{mime_html}");
    assert!(!mime_html.contains("bad()"), "{mime_html}");

    let plain = "if a < b && c > d { println!(\"Vec<String>\"); }";
    assert_eq!(text_of(&json!({ "content": [{ "type": "text", "text": plain }] })), plain);
}
