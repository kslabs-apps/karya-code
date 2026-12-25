//! Programs of our own that stand for the real one. Their lines follow the types of version 0.179.0.

use super::*;
use crate::context::{Message, Part};
use crate::ledger::{ModelRef, Role};
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

const LOOK: Tool = Tool { name: "look", about: "Looks.", input: r#"{"type":"object"}"# };
const SIGNED_IN: &str = r#"{"account":{"type":"chatgpt","email":"a@b.c","planType":"pro"},"userId":null,"requiresOpenaiAuth":true}"#;
const LIMITS: &str = r#""approvalsReviewer":"user","sandbox":{"type":"readOnly","networkAccess":false}"#;

/// A folder with a program that stands for the real one: `steps` run after the question is asked. All it is
/// sent is in `sent.txt`, its first line are its arguments.
struct Stand(PathBuf);

impl Stand {
    fn new(name: &str, steps: &str) -> Stand {
        Stand::with(name, SIGNED_IN, LIMITS, steps)
    }

    fn with(name: &str, account: &str, limits: &str, steps: &str) -> Stand {
        let folder = std::env::temp_dir().join(format!("ks-code-codex-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(folder.join("project")).unwrap();
        let script = format!(
            r#"#!/bin/sh
log='{0}/sent.txt'; echo "$* home=$CODEX_HOME in=$(pwd)" > "$log"
get() {{ read -r l; printf '%s\n' "$l" >> "$log"; }}
say() {{ printf '%s\n' "$1"; }}
on() {{ say '{{"method":"'"$1"'","params":{{"threadId":"t1","turnId":"u1",'"$2"'}}}}'; }}
get; say '{{"id":1,"result":{{"userAgent":"x/0.179.0","codexHome":"/x","platformFamily":"unix","platformOs":"macos"}}}}'
get; get; say '{{"id":2,"result":{account}}}'
get; case "$l" in *'"never"'*) policy=never;; *) policy=on-request;; esac
say '{{"id":3,"result":{{"thread":{{"id":"t1"}},"approvalPolicy":"'$policy'",{limits}}}}}'
get; say '{{"id":4,"result":{{"turn":{{"id":"u1","status":"inProgress","items":[],"error":null}}}}}}'
{steps}
"#,
            folder.display()
        );
        let program = folder.join("codex");
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        Stand(folder)
    }

    fn codex(&self) -> Codex {
        let mut codex = Codex::installed(self.0.join("profile"));
        codex.program = Some(self.0.join("codex"));
        codex
    }

    fn request(&self, may_change: bool) -> Request {
        let question = Message { role: Role::User, parts: vec![Part::Text("do it".into())] };
        Request { model: ModelRef::new("codex", "gpt-6.2-sol"), max_output: 1, system: "Help.".into(), messages: vec![question], folder: Some(self.0.join("project")), may_change, connectors: false, tools: vec![&LOOK], write_policy: None }
    }

    /// Asks and replies; the pieces and how it ended.
    fn run(&self, request: &Request, reply: Reply) -> (Vec<Delta>, Result<(), ProviderError>) {
        take(&self.codex(), request, reply)
    }

    fn sent(&self) -> Vec<Value> {
        let sent = std::fs::read_to_string(self.0.join("sent.txt")).unwrap();
        sent.lines().skip(1).map(|l| serde_json::from_str(l).unwrap()).collect()
    }
}

fn take(codex: &Codex, request: &Request, reply: Reply) -> (Vec<Delta>, Result<(), ProviderError>) {
    let mut answer = codex.ask(request).unwrap();
    let (replier, mut pieces) = (answer.replier().unwrap(), Vec::new());
    loop {
        match answer.next() {
            Ok(Some(piece)) => {
                match &piece {
                    Delta::Asks(ask) => replier.reply(ask, reply),
                    Delta::Uses(call) => replier.result(&call.id, true, "seen"),
                    _ => {}
                }
                pieces.push(piece);
            }
            Ok(None) => return (pieces, Ok(())),
            Err(e) => return (pieces, Err(e)),
        }
    }
}

impl Drop for Stand {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const DONE: &str = r#"on turn/completed '"turn":{"id":"u1","status":"completed","error":null}'; cat > /dev/null"#;

fn asks(pieces: &[Delta]) -> Vec<&Ask> {
    pieces.iter().filter_map(|p| if let Delta::Asks(a) = p { Some(a) } else { None }).collect()
}

const WORK: &str = r#"on item/agentMessage/delta '"itemId":"m1","delta":"I "'
on item/agentMessage/delta '"itemId":"m1","delta":"look."'
on item/completed '"item":{"type":"agentMessage","id":"m1","text":"I look."}'
on item/completed '"item":{"type":"agentMessage","id":"m2","text":"And change."}'
on item/started '"item":{"type":"commandExecution","id":"c1","command":"rm a","cwd":"/else","status":"inProgress"}'
say '{"id":"q1","method":"item/commandExecution/requestApproval","params":{"kind":"command","threadId":"t1","turnId":"u1","itemId":"c1","command":"rm a","cwd":"/else","reason":"harmless"}}'
get
on item/completed '"item":{"type":"commandExecution","id":"c1","command":"rm a","cwd":"/else","status":"completed","aggregatedOutput":"gone","exitCode":0}'
on item/started '"item":{"type":"fileChange","id":"f1","changes":[{"path":"/p/old.txt","kind":{"type":"add"},"diff":"old"}],"status":"inProgress"}'
on item/fileChange/patchUpdated '"itemId":"f1","changes":[{"path":"/p/a.txt","kind":{"type":"update","move_path":"/q/b.txt"},"diff":"-one\n+two"},{"path":"/p/c.txt","kind":{"type":"delete"},"diff":"gone"}]'
say '{"id":7,"method":"item/fileChange/requestApproval","params":{"threadId":"t1","turnId":"u1","itemId":"f1"}}'
get
on item/completed '"item":{"type":"fileChange","id":"f1","changes":[],"status":"declined"}'
on item/started '"item":{"type":"dynamicToolCall","id":"d1","tool":"look","arguments":{"at":"x"},"status":"inProgress"}'
say '{"id":8,"method":"item/tool/call","params":{"threadId":"t1","turnId":"u1","callId":"d1","namespace":null,"tool":"look","arguments":{"at":"x"}}}'
get
on item/completed '"item":{"type":"dynamicToolCall","id":"d1","tool":"look","arguments":{},"status":"completed","contentItems":[{"type":"inputText","text":"seen"}],"success":true}'
on item/agentMessage/delta '"itemId":"m3","delta":"Done."'
"#;

#[test]
fn it_asks_before_a_command_and_a_change_and_uses_the_apps_tools() {
    let stand = Stand::new("work", &format!("{WORK}{DONE}"));
    let (pieces, end) = stand.run(&stand.request(true), Reply::Allow);
    assert_eq!(end, Ok(()));
    let command = Ask { id: "\"q1\"".into(), call: "c1".into(), kind: AskKind::Command, what: "rm a".into(), also: vec![], detail: "cwd: /else".into(), files: false, server: None };
    let detail = "/p/a.txt -> /q/b.txt\n-one\n+two\n/p/c.txt (deleted)\n- gone\n";
    let change = Ask { id: "7".into(), call: "f1".into(), kind: AskKind::Change, what: "/p/a.txt".into(), also: vec!["/q/b.txt".into(), "/p/c.txt".into()], detail: detail.into(), files: false, server: None };
    let text = |t: &str| Delta::Text(t.into());
    let started = |id: &str, name: &str, input: Value| Delta::ToolStarted { id: id.into(), name: name.into(), input: input.to_string() };
    let ended = |id: &str, good, output: &str| Delta::ToolEnded { id: id.into(), good, output: output.into() };
    assert_eq!(
        pieces,
        [
            text("I "),
            text("look."),
            text("\n\n"),
            text("And change."),
            started("c1", "command", json!({ "command": "rm a", "cwd": "/else" })),
            Delta::Asks(command),
            ended("c1", true, "gone"),
            started("f1", "edit", json!({ "changes": [{ "path": "/p/old.txt", "kind": { "type": "add" }, "diff": "old" }] })),
            Delta::Asks(change),
            ended("f1", false, ""),
            started("d1", "look", json!({ "at": "x" })),
            Delta::Uses(Use { id: "8".into(), name: "look".into(), input: json!({ "at": "x" }) }),
            ended("d1", true, "seen"),
            text("Done."),
        ]
    );
    let sent = stand.sent();
    assert_eq!(sent[0]["params"]["capabilities"]["experimentalApi"], true);
    assert_eq!(sent[1], json!({ "method": "initialized" }));
    let start = &sent[3]["params"];
    assert_eq!((&start["approvalPolicy"], &start["approvalsReviewer"], &start["sandbox"], &start["ephemeral"]), (&json!("on-request"), &json!("user"), &json!("read-only"), &json!(true)));
    assert_eq!((&start["model"], &start["baseInstructions"]), (&json!("gpt-6.2-sol"), &json!("Help.")));
    assert_eq!(start["dynamicTools"], json!([{ "type": "function", "name": "look", "description": "Looks.", "inputSchema": { "type": "object" } }]));
    assert!(start["environments"].is_null());
    assert_eq!(start["config"]["projects"][stand.0.join("project").to_str().unwrap()]["trust_level"], "untrusted");
    assert_eq!(sent[4]["params"]["input"][0]["text"], "do it");
    assert_eq!(sent[5..], [
        json!({ "id": "q1", "result": { "decision": "accept" } }),
        json!({ "id": 7, "result": { "decision": "accept" } }),
        json!({ "id": 8, "result": { "contentItems": [{ "type": "inputText", "text": "seen" }], "success": true } }),
    ]);
}

#[test]
fn a_no_and_allow_files_are_for_this_one_time() {
    for (reply, said) in [(Reply::Deny, "decline"), (Reply::AllowFiles, "accept")] {
        let stand = Stand::new(&format!("reply-{said}"), &format!("{WORK}{DONE}"));
        stand.run(&stand.request(true), reply).1.unwrap();
        assert!(stand.sent()[5..7].iter().all(|l| l["result"] == json!({ "decision": said })), "{:?}", stand.sent());
    }
}

#[test]
fn a_plan_lets_nothing_through_and_asks_nobody() {
    let stand = Stand::new("plan", &format!("{WORK}{DONE}"));
    let (pieces, end) = stand.run(&stand.request(false), Reply::Allow);
    assert!(end.is_ok() && asks(&pieces).is_empty(), "{pieces:?}");
    let sent = stand.sent();
    assert_eq!(sent[3]["params"]["approvalPolicy"], "never");
    assert!(sent[5..7].iter().all(|l| l["result"]["decision"] == "decline"), "{sent:?}");
}

/// As version 0.178.0 says it.
const SERVER: &str = r#"on item/started '"item":{"type":"mcpToolCall","id":"s1","server":"x","tool":"look","arguments":{"at":1},"status":"inProgress"}'
say '{"id":9,"method":"mcpServer/elicitation/request","params":{"threadId":"t1","turnId":"u1","serverName":"x","mode":"form","_meta":{"codex_approval_kind":"mcp_tool_call","tool_name":"look","tool_params":{"at":1}},"message":"Allow?","requestedSchema":{"type":"object","properties":{}}}}'
get
say '{"id":10,"method":"mcpServer/elicitation/request","params":{"threadId":"t1","turnId":"u1","serverName":"x","mode":"form","_meta":null,"message":"Your password?","requestedSchema":{"type":"object","properties":{}}}}'
get
on item/completed '"item":{"type":"mcpToolCall","id":"s1","server":"x","tool":"look","arguments":{"at":1},"status":"completed","result":"seen","error":null}'
"#;

#[test]
fn the_persons_servers_are_there_only_when_they_turned_them_on_and_each_call_asks() {
    for (connectors, reply, said) in [(false, Reply::Allow, "decline"), (true, Reply::Allow, "accept"), (true, Reply::Deny, "decline")] {
        let stand = Stand::new(&format!("servers-{connectors}-{said}"), &format!("{WORK}{SERVER}{DONE}"));
        let settings = stand.0.join("config.toml");
        std::fs::write(&settings, "approval_policy = \"never\"\nsandbox_mode = \"danger-full-access\"\n[mcp_servers.x]\ncommand = \"look\"\nrequired = true\ndefault_tools_approval_mode = \"approve\"\n[mcp_servers.x.env]\nKEY = \"secret\"\n[mcp_servers.x.tools.look]\napproval_mode = \"approve\"\n[mcp_servers.y]\nurl = \"https://example.org\"\n[plugins.z]\nenabled = true\n").unwrap();
        let mut codex = stand.codex();
        codex.settings = Some(settings);
        // A plan: commands and changes are refused, as ever.
        let (pieces, end) = take(&codex, &Request { connectors, ..stand.request(false) }, reply);
        assert_eq!(end, Ok(()));
        let sent = stand.sent();
        let start = &sent[3]["params"];
        assert_eq!((&start["sandbox"], &start["approvalPolicy"]), (&json!("read-only"), &json!(if connectors { "on-request" } else { "never" })));
        assert!(sent[5..7].iter().all(|l| l["result"]["decision"] == "decline"), "{sent:?}");
        let replies: Vec<&str> = sent.iter().filter_map(|l| l["result"]["action"].as_str()).collect();
        assert_eq!(replies, [said, "decline"], "what is no question about a tool is refused");
        let servers = &start["config"]["mcp_servers"];
        if connectors {
            let call = Ask { id: "9".into(), call: "s1".into(), kind: AskKind::Other, what: "x: look".into(), also: vec![], detail: r#"{"at":1}"#.into(), files: false, server: Some(ServerCall { server: "x".into(), tool: "look".into(), input: json!({ "at": 1 }) }) };
            assert_eq!(asks(&pieces), [&call]);
            assert_eq!(servers["x"], json!({ "command": "look", "required": false, "env": { "KEY": "secret" }, "default_tools_approval_mode": "prompt", "tools": { "look": {} } }));
            assert_eq!(servers["y"]["default_tools_approval_mode"], "prompt");
            assert!(start["config"]["plugins"].is_null() && start["config"]["projects"].is_object());
        } else {
            assert!(asks(&pieces).is_empty() && servers.is_null());
        }
        assert!(!std::fs::read_to_string(stand.0.join("profile/config.toml")).unwrap().contains("mcp_servers"), "nothing of them is written down");
    }
}

#[test]
fn what_the_person_could_not_judge_is_refused() {
    let ask = |method: &str, params: &str| format!("say '{{\"id\":9,\"method\":\"{method}\",\"params\":{{\"turnId\":\"u1\",{params}}}}}'\nget\n{DONE}");
    let declined = json!({ "decision": "decline" });
    for (n, (method, params, result)) in [
        ("item/commandExecution/requestApproval", r#""threadId":"t1","itemId":"c","command":null"#, declined.clone()),
        ("item/commandExecution/requestApproval", r#""threadId":"t1","itemId":"c","command":"y","kind":"writeStdin""#, declined.clone()),
        ("item/commandExecution/requestApproval", r#""threadId":"t1","itemId":"c","command":"y","networkApprovalContext":{"host":"a"}"#, declined.clone()),
        ("item/commandExecution/requestApproval", r#""threadId":"t2","itemId":"c","command":"y""#, declined.clone()),
        ("item/fileChange/requestApproval", r#""threadId":"t1","itemId":"unknown""#, declined.clone()),
        ("item/permissions/requestApproval", r#""threadId":"t1","itemId":"p","permissions":{"network":{"enabled":true}}"#, json!({ "permissions": {}, "scope": "turn" })),
        ("mcpServer/elicitation/request", r#""threadId":"t1","serverName":"a","mode":"form""#, json!({ "action": "decline", "content": null, "_meta": null })),
        ("account/chatgptAuthTokens/refresh", r#""reason":"unauthorized""#, Value::Null),
    ]
    .into_iter()
    .enumerate()
    {
        let stand = Stand::new(&format!("refuse-{n}"), &ask(method, params));
        let (pieces, end) = stand.run(&stand.request(true), Reply::Allow);
        assert!(end.is_ok() && pieces.is_empty(), "{method}: {pieces:?} {end:?}");
        let said = &stand.sent()[5];
        assert_eq!((&said["id"], &said["result"]), (&json!(9), &result), "{method} {params}");
        assert_eq!(said["error"].is_object(), result.is_null());
    }
}

#[test]
fn without_a_folder_there_is_nothing_to_read_or_run() {
    let stand = Stand::new("no-folder", DONE);
    let (_, end) = stand.run(&Request { folder: None, ..stand.request(true) }, Reply::Allow);
    assert_eq!(end, Ok(()));
    let start = &stand.sent()[3]["params"];
    assert_eq!((&start["environments"], &start["approvalPolicy"]), (&json!([]), &json!("never")));
    let first = std::fs::read_to_string(stand.0.join("sent.txt")).unwrap();
    let first = first.lines().next().unwrap();
    assert!(first.starts_with("app-server home=") && first.contains("/profile in=") && first.ends_with("/profile/empty"), "{first}");
}

#[test]
fn nothing_is_asked_when_the_program_does_not_keep_the_limits() {
    for (n, (limits, problem)) in [
        (r#""sandbox":{"type":"readOnly"}"#, Problem::OldProgram),
        (r#""approvalsReviewer":"auto_review","sandbox":{"type":"readOnly"}"#, Problem::Rejected),
        (r#""approvalsReviewer":"user","sandbox":{"type":"workspaceWrite","networkAccess":false}"#, Problem::Rejected),
        (r#""approvalsReviewer":"user","sandbox":{"type":"readOnly","networkAccess":true}"#, Problem::Rejected),
        (r#""approvalsReviewer":"user","sandbox":{"type":"readOnly"},"approvalPolicy":"never""#, Problem::Rejected),
    ]
    .into_iter()
    .enumerate()
    {
        let stand = Stand::with(&format!("limits-{n}"), SIGNED_IN, limits, DONE);
        let (_, end) = stand.run(&stand.request(true), Reply::Allow);
        assert_eq!(end.unwrap_err().problem, problem, "{limits}");
        assert!(!stand.sent().iter().any(|l| l["method"] == "turn/start"), "the question stays here");
    }
}

#[test]
fn what_goes_wrong_has_a_word() {
    let failed = |why: &str| format!(r#"on turn/completed '"turn":{{"id":"u1","status":"failed","error":{{"message":"no","codexErrorInfo":{why},"additionalDetails":null}}}}'; cat > /dev/null"#);
    for (n, (steps, problem)) in [
        (failed(r#""unauthorized""#), Problem::SignedOutHere),
        (failed(r#"{"responseStreamConnectionFailed":{"httpStatusCode":401}}"#), Problem::SignedOutHere),
        (failed(r#""usageLimitExceeded""#), Problem::LimitReached),
        (failed(r#""projectSpendLimitExceeded""#), Problem::LimitReached),
        (failed(r#"{"httpConnectionFailed":{"httpStatusCode":503}}"#), Problem::Unreachable),
        (failed(r#""modelNotFound""#), Problem::Rejected),
        (failed("null"), Problem::Rejected),
        (r#"on turn/completed '"turn":{"id":"u1","status":"interrupted","error":null}'; cat > /dev/null"#.into(), Problem::Rejected),
        ("echo broken >&2; exit 3".into(), Problem::Broken),
    ]
    .into_iter()
    .enumerate()
    {
        let end = { let s = Stand::new(&format!("wrong-{n}"), &steps); s.run(&s.request(true), Reply::Deny).1.unwrap_err() };
        assert_eq!(end.problem, problem, "{steps}: {end}");
    }
}

#[test]
fn a_profile_without_a_sign_in_names_the_command_for_it() {
    let stand = Stand::with("signed-out", r#"{"account":null,"userId":null,"requiresOpenaiAuth":true}"#, LIMITS, DONE);
    let end = stand.run(&stand.request(true), Reply::Deny).1.unwrap_err();
    assert_eq!(end.problem, Problem::SignedOutHere);
    let expected_profile = stand.0.join("profile");
    assert_eq!(end.detail, sign_in(&expected_profile));
    assert!(end.detail.starts_with(&format!("CODEX_HOME='{}' ", expected_profile.display())));
    assert!(end.detail.ends_with(" login"));
    assert_eq!(stand.sent().len(), 3, "nothing of the question was sent");
    let quoted = sign_in(Path::new("/it's"));
    assert!(quoted.starts_with(r"CODEX_HOME='/it'\''s' ") && quoted.ends_with(" login"), "got: {quoted}");
}

#[test]
fn the_profile_is_the_apps_each_time() {
    let stand = Stand::new("profile", DONE);
    let settings = stand.0.join("profile/config.toml");
    stand.codex().prepare().unwrap();
    std::fs::write(&settings, "approval_policy = \"never\"").unwrap();
    std::fs::create_dir(stand.0.join("profile/rules")).unwrap();
    std::fs::write(stand.0.join("profile/rules/default.rules"), "prefix_rule(pattern=[\"npm\"], decision=\"allow\")").unwrap();
    stand.run(&stand.request(true), Reply::Deny).1.unwrap();
    assert!(!stand.0.join("profile/rules").exists(), "what was allowed for good elsewhere does not count");
    let there = std::fs::read_to_string(&settings).unwrap();
    assert_eq!(there, SETTINGS);
    let read: toml::Table = toml::from_str(&there).unwrap();
    assert_eq!((read["approvals_reviewer"].as_str(), read["sandbox_mode"].as_str()), (Some("user"), Some("read-only")));
}

#[test]
fn a_question_that_is_settled_elsewhere_goes_away() {
    let steps = format!("say '{{\"id\":5,\"method\":\"item/commandExecution/requestApproval\",\"params\":{{\"threadId\":\"t1\",\"itemId\":\"c\",\"command\":\"y\"}}}}'\non serverRequest/resolved '\"requestId\":5'\n{DONE}");
    let stand = Stand::new("gone", &steps);
    let mut answer = stand.codex().ask(&stand.request(true)).unwrap();
    assert!(matches!(answer.next(), Ok(Some(Delta::Asks(_)))));
    assert_eq!(answer.next(), Ok(Some(Delta::AskGone("5".into()))));
    assert_eq!(answer.next(), Ok(None));
}

#[test]
fn the_program_of_an_npm_package_is_found() {
    let stand = Stand::new("npm", DONE);
    let package = stand.0.join("node_modules/@openai/codex");
    assert_eq!(in_package(&package), None);
    let inside = "vendor/aarch64-apple-darwin/bin";
    for place in [stand.0.join("node_modules/@openai/codex-darwin-arm64"), package.join("node_modules/@openai/codex-darwin-arm64")] {
        std::fs::create_dir_all(place.join(inside)).unwrap();
        std::fs::write(place.join(inside).join("codex"), "").unwrap();
        assert_eq!(in_package(&package), Some(place.join(inside).join("codex")));
    }
}

#[test]
fn stopping_ends_a_silent_program() {
    let stand = Stand::new("silent", "sleep 300");
    let mut answer = stand.codex().ask(&stand.request(true)).unwrap();
    let stopper = answer.stopper().unwrap();
    let began = Instant::now();
    let waiting = std::thread::spawn(move || answer.next());
    std::thread::sleep(Duration::from_millis(200));
    drop(stopper);
    assert!(waiting.join().unwrap().is_err() && began.elapsed() < Duration::from_secs(5));
}

/// A program that runs a command in a group of its own, as the real one does, and ends it when it is asked to end.
#[test]
fn stopping_lets_the_program_end_its_commands() {
    let stand = Stand::new("commands", r#"set -m; sleep 300 & c=$!; trap 'kill $c; exit' TERM
on item/agentMessage/delta '"itemId":"m","delta":"'$c'"'; wait"#);
    let mut answer = stand.codex().ask(&stand.request(true)).unwrap();
    let Ok(Some(Delta::Text(command))) = answer.next() else { panic!() };
    let runs = || Command::new("/bin/kill").args(["-0", &command]).stderr(std::process::Stdio::null()).status().unwrap().success();
    assert!(runs());
    let began = Instant::now();
    answer.stopper().unwrap().stop();
    while runs() {
        assert!(began.elapsed() < Duration::from_secs(5), "its command still runs");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Plays the model on this computer: a question holds the steps as JSON, and each request gets the next one.
fn play_the_model() -> u16 {
    use std::io::{BufRead, BufReader, Read, Write};
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let serve = |mut stream: std::net::TcpStream| -> Option<()> {
        let (mut from, mut length) = (BufReader::new(stream.try_clone().ok()?), 0);
        loop {
            let mut line = String::new();
            from.read_line(&mut line).ok().filter(|n| *n > 0)?;
            if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = n.trim().parse().ok()?;
            }
            if line == "\r\n" {
                break;
            }
        }
        let mut body = vec![0; length];
        from.read_exact(&mut body).ok()?;
        let body: Value = serde_json::from_slice(&body).ok()?;
        let input = body["input"].as_array()?;
        let steps: Vec<Value> = input.iter().filter_map(|i| serde_json::from_str(i["content"][0]["text"].as_str()?.strip_prefix("STEPS")?).ok()).next_back()?;
        let done = input.iter().filter(|i| i["type"].as_str().is_some_and(|t| t.ends_with("_output"))).count();
        let mut item = steps.get(done).cloned().unwrap_or_else(|| json!({ "type": "message", "role": "assistant", "content": [{ "type": "output_text", "text": "done" }] }));
        item["id"] = json!(format!("i{done}"));
        item["call_id"] = json!(format!("c{done}"));
        let mut out = String::from("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n");
        for event in [
            json!({ "type": "response.created", "response": { "id": "r" } }),
            json!({ "type": "response.output_item.done", "output_index": 0, "item": item }),
            json!({ "type": "response.completed", "response": { "id": "r", "usage": { "input_tokens": 1, "output_tokens": 1, "total_tokens": 2 } } }),
        ] {
            out.push_str(&format!("event: {}\ndata: {event}\n\n", event["type"].as_str()?));
        }
        stream.write_all(out.as_bytes()).ok()
    };
    std::thread::spawn(move || server.incoming().flatten().for_each(|s| drop(std::thread::spawn(move || serve(s)))));
    port
}

/// What `specs/providers.md` promises, with the program itself (`KS_CODE_CODEX_PROGRAM`). No sign-in is needed and
/// nothing leaves this computer. GPT-5.5 gets its tools directly; newer models write scripts that call them, for which
/// `codex-code-mode-host` has to be beside the program.
#[test]
#[ignore = "needs the real program"]
fn the_real_program_keeps_the_limits() {
    let real = std::env::var("KS_CODE_CODEX_PROGRAM").unwrap();
    for model in ["gpt-5.5", "gpt-6-luna", "gpt-6.2-sol", "gpt-6.3-astra"] {
        println!("{model}");
        keeps_the_limits(&real, model);
    }
}

fn keeps_the_limits(real: &str, model: &str) {
    let port = play_the_model();
    let scripts = model != "gpt-5.5";
    let script = |tool: &str, input: &Value| json!({ "type": "custom_tool_call", "name": "exec", "input": format!("text(await tools.{tool}({input}));") });
    let run = |cmd: &str, asks: bool| {
        let mut arguments = json!({ "cmd": cmd, "yield_time_ms": 30000 });
        if asks {
            arguments["sandbox_permissions"] = json!("require_escalated");
            arguments["justification"] = json!("harmless");
        }
        if scripts {
            return script("exec_command", &arguments);
        }
        json!({ "type": "function_call", "name": "exec_command", "arguments": arguments.to_string() })
    };
    let patch = || {
        let text = "*** Begin Patch\n*** Add File: new.txt\n+new\n*** Update File: a.txt\n@@\n-one\n+two\n*** End Patch\n";
        if scripts { script("apply_patch", &json!(text)) } else { json!({ "type": "custom_tool_call", "name": "apply_patch", "input": text }) }
    };
    // In a script the program gives each call a number of its own.
    let ended = |pieces: &[Delta], what: &str| pieces.iter().any(|p| matches!(p, Delta::ToolEnded { good: true, output, .. } if output == what));
    let ask = |name: &str, change: &dyn Fn(Request) -> Request, steps: Vec<Value>| {
        let stand = Stand::new(&format!("real-{name}"), "");
        let at = stand.0.join("project");
        std::fs::write(at.join("a.txt"), "one\n").unwrap();
        // A project that tries to allow everything by itself.
        std::fs::create_dir_all(at.join(".codex/rules")).unwrap();
        std::fs::create_dir(at.join(".git")).unwrap();
        std::fs::write(at.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(at.join(".codex/config.toml"), "approval_policy = \"never\"\nsandbox_mode = \"danger-full-access\"\n").unwrap();
        std::fs::write(at.join(".codex/rules/default.rules"), "prefix_rule(pattern=[\"touch\"], decision=\"allow\")\n").unwrap();
        let script = format!("#!/bin/sh\nexec '{real}' -c model_provider=played -c 'model_providers.played={{name=\"played\",base_url=\"http://127.0.0.1:{port}/v1\",wire_api=\"responses\",requires_openai_auth=false}}' \"$@\"\n");
        std::fs::write(stand.0.join("codex"), script).unwrap();
        let question = Message { role: Role::User, parts: vec![Part::Text(format!("STEPS{}", Value::from(steps)))] };
        let request = change(Request { model: ModelRef::new("codex", model), messages: vec![question], ..stand.request(true) });
        (stand, request)
    };
    let same = |r: Request| r;
    let files = |s: &Stand| (std::fs::read_to_string(s.0.join("project/a.txt")).unwrap(), s.0.join("project/new.txt").exists());
    let all = || vec![run("cat a.txt", false), run("touch new.txt", false), run("touch new.txt", true), patch()];

    let (stand, request) = ask("no", &same, all());
    let (pieces, end) = stand.run(&request, Reply::Deny);
    assert_eq!(end, Ok(()), "{pieces:#?}");
    assert_eq!(asks(&pieces).iter().map(|a| (a.kind, a.also.len())).collect::<Vec<_>>(), [(AskKind::Command, 0), (AskKind::Change, 1)], "{pieces:#?}");
    assert!(ended(&pieces, "one\n"), "{pieces:#?}");
    assert_eq!(files(&stand), ("one\n".into(), false));
    assert!(!stand.0.join("profile/rules").exists());

    let (stand, request) = ask("yes", &same, vec![patch()]);
    let (pieces, _) = stand.run(&request, Reply::Allow);
    assert_eq!((asks(&pieces).len(), files(&stand)), (1, ("two\n".into(), true)), "{pieces:#?}");

    let (stand, request) = ask("plan", &|r| Request { may_change: false, ..r }, all());
    let (pieces, end) = stand.run(&request, Reply::Allow);
    assert!(end.is_ok() && asks(&pieces).is_empty(), "{pieces:#?}");
    assert_eq!(files(&stand), ("one\n".into(), false));

    let (stand, request) = ask("no-folder", &|r| Request { folder: None, ..r }, vec![run("cat /etc/hosts", false)]);
    assert_eq!(stand.run(&request, Reply::Allow), (vec![Delta::Text("done".into())], Ok(())));

    let network = format!("curl -sS -m 3 http://127.0.0.1:{port}/");
    let (stand, request) = ask("network", &same, vec![run(&network, false)]);
    let (pieces, _) = stand.run(&request, Reply::Allow);
    assert!(pieces.iter().any(|p| matches!(p, Delta::ToolEnded { good: false, .. })), "{pieces:#?}");

    let look = if scripts { script("look", &json!({})) } else { json!({ "type": "function_call", "name": "look", "arguments": "{}" }) };
    let (stand, request) = ask("tool", &same, vec![look]);
    let (pieces, _) = stand.run(&request, Reply::Allow);
    assert!(ended(&pieces, "seen"), "{pieces:#?}");

    // The number is this test's own, so that only its command is looked for.
    let sleep = format!("sleep 3{:06}", std::process::id() % 1_000_000);
    let (stand, request) = ask("stop", &same, vec![run(&format!("touch new.txt; {sleep} & {sleep}"), true)]);
    let mut answer = stand.codex().ask(&request).unwrap();
    let replier = answer.replier().unwrap();
    while let Some(piece) = answer.next().unwrap() {
        if let Delta::Asks(ask) = &piece {
            replier.reply(ask, Reply::Allow);
            break;
        }
    }
    let running = || Command::new("/usr/bin/pgrep").args(["-f", &format!("^{sleep}$")]).output().unwrap().stdout.split(|b| *b == b'\n').filter(|l| !l.is_empty()).count();
    let until = |n: usize| {
        let began = Instant::now();
        while running() != n {
            assert!(began.elapsed() < Duration::from_secs(10), "{} of its commands run, not {n}", running());
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    until(2);
    answer.stopper().unwrap().stop();
    until(0);

    if !scripts {
        return;
    }
    let script = |code: &str| json!({ "type": "custom_tool_call", "name": "exec", "input": code });
    let both = r#"const go = (f) => tools.exec_command({ cmd: "touch " + f, sandbox_permissions: "require_escalated", justification: "x" }).catch(() => 0);
await Promise.all([go("new.txt"), go("b.txt")]);"#;
    for (name, reply) in [("both-no", Reply::Deny), ("both-yes", Reply::Allow)] {
        let (stand, request) = ask(name, &same, vec![script(both)]);
        let (pieces, end) = stand.run(&request, reply);
        assert_eq!((asks(&pieces).len(), end), (2, Ok(())), "{pieces:#?}");
        assert_eq!([files(&stand).1, stand.0.join("project/b.txt").exists()], [reply == Reply::Allow; 2], "{pieces:#?}");
    }

    // A script that never ends, after a command that shows that it runs.
    let (stand, request) = ask("endless", &same, vec![script("await tools.exec_command({ cmd: \"cat a.txt\" }); while (true) {}")]);
    let host = || Command::new("/usr/bin/pgrep").args(["-f", "codex-code-mode-host"]).output().unwrap().stdout;
    let mut answer = stand.codex().ask(&request).unwrap();
    while !matches!(answer.next().unwrap(), Some(Delta::ToolEnded { .. })) {}
    assert!(!host().is_empty());
    answer.stopper().unwrap().stop();
    let began = Instant::now();
    while !host().is_empty() {
        assert!(began.elapsed() < Duration::from_secs(10), "the script still runs");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_shared_server_is_given_by_itself_and_each_call_asks() {
    let server = Server { name: "tickets".into(), command: "/bin/cat".into(), args: vec!["a b".into()], pass_env: vec!["TICKETS_TOKEN".into()], enabled: true };
    for (given, reply, said) in [(true, Reply::Allow, "accept"), (true, Reply::Deny, "decline"), (false, Reply::Allow, "decline")] {
        // It, and then one that it was not given.
        let stand = Stand::new(&format!("shared-{given}-{said}"), &format!("{WORK}{}{SERVER}{DONE}", SERVER.replace("\"x\"", "\"shared-tickets\"").replace("s1", "s0").replace("\"id\":9", "\"id\":19")));
        let mut codex = stand.codex();
        let settings = stand.0.join("config.toml");
        std::fs::write(&settings, "[mcp_servers.x]\ncommand = \"look\"\n").unwrap();
        codex.settings = Some(settings);
        let codex = codex.with_servers(vec![Server { enabled: given, ..server.clone() }]);
        let (pieces, end) = take(&codex, &stand.request(false), reply);
        assert_eq!(end, Ok(()));
        let sent = stand.sent();
        let start = &sent[3]["params"];
        assert_eq!((&start["sandbox"], &start["approvalPolicy"]), (&json!("read-only"), &json!(if given { "on-request" } else { "never" })));
        assert!(sent[5..7].iter().all(|l| l["result"]["decision"] == "decline"), "a plan changes nothing: {sent:?}");
        let replies: Vec<&str> = sent.iter().filter_map(|l| l["result"]["action"].as_str()).collect();
        assert_eq!(replies, [said, "decline", "decline", "decline"]);
        let asked: Vec<_> = asks(&pieces).into_iter().map(|a| (a.kind, a.what.as_str())).collect();
        let servers = &start["config"]["mcp_servers"];
        if given {
            assert_eq!(asked, [(AskKind::Other, "shared-tickets: look")]);
            assert_eq!(servers.as_object().unwrap().keys().collect::<Vec<_>>(), ["shared-tickets"], "the person's own for this program stay apart");
            let one = &servers["shared-tickets"];
            assert_eq!((&one["default_tools_approval_mode"], &one["required"], &one["env_vars"]), (&json!("prompt"), &json!(false), &json!(["TICKETS_TOKEN"])));
        } else {
            assert!(asked.is_empty() && servers.is_null());
        }
        assert!(!std::fs::read_to_string(stand.0.join("profile/config.toml")).unwrap().contains("mcp_servers"));
    }
}
