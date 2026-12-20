//! Asks an address which models it has, when the person wants to know (`specs/providers.md`, "Models of one's own").

use std::collections::BTreeMap;

use serde_json::Value;

use super::program::Running;
use super::web::{Kind, STATUS, Secret, WINDOWS, check, complaint_of, error, model_name, refusal, sender, settings};
use super::{Problem, ProviderError};

/// The longest list that is read. The longest real one has about 1 MB.
const MOST: usize = 8 << 20;

/// A model that a server says it has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offered {
    pub model: String,
    /// How much it can look at, when the server says that.
    pub window: Option<u32>,
}

/// Waits up to 30 seconds, so it is called away from the window's thread.
pub fn offered(kind: Kind, address: &str, key: Option<&Secret>) -> Result<Vec<Offered>, ProviderError> {
    let (address, host) = check(address).map_err(|_| error(Problem::Rejected, "this is no address"))?;
    let all = match kind {
        Kind::OpenAi => "",
        Kind::Anthropic => "?limit=1000",
        Kind::Google => "?pageSize=1000",
    };
    let mut command = sender(&host)?;
    command.args(["--max-time", "30", "--max-filesize", &MOST.to_string()]);
    let input = settings(&format!("{address}/models{all}"), kind, key);
    let mut running = Running::start(&mut command, input.to_string(), false).map_err(|e| error(Problem::Unreachable, e.to_string()))?;
    let mut said = String::new();
    while let Some(line) = running.line().map_err(|e| error(Problem::Broken, e.to_string()))? {
        match line.strip_prefix(STATUS).map(|s| s.trim().parse().unwrap_or(0)) {
            Some(0) => break,
            Some(200..300) => return list(&said).ok_or_else(|| error(Problem::Broken, "this is no list of models")),
            Some(status) => return Err(refusal(key, status, &complaint_of(&said))),
            None => {}
        }
        if said.len() + line.len() > MOST {
            return Err(error(Problem::Broken, "the list is too long"));
        }
        said.push_str(&line);
        said.push('\n');
    }
    Err(refusal(key, 0, running.complaint().trim_start_matches("curl: ")))
}

/// The models in the ways in which servers list them, by name and each once.
fn list(said: &str) -> Option<Vec<Offered>> {
    let said: Value = serde_json::from_str(said).ok()?;
    let all = [&said["data"], &said["models"], &said].into_iter().find_map(Value::as_array)?;
    let mut found = BTreeMap::new();
    for one in all {
        // Google also has models that only count or draw.
        let answers = one["supportedGenerationMethods"].as_array().is_none_or(|ways| ways.iter().any(|w| w == "generateContent"));
        let Some(model) = one["id"].as_str().or(one["name"].as_str()).and_then(model_name).filter(|_| answers) else { continue };
        let window = ["context_length", "context_window", "max_model_len", "max_input_tokens", "inputTokenLimit"].iter().find_map(|k| one[*k].as_u64());
        found.insert(model.to_owned(), window.and_then(|w| u32::try_from(w).ok()).filter(|w| WINDOWS.contains(w)));
    }
    Some(found.into_iter().map(|(model, window)| Offered { model, window }).collect())
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;

    use serde_json::json;

    use super::*;

    const KEY: &str = "sk-test-4711";

    /// A server on this computer that is asked once.
    fn server(status: u32, answer: String) -> (String, mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/v1", listener.local_addr().unwrap());
        let (send, asked) = mpsc::channel();
        std::thread::spawn(move || {
            let mut read = BufReader::new(listener.accept().unwrap().0);
            let mut head = String::new();
            while read.read_line(&mut head).is_ok_and(|n| n > 2) {}
            let _ = send.send(head);
            let _ = write!(read.get_mut(), "HTTP/1.1 {status} x\r\nConnection: close\r\nLocation: http://127.0.0.1:1/\r\n\r\n{answer}");
        });
        (address, asked)
    }

    #[test]
    fn a_server_says_which_models_it_has() {
        let key = Secret::new(KEY).unwrap();
        let named = |all: &[(&str, Option<u32>)]| all.iter().map(|(m, window)| Offered { model: (*m).into(), window: *window }).collect::<Vec<_>>();
        let open = json!({ "data": [{ "id": "z/b", "context_length": 131_072 }, { "id": "a:7b" }, { "id": "a:7b" }, { "id": "bad name" }, { "id": "c", "max_model_len": 5 }, { "other": 1 }] });
        let (address, heard) = server(200, serde_json::to_string_pretty(&open).unwrap());
        assert_eq!(offered(Kind::OpenAi, &address, Some(&key)).unwrap(), named(&[("a:7b", None), ("c", None), ("z/b", Some(131_072))]));
        let head = heard.recv().unwrap();
        assert!(head.starts_with("GET /v1/models HTTP") && head.contains(&format!("Authorization: Bearer {KEY}\r\n")), "{head}");
        let (address, heard) = server(200, json!({ "data": [{ "id": "some-model" }] }).to_string());
        assert_eq!(offered(Kind::Anthropic, &address, None).unwrap(), named(&[("some-model", None)]));
        let head = heard.recv().unwrap();
        assert!(head.starts_with("GET /v1/models?limit=1000 ") && head.contains("anthropic-version: ") && !head.contains("x-api-key"), "{head}");
        let google = json!({ "models": [{ "name": "models/g-1", "inputTokenLimit": 1_048_576, "supportedGenerationMethods": ["generateContent"] }, { "name": "models/embed", "supportedGenerationMethods": ["embedContent"] }] });
        assert_eq!(offered(Kind::Google, &server(200, google.to_string()).0, None).unwrap(), named(&[("g-1", Some(1_048_576))]));
    }

    #[test]
    fn what_is_no_list_is_refused_without_the_key() {
        let key = Secret::new(KEY).unwrap();
        let wrong = |status, answer: String| offered(Kind::OpenAi, &server(status, answer).0, Some(&key)).unwrap_err();
        assert_eq!(wrong(401, json!({ "error": { "message": KEY } }).to_string()), error(Problem::NotAllowed, "HTTP 401"));
        assert_eq!(wrong(404, json!({ "error": { "message": format!("no {KEY}") } }).to_string()), error(Problem::NoModel, "HTTP 404 no …"));
        assert_eq!(wrong(302, String::new()).problem, Problem::Rejected, "the key follows no redirect");
        assert_eq!(wrong(200, "<html>hello</html>".into()).problem, Problem::Broken);
        let long = wrong(200, format!("{{\"data\":[\"{}\"]}}", "x\n".repeat(MOST / 2)));
        assert_eq!(long.problem, Problem::Broken, "{long}");
        assert_eq!(offered(Kind::OpenAi, "http://192.168.1.5/v1", Some(&key)).unwrap_err().problem, Problem::Rejected);
        let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        assert_eq!(offered(Kind::OpenAi, &format!("http://{free}"), None).unwrap_err().problem, Problem::Unreachable);
    }
}
