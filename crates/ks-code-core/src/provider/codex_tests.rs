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
        Request { model: ModelRef::new("codex", "gpt-6.2-sol"), max_output: 1, system: "Help.".into(), messages: vec![question], folder: Some(self.0.join("project")), may_change, tools: vec![&LOOK] }
    }

    /// Asks and replies; the pieces and how it ended.
    fn run(&self, request: &Request, reply: Reply) -> (Vec<Delta>, Result<(), ProviderError>) {
        let mut answer = self.codex().ask(request).unwrap();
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

    fn sent(&self) -> Vec<Value> {
        let sent = std::fs::read_to_string(self.0.join("sent.txt")).unwrap();
        sent.lines().skip(1).map(|l| serde_json::from_str(l).unwrap()).collect()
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
    let command = Ask { id: "\"q1\"".into(), call: "c1".into(), kind: AskKind::Command, what: "rm a".into(), also: vec![], detail: "cwd: /else".into(), files: false };
    let detail = "/p/a.txt -> /q/b.txt\n-one\n+two\n/p/c.txt (deleted)\n- gone\n";
    let change = Ask { id: "7".into(), call: "f1".into(), kind: AskKind::Change, what: "/p/a.txt".into(), also: vec!["/q/b.txt".into(), "/p/c.txt".into()], detail: detail.into(), files: false };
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
    assert_eq!(end.detail, format!("CODEX_HOME='{}' codex login", stand.0.join("profile").display()));
    assert_eq!(stand.sent().len(), 3, "nothing of the question was sent");
    assert_eq!(sign_in(Path::new("/it's")), r"CODEX_HOME='/it'\''s' codex login");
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
