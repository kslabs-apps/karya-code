//! Changing files and running commands for a model that has no program of its own (`specs/cloud-tools.md`).
//! First [`Work::plan`] says what would happen, for the person to decide; [`Work::carry_out`] does just that,
//! and nothing when the file is another one by then.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hasher};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::program::{Running, Shared, end, is_stopped};
use super::{AskKind, plainly};
use crate::files::WritePolicy;
use crate::loop_guard::{EditCircuitBreaker, EditGuardOutcome};
use crate::tools::Tool;
use crate::workers::may_be_changed;
use crate::{diff, lookup, spec_file};

const EDIT: &str = "Edit";
const WRITE: &str = "Write";
const COMMAND: &str = if cfg!(windows) { "PowerShell" } else { "Bash" };

pub(super) const TOOLS: [Tool; 3] = [
    Tool {
        name: EDIT,
        about: "Replaces an exact text in a file of the project. Read the file with read_lines before. old_string has to be there once, or set replace_all.",
        input: r#"{"type":"object","properties":{"path":{"type":"string"},"old_string":{"type":"string"},"new_string":{"type":"string"},"replace_all":{"type":"boolean"}},"required":["path","old_string","new_string"]}"#,
    },
    Tool {
        name: WRITE,
        about: "Writes a whole file of the project: a new one, or over one that you have read. Prefer Edit for a file that is there.",
        input: r#"{"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"}},"required":["path","content"]}"#,
    },
    Tool {
        name: COMMAND,
        about: "Runs a command in the project's folder. It gets no input, and what it leaves running ends with it. seconds: how long it may take, 120 without it, at most 600.",
        input: r#"{"type":"object","properties":{"command":{"type":"string"},"seconds":{"type":"integer"}},"required":["command"]}"#,
    },
];

/// What is larger is not changed here.
const LARGEST_FILE: u64 = 4 << 20;
/// Maximum bytes of output kept from a person-run `!` / `!!` command (valid UTF-8 boundary).
pub const USER_COMMAND_MAX_BYTES: usize = 32 * 1024;
/// A change that is longer is not shown, and what is not shown whole is not done.
const MOST_SHOWN: usize = 400_000;
/// Windows takes no longer text for a program.
const LONGEST_COMMAND: usize = 30_000;
/// What a model gets of each end of a long output.
const END_OF_OUTPUT: usize = 10_000;
/// A command that says more is ended.
const MOST_SAID: usize = 64 << 20;
/// How long the output of an ended command is waited for: something that left its group may hold it open.
const GRACE: Duration = Duration::from_secs(2);
/// Before the number that a command ended with, on a line of its own at the end.
const CODE: &str = "karya-exit:";

type Said = (bool, String);

/// What is done when the person allows it.
pub(super) enum Step {
    /// `before` is what the file has to be still.
    Change { file: PathBuf, path: String, before: String, after: String },
    New { path: String, text: String },
    Command { command: String, most: Duration },
}

impl Step {
    /// Whether "all file changes in this answer" holds for it.
    pub fn is_of_files(&self) -> bool {
        !matches!(self, Step::Command { .. })
    }
}

/// What the person decides by.
pub(super) struct Shown {
    pub kind: AskKind,
    pub what: String,
    pub detail: String,
}

/// A file as it was at one moment.
pub(super) struct Seen(PathBuf, u64);

/// The work of one answer in one folder.
pub(super) struct Work {
    folder: PathBuf,
    /// What the model knows of each file.
    seen: HashMap<PathBuf, u64>,
    /// Optional enforcement for `"Only read"` project folders.
    write_policy: Option<WritePolicy>,
    /// Per-file edit circuit breaker (`Spec 84 §3.2`): escalates on edit #6 without green tests.
    edit_breaker: EditCircuitBreaker,
}

pub(super) fn is_one(name: &str) -> bool {
    TOOLS.iter().any(|t| t.name == name)
}

impl Work {
    pub fn new(folder: PathBuf) -> Work {
        Work { folder, seen: HashMap::new(), write_policy: None, edit_breaker: EditCircuitBreaker::new() }
    }

    /// Attaches an optional [`WritePolicy`] to enforce `"Only read"` project folders.
    pub fn with_write_policy(mut self, write_policy: Option<WritePolicy>) -> Work {
        self.write_policy = write_policy;
        self
    }

    /// Looks at a file just before the model is given it: when it changes in between, it counts as changed. Only
    /// `read_lines` counts, which does not read what git ignores or what may hold a key.
    pub fn look(&self, tool: &str, input: &Value) -> Option<Seen> {
        if tool != "read_lines" {
            return None;
        }
        let file = lookup::inside(&self.folder, input["path"].as_str()?.trim()).ok()?;
        let mark = mark(&text_of(&file).ok()?);
        Some(Seen(file, mark))
    }

    /// The model was given it.
    pub fn saw(&mut self, seen: Option<Seen>) {
        if let Some(Seen(file, mark)) = seen {
            self.seen.insert(file, mark);
        }
    }

    /// What a call would do, or why it is not done. Changes nothing.
    pub fn plan(&self, name: &str, input: &Value) -> Result<(Shown, Step), String> {
        let word = |name: &str| input[name].as_str().ok_or_else(|| format!("{name} is missing."));
        if name == COMMAND {
            let command = word("command")?;
            if command.trim().is_empty() || command.len() > LONGEST_COMMAND || command.contains('\0') {
                return Err(format!("A command has 1 to {LONGEST_COMMAND} bytes."));
            }
            if let Some(policy) = &self.write_policy
                && let Some(matched) = policy.command_targets_readonly(command)
            {
                return Err(format!("Blocked: command references an Only read folder ({matched})."));
            }
            let most = Duration::from_secs(input["seconds"].as_u64().unwrap_or(120).clamp(1, 600));
            let shown = Shown { kind: AskKind::Command, what: plainly(command), detail: String::new() };
            return Ok((shown, Step::Command { command: command.into(), most }));
        }
        let path = word("path")?.trim();
        let there = self.place(path)?;
        let Some(file) = there else {
            if name == EDIT {
                return Err("There is no such file.".into());
            }
            let text = word("content")?;
            return Ok((shown(path, text)?, Step::New { path: path.into(), text: text.into() }));
        };
        let before = text_of(&file).map_err(|e| format!("This file cannot be changed here: {e}"))?;
        match self.seen.get(&file) {
            Some(mark_then) if *mark_then != mark(&before) => return Err("The file has changed since you read it. Read it again with read_lines.".into()),
            None if !before.is_empty() => return Err("Read this file with read_lines first.".into()),
            _ => {}
        }
        // A model is shown lines without their ends, so it cannot know that they are those of Windows.
        let windows = before.contains("\r\n") && !before.replace("\r\n", "").contains('\n');
        let ends = |text: &str| if windows && !text.contains('\r') { text.replace('\n', "\r\n") } else { text.to_owned() };
        let after = if name == EDIT {
            let (old, new) = (ends(word("old_string")?), ends(word("new_string")?));
            if old.is_empty() {
                return Err("old_string is empty.".into());
            }
            let Some(first) = before.find(&old) else { return Err("old_string is not in the file. It has to be exactly the same, with every space.".into()) };
            if input["replace_all"].as_bool() == Some(true) {
                before.replace(&old, &new)
            } else if before.rfind(&old) != Some(first) {
                return Err("old_string is there more than once. Give more of the text around it, or set replace_all.".into());
            } else {
                before.replacen(&old, &new, 1)
            }
        } else {
            ends(word("content")?)
        };
        if after == before {
            return Err("This changes nothing.".into());
        }
        let mut change = diff::lines(&before, &after);
        if change.is_empty() {
            // Only ends of lines change: the person sees the whole text go and come.
            let all = |sign: &str, text: &str| text.lines().map(|l| format!("{sign} {l}\n")).collect::<String>();
            change = all("-", &before) + &all("+", &after);
        }
        Ok((shown(path, &change)?, Step::Change { file, path: path.into(), before, after }))
    }

    /// A file that may be changed: where it is, or none when it is not there yet.
    fn place(&self, path: &str) -> Result<Option<PathBuf>, String> {
        let no = || "This is no file of the project that may be changed.".to_owned();
        // The person decides by the name, so it has nothing in it that cannot be seen.
        if path.is_empty() || path.contains(['\n', '\t']) || plainly(path) != path {
            return Err(no());
        }
        let candidate = self.folder.join(path);
        if let Some(policy) = &self.write_policy {
            policy.check_write_path(&candidate).map_err(str::to_owned)?;
        }
        if !may_be_changed(&self.folder, Path::new(path)) {
            return Err(no());
        }
        let file = candidate;
        let name = |file: &Path| file.file_name().map(|n| n.to_string_lossy().into_owned());
        let is_named = matches!(file.components().next_back(), Some(Component::Normal(_)));
        if !is_named || name(&file).is_none_or(|n| lookup::may_be_secret(&n)) {
            return Err("This is no file name, or the file may hold a password or key.".into());
        }
        match std::fs::symlink_metadata(&file) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Ok(about) if about.is_file() => {
                // As the system itself writes it: it may have been found under another spelling.
                let file = file.canonicalize().map_err(|e| e.to_string())?;
                if let Some(policy) = &self.write_policy {
                    policy.check_write_path(&file).map_err(str::to_owned)?;
                }
                if name(&file).is_none_or(|n| lookup::may_be_secret(&n)) { Err(no()) } else { Ok(Some(file)) }
            }
            _ => Err(no()),
        }
    }

    /// Does what was planned. None: it was stopped. May take as long as the command may.
    pub fn carry_out(&mut self, step: Step, place: &Shared) -> Option<Said> {
        let done = match step {
            Step::Command { command, most } => {
                if let Some(policy) = &self.write_policy
                    && let Some(matched) = policy.command_targets_readonly(&command)
                {
                    return Some((false, format!("Blocked: command references an Only read folder ({matched}).")));
                }
                let result = run(&self.folder, &command, most, place)?;
                if result.0 && is_test_command(&command) {
                    self.edit_breaker.record_green_tests();
                }
                return Some(result);
            }
            Step::Change { file, path, before, after } => {
                let guard_key = self.guard_key(&file, &path);
                self.change(&file, &path, &before, &after)
                    .map(|()| self.with_edit_guard(&guard_key, "The file is changed."))
            }
            Step::New { path, text } => {
                let guard_key = self.guard_key(&self.folder.join(&path), &path);
                self.write(&path, &text)
                    .map(|()| self.with_edit_guard(&guard_key, "The file is written."))
            }
        };
        Some(match done {
            Ok(text) => (true, text),
            Err(reason) => (false, reason),
        })
    }

    fn guard_key(&self, file: &Path, fallback: &str) -> String {
        let root = self.folder.canonicalize().unwrap_or_else(|_| self.folder.clone());
        let resolved = file.canonicalize().unwrap_or_else(|_| file.to_path_buf());
        resolved
            .strip_prefix(&root)
            .ok()
            .map(|rel| rel.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| fallback.to_owned())
    }

    fn with_edit_guard(&mut self, path: &str, base: &str) -> String {
        match self.edit_breaker.record_edit(path) {
            EditGuardOutcome::Continue { .. } => base.to_owned(),
            EditGuardOutcome::Escalate { prompt, .. } => format!("{base}\n\n{prompt}"),
        }
    }

    fn change(&mut self, file: &Path, path: &str, before: &str, after: &str) -> Result<(), String> {
        // The person may have taken their time.
        if self.place(path)?.as_deref() != Some(file) || text_of(file).ok().as_deref() != Some(before) {
            return Err("The file has changed meanwhile, so nothing was written. Read it again with read_lines.".into());
        }
        if std::fs::metadata(file).is_ok_and(|m| m.permissions().readonly()) {
            return Err("The file is write-protected.".into());
        }
        spec_file::replace(file, after).map_err(|e| format!("Nothing was changed: {e}"))?;
        self.seen.insert(file.into(), mark(after));
        Ok(())
    }

    fn write(&mut self, path: &str, text: &str) -> Result<(), String> {
        let taken = || "There is a file now, so nothing was written. Read it with read_lines.".to_owned();
        let said = |e: io::Error| format!("The file was not written: {e}");
        if self.place(path)?.is_some() {
            return Err(taken());
        }
        let file = self.folder.join(path);
        std::fs::create_dir_all(file.parent().unwrap_or(&self.folder)).map_err(said)?;
        if self.place(path)?.is_some() {
            return Err(taken());
        }
        let mut new = std::fs::OpenOptions::new().write(true).create_new(true).open(&file).map_err(said)?;
        if let Err(e) = new.write_all(text.as_bytes()) {
            drop(new);
            let _ = std::fs::remove_file(&file);
            return Err(said(e));
        }
        if let Ok(file) = file.canonicalize() {
            self.seen.insert(file, mark(text));
        }
        Ok(())
    }
}

fn shown(path: &str, detail: &str) -> Result<Shown, String> {
    let detail = plainly(detail);
    if detail.len() > MOST_SHOWN {
        return Err("This change is too long to show to the person. Make it in smaller parts.".into());
    }
    Ok(Shown { kind: AskKind::Change, what: path.into(), detail })
}

fn text_of(file: &Path) -> io::Result<String> {
    if std::fs::metadata(file)?.len() > LARGEST_FILE {
        return Err(io::Error::other("it is too large"));
    }
    std::fs::read_to_string(file)
}

/// Returns `true` when `command` invokes a recognized test runner (not `echo cargo test`).
pub(super) fn is_test_command(command: &str) -> bool {
    command.split([';', '\n', '|']).any(|part| {
        part.split("&&").any(|seg| {
            let mut tokens = seg.split_whitespace().peekable();
            while let Some(tok) = tokens.peek() {
                let is_env = tok.contains('=') && !tok.starts_with('=');
                if is_env || matches!(*tok, "env" | "time" | "nice" | "rtk") {
                    tokens.next();
                } else {
                    break;
                }
            }
            let Some(prog_raw) = tokens.next() else {
                return false;
            };
            let prog = prog_raw
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(prog_raw)
                .trim_end_matches(".exe")
                .trim_end_matches(".cmd")
                .trim_end_matches(".bat")
                .to_ascii_lowercase();
            let rest: Vec<String> = tokens.map(|t| t.to_ascii_lowercase()).collect();
            match prog.as_str() {
                "pytest" | "py.test" | "jest" | "vitest" | "mocha" | "rspec" | "phpunit"
                | "ctest" => true,
                "cargo" => rest.iter().any(|t| t == "test" || t == "nextest"),
                "go" | "dotnet" | "mvn" | "mvnw" | "make" => {
                    rest.first().is_some_and(|t| t == "test")
                }
                "npm" | "pnpm" | "yarn" | "bun" => {
                    matches!(rest.first().map(String::as_str), Some("test"))
                        || (rest.first().map(String::as_str) == Some("run")
                            && rest.get(1).is_some_and(|t| t == "test"))
                }
                "gradle" | "gradlew" => rest
                    .iter()
                    .any(|t| t == "test" || t.ends_with(":test") || t.ends_with("unittest")),
                "python" | "python3" | "py" => {
                    rest.windows(2).any(|w| w[0] == "-m" && (w[1] == "pytest" || w[1] == "unittest"))
                }
                _ => false,
            }
        })
    })
}

fn mark(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    hasher.write(text.as_bytes());
    hasher.finish()
}

/// The first shell only watches. It is the first of a group of its own and lives as long as anything in it, so
/// the group can always be ended as a whole: by Stop, by itself when the command is done, and, when the app is
/// gone however that came about, because its input closes.
#[cfg(not(windows))]
fn shell(command: &str) -> io::Result<Command> {
    const WATCH: &str = "exec 3<&0 </dev/null 2>&1\n(read -r x <&3; kill -KILL 0) >/dev/null 2>&1 &\n/bin/bash -c \"$1\" 3<&-\nprintf '\\n%s%s\\n' \"$2\" \"$?\"\nkill -KILL 0";
    let mut shell = Command::new("/bin/sh");
    shell.args(["-c", WATCH, "karya", command, CODE]);
    // Also for `karya` in a terminal: the group of the terminal is not ours to end.
    std::os::unix::process::CommandExt::process_group(&mut shell, 0);
    // An app that was not started from a terminal gets a short PATH.
    let path = std::env::var_os("PATH").unwrap_or_default();
    let home = std::env::home_dir();
    let at_home = [".local/bin", ".cargo/bin"].iter().filter_map(|f| Some(home.as_ref()?.join(f)));
    let more = ["/opt/homebrew/bin", "/usr/local/bin"].iter().map(PathBuf::from).chain(at_home);
    let known: Vec<PathBuf> = std::env::split_paths(&path).collect();
    let more: Vec<PathBuf> = more.filter(|f| !known.contains(f)).collect();
    if let Ok(all) = std::env::join_paths(known.into_iter().chain(more)) {
        shell.env("PATH", all);
    }
    Ok(shell)
}

/// Windows ends a program with all it started as long as it lives itself (`taskkill /T`). At the end PowerShell
/// ends what its command left running.
#[cfg(windows)]
fn shell(command: &str) -> io::Result<Command> {
    const WATCH: &str = "$c = $env:KARYA_COMMAND; $env:KARYA_COMMAND = $null
try { [Console]::OutputEncoding = $OutputEncoding = New-Object Text.UTF8Encoding $false } catch {}
$global:LASTEXITCODE = $null; $global:KaryaGood = $false; $code = 1
try {
  & ([ScriptBlock]::Create($c + [char]10 + '$global:KaryaGood = $?')) 2>&1 | ForEach-Object { if ($_ -is [Management.Automation.ErrorRecord] -and $_.FullyQualifiedErrorId -like 'NativeCommandError*') { $_.Exception.Message } else { $_ } } | Out-String -Stream -Width 4096
  if ($null -ne $global:LASTEXITCODE) { $code = $global:LASTEXITCODE } elseif ($global:KaryaGood) { $code = 0 }
} catch { $_ | Out-String -Width 4096 } finally {
  [Console]::Out.WriteLine(); [Console]::Out.WriteLine($env:KARYA_CODE + $code); [Console]::Out.Flush()
  Get-CimInstance Win32_Process -Filter ('ParentProcessId=' + $PID) | Where-Object { $_.Name -ne 'conhost.exe' } | ForEach-Object { & ($env:SystemRoot + '\\System32\\taskkill.exe') /T /F /PID $_.ProcessId *> $null }
}";
    let system = std::env::var_os("SystemRoot").ok_or(io::ErrorKind::NotFound)?;
    let mut shell = Command::new(Path::new(&system).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"));
    shell.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", WATCH]).env("KARYA_COMMAND", command).env("KARYA_CODE", CODE);
    Ok(shell)
}

/// What a command said, its two ends when that is long.
#[derive(Default)]
struct Output {
    first: String,
    last: String,
    left_out: bool,
    size: usize,
    code: Option<i32>,
}

impl Output {
    fn add(&mut self, line: &str) {
        if let Some(code) = line.strip_prefix(CODE).and_then(|c| c.parse().ok()) {
            self.code = Some(code);
            return;
        }
        self.size += line.len() + 1;
        let into = if self.last.is_empty() && self.first.len() + line.len() < END_OF_OUTPUT { &mut self.first } else { &mut self.last };
        into.push_str(line);
        into.push('\n');
        if self.last.len() > 4 * END_OF_OUTPUT {
            self.shorten();
        }
    }

    fn shorten(&mut self) {
        if self.last.len() > END_OF_OUTPUT {
            let from = self.last.ceil_char_boundary(self.last.len() - END_OF_OUTPUT);
            self.last.drain(..from);
            self.left_out = true;
        }
    }

    fn text(mut self) -> String {
        self.shorten();
        let between = if self.left_out { "[A part was left out: it is too long.]\n" } else { "" };
        format!("{}{between}{}", self.first, self.last).trim_end().to_owned()
    }
}

/// Result of running a person-typed `!` / `!!` command in a project folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserCommandResult {
    pub output: String,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub stopped: bool,
    pub truncated: bool,
}

/// What a command said, capped at [`USER_COMMAND_MAX_BYTES`] on a valid UTF-8 boundary.
#[derive(Default)]
struct CappedOutput {
    text: String,
    truncated: bool,
    size: usize,
    code: Option<i32>,
    /// Defer trailing blank line(s) until a non-empty line follows so WATCH's separator newline
    /// right before `karya-exit:` never triggers a spurious truncation.
    pending_newlines: usize,
}

impl CappedOutput {
    fn add(&mut self, line: &str) {
        if let Some(code) = line.strip_prefix(CODE).and_then(|c| c.parse().ok()) {
            self.code = Some(code);
            return;
        }
        self.size += line.len() + 1;
        if self.truncated {
            return;
        }
        if line.is_empty() {
            self.pending_newlines += 1;
            return;
        }
        if !self.text.is_empty() {
            let sep = 1 + self.pending_newlines;
            if self.text.len() + sep > USER_COMMAND_MAX_BYTES {
                self.truncated = true;
                return;
            }
            for _ in 0..sep {
                self.text.push('\n');
            }
        }
        self.pending_newlines = 0;
        let room = USER_COMMAND_MAX_BYTES.saturating_sub(self.text.len());
        if line.len() <= room {
            self.text.push_str(line);
        } else {
            let cut = line.floor_char_boundary(room);
            self.text.push_str(&line[..cut]);
            self.truncated = true;
        }
    }

    fn finish(mut self) -> (Option<i32>, String, bool) {
        if !self.truncated {
            while self.text.ends_with(['\n', '\r']) {
                self.text.pop();
            }
        }
        (self.code, self.text, self.truncated)
    }
}

enum WaitOutcome<T> {
    Finished(T),
    Stopped(Option<T>),
    TimedOut(Option<T>),
}

fn start_shell(folder: &Path, command: &str, place: &Shared) -> io::Result<Running> {
    shell(command).and_then(|mut shell| {
        shell.current_dir(folder).env("GIT_TERMINAL_PROMPT", "0").env("PAGER", "cat").env("GIT_PAGER", "cat");
        Running::start_in(place, &mut shell, String::new(), cfg!(not(windows)))
    })
}

fn run_shell_with<T: Default + Send + 'static>(
    folder: &Path,
    command: &str,
    timeout: Duration,
    place: &Shared,
    mut on_line: impl FnMut(&mut T, &str) -> bool + Send + 'static,
    should_stop: impl Fn() -> bool,
) -> io::Result<WaitOutcome<T>> {
    let mut running = start_shell(folder, command, place)?;
    let (send, done) = channel();
    // True once either side has gone on without the other.
    let parted = Arc::new(AtomicBool::new(false));
    let theirs = parted.clone();
    std::thread::spawn(move || {
        let mut acc = T::default();
        while let Ok(Some(line)) = running.line() {
            if !on_line(&mut acc, &line) {
                break;
            }
        }
        if theirs.swap(true, Ordering::AcqRel) {
            // Nobody waited for it: its place may be another program's by now, which must not be ended here.
            std::mem::forget(running);
        } else {
            // Ends what is left of it, before anything else starts in its place.
            drop(running);
            let _ = send.send(acc);
        }
    });
    let until = Instant::now() + timeout;
    loop {
        if should_stop() {
            end(place);
            let said = done.recv_timeout(GRACE).ok();
            let said = if said.is_none() && parted.swap(true, Ordering::AcqRel) { done.recv().ok() } else { said };
            return Ok(WaitOutcome::Stopped(said));
        }
        match done.recv_timeout(Duration::from_millis(50)) {
            Ok(acc) => return Ok(WaitOutcome::Finished(acc)),
            Err(RecvTimeoutError::Timeout) if Instant::now() < until => {}
            Err(_) => {
                let stopped = should_stop();
                end(place);
                let said = done.recv_timeout(GRACE).ok();
                // It may have come to its end in this moment: then it sends.
                let said = if said.is_none() && parted.swap(true, Ordering::AcqRel) { done.recv().ok() } else { said };
                return Ok(if stopped { WaitOutcome::Stopped(said) } else { WaitOutcome::TimedOut(said) });
            }
        }
    }
}

/// Runs a person-typed `!` / `!!` command in `folder`, reusing the cross-platform shell launcher,
/// timeout handling, and process-group Stop cancellation used by model commands.
/// Output is capped at [`USER_COMMAND_MAX_BYTES`] on a valid UTF-8 boundary.
pub fn run_user_command(folder: &Path, command: &str, timeout: Duration, cancel: Arc<AtomicBool>) -> UserCommandResult {
    if cancel.load(Ordering::Acquire) {
        return UserCommandResult {
            output: String::new(),
            exit_code: None,
            timed_out: false,
            stopped: true,
            truncated: false,
        };
    }
    let place = Shared::default();
    let cancel_check = cancel.clone();
    let outcome = run_shell_with(
        folder,
        command,
        timeout,
        &place,
        |output: &mut CappedOutput, line| {
            output.add(line);
            if output.size > MOST_SAID {
                output.truncated = true;
                return false;
            }
            true
        },
        move || cancel_check.load(Ordering::Acquire),
    );
    match outcome {
        Err(_) if cancel.load(Ordering::Acquire) => UserCommandResult {
            output: String::new(),
            exit_code: None,
            timed_out: false,
            stopped: true,
            truncated: false,
        },
        Err(e) => UserCommandResult {
            output: format!("The command could not be started: {e}"),
            exit_code: None,
            timed_out: false,
            stopped: false,
            truncated: false,
        },
        Ok(WaitOutcome::Finished(output)) => {
            let (exit_code, output, truncated) = output.finish();
            UserCommandResult { output, exit_code, timed_out: false, stopped: false, truncated }
        }
        Ok(WaitOutcome::Stopped(output)) => {
            let (exit_code, output, truncated) = output.unwrap_or_default().finish();
            UserCommandResult { output, exit_code, timed_out: false, stopped: true, truncated }
        }
        Ok(WaitOutcome::TimedOut(output)) => {
            let (exit_code, output, truncated) = output.unwrap_or_default().finish();
            UserCommandResult { output, exit_code, timed_out: true, stopped: false, truncated }
        }
    }
}

fn run(folder: &Path, command: &str, most: Duration, place: &Shared) -> Option<Said> {
    let stop_place = place.clone();
    let (output, too_long) = match run_shell_with(
        folder,
        command,
        most,
        place,
        |output: &mut Output, line| {
            output.add(line);
            if output.size > MOST_SAID {
                output.add("[It said too much and was ended.]");
                return false;
            }
            true
        },
        move || is_stopped(&stop_place),
    ) {
        Err(_) if is_stopped(place) => return None,
        Err(e) => return Some((false, format!("The command could not be started: {e}"))),
        Ok(WaitOutcome::Stopped(_)) => return None,
        Ok(WaitOutcome::Finished(output)) => (Some(output), false),
        Ok(WaitOutcome::TimedOut(output)) => (output, true),
    };
    if is_stopped(place) {
        return None;
    }
    let output = output.unwrap_or_default();
    let (code, text) = (output.code, output.text());
    let word = match code {
        _ if too_long => format!("[It was ended: it took longer than {} seconds.]", most.as_secs()),
        Some(0) if text.is_empty() => "It is done and said nothing.".into(),
        Some(0) => String::new(),
        Some(code) => format!("[It ended with the number {code}.]"),
        None => "[It was ended.]".into(),
    };
    Some((code == Some(0) && !too_long, [text, word].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n")))
}

#[cfg(test)]
#[path = "web_work_tests.rs"]
mod tests;
