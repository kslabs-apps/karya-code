//! A server on this computer says what each kind of provider says, and the system's `curl` asks it.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;

use super::*;
use crate::context::Message;
use crate::ledger::ModelRef;
use crate::tools::Tool;

const LOOK: Tool = Tool { name: "look", about: "Looks.", input: r#"{"type":"object","properties":{"at":{"type":"string"}}}"# };
const KEY: &str = "sk-test-\\\"4711";

/// Gives one answer after the other; what it was asked comes back as (head, body).
fn server(answers: Vec<(u32, String)>) -> (String, mpsc::Receiver<(String, Value)>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    let (send, asked) = mpsc::channel();
    std::thread::spawn(move || {
        for (status, answer) in answers {
            let Ok((stream, _)) = listener.accept() else { return };
            let mut read = BufReader::new(stream);
            let (mut head, mut length) = (String::new(), 0);
            loop {
                let mut line = String::new();
                read.read_line(&mut line).unwrap();
                if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap();
                }
                if line.trim().is_empty() {
                    break;
                }
                head.push_str(&line);
            }
            let mut body = vec![0; length];
            read.read_exact(&mut body).unwrap();
            assert!(body.is_ascii(), "every other sign is written out");
            let _ = send.send((head, serde_json::from_slice(&body).unwrap()));
            let _ = write!(read.get_mut(), "HTTP/1.1 {status} x\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{answer}");
        }
    });
    (address, asked)
}

fn events(all: &[Value]) -> String {
    all.iter().map(|e| format!("event: x\ndata: {e}\n\n")).collect()
}

fn web(kind: Kind, address: &str, key: bool) -> Web {
    Web::new(Source::new("own-1", kind, address, "some-model", "32000", key).unwrap(), key.then(|| Secret::new(KEY).unwrap()))
}

fn question(text: &str) -> Request {
    let message = |role, text: &str| Message { role, parts: vec![Part::Text(text.into())] };
    Request {
        model: ModelRef::new("own-1", "model"),
        max_output: 100,
        system: "Be short.".into(),
        messages: vec![message(Role::User, "first"), message(Role::Assistant, "yes"), message(Role::User, text)],
        folder: None,
        may_change: false,
        connectors: false,
        tools: vec![&LOOK],
        write_policy: None,
    }
}

use crate::context::Part;

/// The whole answer; a tool says "seen" and what it was given.
fn run(web: &Web, text: &str) -> (Vec<Delta>, Option<ProviderError>) {
    let mut answer = match web.ask(&question(text)) {
        Ok(answer) => answer,
        Err(e) => return (Vec::new(), Some(e)),
    };
    let replier = answer.replier().unwrap();
    let mut all = Vec::new();
    loop {
        match answer.next() {
            Ok(Some(piece)) => {
                if let Delta::Uses(call) = &piece {
                    replier.result(&call.id, true, &format!("seen {}", call.input["at"].as_str().unwrap_or("nothing")));
                }
                all.push(piece);
            }
            Ok(None) => return (all, None),
            Err(e) => return (all, Some(e)),
        }
    }
}

fn texts(all: &[Delta]) -> String {
    all.iter().filter_map(|d| if let Delta::Text(t) = d { Some(t.as_str()) } else { None }).collect()
}

fn ended(all: &[Delta]) -> Vec<&str> {
    all.iter().filter_map(|d| if let Delta::ToolEnded { output, .. } = d { Some(output.as_str()) } else { None }).collect()
}

#[test]
fn openais_way_with_image_url_and_other_providers() {
    let parts = vec![
        Part::Text("What is here?".into()),
        Part::Image {
            name: "shot.png".into(),
            media_type: "image/png".into(),
            data_base64: "iVBORw0KGgo=".into(),
        },
    ];
    let msg = vec![crate::context::Message { role: Role::User, parts }];
    assert_eq!(
        messages_of(Kind::OpenAi, &msg),
        vec![json!({
            "role": "user",
            "content": [
                { "type": "text", "text": "What is here?" },
                { "type": "image_url", "image_url": { "url": "data:image/png;base64,iVBORw0KGgo=" } }
            ]
        })]
    );
    assert_eq!(
        messages_of(Kind::Anthropic, &msg),
        vec![json!({
            "role": "user",
            "content": [
                { "type": "text", "text": "What is here?" },
                { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo=" } }
            ]
        })]
    );
    assert_eq!(
        messages_of(Kind::Google, &msg),
        vec![json!({
            "role": "user",
            "parts": [
                { "text": "What is here?" },
                { "inlineData": { "mimeType": "image/png", "data": "iVBORw0KGgo=" } }
            ]
        })]
    );
    // Text-only OpenAI messages remain plain strings for maximum server compatibility.
    assert_eq!(
        messages_of(Kind::OpenAi, &[crate::context::Message { role: Role::User, parts: vec![Part::Text("plain".into())] }]),
        vec![json!({ "role": "user", "content": "plain" })]
    );
}

#[test]
fn openais_way_with_two_tools_and_a_second_round() {
    let delta = |d: Value, end: Value| json!({ "choices": [{ "delta": d, "finish_reason": end }] });
    let call = |n: u32, d: Value| delta(json!({ "tool_calls": [{ "index": n, "id": d["id"], "function": { "name": d["name"], "arguments": d["arguments"] } }] }), Value::Null);
    let first = events(&[
        delta(json!({ "reasoning_content": "hm" }), Value::Null),
        delta(json!({ "content": "I look. " }), Value::Null),
        call(0, json!({ "id": "a", "name": "look", "arguments": "{\"at\":" })),
        call(0, json!({ "arguments": "\"हिन्दी\"}" })),
        call(1, json!({ "id": "b", "name": "look", "arguments": "" })),
        delta(json!({}), json!("tool_calls")),
    ]) + "data: [DONE]\n\n";
    let second = events(&[delta(json!({ "content": "Done: ठीक 🙂" }), Value::Null), delta(json!({}), json!("stop"))]) + "data: [DONE]\n\n";
    let (address, asked) = server(vec![(200, first), (200, second)]);
    let (all, problem) = run(&web(Kind::OpenAi, &address, true), "look \"there\"\n\\ हाँ");
    assert_eq!((texts(&all).as_str(), problem), ("I look. Done: ठीक 🙂", None));
    assert_eq!(ended(&all), ["seen हिन्दी", "seen nothing"]);
    let (head, body) = asked.recv().unwrap();
    assert!(head.starts_with("POST /v1/chat/completions ") && head.contains(&format!("Authorization: Bearer {KEY}\r\n")), "{head}");
    assert!(head.contains("\r\nAccept: text/event-stream\r\n"), "{head}");
    assert!(head.contains(&format!("\r\nUser-Agent: Karya-Code/{}\r\n", env!("CARGO_PKG_VERSION"))), "{head}");
    assert_eq!(body["messages"][3]["content"], "look \"there\"\n\\ हाँ");
    assert!(body["messages"][0]["content"].as_str().unwrap().starts_with("Be short."));
    assert_eq!((&body["max_tokens"], &body["tools"][0]["function"]["name"]), (&json!(100), &json!("look")));
    let (_, body) = asked.recv().unwrap();
    assert_eq!((&body["messages"][4]["reasoning_content"], &body["messages"][4]["tool_calls"][1]["id"]), (&json!("hm"), &json!("b")));
    assert_eq!(body["messages"][5], json!({ "role": "tool", "tool_call_id": "a", "content": "seen हिन्दी" }));
}

#[test]
fn anthropics_way_keeps_the_models_own_signs() {
    let first = events(&[
        json!({ "type": "message_start" }),
        json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "thinking", "thinking": "", "signature": "" } }),
        json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "thinking_delta", "thinking": "hm" } }),
        json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "signature_delta", "signature": "xyz" } }),
        json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "tool_use", "id": "t1", "name": "look", "input": {} } }),
        json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "input_json_delta", "partial_json": "{\"at\":\"x\"}" } }),
        json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" } }),
        json!({ "type": "message_stop" }),
    ]);
    let second = events(&[
        json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
        json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "Yes." } }),
        json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" } }),
        json!({ "type": "message_stop" }),
    ]);
    let (address, asked) = server(vec![(200, first), (200, second)]);
    let (all, problem) = run(&web(Kind::Anthropic, &address, true), "q");
    assert_eq!((texts(&all).as_str(), problem, ended(&all)), ("Yes.", None, vec!["seen x"]));
    let (head, body) = asked.recv().unwrap();
    assert!(head.starts_with("POST /v1/messages ") && head.contains(&format!("x-api-key: {KEY}")) && head.contains("anthropic-version: 2023-06-01"));
    assert_eq!(body["messages"][2]["content"][0]["cache_control"]["type"], "ephemeral");
    let (_, body) = asked.recv().unwrap();
    assert_eq!(body["messages"][3]["content"][0], json!({ "type": "thinking", "thinking": "hm", "signature": "xyz" }));
    assert_eq!(body["messages"][3]["content"][1]["input"], json!({ "at": "x" }));
    assert_eq!(body["messages"][4]["content"][0], json!({ "type": "tool_result", "tool_use_id": "t1", "content": "seen x", "is_error": false, "cache_control": { "type": "ephemeral" } }));
}

#[test]
fn googles_way_keeps_the_models_own_signs() {
    let part = |p: Value, end: Value| json!({ "candidates": [{ "content": { "parts": [p] }, "finishReason": end }] });
    let first = events(&[
        part(json!({ "text": "secret thought", "thought": true }), Value::Null),
        part(json!({ "functionCall": { "name": "look", "args": { "at": "y" } }, "thoughtSignature": "abc" }), json!("STOP")),
    ]);
    let second = events(&[part(json!({ "text": "Yes." }), json!("STOP"))]);
    let (address, asked) = server(vec![(200, first), (200, second)]);
    let (all, problem) = run(&web(Kind::Google, &address, true), "q");
    assert_eq!((texts(&all).as_str(), problem, ended(&all)), ("Yes.", None, vec!["seen y"]));
    let (head, _) = asked.recv().unwrap();
    assert!(head.starts_with("POST /v1/models/some-model:streamGenerateContent?alt=sse ") && head.contains(&format!("x-goog-api-key: {KEY}")), "{head}");
    let (_, body) = asked.recv().unwrap();
    assert_eq!(body["contents"][3]["parts"][1]["thoughtSignature"], "abc");
    assert_eq!(body["contents"][4]["parts"][0]["functionResponse"], json!({ "name": "look", "response": { "result": "seen y" } }));
}

#[test]
fn every_refusal_says_what_it_is_and_never_the_key() {
    let refused = |status: u32, body: String| {
        let (address, _asked) = server(vec![(status, body)]);
        run(&web(Kind::OpenAi, &address, true), "q").1.unwrap()
    };
    let said = |text: &str| json!({ "error": { "message": text } }).to_string();
    let e = refused(401, said(&format!("wrong key {KEY}")));
    assert_eq!((e.problem, e.detail.as_str()), (Problem::NotAllowed, "HTTP 401"));
    assert_eq!(refused(429, said("slow down")).problem, Problem::LimitReached);
    assert_eq!(refused(503, "<html>busy</html>".into()), error(Problem::Unreachable, "HTTP 503"));
    let e = refused(404, said(&format!("no such model, {KEY}")));
    assert_eq!((e.problem, e.detail.as_str()), (Problem::NoModel, "HTTP 404 no such model, …"));
    assert_eq!(refused(410, String::new()).problem, Problem::NoModel);
    // Never followed: the key would go along.
    assert_eq!(refused(302, String::new()).problem, Problem::Rejected);
    // Google puts it in a list, over several lines.
    assert_eq!(refused(400, "[{\n \"error\": {\n  \"message\": \"bad\"\n }\n}]\n".into()).detail, "HTTP 400 bad");
    let late = events(&[json!({ "choices": [{ "delta": { "content": "a" } }] }), json!({ "error": { "message": "broke" } })]);
    assert_eq!(refused(200, late).detail, "HTTP 400 broke");
}

#[test]
fn an_answer_that_is_cut_off_is_no_whole_answer() {
    let text = |end: Value| events(&[json!({ "choices": [{ "delta": { "content": "half" }, "finish_reason": end }] })]);
    let (address, _asked) = server(vec![(200, text(Value::Null)), (200, text(json!("length")))]);
    let web = web(Kind::OpenAi, &address, false);
    let (all, problem) = run(&web, "q");
    assert_eq!((texts(&all).as_str(), problem.unwrap().problem), ("half", Problem::Unreachable));
    assert!(run(&web, "q").1.unwrap().detail.contains("cut off"));
}

#[test]
fn a_model_without_tools_is_asked_again_without_them() {
    let good = events(&[json!({ "choices": [{ "delta": { "content": "ok" }, "finish_reason": "stop" }] })]);
    let (address, asked) = server(vec![(400, json!({ "error": { "message": "some-model does not support tools" } }).to_string()), (200, good)]);
    let (all, problem) = run(&web(Kind::OpenAi, &address, false), "q");
    assert_eq!((texts(&all).as_str(), problem), ("ok", None));
    let (head, body) = asked.recv().unwrap();
    assert!(body["tools"].is_array() && !head.contains("Authorization"));
    assert!(asked.recv().unwrap().1["tools"].is_null());
}

#[test]
fn nobody_there_and_a_lost_key_are_said() {
    // A port that was free a moment ago.
    let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    assert_eq!(run(&web(Kind::OpenAi, &format!("http://{free}"), false), "q").1.unwrap().problem, Problem::Unreachable);
    let lost = Web { key: None, ..web(Kind::OpenAi, "https://example.org", true) };
    assert_eq!(run(&lost, "q").1.unwrap().problem, Problem::NotAllowed);
}

#[test]
fn a_stop_ends_the_wait_for_the_server_and_for_a_tool() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut answer = web(Kind::OpenAi, &format!("http://{}", listener.local_addr().unwrap()), false).ask(&question("q")).unwrap();
    let stopper = answer.stopper().unwrap();
    let waiting = std::thread::spawn(move || answer.next().is_err());
    // It is connected and waits for an answer that never comes.
    let _connection = listener.accept().unwrap();
    stopper.stop();
    assert!(waiting.join().unwrap());

    let call = events(&[json!({ "choices": [{ "delta": { "tool_calls": [{ "id": "a", "function": { "name": "look", "arguments": {} } }] }, "finish_reason": "tool_calls" }] })]);
    let (address, _asked) = server(vec![(200, call)]);
    let mut answer = web(Kind::OpenAi, &address, false).ask(&question("q")).unwrap();
    let replier = answer.replier();
    while !matches!(answer.next().unwrap(), Some(Delta::Uses(_))) {}
    drop(replier);
    assert!(answer.next().is_err());
}

#[test]
fn rate_limit_reset_headers_are_parsed_from_allowlist_only() {
    assert_eq!(parse_reset_headers("HTTP/1.1 429 Too Many Requests\r\nRetry-After: 45\r\nAuthorization: Bearer secret\r\n"), Some("in 45s".into()));
    assert_eq!(parse_reset_headers("HTTP/1.1 429 Too Many Requests\r\nX-RateLimit-Reset-Tokens: 1m30s\r\n"), Some("in 1m30s".into()));
    assert_eq!(parse_reset_headers("HTTP/1.1 429 Too Many Requests\r\nanthropic-ratelimit-unified-reset: 1766549200\r\n"), Some("2025-12-24 04:06 UTC".into()));
    assert_eq!(parse_reset_headers("HTTP/1.1 429 Too Many Requests\r\nX-Custom-Secret: 123\r\n"), None);
    // Earlier block header is cleared when a newer HTTP status line arrives.
    assert_eq!(parse_reset_headers("HTTP/1.1 100 Continue\r\nRetry-After: 10\r\n\r\nHTTP/1.1 429 Too Many Requests\r\n"), None);

    // End-to-end through curl --dump-header.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut read = BufReader::new(stream);
        let mut len = 0usize;
        let mut line = String::new();
        while read.read_line(&mut line).is_ok_and(|n| n > 2) {
            if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                len = n.trim().parse().unwrap();
            }
            line.clear();
        }
        let mut body = vec![0; len];
        let _ = read.read_exact(&mut body);
        let err_body = r#"{"error":{"message":"slow down"}}"#;
        let _ = write!(
            read.get_mut(),
            "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 120\r\nX-Secret: must-not-leak\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{err_body}",
            err_body.len()
        );
    });
    let err = run(&web(Kind::OpenAi, &address, false), "q").1.unwrap();
    assert_eq!(err.problem, Problem::LimitReached);
    assert_eq!(err.reset_at.as_deref(), Some("in 2m"));
    assert!(!err.detail.contains("must-not-leak"));
}

#[test]
fn a_stop_counts_while_somebody_could_still_reply() {
    let call = events(&[json!({ "choices": [{ "delta": { "tool_calls": [{ "id": "a", "function": { "name": "look", "arguments": {} } }] }, "finish_reason": "tool_calls" }] })]);
    let (address, _asked) = server(vec![(200, call)]);
    let mut answer = web(Kind::OpenAi, &address, false).ask(&question("q")).unwrap();
    let (_replier, stopper) = (answer.replier(), answer.stopper().unwrap());
    while !matches!(answer.next().unwrap(), Some(Delta::Uses(_))) {}
    stopper.stop();
    let (done, waited) = mpsc::channel();
    std::thread::spawn(move || done.send(answer.next().is_err()));
    assert_eq!(waited.recv_timeout(std::time::Duration::from_secs(10)), Ok(true));
}

#[test]
fn a_key_is_not_left_where_a_long_message_is_cut() {
    let long = format!("{}{KEY} and more", "x".repeat(495));
    let (address, _asked) = server(vec![(400, json!({ "error": { "message": long } }).to_string())]);
    let said = run(&web(Kind::OpenAi, &address, true), "q").1.unwrap().to_string();
    assert!(said.contains("xxx") && !said.contains("sk-"), "{said}");
}

#[test]
fn a_question_that_curl_cannot_take_is_refused_before() {
    let (address, asked) = server(vec![(200, String::new())]);
    let web = web(Kind::OpenAi, &address, false);
    // Seven signs each on the way.
    let refused = web.ask(&question(&"क".repeat(MOST_ASKED / 6))).err().unwrap();
    assert!(refused.to_string().contains("too long") && asked.try_recv().is_err(), "{refused}");
}

#[test]
fn too_many_tools_at_once_end_the_answer_and_an_empty_word_does_not() {
    let calls: Vec<Value> = (0..=MOST_CALLS).map(|n| json!({ "index": n, "id": format!("c{n}"), "function": { "name": "look", "arguments": "{}" } })).collect();
    let (address, _asked) = server(vec![(200, events(&[json!({ "choices": [{ "delta": { "tool_calls": calls }, "finish_reason": "tool_calls" }] })]))]);
    assert!(run(&web(Kind::OpenAi, &address, false), "q").1.unwrap().to_string().contains("too many tools"));
    let piece = |text: &str, end: &str| json!({ "choices": [{ "delta": { "content": text }, "finish_reason": end }] });
    let (address, _asked) = server(vec![(200, events(&[piece("a", ""), piece("b", "stop")]))]);
    let (all, wrong) = run(&web(Kind::OpenAi, &address, false), "q");
    assert_eq!((texts(&all).as_str(), wrong), ("ab", None));
}

#[test]
fn an_address_is_saved_as_it_will_be_read_and_a_yes_is_for_one_address() {
    for typed in ["https://a.org/v1//chat/completions", "https://a.org/v1/messages/models/", "https://a.org/v1//", "https://a.org/models"] {
        assert!(Source::new("own-1", Kind::OpenAi, typed, "m", "32000", false).unwrap().is_good(), "{typed}");
    }
    let known = |address: &str| web(Kind::OpenAi, address, false).provider().known_as();
    assert_ne!(known("https://a.org/v1"), known("https://b.org/v1"));
    assert!(!Source::new("own-1", Kind::OpenAi, "http://localhost:11434/v1", "big:120b-Cloud", "32000", false).unwrap().is_here());
}

#[test]
fn an_address_is_safe_or_refused() {
    let good = |typed: &str| Source::new("own-1", Kind::OpenAi, typed, "m", "32 000", false).map(|s| (s.address.clone(), s.is_here()));
    assert_eq!(good(" HTTPS://api.example.org/v1/chat/completions/ "), Ok(("https://api.example.org/v1".into(), false)));
    for here in ["http://localhost:11434/v1", "http://127.0.0.1:8080", "http://[::1]:1234/v1"] {
        assert_eq!(good(here), Ok((here.into(), true)), "{here}");
    }
    for open in ["http://example.org", "http://192.168.1.5:11434/v1", "http://localhost.example.org/v1", "http://127.0.0.1.example.org"] {
        assert_eq!(good(open), Err(Wrong::NotSafe), "{open}");
    }
    for bad in ["", "example.org", "ftp://example.org", "file:///etc/passwd", "https://", "https://a@b.org", "https://a.org/?k=1", "https://a.org/#x", "https://a.org:99999", "https://a.org/\"\nurl=x", "https://a.org/../x", "https://[::1", "https://{a,b}.org"] {
        assert_eq!(good(bad), Err(Wrong::Address), "{bad}");
    }
    let model = |m: &str, w: &str| Source::new("own-1", Kind::Google, "https://a.org", m, w, false).map(|s| (s.model, s.window));
    assert_eq!(model("models/some-model:latest", "1,000,000"), Ok(("some-model:latest".into(), 1_000_000)));
    assert_eq!((model("a b", "9000"), model("../x", "9000"), model("a", "12"), model("a", "x")), (Err(Wrong::Model), Err(Wrong::Model), Err(Wrong::Window), Err(Wrong::Window)));
    // A name under which a program on this computer passes everything on.
    assert!(!Source::new("own-1", Kind::OpenAi, "http://localhost:11434/v1", "big:120b-cloud", "32000", false).unwrap().is_here());
    let shown = |address: &str, m: &str, name: &str| Source::new("own-1", Kind::OpenAi, address, m, "32000", false).unwrap().named(name);
    let nvidia = "https://integrate.api.nvidia.com/v1";
    for (address, m, name, title) in [
        (nvidia, "nvidia/nemotron-3.5-super-vl-120b-a12b", "", "NVIDIA Cloud: Nemotron 3.5 Super VL 120B"),
        (nvidia, "minimaxai/minimax-m3.1-flash", "", "NVIDIA Cloud: MiniMax M3.1 Flash"),
        (nvidia, "z-ai/glm-5.3-flash", " My \n\u{202e}GLM ", "NVIDIA Cloud: My GLM"),
        ("https://api.deepseek.com", "deepseek-chat", "", "DeepSeek: DeepSeek Chat"),
        ("http://localhost:11434/v1", "qwen4:7b", "", "Ollama: Qwen4 7B"),
        ("http://localhost:9/v1", "a3b", "", "localhost: a3b"),
        // A name cannot claim another place.
        ("https://nvidia.example.org/v1", "m", "NVIDIA Cloud", "nvidia.example.org: NVIDIA Cloud"),
    ] {
        let source = shown(address, m, name);
        assert!(source.title() == title && source.is_good() && source.model == m, "{}", source.title());
    }
    assert!(!Source { name: "a\nb".into(), ..shown(nvidia, "m", "") }.is_good());
    assert!(PRESETS.iter().all(|p| Source::new("own-1", p.kind, p.address, "m", "32000", false).is_ok_and(|s| s.address == p.address)));
    assert!(Secret::new("two words").is_none() && Secret::new("a\r\nb").is_none() && Secret::new(" ").is_none());
    assert!(Secret::new(&"k".repeat(2560)).is_some() && Secret::new(&"k".repeat(2561)).is_none(), "Windows keeps no more");
}

/// An answer in OpenAI's way that calls these tools, or ends with a text.
fn calls(all: &[(&str, Value)]) -> (u32, String) {
    let all: Vec<Value> = all.iter().enumerate().map(|(n, (name, input))| json!({ "index": n, "id": "same", "function": { "name": name, "arguments": input.to_string() } })).collect();
    (200, events(&[json!({ "choices": [{ "delta": { "tool_calls": all }, "finish_reason": "tool_calls" }] })]))
}

fn ends(text: &str) -> (u32, String) {
    (200, events(&[json!({ "choices": [{ "delta": { "content": text }, "finish_reason": "stop" }] })]))
}

struct Place(std::path::PathBuf);

impl Place {
    fn new(name: &str) -> Place {
        let folder = std::env::temp_dir().join(format!("ks-code-web-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("a.txt"), "one\n").unwrap();
        Place(folder)
    }

    fn text(&self) -> String {
        std::fs::read_to_string(self.0.join("a.txt")).unwrap()
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// One whole turn as the window runs it, with what was asked and the results in the ledger.
fn turn(place: &Place, address: &str, mode: crate::ledger::Mode, reply: impl Fn(&Ask) -> Reply) -> (Vec<Ask>, Vec<(String, crate::ledger::ToolStatus, String)>) {
    use crate::ledger::{Body, Ledger};
    use crate::turn::{Next, Turn};
    let mut ledger = Ledger::in_memory().unwrap();
    let project = ledger.add_project("p", place.0.to_str()).unwrap();
    let thread = ledger.start_thread(&project, None).unwrap();
    let providers = super::super::Providers::default().with_own([web(Kind::OpenAi, address, false)]);
    let Some((mut turn, Next::Ask(adapter, request))) = Turn::start(&mut ledger, &providers, &thread, "do it", &ModelRef::new("own-1", "model"), mode).unwrap() else { panic!() };
    let (mut answer, mut asked) = (adapter.ask(&request).unwrap(), Vec::new());
    turn.listen(answer.replier());
    while let Some(piece) = answer.next().unwrap() {
        turn.add(&mut ledger, piece).unwrap();
        while let Some(ask) = turn.asked().cloned() {
            assert!(turn.decide(&ask.id, reply(&ask)));
            asked.push(ask);
        }
    }
    turn.finish(&mut ledger).unwrap();
    let tool = |body| if let Body::Tool { name, result: Some((status, output)), .. } = body { Some((name, status, output)) } else { None };
    (asked, ledger.entries(&thread).unwrap().into_iter().filter_map(|e| tool(e.body)).collect())
}

#[test]
fn one_connection_has_many_models_and_the_old_ones_stay_what_they_are() {
    // As 1.0 wrote it.
    let old = "id = \"own-1\"\nkind = \"open-ai\"\naddress = \"http://127.0.0.1:1/v1\"\nmodel = \"one\"\nwindow = 32000\nkey = true\n";
    let source: Source = toml::from_str(old).unwrap();
    assert!(source.is_good() && toml::to_string(&source).unwrap() == old, "an older app reads what this one writes");
    let ids = |s: &Source| Web::new(s.clone(), None).provider().models.iter().map(|m| m.id.clone()).collect::<Vec<_>>();
    let known_as = |s: &Source| Web::new(s.clone(), None).provider().known_as();
    assert_eq!(ids(&source), ["model"]);
    let more = |model: &str, window| More { model: model.into(), name: String::new(), window };
    let both = source.with(more("model", 64_000)).unwrap();
    assert_eq!((ids(&both), known_as(&both)), (vec!["model".to_owned(), "m:model".into()], known_as(&source)));
    let back: Source = toml::from_str(&toml::to_string(&both).unwrap()).unwrap();
    assert_eq!(back, both);
    for no in [more("one", 64_000), more("model", 64_000), more("a b", 64_000), more("c", 1)] {
        assert!(both.with(no).is_none());
    }
    // Without the first one the other keeps its id, and no thread gets another model under the old one.
    let other = both.without("model").unwrap();
    assert!(ids(&other) == ["m:model"] && other.is_good() && other.without("m:model").is_none());
    assert_eq!(ids(&other.with(more("one", 16_000)).unwrap()), ["model", "m:model"]);
    assert_eq!(both.without("m:model").unwrap(), source);
    // One that passes everything on makes the person be told.
    assert!(both.is_here() && !both.with(more("big-cloud", 64_000)).unwrap().is_here());
    for bad in [Source { more: vec![more("one", 32_000)], ..source.clone() }, Source { more: vec![more("a\nb", 32_000)], ..source.clone() }, Source { first_gone: true, ..source.clone() }] {
        assert!(!bad.is_good(), "{bad:?}");
    }

    let (address, heard) = server(vec![ends("two"), ends("one")]);
    let source = Source::new("own-1", Kind::OpenAi, &address, "one", "32000", false).unwrap().with(more("two", 64_000)).unwrap();
    let web = Web::new(source, None);
    assert_eq!(web.provider().models.iter().map(|m| m.context_window).collect::<Vec<_>>(), [32_000, 64_000]);
    for (id, model) in [("m:two", "two"), ("model", "one")] {
        let mut answer = web.ask(&Request { model: ModelRef::new("own-1", id), ..question("q") }).unwrap();
        while answer.next().unwrap().is_some() {}
        assert_eq!(heard.recv().unwrap().1["model"], model);
    }
    let gone = web.ask(&Request { model: ModelRef::new("own-1", "m:three"), ..question("q") }).err().unwrap();
    assert_eq!(gone.problem, Problem::NoModel);
}

#[cfg(not(windows))]
const SHELL: &str = "Bash";
#[cfg(windows)]
const SHELL: &str = "PowerShell";

#[test]
fn each_change_and_command_asks_and_a_no_changes_nothing() {
    use crate::ledger::{Mode, ToolStatus};
    use crate::provider::AskKind;
    let edit = |old: &str, new: &str| ("Edit", json!({ "path": "a.txt", "old_string": old, "new_string": new }));
    let script = || vec![calls(&[("read_lines", json!({ "path": "a.txt" }))]), calls(&[edit("one", "two"), edit("two", "three"), (SHELL, json!({ "command": "echo said" }))]), ends("done")];

    let place = Place::new("yes");
    let (address, heard) = server(script());
    let (asked, tools) = turn(&place, &address, Mode::Quick, |_| Reply::Allow);
    assert_eq!(asked.iter().map(|a| (a.kind, a.what.as_str(), a.files)).collect::<Vec<_>>(), [(AskKind::Change, "a.txt", true), (AskKind::Change, "a.txt", true), (AskKind::Command, "echo said", false)]);
    assert_eq!((place.text().as_str(), tools.len(), tools[3].2.as_str()), ("three\n", 4, "said"));
    let (_, body) = heard.recv().unwrap();
    let offered: Vec<&str> = body["tools"].as_array().unwrap().iter().map(|t| t["function"]["name"].as_str().unwrap()).collect();
    assert!(
        offered.windows(2).all(|w| w[0] <= w[1])
            && ["Edit", "Write", SHELL].iter().all(|name| offered.contains(name))
            && body["messages"][0]["content"].as_str().unwrap().contains("Your tools change files"),
        "{offered:?}"
    );

    // A yes to all changes is for files only.
    let place = Place::new("files");
    let (asked, _) = turn(&place, &server(script()).0, Mode::Build, |a| if a.kind == AskKind::Change { Reply::AllowFiles } else { Reply::Deny });
    assert_eq!((asked.len(), asked[1].kind, place.text().as_str()), (2, AskKind::Command, "three\n"));

    let place = Place::new("no");
    let (asked, tools) = turn(&place, &server(script()).0, Mode::Quick, |_| Reply::Deny);
    // The second one does not fit the file that did not change, so there is nothing to ask about.
    assert_eq!((asked.len(), place.text().as_str(), tools[1].1, tools[3].1), (2, "one\n", ToolStatus::Denied, ToolStatus::Denied));
}

#[test]
fn where_nothing_may_change_nothing_is_offered_asked_or_done() {
    use crate::ledger::{Mode, ToolStatus};
    for mode in [Mode::Plan, Mode::Spec, Mode::Review] {
        let place = Place::new(mode.word());
        let wants = [("Write", json!({ "path": "new.txt", "content": "x" })), (SHELL, json!({ "command": "echo x > new.txt" })), ("write", json!({ "path": "new.txt", "content": "x" }))];
        let (address, heard) = server(vec![calls(&wants), ends("a plan")]);
        let (asked, tools) = turn(&place, &address, mode, |_| Reply::Allow);
        assert!(asked.is_empty() && tools.len() == 3 && tools.iter().all(|t| t.1 == ToolStatus::Failed && t.2.contains("no such tool")), "{tools:?}");
        assert!(!place.0.join("new.txt").exists());
        let (_, body) = heard.recv().unwrap();
        assert!(!body["tools"].to_string().contains("\"Edit\"") && body["messages"][0]["content"].as_str().unwrap().contains("You cannot change files"));
    }
}

#[test]
fn a_stop_while_the_person_thinks_does_nothing() {
    let place = Place::new("thinks");
    let (address, _heard) = server(vec![calls(&[("Write", json!({ "path": "new.txt", "content": "x" }))])]);
    let request = Request { folder: Some(place.0.clone()), may_change: true, ..question("q") };
    let mut answer = web(Kind::OpenAi, &address, false).ask(&request).unwrap();
    let (replier, stopper) = (answer.replier().unwrap(), answer.stopper().unwrap());
    let ask = loop {
        if let Some(Delta::Asks(ask)) = answer.next().unwrap() {
            break ask;
        }
    };
    // The reply to another question is none to this one.
    replier.reply(&Ask { id: "work:9:9".into(), ..ask }, Reply::Allow);
    stopper.stop();
    assert!(answer.next().is_err() && !place.0.join("new.txt").exists());
}

/// A server that says what it was called with, a script for the shell. `steps` run after its tools were listed.
#[cfg(unix)]
fn shared(place: &Place, name: &str, steps: &str) -> Server {
    let script = format!(
        r#"get() {{ read -r l || exit 0; printf '%s\n' "$l" >> '{0}/{name}.log'; id=$(printf '%s' "$l" | sed -n 's/.*"id":\([0-9]*\).*/\1/p'); }}
say() {{ printf '%s\n' '{{"jsonrpc":"2.0","id":'$id',"result":'"$1"'}}'; }}
get; say '{{"protocolVersion":"2025-06-18","capabilities":{{}}}}'; get
get; say '{{"tools":[{{"name":"look.up","description":"Looks.","inputSchema":{{"type":"object"}}}}]}}'
{steps}"#,
        place.0.display()
    );
    let file = place.0.join(format!("{name}.sh"));
    std::fs::write(&file, script).unwrap();
    Server { name: name.into(), command: "/bin/sh".into(), args: vec![file.to_str().unwrap().into()], pass_env: Vec::new(), enabled: true }
}

#[cfg(unix)]
#[test]
fn each_call_of_a_shared_server_asks_and_a_no_calls_nothing() {
    for may_change in [false, true] {
        let place = Place::new(&format!("shared-{may_change}"));
        let servers = vec![
            shared(&place, "tickets", r#"get; say '{"content":[{"type":"text","text":"two tickets"}]}'; cat > /dev/null"#),
            Server { command: "/nowhere/x".into(), ..shared(&place, "gone", "") },
            Server { enabled: false, ..shared(&place, "off", "") },
        ];
        let name = "shared-tickets__look_up";
        let wants = [(name, json!({ "at": 1 })), (name, json!({ "at": 2 })), ("shared-off__look_up", json!({}))];
        let (address, heard) = server(vec![calls(&wants), ends("done")]);
        let request = Request { folder: Some(place.0.clone()), may_change, ..question("q") };
        let mut answer = web(Kind::OpenAi, &address, false).for_turn(servers).unwrap().ask(&request).unwrap();
        let replier = answer.replier().unwrap();
        let (mut asked, mut all) = (Vec::new(), Vec::new());
        while let Some(piece) = answer.next().unwrap() {
            if let Delta::Uses(call) = &piece {
                replier.result(&call.id, false, "no such tool");
            }
            if let Delta::Asks(ask) = &piece {
                let log = std::fs::read_to_string(place.0.join("tickets.log")).unwrap();
                assert!(!log.contains("tools/call"), "nothing is called before a yes, nor after a no");
                assert_eq!((ask.kind, &*ask.what, ask.files), (crate::provider::AskKind::Other, "shared-tickets: look.up", false));
                // "All file changes" is a yes for this one only.
                replier.reply(ask, if asked.is_empty() { Reply::Deny } else { Reply::AllowFiles });
                asked.push(ask.detail.clone());
            }
            all.push(piece);
        }
        assert_eq!(asked, [r#"{"at":1}"#, r#"{"at":2}"#]);
        let said = ended(&all);
        assert!(said.len() == 3 && said[0].contains("did not allow") && said[1] == "two tickets" && said[2] == "no such tool", "{said:?}");
        let log = std::fs::read_to_string(place.0.join("tickets.log")).unwrap();
        assert!(log.matches("tools/call").count() == 1 && log.contains(r#""arguments":{"at":2}"#) && log.contains(r#""name":"look.up""#), "{log}");
        let (_, body) = heard.recv().unwrap();
        let (tools, system) = (body["tools"].to_string(), body["messages"][0]["content"].to_string());
        assert!(tools.contains(name) && !tools.contains("shared-off") && system.contains("did not start, so their tools are not there: shared-gone."), "{system}");
        assert!(!place.0.join("off.log").exists());
    }
}

#[cfg(unix)]
#[test]
fn a_stop_counts_while_a_shared_server_starts_or_is_called() {
    for starting in [true, false] {
        let place = Place::new(&format!("shared-stop-{starting}"));
        let mut slow = shared(&place, "slow", "get; sleep 300");
        if starting {
            std::fs::write(&slow.args[0], "sleep 300").unwrap();
        }
        slow.args.push("here".into());
        let (address, _heard) = server(vec![calls(&[("shared-slow__look_up", json!({}))])]);
        let mut answer = web(Kind::OpenAi, &address, false).for_turn(vec![slow]).unwrap().ask(&question("q")).unwrap();
        let (replier, stopper) = (answer.replier().unwrap(), answer.stopper().unwrap());
        if !starting {
            let ask = loop {
                if let Some(Delta::Asks(ask)) = answer.next().unwrap() {
                    break ask;
                }
            };
            replier.reply(&ask, Reply::Allow);
        }
        let began = std::time::Instant::now();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            stopper.stop();
        });
        assert!(answer.next().is_err() && began.elapsed() < Duration::from_secs(5));
    }
}

#[test]
fn openai_requests_stream_usage_and_retry_without_stream_options_on_400() {
    // (a) `stream_options.include_usage: true` is sent and final-chunk usage is parsed.
    let stream = events(&[
        json!({ "choices": [{ "delta": { "content": "hi" }, "finish_reason": "stop" }] }),
        json!({ "choices": [], "usage": { "prompt_tokens": 11, "prompt_tokens_details": { "cached_tokens": 4 }, "completion_tokens": 3 } }),
    ]);
    let (address, heard) = server(vec![(200, stream)]);
    let mut answer = web(Kind::OpenAi, &address, false).ask(&question("q")).unwrap();
    while answer.next().unwrap().is_some() {}
    let (_, body) = heard.recv().unwrap();
    assert_eq!(body["stream_options"], json!({ "include_usage": true }), "sent: {body}");
    let usage = answer.usage().expect("expected final-chunk usage");
    assert_eq!(usage.input_tokens, Some(11));
    assert_eq!(usage.cache_read_input_tokens, Some(4));
    assert_eq!(usage.output_tokens, Some(3));

    // (b) HTTP 400 and 422 rejecting stream_options trigger a single retry without it.
    for status in [400u32, 422u32] {
        let (address, heard) = server(vec![
            (status, json!({ "error": { "message": "Unknown parameter: stream_options" } }).to_string()),
            ends("recovered"),
        ]);
        let mut answer = web(Kind::OpenAi, &address, false).ask(&question("q")).unwrap();
        let mut text = String::new();
        while let Some(piece) = answer.next().unwrap() {
            if let Delta::Text(t) = piece {
                text.push_str(&t);
            }
        }
        assert_eq!(text, "recovered");
        let (_, first) = heard.recv().unwrap();
        let (_, second) = heard.recv().unwrap();
        assert_eq!(first["stream_options"], json!({ "include_usage": true }));
        assert!(second.get("stream_options").is_none(), "status {status}: second request must omit stream_options: {second}");
        assert!(heard.try_recv().is_err(), "expected exactly 2 requests");
    }
}

#[test]
fn openai_accumulates_token_usage_across_multiple_tool_rounds() {
    let tool = &crate::lookup::FILES[0];
    let round1 = events(&[
        json!({ "choices": [{ "delta": { "tool_calls": [{ "index": 0, "id": "c1", "function": { "name": tool.name, "arguments": "{\"path\":\"a.txt\"}" } }] }, "finish_reason": "tool_calls" }] }),
        json!({ "choices": [], "usage": { "prompt_tokens": 100, "prompt_tokens_details": { "cached_tokens": 20 }, "completion_tokens": 10 } }),
    ]);
    let round2 = events(&[
        json!({ "choices": [{ "delta": { "content": "done" }, "finish_reason": "stop" }] }),
        json!({ "choices": [], "usage": { "prompt_tokens": 150, "prompt_tokens_details": { "cached_tokens": 80 }, "completion_tokens": 25 } }),
    ]);
    let (address, _heard) = server(vec![(200, round1), (200, round2)]);
    let place = Place::new("usage-rounds");
    let mut req = question("q");
    req.folder = Some(place.0.clone());
    req.tools = vec![tool];
    let mut answer = web(Kind::OpenAi, &address, false).ask(&req).unwrap();
    let replier = answer.replier().unwrap();
    while let Some(piece) = answer.next().unwrap() {
        if let Delta::Uses(call) = piece {
            replier.result(&call.id, true, "one\n");
        }
    }
    let usage = answer.usage().expect("expected accumulated usage across rounds");
    assert_eq!(usage.input_tokens, Some(250));
    assert_eq!(usage.cache_read_input_tokens, Some(100));
    assert_eq!(usage.output_tokens, Some(35));
}

#[test]
fn tell_redirect_is_injected_into_next_round_without_adding_rights() {
    let tool = &crate::lookup::FILES[0];
    let round1 = events(&[
        json!({ "choices": [{ "delta": { "tool_calls": [{ "index": 0, "id": "c1", "function": { "name": tool.name, "arguments": "{\"path\":\"a.txt\"}" } }] }, "finish_reason": "tool_calls" }] }),
    ]) + "data: [DONE]\n\n";
    let round2 = events(&[
        json!({ "choices": [{ "delta": { "content": "redirected ok" }, "finish_reason": "stop" }] }),
    ]) + "data: [DONE]\n\n";
    let (address, heard) = server(vec![(200, round1), (200, round2)]);
    let place = Place::new("tell-redirect");
    let mut req = question("q");
    req.folder = Some(place.0.clone());
    req.may_change = false;
    req.tools = vec![tool];
    let mut answer = web(Kind::OpenAi, &address, false).ask(&req).unwrap();
    let replier = answer.replier().unwrap();
    assert!(replier.supports_tell());
    let mut got_text = String::new();
    while let Some(piece) = answer.next().unwrap() {
        match piece {
            Delta::Uses(call) => {
                replier.tell("Focus only on foo.rs");
                replier.result(&call.id, true, "one\n");
            }
            Delta::Text(t) => got_text.push_str(&t),
            _ => {}
        }
    }
    assert_eq!(got_text, "redirected ok");
    let (_, _first) = heard.recv().unwrap();
    let (_, second) = heard.recv().unwrap();
    let msgs = second["messages"].as_array().unwrap();
    assert!(msgs.iter().any(|m| m["role"] == "user" && m["content"].as_str().is_some_and(|c| c.contains("Focus only on foo.rs"))), "{msgs:?}");
    assert!(second["messages"][0]["content"].as_str().unwrap().contains("You cannot change files"), "redirect must never add rights");
}

#[test]
fn anthropic_cache_mark_moves_across_five_tool_rounds_capped_at_four() {
    let tool_round = |id: &str| {
        events(&[
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "tool_use", "id": id, "name": "look", "input": {} } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "input_json_delta", "partial_json": "{\"at\":\"x\"}" } }),
            json!({ "type": "content_block_stop", "index": 0 }),
            json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" } }),
            json!({ "type": "message_stop" }),
        ])
    };
    let final_round = events(&[
        json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
        json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "all done" } }),
        json!({ "type": "content_block_stop", "index": 0 }),
        json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" } }),
        json!({ "type": "message_stop" }),
    ]);
    let answers = vec![
        (200, tool_round("t1")),
        (200, tool_round("t2")),
        (200, tool_round("t3")),
        (200, tool_round("t4")),
        (200, final_round),
    ];
    let (address, asked) = server(answers);
    let (all, problem) = run(&web(Kind::Anthropic, &address, true), "start");
    assert_eq!((texts(&all).as_str(), problem), ("all done", None));

    fn count_cache_controls(val: &Value) -> usize {
        match val {
            Value::Object(map) => {
                usize::from(map.contains_key("cache_control")) + map.values().map(count_cache_controls).sum::<usize>()
            }
            Value::Array(arr) => arr.iter().map(count_cache_controls).sum(),
            _ => 0,
        }
    }
    fn last_block_marked(body: &Value) -> bool {
        body["messages"]
            .as_array()
            .and_then(|m| m.last())
            .and_then(|m| m["content"].as_array())
            .and_then(|b| b.last())
            .is_some_and(|b| b["cache_control"]["type"] == "ephemeral")
    }
    fn prev_user_last_block_marked(body: &Value) -> bool {
        let msgs = body["messages"].as_array().unwrap();
        msgs.len() >= 3
            && msgs[msgs.len() - 3]["content"]
                .as_array()
                .and_then(|b| b.last())
                .is_some_and(|b| b["cache_control"]["type"] == "ephemeral")
    }

    let mut bodies = Vec::new();
    for _ in 0..5 {
        bodies.push(asked.recv().unwrap().1);
    }
    // Round 1: initial mark only (1).
    assert_eq!(count_cache_controls(&bodies[0]), 1);
    assert!(last_block_marked(&bodies[0]));
    // Rounds 2-4: newest added while previous kept (2, 3, 4).
    for (idx, expected) in [(1, 2), (2, 3), (3, 4)] {
        assert_eq!(count_cache_controls(&bodies[idx]), expected, "round {}", idx + 1);
        assert!(last_block_marked(&bodies[idx]), "newest must be marked on round {}", idx + 1);
        assert!(prev_user_last_block_marked(&bodies[idx]), "previous must stay marked on round {}", idx + 1);
    }
    // Round 5: capped at 4 total, newest marked, previous kept, oldest evicted!
    assert_eq!(count_cache_controls(&bodies[4]), 4, "round 5 must stay <= 4 cache_control blocks");
    assert!(last_block_marked(&bodies[4]), "newest must be marked on round 5");
    assert!(prev_user_last_block_marked(&bodies[4]), "previous must stay marked on round 5");
    assert!(bodies[4]["messages"][2]["content"][0].get("cache_control").is_none(), "oldest mark must be evicted on round 5");
}

// Spec 31 Test 3 (web.rs): whole-conversation suggestion starts with identical bytes as last request,
// adds no new cache_control mark, and discards any tool call in the reply without running it.
#[test]
fn whole_suggestion_prefix_matches_and_tool_call_is_discarded() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = format!("http://{}/v1", listener.local_addr().unwrap());
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let Ok((stream, _)) = listener.accept() else { return };
        let mut read = BufReader::new(stream);
        let mut length = 0usize;
        loop {
            let mut line = String::new();
            read.read_line(&mut line).unwrap();
            if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                length = n.trim().parse().unwrap();
            }
            if line.trim().is_empty() {
                break;
            }
        }
        let mut body = vec![0u8; length];
        read.read_exact(&mut body).unwrap();
        let _ = tx.send(body);
        // Server replies with BOTH a tool_use block and a text block; tool_use MUST be discarded.
        let reply = events(&[
            json!({ "type": "message_start", "message": { "usage": { "input_tokens": 5, "cache_read_input_tokens": 400, "output_tokens": 1 } } }),
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "tool_use", "id": "tu1", "name": "look", "input": {} } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "input_json_delta", "partial_json": "{\"at\":\"/secret\"}" } }),
            json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "text", "text": "" } }),
            json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "text_delta", "text": "Run the tests" } }),
            json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" }, "usage": { "output_tokens": 12 } }),
            json!({ "type": "message_stop" }),
        ]);
        let _ = write!(read.get_mut(), "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{reply}");
    });

    let tools = json!([{ "name": "look", "description": "Looks.", "input_schema": { "type": "object" } }]);
    let msgs = vec![json!({ "role": "user", "content": [{ "type": "text", "text": "hi", "cache_control": { "type": "ephemeral" } }] })];
    let prefix = crate::next_message::encode_whole_prefix(Kind::Anthropic, "some-model", "Be short.", Some(&tools), &msgs);
    let last_body = crate::next_message::finish_normal_body(&prefix, Kind::Anthropic, "127.0.0.1", 4096, false);
    let snap = crate::next_message::WholeSnapshot {
        kind: Kind::Anthropic,
        host: "127.0.0.1".into(),
        url: format!("{addr}/messages"),
        messages_prefix_json: prefix.clone(),
        include_usage: false,
        had_cache: true,
        last_tokens: 450,
    };

    // Call the internal suggestion path against our local mock server (bypassing the loopback skip guard directly).
    let w = web(Kind::Anthropic, &addr, false);
    let body_json = crate::next_message::build_whole_suggestion_body(&snap, "Hello!").unwrap();
    assert!(body_json.starts_with(&prefix) && last_body.starts_with(&prefix));
    assert!(w.ask_whole_suggestion(&snap, "Hello!", &Arc::new(AtomicBool::new(false))).is_none(), "loopback/local models must never be asked");

    // Verify raw wire request bytes + tool_use discard via direct curl call helper.
    let mut input = settings(&snap.url, Kind::Anthropic, None);
    header(&mut input, "Content-Type: application/json");
    header(&mut input, "Expect:");
    input.push_str(&format!("data-raw = {}\n", quoted(&ascii(&body_json))));
    let mut cmd = sender(&snap.host).unwrap();
    let mut running = Running::start(&mut cmd, input.to_string(), false).unwrap();
    let mut heard = Heard::default();
    let mut text = String::new();
    while let Ok(Some(line)) = running.line() {
        if line.starts_with(STATUS) {
            break;
        }
        if let Some(data) = line.strip_prefix("data:")
            && let Ok(val) = serde_json::from_str::<Value>(data.trim())
            && let Some(chunk) = heard.take(Kind::Anthropic, &val)
        {
            text.push_str(&chunk);
        }
    }
    let received = String::from_utf8(rx.recv().unwrap()).unwrap();
    assert!(received.starts_with(&prefix), "wire body must start with exact last-request prefix");
    assert_eq!(text, "Run the tests");
    assert_eq!(heard.usage.and_then(|u| u.cache_read_input_tokens), Some(400));
    // Verify `ask_with_suggestion` on a loopback model keeps `whole_snapshot = None` (zero copy).
    let mut local_ans = w.ask(&question("q")).unwrap();
    assert!(local_ans.take_whole_snapshot().is_none());
}

#[test]
fn second_turn_to_openai_compatible_model_sends_structured_ask_person_tool_history() {
    use crate::ledger::{Ledger, Mode, ToolStatus};
    use crate::turn::{Next, Turn};

    let openai = web(Kind::OpenAi, "http://127.0.0.1:1/v1", false);
    let anthropic = web(Kind::Anthropic, "http://127.0.0.1:1/v1", false);
    let google = web(Kind::Google, "http://127.0.0.1:1/v1", false);
    assert!(openai.provider().models[0].tools, "OpenAI-compatible models support structured tool history");
    assert!(anthropic.provider().models[0].tools, "Anthropic-compatible models support structured tool history");
    assert!(!google.provider().models[0].tools, "Google models keep non-tool notes without thoughtSignature");

    let (address, asked) = server(vec![ends("Thanks, continuing with Blue.")]);
    let mut ledger = Ledger::in_memory().unwrap();
    let project = ledger.add_project("p", None).unwrap();
    let thread = ledger.start_thread(&project, None).unwrap();
    let model = ModelRef::new("own-1", "model");
    let providers = super::super::Providers::default().with_own([web(Kind::OpenAi, &address, false)]);

    // Simulate turn 1 calling `ask_person` and receiving the person's reply.
    let turn1 = ledger.begin_turn(&thread, "Help me pick a theme", &model, Mode::Quick).unwrap();
    let call = ledger
        .call_tool(&thread, &model, "I will ask you.", "ask_person", r#"{"question":"Blue or red?"}"#)
        .unwrap();
    ledger.finish_tool(&thread, &call, ToolStatus::Done, "Blue").unwrap();
    ledger.end_turn(&thread, &turn1, &model, "Got it: Blue.", crate::ledger::TurnOutcome::Done, "").unwrap();

    // Start turn 2 through the real Turn + context compiler + Web adapter path.
    let Some((mut turn, Next::Ask(adapter, req))) =
        Turn::start(&mut ledger, &providers, &thread, "Now summarize my choice", &model, Mode::Quick).unwrap()
    else {
        panic!("expected Next::Ask");
    };
    let req_debug = format!("{req:?}");
    assert!(req_debug.contains("ToolCall") && req_debug.contains("ToolResult"), "turn 2 must compile structured parts: {req_debug}");
    assert!(!req_debug.contains("[I called the tool"), "turn 2 must never contain imitable text: {req_debug}");

    let mut answer = adapter.ask(&req).unwrap();
    while let Some(piece) = answer.next().unwrap() {
        turn.add(&mut ledger, piece).unwrap();
    }
    turn.finish(&mut ledger).unwrap();

    let (_, wire) = asked.recv().unwrap();
    let wire_text = wire.to_string();
    assert!(!wire_text.contains("[I called the tool"), "wire body must never contain imitable text: {wire_text}");
    assert!(!wire_text.contains("[Tool call:"), "wire body must never flatten ToolCall to text: {wire_text}");
    let msgs = wire["messages"].as_array().unwrap();
    let call_msg = msgs.iter().find(|m| m["role"] == "assistant" && m["tool_calls"].is_array()).expect("structured assistant tool_calls message");
    let call_id = call_msg["tool_calls"][0]["id"].as_str().unwrap();
    assert_eq!(call_msg["content"], "I will ask you.");
    assert_eq!(call_msg["tool_calls"][0]["function"]["name"], "ask_person");
    assert_eq!(call_msg["tool_calls"][0]["function"]["arguments"], r#"{"question":"Blue or red?"}"#);
    let tool_msg = msgs.iter().find(|m| m["role"] == "tool").expect("structured tool result message");
    assert_eq!(tool_msg["tool_call_id"], call_id);
    assert_eq!(tool_msg["content"], "Blue");
    assert_eq!(msgs.last().unwrap()["role"], "user");
    assert_eq!(msgs.last().unwrap()["content"], "Now summarize my choice");
}

#[test]
fn messages_of_preserves_anthropic_tool_blocks_and_retry_flattens_openai_tools() {
    use crate::ledger::ToolStatus;
    let compiled = vec![
        Message { role: Role::User, parts: vec![Part::Text("hi".into())] },
        Message {
            role: Role::Assistant,
            parts: vec![
                Part::Text(String::new()),
                Part::ToolCall { id: "call-1".into(), name: "ask_person".into(), input: r#"{"q":"ok?"}"#.into() },
            ],
        },
        Message {
            role: Role::User,
            parts: vec![
                Part::ToolResult { id: "call-1".into(), status: ToolStatus::Failed, output: "denied".into() },
                Part::Text("next".into()),
            ],
        },
    ];
    let anth = messages_of(Kind::Anthropic, &compiled);
    assert_eq!(anth[1]["content"], json!([{ "type": "tool_use", "id": "call-1", "name": "ask_person", "input": { "q": "ok?" } }]));
    assert_eq!(
        anth[2]["content"],
        json!([
            { "type": "tool_result", "tool_use_id": "call-1", "content": "denied", "is_error": true },
            { "type": "text", "text": "next" }
        ])
    );

    // Retry path for a server rejecting tools must remove tool_calls and role: "tool" without imitable phrasing.
    let openai = messages_of(Kind::OpenAi, &compiled);
    let flat = flatten_tool_messages(Kind::OpenAi, openai);
    let flat_str = serde_json::to_string(&flat).unwrap();
    assert!(!flat_str.contains("tool_calls") && !flat_str.contains("\"role\":\"tool\""), "{flat_str}");
    assert!(!flat_str.contains("[I called the tool"), "{flat_str}");
    assert!(flat_str.contains("earlier action already completed: ask_person"), "{flat_str}");
    assert_eq!(flat.len(), 3, "adjacent user messages stay merged");
    assert_eq!(flat[0]["role"], "user");
    assert_eq!(flat[1]["role"], "assistant");
    assert_eq!(flat[2]["role"], "user");
}

#[test]
fn what_a_request_held_counts_the_cached_part_once() {
    let usage = crate::provider::Usage { input_tokens: Some(10), cache_creation_input_tokens: Some(2), cache_read_input_tokens: Some(7), output_tokens: Some(99) };
    assert_eq!(request_tokens(Kind::Anthropic, usage), Some(19));
    assert_eq!(request_tokens(Kind::OpenAi, usage), Some(10));
    assert_eq!(request_tokens(Kind::Google, usage), Some(10));
    assert_eq!(request_tokens(Kind::OpenAi, crate::provider::Usage::default()), None);
}

#[test]
fn mlx_and_llama_server_presets_and_tok_per_sec_telemetry() {
    let mlx = PRESETS.iter().find(|p| p.name == "MLX").expect("MLX preset missing");
    assert_eq!((mlx.kind, mlx.address), (Kind::OpenAi, "http://127.0.0.1:8080/v1"));
    let mlx_src = Source::new("own-mlx", mlx.kind, mlx.address, "qwen3-coder-30b-mlx", "32000", false).unwrap();
    assert!(mlx_src.is_here());
    assert!(mlx_src.title().starts_with("MLX: "), "{}", mlx_src.title());

    let llama = PRESETS.iter().find(|p| p.name == "llama-server").expect("llama-server preset missing");
    assert_eq!((llama.kind, llama.address), (Kind::OpenAi, "http://127.0.0.1:8081/v1"));
    let llama_src = Source::new("own-llama", llama.kind, llama.address, "qwen3-coder", "32000", false).unwrap();
    assert!(llama_src.is_here());
    assert!(llama_src.title().starts_with("llama-server: "), "{}", llama_src.title());

    let mut heard = Heard::default();
    heard.take(
        Kind::OpenAi,
        &json!({
            "choices": [{ "delta": { "content": "hi" }, "finish_reason": "stop" }],
            "usage": { "prompt_tokens": 100, "completion_tokens": 48 },
            "timings": { "predicted_per_second": 62.44 }
        }),
    );
    assert_eq!(heard.reported_tok_per_sec, Some(62.44));
    assert_eq!(crate::provider::format_tok_per_sec(62.44), Some("62.4 tok/s".into()));
    assert_eq!(crate::provider::format_tok_per_sec(0.0), None);
    assert_eq!(crate::provider::format_tok_per_sec(f64::NAN), None);

    let fallback = crate::provider::TokenSpeed {
        output_tokens: 100,
        elapsed_ms: 2_000,
        reported_tok_per_sec: None,
    };
    assert_eq!(fallback.tokens_per_second(), Some(50.0));
}

// issue: CD-179
#[test]
fn talk_tools_json_is_byte_stable_regardless_of_tool_order_and_schema_order() {
    const TOOL_Z: Tool = Tool {
        name: "zeta",
        about: "Last",
        input: r#"{"type":"object","required":["z"],"properties":{"z":{"type":"string"},"a":{"type":"number"}}}"#,
    };
    const TOOL_A: Tool = Tool {
        name: "alpha",
        about: "First",
        input: r#"{"properties":{"y":{"type":"boolean"},"b":{"type":"integer"}},"type":"object"}"#,
    };
    let make_talk = |kind: Kind, tools: Vec<Offer>| Talk {
        source: Source::new("own-c4", kind, "http://127.0.0.1:8080/v1", "m", "32000", false).unwrap(),
        key: None,
        system: "sys".into(),
        max_output: 128,
        messages: Vec::new(),
        tools,
        work: None,
        to_start: Vec::new(),
        servers: Servers::default(),
        all_files: false,
        place: Shared::default(),
        running: None,
        headers: None,
        heard: Heard::default(),
        total_usage: None,
        ready: VecDeque::new(),
        calls: VecDeque::new(),
        results: Vec::new(),
        send: Mutex::new(None),
        replies: channel().1,
        waits: None,
        next: None,
        redirects: Vec::new(),
        rounds: 0,
        bytes: 0,
        include_usage: false,
        no_next_round: Arc::new(AtomicBool::new(false)),
        round_done: false,
        want_suggestion: false,
        whole_snapshot: None,
        round_started_at: None,
        last_chunk_at: None,
        over: false,
    };
    for kind in [Kind::OpenAi, Kind::Anthropic, Kind::Google] {
        let t1 = make_talk(kind, vec![Offer::of(&TOOL_Z), Offer::of(&TOOL_A)]);
        let t2 = make_talk(kind, vec![Offer::of(&TOOL_A), Offer::of(&TOOL_Z)]);
        let j1 = serde_json::to_string(&t1.tools_json().unwrap()).unwrap();
        let j2 = serde_json::to_string(&t2.tools_json().unwrap()).unwrap();
        assert_eq!(j1, j2, "{kind:?}");
        assert!(j1.find("\"alpha\"").unwrap() < j1.find("\"zeta\"").unwrap(), "{kind:?}: {j1}");
        assert!(j1.find("\"a\"").unwrap() < j1.find("\"z\"").unwrap(), "{kind:?}: {j1}");
    }
}
