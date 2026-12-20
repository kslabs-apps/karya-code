//! The log helper, an extension (`specs/logs.md`): a program of its own beside the app, which runs only while
//! it answers one request. Here are the way to it and the `karya logs` command.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use ks_code_core::provider::plainly;
use ks_code_logs::{Answer, Log, Request, Target};
use serde::{Deserialize, Serialize};

use crate::settings::{Settings, data_folder};
use crate::strings::Language;

/// What the person made of an extension that comes with the app.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Extension {
    #[default]
    On,
    Off,
    Removed,
}

#[derive(Clone)]
pub struct Logs {
    program: PathBuf,
    data: PathBuf,
}

impl Logs {
    /// For the app with this data folder.
    pub fn new(data: &Path) -> Logs {
        let program = std::env::current_exe().and_then(std::fs::canonicalize).unwrap_or_default();
        let name = if cfg!(windows) { "karya-logs.exe" } else { "karya-logs" };
        let beside = program.with_file_name(name);
        // Cargo puts its test programs some folders further in.
        let program = if cfg!(debug_assertions) { program.ancestors().skip(1).map(|p| p.join(name)).find(|p| p.is_file()).unwrap_or(beside) } else { beside };
        Logs { program, data: data.join("extensions/logs") }
    }

    /// Takes away what the helper has stored.
    pub fn forget(&self) -> io::Result<()> {
        match std::fs::remove_dir_all(&self.data) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// Waits for the answer, so never on the window's thread.
    pub fn ask(&self, project: &Path, request: Request) -> io::Result<Answer> {
        // The tests have no program beside them.
        if cfg!(test) {
            return ks_code_logs::run(project, &self.data, request);
        }
        let mut command = Command::new(&self.program);
        command.arg(&self.data).current_dir(project).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000); // no window
        let mut child = command.spawn()?;
        if let Some(mut input) = child.stdin.take() {
            input.write_all(&serde_json::to_vec(&request)?)?;
        }
        let out = child.wait_with_output()?;
        if !out.status.success() {
            return Err(io::Error::other(String::from_utf8_lossy(&out.stderr).trim().to_owned()));
        }
        Ok(serde_json::from_slice(&out.stdout)?)
    }
}

/// `file:12 name` or `file:12`; a Windows path may have a colon of its own.
pub fn read_place(text: &str) -> Option<(Target, &str)> {
    let (file, rest) = text.trim().rsplit_once(':')?;
    let (line, name) = rest.split_once(' ').unwrap_or((rest, ""));
    Some((Target { file: file.replace('\\', "/"), line: line.parse().ok()? }, name.trim()))
}

pub fn line(log: &Log) -> String {
    format!("{}:{}  {}", log.file, log.line, plainly(&log.text))
}

/// Whether the log has all the words in its place or text.
pub fn has(log: &Log, words: &str) -> bool {
    let all = line(log).to_lowercase();
    words.to_lowercase().split_whitespace().all(|w| all.contains(w))
}

/// What an answer says in words; nothing when there is nothing to say.
pub fn said(l: Language, answer: &Answer) -> Option<String> {
    if let Some(word) = &answer.problem {
        return Some(l.text(&format!("logs.problem.{word}")).into());
    }
    let mut said = Vec::new();
    if answer.changed > 0 {
        said.push(l.text_with("logs.changed", "count", &answer.changed.to_string()).to_string());
    }
    if !answer.left.is_empty() {
        said.push(l.text_with("logs.left", "places", &answer.left.iter().map(|g| format!("{}:{}", g.file, g.line)).collect::<Vec<_>>().join(", ")).to_string());
    }
    (!said.is_empty()).then(|| said.join(" "))
}

/// The request of `karya logs ...`; none when the words are a question that begins with "logs".
pub fn request(words: &[String]) -> Option<(Request, String)> {
    let (first, rest) = words.split_first()?;
    if first != "logs" {
        return None;
    }
    let Some((verb, rest)) = rest.split_first() else { return Some((Request::List, String::new())) };
    let plain = rest.iter().any(|w| w == "--all");
    let rest: Vec<&String> = rest.iter().filter(|w| *w != "--all").collect();
    let targets = || rest.iter().map(|w| read_place(w).map_or_else(|| Target { file: w.replace('\\', "/"), line: 0 }, |(t, _)| t)).collect();
    let request = match verb.as_str() {
        "list" => return Some((Request::List, rest.iter().map(|w| w.as_str()).collect::<Vec<_>>().join(" "))),
        "add" => {
            let words = rest.iter().map(|w| w.as_str()).collect::<Vec<_>>().join(" ");
            let (at, name) = read_place(&words).filter(|(_, name)| !name.is_empty())?;
            Request::Add { file: at.file, line: at.line, name: name.into() }
        }
        "comment" => Request::Comment { targets: targets(), plain },
        "uncomment" => Request::Uncomment { targets: targets() },
        "remove" => Request::Remove { targets: targets(), plain },
        "renumber" if rest.is_empty() => Request::Renumber,
        "undo" if rest.is_empty() => Request::Undo,
        "check" if rest.is_empty() => Request::Check,
        _ => return None,
    };
    Some((request, String::new()))
}

/// The command; it needs neither the threads nor their key. 1: not done, or `check` found some.
pub fn run(request: Request, words: &str) -> i32 {
    let Ok(data) = data_folder() else { return 1 };
    let settings = Settings::load(&data.join("settings.toml"));
    let l = settings.language.language(Language::of_system());
    if settings.logs != Extension::On {
        eprintln!("{}", l.text("logs.is_off"));
        return 1;
    }
    let check = matches!(request, Request::Check);
    let list = matches!(request, Request::List);
    match std::env::current_dir().and_then(|here| Logs::new(&data).ask(&here, request)) {
        Ok(answer) => {
            let shown: Vec<String> = answer.logs.iter().filter(|g| has(g, words)).map(line).collect();
            // The reader of a pipe may have gone.
            let _ = writeln!(io::stdout(), "{}", if shown.is_empty() && list { l.text("logs.none").to_string() } else { shown.join("\n") });
            if let Some(said) = said(l, &answer) {
                eprintln!("{said}");
            }
            if check && !shown.is_empty() {
                eprintln!("{}", l.text("logs.staged"));
            }
            i32::from(answer.problem.is_some() || (check && !shown.is_empty()))
        }
        Err(e) => {
            eprintln!("{}", l.text_with("logs.broken", "reason", &e.to_string()));
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Option<(Request, String)> {
        request(&text.split_whitespace().map(str::to_owned).collect::<Vec<_>>())
    }

    #[test]
    fn the_command_is_told_from_a_question() {
        for question in ["logs are missing in the build", "logs add some", "logs remove_all", "show logs", "logs undo the last change"] {
            assert!(words(question).is_none(), "{question}");
        }
        assert!(matches!(words("logs"), Some((Request::List, w)) if w.is_empty()));
        assert!(matches!(words("logs list a.js total"), Some((Request::List, w)) if w == "a.js total"));
        assert!(matches!(words("logs add src/a.js:12 user.name"), Some((Request::Add { file, line: 12, name }, _)) if file == "src/a.js" && name == "user.name"));
        let Some((Request::Remove { targets, plain: true }, _)) = words("logs remove --all a.js src\\b.js:3") else { panic!() };
        assert_eq!(targets, [Target { file: "a.js".into(), line: 0 }, Target { file: "src/b.js".into(), line: 3 }]);
    }
}
