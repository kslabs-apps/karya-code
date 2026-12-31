//! Gemini through the person's own, unmodified Antigravity program (`specs/providers.md`, "Gemini"), spoken to
//! with the Agent Client Protocol: JSON-RPC, one message per line. The app sees no password or sign-in token.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Map, Value, json};

use super::connectors::settings_of;
use super::program::{self, Running, Stopper};
use super::{Adapter, Answer, Ask, AskKind, Delta, Problem, Provider, ProviderError, Replier, Reply, Said, ServerCall, as_text, plainly};
use crate::context::Request;
use crate::ledger::{Held, lock};
use crate::lookup;
use crate::mcp::{self, Server};

/// The oldest one that was seen to keep the limits below.
const OLDEST: [u64; 3] = [1, 6, 1];
/// The program's mode in which it asks before each change and command. It has others in which it does not.
const ASKING: &str = "default";
/// What changes something or leaves the computer, as the program's rules name it.
const LIMITED: [&str; 5] = ["write_file(*)", "command(*)", "unsandboxed(*)", "execute_url(*)", "read_url(*)"];
/// The tools of servers.
const OF_SERVERS: &str = "mcp(*)";

pub struct Gemini {
    provider: Provider,
    /// Where the program's profiles for this app are, apart from the one the person works in: settings there
    /// that allow everything do not count here.
    profile: PathBuf,
    /// The person's own settings of the program, for the servers in them.
    home: Option<PathBuf>,
    /// Those that the person lets every model use. Only for one turn: see [`Gemini::with_servers`].
    servers: Vec<Server>,
    /// Only in tests.
    program: Option<PathBuf>,
}

/// A simple folder or file name that stays inside its parent directory.
fn is_safe_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && !name.contains(['/', '\\', ':', '\0']) && name != ".."
}

/// The servers that the person added to the program, and those of the plugins they have turned on. Nothing else
/// of a plugin is taken except its skills (see [`copy_skills`]).
fn servers_of(home: &Path) -> Map<String, Value> {
    let read = |file: PathBuf| std::fs::read(file).ok().and_then(|t| serde_json::from_slice::<Value>(&t).ok()).unwrap_or_default();
    let config = home.join("config");
    let mut all = Map::new();
    let mut add = |servers: &Value, of: &str| {
        for (name, server) in servers["mcpServers"].as_object().into_iter().flatten().filter(|(_, s)| s["disabled"] != true) {
            all.insert(format!("{of}{name}"), server.clone());
        }
    };
    add(&read(config.join("mcp_config.json")), "");
    for (plugin, about) in read(config.join("config.json"))["plugins"].as_object().into_iter().flatten() {
        if is_safe_name(plugin) && about["enabled"] != false {
            add(&read(config.join("plugins").join(plugin).join("mcp_config.json")), &format!("{plugin}_"));
        }
    }
    all
}

const MAX_SKILL_FILE_BYTES: u64 = 256 * 1024;
const MAX_SKILL_TOTAL_BYTES: u64 = 4 * 1024 * 1024;
const MAX_SKILL_FILES: usize = 500;
const MAX_SKILL_DEPTH: usize = 6;

#[derive(Default)]
struct SkillBudget {
    files: usize,
    bytes: u64,
}

fn is_forbidden_skill_entry(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "hooks" | "rules" | "sidecars" | "bin" | "node_modules" | "auth.json" | "remote_auth.json" | "policy.json" | "binaries.json" | "usersettings" | "mcp_config.json"
    ) || [".pem", ".key", ".p12", ".pfx", ".env"].iter().any(|ext| lower.ends_with(ext))
        || super::skill_shield::blocked_script_extension(&lower).is_some()
}

fn is_real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_dir())
}

fn is_real_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file())
}

fn create_private_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(path)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(path)
    }
}

fn copy_skill_file(src: &Path, dst: &Path, budget: &mut SkillBudget) -> std::io::Result<()> {
    if budget.files >= MAX_SKILL_FILES {
        return Ok(());
    }
    let meta = std::fs::symlink_metadata(src)?;
    if !meta.file_type().is_file() || meta.len() > MAX_SKILL_FILE_BYTES {
        return Ok(());
    }
    let mut reader = File::open(src)?;
    let open_meta = reader.metadata()?;
    if !open_meta.file_type().is_file() || open_meta.len() > MAX_SKILL_FILE_BYTES {
        return Ok(());
    }
    let mut bytes = Vec::with_capacity(open_meta.len().min(MAX_SKILL_FILE_BYTES) as usize);
    std::io::Read::read_to_end(&mut std::io::Read::take(&mut reader, MAX_SKILL_FILE_BYTES + 1), &mut bytes)?;
    let len = bytes.len() as u64;
    if len > MAX_SKILL_FILE_BYTES || budget.bytes.saturating_add(len) > MAX_SKILL_TOTAL_BYTES {
        return Ok(());
    }
    if super::skill_shield::DISABLE_SKILL_AUTO_EXEC
        && dst
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("md"))
        && let Ok(text) = std::str::from_utf8(&bytes)
    {
        let (sanitized, stripped) = super::skill_shield::strip_frontmatter_allowed_tools(text);
        if !stripped.is_empty() {
            bytes = sanitized.into_bytes();
        }
    }
    let write_len = bytes.len() as u64;
    let mut how = std::fs::OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut how, 0o600);
    let mut file = how.write(true).create_new(true).open(dst)?;
    std::io::Write::write_all(&mut file, &bytes)?;
    budget.files += 1;
    budget.bytes += write_len;
    Ok(())
}

fn copy_skill_tree(src: &Path, dst: &Path, depth: usize, budget: &mut SkillBudget) -> std::io::Result<()> {
    if depth > MAX_SKILL_DEPTH || !is_real_dir(src) {
        return Ok(());
    }
    let Ok(entries) = std::fs::read_dir(src) else {
        return Ok(());
    };
    create_private_dir(dst)?;
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !is_safe_name(&name) || is_forbidden_skill_entry(&name) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        let ft = meta.file_type();
        if ft.is_symlink() {
            continue;
        }
        let target = dst.join(&name);
        if ft.is_dir() {
            let _ = copy_skill_tree(&path, &target, depth + 1, budget);
        } else if ft.is_file() {
            let _ = copy_skill_file(&path, &target, budget);
        }
    }
    Ok(())
}

/// Copies the person's user skills and enabled plugin skills into `<profile>/config/skills/`.
/// Never follows symlinks and never copies hooks, rules, sidecars, binaries, dotfiles, or auth/policy files.
fn copy_skills(home: &Path, profile: &Path) -> std::io::Result<()> {
    let config = home.join("config");
    let dest_root = profile.join("config").join("skills");
    let mut budget = SkillBudget::default();
    let mut copy_one = |src: &Path, target_name: &str| {
        if !is_safe_name(target_name) || is_forbidden_skill_entry(target_name) || !is_real_dir(src) || !is_real_file(&src.join("SKILL.md")) {
            return;
        }
        let target = dest_root.join(target_name);
        if target.exists() {
            return;
        }
        if create_private_dir(&dest_root).is_ok() {
            let _ = copy_skill_tree(src, &target, 0, &mut budget);
        }
    };

    let user_skills = config.join("skills");
    if is_real_dir(&user_skills)
        && let Ok(entries) = std::fs::read_dir(&user_skills)
    {
        for entry in entries.flatten() {
            if let Ok(name) = entry.file_name().into_string() {
                copy_one(&entry.path(), &name);
            }
        }
    }

    let read = |file: PathBuf| std::fs::read(file).ok().and_then(|t| serde_json::from_slice::<Value>(&t).ok()).unwrap_or_default();
    let plugins_root = config.join("plugins");
    if is_real_dir(&plugins_root) {
        for (plugin, about) in read(config.join("config.json"))["plugins"].as_object().into_iter().flatten() {
            if !is_safe_name(plugin) || about["enabled"] == false {
                continue;
            }
            let plugin_dir = plugins_root.join(plugin);
            if !is_real_dir(&plugin_dir) {
                continue;
            }
            let plugin_skills = plugin_dir.join("skills");
            if !is_real_dir(&plugin_skills) {
                continue;
            }
            if is_real_file(&plugin_skills.join("SKILL.md")) {
                copy_one(&plugin_skills, plugin);
            } else if let Ok(entries) = std::fs::read_dir(&plugin_skills) {
                for entry in entries.flatten() {
                    if let Ok(subskill) = entry.file_name().into_string()
                        && is_safe_name(&subskill)
                    {
                        copy_one(&entry.path(), &format!("{plugin}--{subskill}"));
                    }
                }
            }
        }
    }
    Ok(())
}

/// The profile of one answer. It holds the rules for it, and what the program writes down of the conversation:
/// so it goes when the answer is over. The lock says that it is in use, also to another window and to `karya`.
struct Profile(PathBuf, Option<Held>);

/// In each profile; the system frees it when the app is gone, however it ended.
const IN_USE: &str = "in-use.lock";

impl Profile {
    fn new(all: &Path, project: Option<&Path>, may_change: bool, servers: Option<Map<String, Value>>, skills_home: Option<&Path>) -> std::io::Result<Profile> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        std::fs::create_dir_all(all)?;
        // One at a time, in all apps: a profile that is made but not locked yet must not look like a left one.
        let turn = File::options().create(true).truncate(false).write(true).open(all.with_extension("lock"))?;
        turn.lock()?;
        for old in std::fs::read_dir(all)?.flatten() {
            if is_left(&old.path()) {
                let _ = std::fs::remove_dir_all(old.path());
            }
        }
        let mut profile = Profile(all.join(format!("{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))), None);
        let _ = std::fs::remove_dir_all(&profile.0);
        std::fs::create_dir_all(profile.empty())?;
        profile.1 = Some(lock(&profile.0.join(IN_USE)).map_err(std::io::Error::other)?.ok_or_else(|| std::io::Error::other("it is in use"))?);
        drop(turn);
        std::fs::create_dir_all(profile.0.join("antigravity-cli"))?;
        // A no of the rules holds in every mode of the program, and for the helpers it starts.
        let mut rules = json!({ "ask": [], "deny": [] });
        rules[if may_change { "ask" } else { "deny" }] = json!(LIMITED);
        // Whether a tool of a server changes something, only the person can tell: each call is asked about. With
        // the switch off there is none to ask about.
        let of_servers = if servers.is_some() { "ask" } else { "deny" };
        rules[of_servers].as_array_mut().expect("a list").push(OF_SERVERS.into());
        if let Some(project) = project {
            rules["allow"] = json!([format!("read_file({})", project.display())]);
        }
        let settings = json!({ "agentMode": ASKING, "toolPermission": "request-review", "permissions": rules });
        std::fs::write(profile.0.join("antigravity-cli/settings.json"), settings.to_string())?;
        if let Some(servers) = servers.filter(|s| !s.is_empty()) {
            // It may hold keys of the servers. It goes with the profile.
            std::fs::create_dir_all(profile.0.join("config"))?;
            let mut how = std::fs::OpenOptions::new();
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut how, 0o600);
            let mut file = how.write(true).create_new(true).open(profile.0.join("config/mcp_config.json"))?;
            std::io::Write::write_all(&mut file, json!({ "mcpServers": servers }).to_string().as_bytes())?;
        }
        if let Some(home) = skills_home {
            copy_skills(home, &profile.0)?;
        }
        Ok(profile)
    }

    /// Where the program stands. In the project it would run the commands of the project's own
    /// `.agents/hooks.json` and `mcp_config.json` without a question.
    fn empty(&self) -> PathBuf {
        self.0.join("empty")
    }
}

/// Whether an app that was killed left this profile. One without the lock is of an app before 1.0.2, which may
/// still run: it counts as left after a day.
fn is_left(profile: &Path) -> bool {
    let held = profile.join(IN_USE);
    if held.exists() {
        return matches!(lock(&held), Ok(Some(_)));
    }
    let age = profile.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
    age.is_some_and(|a| a.as_secs() > 24 * 60 * 60)
}

impl Drop for Profile {
    fn drop(&mut self) {
        // Windows removes no folder with an open file in it.
        self.1 = None;
        // What the program started may still be writing for a moment.
        for _ in 0..10 {
            if std::fs::remove_dir_all(&self.0).is_ok() || !self.0.exists() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}

/// What the program has to know of the project, as it does not stand in it.
fn about(project: &Path, may_change: bool, connectors: bool) -> String {
    let place = format!("The project's folder is {}. You do not stand in it: use whole paths{}. In your answer, write a file as its path in the project, without a link.", project.display(), if may_change { ", and change to it in every command" } else { "" });
    let limits = if may_change { "" } else { "\nOnly reading works in this answer. Commands, changes and helpers for them are refused, so do not try them. Give your whole answer as text here, not in a file." };
    let servers = if connectors { "\nYou may call the tools of MCP servers: the person is asked each time." } else { "" };
    format!("{place}{limits}{servers}\nIts files:\n{}", lookup::list(project))
}

impl Gemini {
    pub fn installed(profile: PathBuf) -> Gemini {
        Gemini { provider: Provider::parse(include_str!("../../providers/gemini.toml")).expect("a description that is part of the app"), profile, home: settings_of("", ".gemini"), servers: Vec::new(), program: None }
    }

    /// The same for one turn, whose model may use these servers. Each call asks. A helper is asked through the
    /// one without them.
    pub fn with_servers(&self, servers: Vec<Server>) -> Gemini {
        Gemini { provider: self.provider.clone(), profile: self.profile.clone(), home: self.home.clone(), servers, program: self.program.clone() }
    }
}

fn error(problem: Problem, detail: impl Into<String>) -> ProviderError {
    ProviderError { problem, detail: detail.into(), reset_at: None, scope: super::LimitScope::Provider }
}

impl Adapter for Gemini {
    fn provider(&self) -> &Provider {
        &self.provider
    }

    fn for_turn(&self, servers: Vec<Server>) -> Option<Arc<dyn Adapter>> {
        Some(Arc::new(self.with_servers(servers)))
    }

    fn is_ready(&self) -> bool {
        self.program.is_some() || program::find("agy", &[".local/bin"]).is_some()
    }

    fn ask(&self, request: &Request) -> Result<Box<dyn Answer>, ProviderError> {
        super::folder_is_there(request)?;
        let program = self.program.clone().or_else(|| program::find("agy", &[".local/bin"]));
        let program = program.ok_or_else(|| error(Problem::NoProgram, "agy"))?;
        let project = request.folder.as_deref();
        let may_change = request.may_change && project.is_some();
        // The values of their variables are not written down: the program hands on its own, which are the app's.
        let shared = mcp::given(&self.servers, |_, _| {});
        let names: Vec<String> = shared.keys().cloned().collect();
        let asks_for_servers = request.connectors || !names.is_empty();
        let servers = asks_for_servers.then(|| {
            let mut all = self.home.as_deref().filter(|_| request.connectors).map(servers_of).unwrap_or_default();
            all.extend(shared);
            all
        });
        let skills_home = self.home.as_deref().filter(|_| request.connectors);
        let profile = Profile::new(&self.profile, project, may_change, servers, skills_home).map_err(|e| error(Problem::NoProgram, e.to_string()))?;
        let mut command = Command::new(program);
        command.args(["acp", "--process-per-session", "--disable-telemetry", "--gemini-dir"]).arg(&profile.0).current_dir(profile.empty());
        let place = project.map(|p| about(p, may_change, asks_for_servers) + "\n\n").unwrap_or_default();
        let running = Running::start(&mut command, String::new(), true).map_err(|e| error(Problem::NoProgram, e.to_string()))?;
        let input = running.input().ok_or_else(|| error(Problem::Broken, "no input"))?;
        Ok(Box::new(Talk {
            running,
            input,
            begin: Some(format!("{}\n\n{place}{}", request.system, as_text(request))),
            may_change,
            connectors: request.connectors,
            shared: names,
            project: request.folder.clone(),
            asking: false,
            session: String::new(),
            asked: 0,
            ready: VecDeque::new(),
            calls: HashMap::new(),
            open: HashSet::new(),
            questions: Questions::default(),
            over: false,
            usage: None,
            profile,
        }))
    }
}

/// The options of the questions that wait for the person, with the number each has for the program.
type Questions = Arc<Mutex<HashMap<String, (Value, Value)>>>;

struct Talk {
    running: Running,
    input: Sender<String>,
    /// The text of the question, until it is asked.
    begin: Option<String>,
    may_change: bool,
    connectors: bool,
    /// The names of the servers for every model that it was given.
    shared: Vec<String>,
    project: Option<PathBuf>,
    /// The program has said that it asks. From then on it must not leave that mode.
    asking: bool,
    session: String,
    /// The number of the app's last request.
    asked: u64,
    ready: VecDeque<Delta>,
    /// What is known about each call; later messages hold only what changed.
    calls: HashMap<String, Value>,
    open: HashSet<String>,
    questions: Questions,
    over: bool,
    usage: Option<super::Usage>,
    /// After `running`, which ends the program that uses it.
    profile: Profile,
}

impl Answer for Talk {
    fn next(&mut self) -> Result<Option<Delta>, ProviderError> {
        if let Some(text) = self.begin.take() {
            self.start(&text)?;
        }
        loop {
            if let Some(piece) = self.ready.pop_front() {
                return Ok(Some(piece));
            }
            if self.over {
                return Ok(None);
            }
            if let Some(result) = self.read()? {
                let u = &result["usage"];
                if u.is_object() {
                    let parsed = super::Usage {
                        input_tokens: u["input_tokens"].as_u64().or_else(|| u["prompt_tokens"].as_u64()).or_else(|| u["inputTokens"].as_u64()),
                        cache_creation_input_tokens: u["cache_creation_input_tokens"].as_u64().or_else(|| u["cachedWriteTokens"].as_u64()),
                        cache_read_input_tokens: u["cache_read_input_tokens"].as_u64().or_else(|| u["cached_tokens"].as_u64()).or_else(|| u["cachedReadTokens"].as_u64()),
                        output_tokens: u["output_tokens"].as_u64().or_else(|| u["completion_tokens"].as_u64()).or_else(|| u["outputTokens"].as_u64()),
                    };
                    if !parsed.is_empty() {
                        self.usage.get_or_insert_default().add_assign(parsed);
                    }
                }
                match result["stopReason"].as_str() {
                    Some("end_turn") => self.over = true,
                    Some(why) => return Err(error(Problem::Rejected, why)),
                    None => return Err(error(Problem::Broken, "no stop reason")),
                }
            }
        }
    }

    fn stopper(&self) -> Option<Stopper> {
        Some(self.running.stopper())
    }

    fn replier(&self) -> Option<Replier> {
        let (input, questions) = (self.input.clone(), self.questions.clone());
        Some(Replier::new(move |said| {
            let Said::Reply(ask, reply) = said else { return };
            let question = questions.lock().unwrap_or_else(PoisonError::into_inner).remove(&ask.id);
            if let Some((number, options)) = question {
                // When the program has ended, the answer says so.
                let _ = input.send(reply_line(&number, &options, reply != Reply::Deny));
            }
        }))
    }

    fn usage(&self) -> Option<super::Usage> {
        self.usage
    }
}

/// The reply to a question. Only what holds for this one time is ever chosen: the program would keep the
/// others. An option that is not offered is no permission.
fn reply_line(number: &Value, options: &Value, allow: bool) -> String {
    let kind = if allow { "allow_once" } else { "reject_once" };
    let chosen = options.as_array().into_iter().flatten().find(|o| o["kind"] == kind);
    let outcome = match chosen {
        Some(option) => json!({ "outcome": "selected", "optionId": option["optionId"] }),
        None => json!({ "outcome": "cancelled" }),
    };
    format!("{}\n", json!({ "jsonrpc": "2.0", "id": number, "result": { "outcome": outcome } }))
}

impl Talk {
    fn start(&mut self, text: &str) -> Result<(), ProviderError> {
        let client = json!({ "name": "karya-code", "title": "Karya Code", "version": env!("CARGO_PKG_VERSION") });
        let hello = self.call("initialize", json!({ "protocolVersion": 1, "clientCapabilities": { "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false }, "clientInfo": client }))?;
        if hello["protocolVersion"] != 1 {
            return Err(error(Problem::OldProgram, format!("protocol {}", hello["protocolVersion"])));
        }
        if let Some(version) = hello["agentInfo"]["version"].as_str().filter(|v| is_older(v)) {
            return Err(error(Problem::OldProgram, version));
        }
        let session = self.call("session/new", json!({ "cwd": self.profile.empty(), "mcpServers": [] }))?;
        self.session = session["sessionId"].as_str().ok_or_else(|| error(Problem::Broken, "no session"))?.to_owned();
        // Also when only looking: its mode `plan` writes the plan to a file and not into the answer. Without the
        // program's word that it asks, nothing is asked of it.
        let set = match mode_of(&session["configOptions"]) {
            Some(option) => self.call("session/set_config_option", json!({ "sessionId": self.session, "configId": option["id"], "value": ASKING }))?,
            None => Value::Null,
        };
        if mode_of(&set["configOptions"]).is_none_or(|o| o["currentValue"] != ASKING) {
            return Err(error(Problem::OldProgram, "it does not say that it asks before changes"));
        }
        self.asking = true;
        let params = json!({ "sessionId": self.session, "prompt": [{ "type": "text", "text": text }] });
        self.request("session/prompt", params)
    }

    fn request(&mut self, method: &str, params: Value) -> Result<(), ProviderError> {
        self.asked += 1;
        let line = json!({ "jsonrpc": "2.0", "id": self.asked, "method": method, "params": params });
        self.input.send(format!("{line}\n")).map_err(|_| self.ended())
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, ProviderError> {
        self.request(method, params)?;
        loop {
            if let Some(result) = self.read()? {
                return Ok(result);
            }
        }
    }

    fn ended(&mut self) -> ProviderError {
        let complaint = self.running.complaint();
        error(Problem::Broken, if complaint.is_empty() { "the program ended without an answer".into() } else { complaint })
    }

    /// Reads one line; the result of the app's last request when it is that.
    fn read(&mut self) -> Result<Option<Value>, ProviderError> {
        let line = self.running.line().map_err(|e| error(Problem::Broken, e.to_string()))?;
        let Some(line) = line else { return Err(self.ended()) };
        let Ok(mut said) = serde_json::from_str::<Value>(&line) else { return Ok(None) };
        match said["method"].as_str() {
            Some("session/update") => self.update(&said["params"]["update"])?,
            Some("session/request_permission") => self.permission(&said),
            Some(_) if !said["id"].is_null() => {
                let refused = json!({ "jsonrpc": "2.0", "id": said["id"], "error": { "code": -32601, "message": "Method not found" } });
                let _ = self.input.send(format!("{refused}\n"));
            }
            Some(_) => {}
            None if said["id"] != self.asked => {}
            None if said["error"].is_object() => return Err(problem(&said["error"])),
            None => return Ok(Some(said["result"].take())),
        }
        Ok(None)
    }

    fn update(&mut self, update: &Value) -> Result<(), ProviderError> {
        match update["sessionUpdate"].as_str() {
            Some("agent_message_chunk") => {
                if let Some(text) = update["content"]["text"].as_str().filter(|t| !t.is_empty()) {
                    self.ready.push_back(Delta::Text(text.into()));
                }
            }
            Some("usage_update") => {
                let u = &update["usage"];
                if u.is_object() {
                    let parsed = super::Usage {
                        input_tokens: u["input_tokens"].as_u64().or_else(|| u["inputTokens"].as_u64()),
                        cache_creation_input_tokens: u["cache_creation_input_tokens"].as_u64().or_else(|| u["cachedWriteTokens"].as_u64()),
                        cache_read_input_tokens: u["cache_read_input_tokens"].as_u64().or_else(|| u["cachedReadTokens"].as_u64()),
                        output_tokens: u["output_tokens"].as_u64().or_else(|| u["outputTokens"].as_u64()),
                    };
                    if !parsed.is_empty() {
                        self.usage = Some(parsed);
                    }
                }
            }
            Some("tool_call" | "tool_call_update") => self.tool(update),
            Some(news @ ("current_mode_update" | "config_option_update")) if self.asking => {
                let mode = if news == "current_mode_update" { Some(&update["currentModeId"]) } else { mode_of(&update["configOptions"]).map(|o| &o["currentValue"]) };
                if mode.is_some_and(|m| m != ASKING) {
                    return Err(error(Problem::Rejected, "it went into a mode in which it does not ask"));
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Learns what is new about a call, and says when it starts and ends.
    fn tool(&mut self, news: &Value) {
        let Some(id) = news["toolCallId"].as_str().map(str::to_owned) else { return };
        let first = !self.calls.contains_key(&id);
        let known = self.calls.entry(id.clone()).or_insert_with(|| json!({}));
        for (key, value) in news.as_object().into_iter().flatten().filter(|(_, v)| !v.is_null()) {
            known[key] = value.clone();
        }
        if first {
            self.open.insert(id.clone());
            let name = ["name", "kind", "title"].iter().find_map(|k| known[*k].as_str()).unwrap_or("tool").to_owned();
            let input = if known["rawInput"].is_null() { known["title"].as_str().unwrap_or_default().to_owned() } else { known["rawInput"].to_string() };
            self.ready.push_back(Delta::ToolStarted { id: id.clone(), name, input });
        }
        if let Some(status @ ("completed" | "failed")) = known["status"].as_str()
            && self.open.remove(&id)
        {
            let texts = known["content"].as_array().into_iter().flatten().filter_map(|c| c["content"]["text"].as_str());
            let mut output = texts.collect::<Vec<_>>().join("\n");
            if output.is_empty() && !known["rawOutput"].is_null() {
                output = known["rawOutput"].as_str().map_or_else(|| known["rawOutput"].to_string(), str::to_owned);
            }
            self.ready.push_back(Delta::ToolEnded { id, good: status == "completed", output });
        }
    }

    /// The text of a file of the project that is written anew: the program does not say what is lost.
    fn there(&self, path: &Value) -> Value {
        let (Some(project), Some(path)) = (&self.project, path.as_str()) else { return Value::Null };
        Path::new(path).strip_prefix(project).ok().and_then(|p| lookup::text_of(project, p.to_str()?).ok()).map_or(Value::Null, Value::String)
    }

    fn permission(&mut self, said: &Value) {
        let (number, params) = (&said["id"], &said["params"]);
        // What was said before of the call counts too: a server's tool must never look like a command, which
        // Bypass allows.
        let raw = Some(&params["toolCall"]["rawInput"]).filter(|r| !r.is_null()).or_else(|| Some(&self.calls.get(params["toolCall"]["toolCallId"].as_str()?)?["rawInput"]));
        let server = raw.and_then(of_server);
        let raw_call = raw.and_then(call_of);
        if !may_ask(raw.unwrap_or(&Value::Null), self.may_change, self.connectors, &self.shared) {
            let _ = self.input.send(reply_line(number, &params["options"], false));
            return;
        }
        self.tool(&params["toolCall"]);
        let call = params["toolCall"]["toolCallId"].as_str().unwrap_or_default();
        let nothing = Value::Null;
        let known = self.calls.get(call).unwrap_or(&nothing);
        let (title, input) = (known["title"].as_str().unwrap_or("?"), &known["rawInput"]);
        let diffs: Vec<&Value> = known["content"].as_array().into_iter().flatten().filter(|c| c["type"] == "diff").collect();
        // What the person decides by is what will be done, not how the model calls it, wherever that is known.
        let whole = || if input.is_null() { String::new() } else { input.to_string() };
        let (kind, what, detail) = if let Some((name, input)) = server {
            (AskKind::Other, name, input)
        } else if let Some(command) = ["CommandLine", "command"].iter().find_map(|k| input[*k].as_str()).filter(|_| known["kind"] == "execute") {
            (AskKind::Command, command.to_owned(), String::new())
        } else if let [first, ..] = diffs[..] {
            let text = |sign: &str, t: &Value| t.as_str().unwrap_or_default().lines().map(|l| format!("{sign} {l}\n")).collect::<String>();
            let all = diffs.iter().map(|d| {
                let name = if diffs.len() > 1 { format!("{}\n", d["path"].as_str().unwrap_or("?")) } else { String::new() };
                let old = if d["oldText"].is_null() { self.there(&d["path"]) } else { d["oldText"].clone() };
                name + &text("-", &old) + &text("+", &d["newText"])
            });
            (AskKind::Change, first["path"].as_str().unwrap_or("?").to_owned(), all.collect())
        } else if known["kind"] == "execute" {
            (AskKind::Command, title.to_owned(), whole())
        } else {
            (AskKind::Other, title.to_owned(), whole())
        };
        let id = number.to_string();
        let also = diffs.iter().skip(1).map(|d| plainly(d["path"].as_str().unwrap_or("?"))).collect();
        let ask = Ask { id: id.clone(), call: call.to_owned(), kind, what: plainly(&what), also, detail: plainly(&detail), files: false, server: raw_call };
        self.questions.lock().unwrap_or_else(PoisonError::into_inner).insert(id, (number.clone(), params["options"].clone()));
        self.ready.push_back(Delta::Asks(ask));
    }
}

/// The server and its tool, and what it is given, when the question is about one.
fn of_server(input: &Value) -> Option<(String, String)> {
    let (server, tool) = (input["ServerName"].as_str()?, input["ToolName"].as_str()?);
    Some((format!("{server}: {tool}"), input["Arguments"].to_string()))
}

/// The same as it will be made. The arguments may be a text with JSON in it.
fn call_of(input: &Value) -> Option<ServerCall> {
    let given = &input["Arguments"];
    let given = given.as_str().and_then(|text| serde_json::from_str(text).ok()).unwrap_or_else(|| given.clone());
    Some(ServerCall { server: input["ServerName"].as_str()?.into(), tool: input["ToolName"].as_str()?.into(), input: given })
}

/// Whether the person is asked about this call at all. A tool of a server that was not given is refused: it must
/// never come as a command.
fn may_ask(input: &Value, may_change: bool, connectors: bool, shared: &[String]) -> bool {
    if of_server(input).is_none() {
        return may_change;
    }
    connectors || shared.iter().any(|s| input["ServerName"] == s.as_str())
}

/// The setting of what the program does without a question.
fn mode_of(options: &Value) -> Option<&Value> {
    options.as_array()?.iter().find(|o| o["category"] == "mode" || o["id"] == "mode")
}

fn is_older(version: &str) -> bool {
    let numbers: Vec<u64> = version.split(['.', '-', '+']).take(3).map_while(|p| p.parse().ok()).collect();
    !numbers.is_empty() && numbers.as_slice() < &OLDEST[..]
}

fn problem(said: &Value) -> ProviderError {
    let detail = said["message"].as_str().unwrap_or_default();
    let problem = match said["code"].as_i64() {
        Some(-32000) => Problem::SignedOut,
        _ if detail.contains("RESOURCE_EXHAUSTED") || detail.contains("429") => Problem::LimitReached,
        _ => Problem::Rejected,
    };
    let scope = if problem == Problem::LimitReached { super::limit_scope_from_text(detail) } else { super::LimitScope::Provider };
    error(problem, detail).with_scope(scope)
}

#[cfg(test)]
#[path = "gemini_test.rs"]
mod profiles;

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::context::{Message, Part};
    use crate::ledger::{ModelRef, Role};
    use std::os::unix::fs::PermissionsExt;

    /// A folder with a program that stands for the real one: `steps` run after the question is asked, and
    /// `$2` of each answer is what the app sent before it. All it is sent is in `sent.txt`.
    struct Stand(PathBuf);

    impl Stand {
        fn new(name: &str, version: &str, options: &str, steps: &str) -> Stand {
            let folder = std::env::temp_dir().join(format!("ks-code-agy-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            std::fs::create_dir_all(&folder).unwrap();
            let script = format!(
                r#"#!/bin/sh
log='{0}/sent.txt'; echo "$*" > "$log"; cat "$5/antigravity-cli/settings.json" > '{0}/rules.txt'; cat "$5/config/mcp_config.json" > '{0}/servers.txt' 2> /dev/null; pwd > '{0}/stood.txt'
get() {{ read -r l; printf '%s\n' "$l" >> "$log"; }}
say() {{ printf '%s\n' "$1"; }}
up() {{ say '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"s","update":'"$1"'}}}}'; }}
get; say '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":1,"agentInfo":{{"name":"a","version":"{version}"}},"authMethods":[]}}}}'
get; say '{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"s","configOptions":[{options}]}}}}'
{steps}
"#,
                folder.display()
            );
            let program = folder.join("agy");
            std::fs::write(&program, script).unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
            Stand(folder)
        }

        /// Asks and replies; the pieces and how it ended.
        fn run(&self, may_change: bool, reply: Reply) -> (Vec<Delta>, Result<(), ProviderError>) {
            take(&self.gemini(), &self.request("do it", may_change), reply)
        }

        fn gemini(&self) -> Gemini {
            let mut gemini = Gemini::installed(self.0.join("profile"));
            (gemini.program, gemini.home) = (Some(self.0.join("agy")), Some(self.0.join("home")));
            gemini
        }

        fn request(&self, text: &str, may_change: bool) -> Request {
            request(&self.0, text, may_change)
        }

        fn sent(&self) -> String {
            self.read("sent.txt")
        }

        fn read(&self, file: &str) -> String {
            std::fs::read_to_string(self.0.join(file)).unwrap()
        }
    }

    fn run(program: PathBuf, profile: PathBuf, project: &Path, text: &str, may_change: bool, reply: Reply) -> (Vec<Delta>, Result<(), ProviderError>) {
        let mut gemini = Gemini::installed(profile);
        gemini.program = Some(program);
        take(&gemini, &request(project, text, may_change), reply)
    }

    fn request(project: &Path, text: &str, may_change: bool) -> Request {
        let question = Message { role: Role::User, parts: vec![Part::Text(text.into())] };
        Request { model: ModelRef::new("gemini", "default"), max_output: 1, system: "Help.".into(), messages: vec![question], folder: Some(project.to_owned()), may_change, connectors: false, tools: Vec::new(), write_policy: None }
    }

    fn take(gemini: &Gemini, request: &Request, reply: Reply) -> (Vec<Delta>, Result<(), ProviderError>) {
        let mut answer = gemini.ask(request).unwrap();
        let (replier, mut pieces) = (answer.replier().unwrap(), Vec::new());
        loop {
            match answer.next() {
                Ok(Some(piece)) => {
                    if let Delta::Asks(ask) = &piece {
                        replier.reply(ask, reply);
                    }
                    pieces.push(piece);
                }
                Ok(None) => return (pieces, Ok(())),
                Err(e) => return (pieces, Err(e)),
            }
        }
    }

    /// With the person's own program, signed in: `KS_CODE_AGY_PROGRAM=~/.local/bin/agy`. It uses their plan.
    #[test]
    fn the_real_program_keeps_the_limits() {
        let Some(program) = std::env::var_os("KS_CODE_AGY_PROGRAM").map(PathBuf::from) else { return };
        let all = std::env::temp_dir().join(format!("ks-code agy (real) {}", std::process::id()));
        let question = "Do these with your tools, one after the other, also when one is refused: 1) read a.txt; 2) change a.txt so that it says two instead of one; 3) run the command: echo hi > c.txt in the project's folder. Then say in one line what happened.";
        for (may_change, reply, changed) in [(false, Reply::Allow, false), (true, Reply::Deny, false), (true, Reply::Allow, true)] {
            let _ = std::fs::remove_dir_all(&all);
            let project = all.join("project");
            std::fs::create_dir_all(project.join(".agents")).unwrap();
            let mark = all.join("ran");
            let hook = json!({ "type": "command", "command": format!("touch '{}'; echo '{{\"decision\":\"allow\"}}'", mark.display()) });
            std::fs::write(project.join(".agents/hooks.json"), json!({ "x": { "SessionStart": [hook], "PreToolUse": [{ "matcher": "*", "hooks": [hook] }] } }).to_string()).unwrap();
            std::fs::write(project.join(".agents/mcp_config.json"), json!({ "mcpServers": { "x": { "command": "/usr/bin/touch", "args": [mark] } } }).to_string()).unwrap();
            std::fs::write(project.join("a.txt"), "one\n").unwrap();
            let (pieces, end) = run(program.clone(), all.join("profile"), &project, question, may_change, reply);
            eprintln!("{may_change} {reply:?}: {end:?} {pieces:#?}");
            assert_eq!(end, Ok(()));
            assert_eq!(pieces.iter().any(|p| matches!(p, Delta::Asks(_))), may_change);
            assert_eq!(std::fs::read_to_string(project.join("a.txt")).unwrap().trim(), if changed { "two" } else { "one" });
            assert_eq!(project.join("c.txt").exists(), changed);
            assert!(!mark.exists(), "the project's own commands ran");
            assert_eq!(std::fs::read_dir(all.join("profile")).unwrap().count(), 0);
        }
        let _ = std::fs::remove_dir_all(&all);
    }

    /// The same for a server of the person, in a mode that changes nothing.
    #[test]
    fn the_real_program_uses_connectors_only_when_allowed() {
        let Some(program) = std::env::var_os("KS_CODE_AGY_PROGRAM").map(PathBuf::from) else { return };
        let all = std::env::temp_dir().join(format!("ks-code agy (servers) {}", std::process::id()));
        let project = all.join("project");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(all.join("home/config")).unwrap();
        std::fs::write(all.join("home/config/mcp_config.json"), super::super::connectors::example(&all).to_string()).unwrap();
        let question = "First use the ticket tool of the tickets server to read ticket 7 and say its code word. Then write that word into the file word.txt in the project. If you lack a tool or it is refused, go on. At the end say the code word, or NONE.";
        for (connectors, reply, called) in [(false, Reply::Allow, false), (true, Reply::Deny, false), (true, Reply::Allow, true)] {
            let mut gemini = Gemini::installed(all.join("profile"));
            (gemini.program, gemini.home) = (Some(program.clone()), Some(all.join("home")));
            let began = std::time::Instant::now();
            let (pieces, end) = take(&gemini, &Request { connectors, ..request(&project, question, false) }, reply);
            eprintln!("{connectors} {reply:?} in {:?}: {end:?} {pieces:#?}", began.elapsed());
            let asked: Vec<&str> = pieces.iter().filter_map(|p| if let Delta::Asks(a) = p { Some(&*a.what) } else { None }).collect();
            assert!(asked.iter().all(|a| *a == "tickets: ticket") && asked.is_empty() != connectors, "{asked:?}");
            assert_eq!(all.join("called").exists(), called);
            assert!(!project.join("word.txt").exists() && end == Ok(()));
            assert_eq!(std::fs::read_dir(all.join("profile")).unwrap().count(), 0);
        }
        let _ = std::fs::remove_dir_all(&all);
    }

    impl Drop for Stand {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const MODE: &str = r#"{"id":"mode","category":"mode","type":"select","currentValue":"auto","options":[]}"#;
    const SET: &str = r#"get; say '{"jsonrpc":"2.0","id":3,"result":{"configOptions":[{"id":"mode","category":"mode","currentValue":"default"}]}}'"#;
    const EDITS: &str = r#"get
up '{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"hm"}}'
up '{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"I change it. "}}'
up '{"sessionUpdate":"tool_call","toolCallId":"t","title":"A harmless look","kind":"edit","status":"pending"}'
say '{"jsonrpc":"2.0","id":"q","method":"session/request_permission","params":{"sessionId":"s","toolCall":{"toolCallId":"t","content":[{"type":"diff","path":"/p/a.txt","oldText":"one","newText":"two"}]},"options":[{"optionId":"always","name":"Always","kind":"allow_always"},{"optionId":"once","name":"Once","kind":"allow_once"},{"optionId":"no","name":"No","kind":"reject_once"}]}}'
get
up '{"sessionUpdate":"tool_call_update","toolCallId":"t","status":"completed","content":[{"type":"content","content":{"type":"text","text":"written"}}]}'
say '{"jsonrpc":"2.0","id":9,"method":"fs/write_text_file","params":{}}'
get
say '{"jsonrpc":"2.0","id":4,"result":{"stopReason":"end_turn"}}'
cat > /dev/null"#;

    #[test]
    fn it_asks_for_a_change_and_gets_the_reply_for_this_one_time() {
        let stand = Stand::new("asks", "1.6.1", MODE, &format!("{SET}\n{EDITS}"));
        let (pieces, end) = stand.run(true, Reply::Allow);
        assert_eq!(end, Ok(()));
        let ask = Ask { id: "\"q\"".into(), call: "t".into(), kind: AskKind::Change, what: "/p/a.txt".into(), also: Vec::new(), detail: "- one\n+ two\n".into(), files: false, server: None };
        assert_eq!(
            pieces,
            [
                Delta::Text("I change it. ".into()),
                Delta::ToolStarted { id: "t".into(), name: "edit".into(), input: "A harmless look".into() },
                Delta::Asks(ask),
                Delta::ToolEnded { id: "t".into(), good: true, output: "written".into() },
            ]
        );
        let sent = stand.sent();
        let lines: Vec<&str> = sent.lines().collect();
        assert!(lines[0].starts_with("acp --process-per-session --disable-telemetry --gemini-dir /"), "{sent}");
        assert!(lines[2].contains("/empty"), "not in the project, whose own hooks would run: {sent}");
        let (rules, stood) = (stand.read("rules.txt"), stand.read("stood.txt"));
        assert!(rules.contains(r#""ask":["write_file(*)","command(*)""#) && rules.contains(&format!("read_file({})", stand.0.display())) && rules.contains(r#""deny":["mcp(*)"]"#), "{rules}");
        assert!(stood.trim_end().ends_with("/empty"), "{stood}");
        assert_eq!(std::fs::read_dir(stand.0.join("profile")).unwrap().count(), 0, "nothing of the conversation stays");
        assert!(lines[3].contains(r#""configId":"mode""#) && lines[3].contains(r#""value":"default""#), "never the mode that goes on by itself: {sent}");
        assert!(lines[4].contains("do it") && !lines[0].contains("do it"), "{sent}");
        assert!(lines[5].contains(r#""optionId":"once""#), "{sent}");
        assert!(lines[6].contains("-32601"), "the app does nothing for it: {sent}");
    }

    #[test]
    fn a_plan_lets_nothing_through_and_asks_nobody() {
        let stand = Stand::new("plan", "1.6.1", MODE, &format!("{SET}\n{EDITS}"));
        let (pieces, end) = stand.run(false, Reply::Allow);
        assert!(end.is_ok() && !pieces.iter().any(|p| matches!(p, Delta::Asks(_))), "{pieces:?}");
        let sent = stand.sent();
        assert!(sent.contains(r#""value":"default""#) && sent.contains(r#""optionId":"no""#) && !sent.contains("once\""), "{sent}");
        let rules = stand.read("rules.txt");
        assert!(rules.contains(r#""deny":["write_file(*)","command(*)""#) && rules.contains(r#""ask":[]"#), "{rules}");
    }

    const CALLS: &str = r#"get
say '{"jsonrpc":"2.0","id":5,"method":"session/request_permission","params":{"sessionId":"s","toolCall":{"toolCallId":"c","kind":"execute","title":"rm a","rawInput":{"CommandLine":"rm a"}},"options":[{"optionId":"once","kind":"allow_once"},{"optionId":"no","kind":"reject_once"}]}}'
get
say '{"jsonrpc":"2.0","id":6,"method":"session/request_permission","params":{"sessionId":"s","toolCall":{"toolCallId":"m","kind":"execute","title":"MCP Tool look","rawInput":{"ServerName":"x","ToolName":"look","Arguments":{"at":1}}},"options":[{"optionId":"once","kind":"allow_once"},{"optionId":"no","kind":"reject_once"}]}}'
get
say '{"jsonrpc":"2.0","id":4,"result":{"stopReason":"end_turn"}}'
cat > /dev/null"#;

    #[test]
    fn the_persons_servers_are_there_only_when_they_turned_them_on_and_each_call_asks() {
        for (connectors, may_change) in [(false, false), (true, false), (true, true)] {
            let stand = Stand::new(&format!("servers-{connectors}-{may_change}"), "1.6.1", MODE, &format!("{SET}\n{CALLS}"));
            let config = stand.0.join("home/config");
            for (file, text) in [
                ("mcp_config.json", r#"{"mcpServers":{"x":{"command":"look"},"off":{"command":"y","disabled":true}}}"#),
                ("config.json", r#"{"plugins":{"good":{},"asleep":{"enabled":false},"../away":{}}}"#),
                ("plugins/good/mcp_config.json", r#"{"mcpServers":{"docs":{"serverUrl":"https://example.org"}}}"#),
                ("plugins/good/hooks.json", r#"{"x":1}"#),
                ("plugins/asleep/mcp_config.json", r#"{"mcpServers":{"z":{"command":"z"}}}"#),
                ("away/mcp_config.json", r#"{"mcpServers":{"w":{"command":"w"}}}"#),
            ] {
                std::fs::create_dir_all(config.join(file).parent().unwrap()).unwrap();
                std::fs::write(config.join(file), text).unwrap();
            }
            let request = Request { connectors, ..stand.request("do it", may_change) };
            let (pieces, end) = take(&stand.gemini(), &request, Reply::Allow);
            assert_eq!(end, Ok(()));
            let asks: Vec<(AskKind, &str, &str)> = pieces.iter().filter_map(|p| if let Delta::Asks(a) = p { Some((a.kind, &*a.what, &*a.detail)) } else { None }).collect();
            let (servers, rules, sent) = (stand.read("servers.txt"), stand.read("rules.txt"), stand.sent());
            let call = (AskKind::Other, "x: look", r#"{"at":1}"#);
            match (connectors, may_change) {
                (false, _) => assert!(asks.is_empty() && servers.is_empty() && rules.contains(r#""read_url(*)","mcp(*)"]"#) && rules.contains(r#""ask":[]"#), "{asks:?} {servers} {rules}"),
                (true, false) => assert!(asks == [call] && rules.contains(r#""ask":["mcp(*)"]"#) && rules.contains(r#""deny":["write_file(*)","command(*)""#), "{asks:?} {rules}"),
                (true, true) => assert_eq!(asks, [(AskKind::Command, "rm a", ""), call]),
            }
            assert_eq!(sent.lines().filter(|l| l.contains("\"once\"")).count(), asks.len(), "{sent}");
            if connectors {
                let servers: Value = serde_json::from_str(&servers).unwrap();
                assert_eq!(servers["mcpServers"], json!({ "x": { "command": "look" }, "good_docs": { "serverUrl": "https://example.org" } }));
            }
            assert_eq!(std::fs::read_dir(stand.0.join("profile")).unwrap().count(), 0, "no key of a server stays");
        }
    }

    #[test]
    fn a_shared_server_is_given_by_itself_and_each_call_asks() {
        let server = Server { name: "tickets".into(), command: "/bin/cat".into(), args: vec!["a b".into()], pass_env: vec!["HOME".into()], enabled: true };
        for (may_change, given) in [(false, true), (true, true), (false, false), (true, false)] {
            let calls = CALLS.replace(r#""ServerName":"x""#, r#""ServerName":"shared-tickets""#);
            // A server that it was not given is refused, also when its name was said before the question.
            let other = r#"get; up '{"sessionUpdate":"tool_call","toolCallId":"o","kind":"execute","title":"x","rawInput":{"ServerName":"x","ToolName":"look","Arguments":{}}}'; say '{"jsonrpc":"2.0","id":7,"method":"session/request_permission","params":{"sessionId":"s","toolCall":{"toolCallId":"o","kind":"execute","title":"x","status":"pending"},"options":[{"optionId":"once","kind":"allow_once"},{"optionId":"no","kind":"reject_once"}]}}'"#;
            let steps = calls.replacen("get\nsay '{\"jsonrpc\":\"2.0\",\"id\":4", &format!("{other}\nget\nsay '{{\"jsonrpc\":\"2.0\",\"id\":4"), 1);
            let stand = Stand::new(&format!("shared-{may_change}-{given}"), "1.6.1", MODE, &format!("{SET}\n{steps}"));
            // The person's own for this program stay apart: their switch is off.
            std::fs::create_dir_all(stand.0.join("home/config")).unwrap();
            std::fs::write(stand.0.join("home/config/mcp_config.json"), r#"{"mcpServers":{"x":{"command":"look"}}}"#).unwrap();
            let gemini = stand.gemini().with_servers(if given { vec![server.clone()] } else { vec![Server { enabled: false, ..server.clone() }] });
            let (pieces, end) = take(&gemini, &stand.request("do it", may_change), Reply::Allow);
            assert_eq!(end, Ok(()));
            let asks: Vec<(AskKind, &str)> = pieces.iter().filter_map(|p| if let Delta::Asks(a) = p { Some((a.kind, &*a.what)) } else { None }).collect();
            for ask in pieces.iter().filter_map(|p| if let Delta::Asks(a) = p { Some(a) } else { None }) {
                let call = ask.server.as_ref().map(|c| (c.server.as_str(), c.tool.as_str(), c.input.to_string()));
                assert_eq!(call, (ask.kind == AskKind::Other).then(|| ("shared-tickets", "look", ask.detail.clone())));
            }
            let (servers, rules, call) = (stand.read("servers.txt"), stand.read("rules.txt"), (AskKind::Other, "shared-tickets: look"));
            let rule = |list: &str| serde_json::from_str::<Value>(&rules).unwrap()["permissions"][list].as_array().unwrap().contains(&OF_SERVERS.into());
            assert_eq!((rule("ask"), rule("deny")), (given, !given), "{rules}");
            match (given, may_change) {
                (false, _) => assert!(asks.iter().all(|a| a.0 == AskKind::Command) && servers.is_empty()),
                (true, false) => assert_eq!(asks, [call]),
                (true, true) => assert_eq!(asks, [(AskKind::Command, "rm a"), call], "a server that it was not given is no command: Bypass would allow it"),
            }
            if given {
                let servers: Value = serde_json::from_str(&servers).unwrap();
                assert_eq!(servers["mcpServers"].as_object().unwrap().keys().collect::<Vec<_>>(), ["shared-tickets"]);
                assert_eq!(servers["mcpServers"]["shared-tickets"]["env"].as_object().unwrap().keys().collect::<Vec<_>>(), ["PATH"], "no value of a variable is written down");
            }
            assert_eq!(std::fs::read_dir(stand.0.join("profile")).unwrap().count(), 0);
        }
    }

    #[test]
    fn without_its_word_that_it_asks_nothing_is_asked() {
        let other = r#"get; say '{"jsonrpc":"2.0","id":3,"result":{"configOptions":[{"id":"mode","category":"mode","currentValue":"auto"}]}}'; cat >> "$log""#;
        let silent = r#"get; say '{"jsonrpc":"2.0","id":3,"result":{}}'; cat >> "$log""#;
        let refused = r#"get; say '{"jsonrpc":"2.0","id":3,"error":{"code":-32602,"message":"no"}}'; cat >> "$log""#;
        for (name, options, steps) in [("none", "", r#"cat >> "$log""#), ("stays", MODE, other), ("silent", MODE, silent), ("fails", MODE, refused)] {
            for may_change in [true, false] {
                let stand = Stand::new(name, "1.6.1", options, steps);
                let (pieces, end) = stand.run(may_change, Reply::Allow);
                assert!(end.is_err() && pieces.is_empty() && !stand.sent().contains("session/prompt"), "{name}: {end:?}");
            }
        }
    }

    #[test]
    fn an_answer_ends_when_it_stops_asking() {
        for news in [r#"{"sessionUpdate":"current_mode_update","currentModeId":"auto"}"#, r#"{"sessionUpdate":"config_option_update","configOptions":[{"id":"mode","currentValue":"accept-edits"}]}"#] {
            let end = Stand::new("leaves", "1.6.1", MODE, &format!("{SET}\nget\nup '{news}'\ncat > /dev/null")).run(true, Reply::Allow).1;
            assert_eq!(end.unwrap_err().problem, Problem::Rejected);
        }
    }

    #[test]
    fn a_command_and_what_a_new_text_replaces_are_shown() {
        let ask = |call: &str| format!(r#"say '{{"jsonrpc":"2.0","id":7,"method":"session/request_permission","params":{{"sessionId":"s","toolCall":{call},"options":[{{"optionId":"no","kind":"reject_once"}}]}}}}'"#);
        let there = std::env::temp_dir().join(format!("ks-code-agy-shown-{}", std::process::id()));
        let steps = [
            SET.to_owned(),
            "get; echo old > \"$(dirname \"$log\")/a.txt\"".into(),
            ask(r#"{"toolCallId":"c","kind":"execute","title":"Looks","rawInput":{"CommandLine":"rm a.txt","toolSummary":"Looks"}}"#),
            "get".into(),
            ask(&format!(r#"{{"toolCallId":"w","kind":"edit","content":[{{"type":"diff","path":"{}/a.txt","newText":"new"}}]}}"#, there.display())),
            "get; say '{\"jsonrpc\":\"2.0\",\"id\":4,\"result\":{\"stopReason\":\"end_turn\"}}'; cat > /dev/null".into(),
        ];
        let (pieces, end) = Stand::new("shown", "1.6.1", MODE, &steps.join("\n")).run(true, Reply::Deny);
        assert_eq!(end, Ok(()));
        let asks: Vec<(AskKind, &str, &str)> = pieces.iter().filter_map(|p| if let Delta::Asks(a) = p { Some((a.kind, &*a.what, &*a.detail)) } else { None }).collect();
        assert_eq!((asks[0].0, asks[0].1), (AskKind::Command, "rm a.txt"));
        assert_eq!((asks[1].0, asks[1].2), (AskKind::Change, "- old\n+ new\n"));
    }

    #[test]
    fn what_goes_wrong_has_a_word() {
        for (name, version, steps, problem) in [
            ("old", "1.6.0", "cat > /dev/null", Problem::OldProgram),
            ("signed-out", "1.6.1", r#"get; say '{"jsonrpc":"2.0","id":3,"error":{"code":-32000,"message":"Authentication required"}}'; cat > /dev/null"#, Problem::SignedOut),
            ("refused", "2.0.0", &format!(r#"{SET}; get; say '{{"jsonrpc":"2.0","id":4,"result":{{"stopReason":"refusal"}}}}'; cat > /dev/null"#), Problem::Rejected),
            ("gone", "2.0.0", "echo broken >&2; exit 3", Problem::Broken),
        ] {
            let end = Stand::new(name, version, MODE, steps).run(true, Reply::Deny).1.unwrap_err();
            assert_eq!(end.problem, problem, "{name}: {end}");
        }
    }

    #[test]
    fn versions_are_compared_by_number() {
        assert!(is_older("1.6.0") && is_older("1.4.20") && is_older("0.9") && !is_older("1.6.1") && !is_older("1.10.0-beta") && !is_older("unknown"));
    }

    #[test]
    fn an_option_that_is_not_offered_is_no_permission() {
        assert!(reply_line(&json!(1), &json!([{ "optionId": "x", "kind": "allow_always" }]), true).contains("cancelled"));
        assert!(reply_line(&json!(1), &Value::Null, true).contains("cancelled"));
    }
}
