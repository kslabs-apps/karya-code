//! The person's own servers (MCP) for a model by API (`specs/servers.md`). They start when the answer does, and
//! end with it. Everything that waits for one is done beside the answer, so that Stop counts at any moment.

use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

use serde_json::Value;

use super::Ask;
use super::connectors::mcp_client::{Client, Failed};
use super::program::{Shared, is_stopped, stopper_of};
use crate::mcp::Server;

/// The most tools of all servers together. OpenAI takes 128 with the app's own.
const MOST: usize = 100;
/// The longest name of a tool that every provider takes.
const LONGEST_NAME: usize = 64;
/// What is longer is not shown to the person, and what is not shown whole is not done.
const MOST_SHOWN: usize = 100_000;
/// How often Stop is looked for while a server is waited for.
const LOOK: Duration = Duration::from_millis(50);

/// One tool of a server, as the model calls it and as the server does.
struct Known {
    name: String,
    of: usize,
    tool: String,
}

/// A call that the person is asked about. What is sent is what was shown.
pub(super) struct Call {
    of: usize,
    tool: String,
    input: Value,
}

pub(super) struct Offered {
    pub name: String,
    pub about: String,
    pub input: Value,
}

struct Running {
    /// None while a call is out, and when the server is of no more use.
    client: Option<Client>,
    place: Shared,
}

/// The servers of one answer.
#[derive(Default)]
pub(super) struct Servers {
    running: Vec<Running>,
    tools: Vec<Known>,
}

impl Drop for Servers {
    fn drop(&mut self) {
        // Also those that still start or are still called, beside the answer.
        self.running.iter().for_each(|r| stopper_of(&r.place).stop());
    }
}

impl Servers {
    /// Starts all of them at once. Also given are the names of those that did not start. None: it was stopped.
    pub fn start(servers: &[Server], place: &Shared) -> Option<(Servers, Vec<Offered>, Vec<String>)> {
        let (mut all, mut offered, mut missing) = (Servers::default(), Vec::new(), Vec::new());
        let mut coming = Vec::new();
        for server in servers {
            let (send, came) = channel();
            let own = Shared::default();
            all.running.push(Running { client: None, place: own.clone() });
            let server = server.clone();
            std::thread::spawn(move || {
                let ready = Client::start_in(&server, &own).and_then(|mut client| client.list().map(<[_]>::to_vec).map(|tools| (client, tools)));
                let _ = send.send(ready);
            });
            coming.push(came);
        }
        for (of, came) in coming.iter().enumerate() {
            let Ok(Ok((client, tools))) = all.wait(came, place)? else {
                missing.push(servers[of].shared_name());
                continue;
            };
            for tool in tools {
                // With two lines between, as the other providers' programs write it. Not every provider takes a dot.
                let name = format!("{}__{}", client.name(), tool.name.replace('.', "_"));
                if name.len() <= LONGEST_NAME && all.tools.len() < MOST && !all.tools.iter().any(|t| t.name == name) {
                    offered.push(Offered { name: name.clone(), about: tool.about, input: tool.input });
                    all.tools.push(Known { name, of, tool: tool.name });
                }
            }
            all.running[of].client = Some(client);
        }
        Some((all, offered, missing))
    }

    pub fn has(&self, name: &str) -> bool {
        self.tools.iter().any(|t| t.name == name)
    }

    /// What the person is asked, or why the call is not made.
    pub fn plan(&self, name: &str, input: &str, ask: &str, call: &str) -> Result<(Ask, Call), String> {
        let known = self.tools.iter().find(|t| t.name == name).ok_or("There is no such tool.")?;
        let client = self.running[known.of].client.as_ref().ok_or("This server has ended.")?;
        let input: Value = if input.trim().is_empty() { Value::Object(Default::default()) } else { serde_json::from_str(input).unwrap_or_default() };
        if !input.is_object() {
            return Err("What the tool is given has to be a JSON object.".into());
        }
        let question = client.question(ask, call, &known.tool, &input);
        if question.detail.len() > MOST_SHOWN {
            return Err("This is too long to show to the person.".into());
        }
        Ok((question, Call { of: known.of, tool: known.tool.clone(), input }))
    }

    /// Makes the call that the person allowed. None: it was stopped.
    pub fn call(&mut self, Call { of, tool, input }: Call, place: &Shared) -> Option<(bool, String)> {
        let Some(mut client) = self.running[of].client.take() else { return Some((false, "This server has ended.".into())) };
        let (send, came) = channel();
        std::thread::spawn(move || {
            let done = client.call(&tool, &input);
            let _ = send.send((client, done));
        });
        let Some((client, done)) = self.wait(&came, place)?.ok() else { return Some((false, "This server has ended.".into())) };
        if done != Err(Failed::Ended) {
            self.running[of].client = Some(client);
        }
        Some(match done {
            Ok(said) => said,
            Err(Failed::Said(words)) => (false, words),
            Err(Failed::Slow) => (false, "The server did not answer in time. It may still do what it was asked.".into()),
            Err(Failed::NoTool) => (false, "There is no such tool.".into()),
            Err(Failed::NoProgram | Failed::Ended) => (false, "This server has ended.".into()),
            Err(Failed::Broken) => (false, "What the server said could not be understood.".into()),
        })
    }

    /// None: the answer was stopped. An error: whoever was waited for is gone.
    fn wait<T>(&self, came: &Receiver<T>, place: &Shared) -> Option<Result<T, ()>> {
        loop {
            match came.recv_timeout(LOOK) {
                Ok(it) => return Some(Ok(it)),
                Err(RecvTimeoutError::Timeout) if is_stopped(place) => return None,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Some(Err(())),
            }
        }
    }
}
