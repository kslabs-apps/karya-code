//! The servers (MCP) that a person lets every model use: a file that they write, `mcp.toml` in the app's data
//! folder (`specs/servers.md`). Without the file there are none. Nothing is started here.

use std::collections::HashSet;
use std::ffi::OsString;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Map, Value, json};
use toml::Spanned;

use crate::provider::find;

pub const FILE: &str = "mcp.toml";
/// Longer than any list that a person writes.
const LONGEST: u64 = 256 << 10;
/// Before the name of each in the programs of the providers: so none is taken for a server of the app, of the
/// program itself, or of the person's own settings there.
pub const PREFIX: &str = "shared-";
/// The name of the app's own program for the browser.
pub(crate) const BROWSER: &str = "karya-browser";

/// The name of the program that a command runs, as the systems find it: after the last `/` or `\\` of any system,
/// in small letters (macOS and Windows tell no case apart), without `.exe` and the dots and spaces that Windows drops.
pub(crate) fn program_name(command: &str) -> String {
    let last = command.rsplit(['/', '\\']).next().unwrap_or(command).trim_end_matches([' ', '.']).to_lowercase();
    last.strip_suffix(".exe").map_or_else(|| last.clone(), str::to_owned)
}

/// One program on this computer that speaks MCP over its input and output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    pub name: String,
    /// The name of a program, or its whole path.
    pub command: String,
    pub args: Vec<String>,
    /// The names of variables that it is given. Their values are written nowhere.
    pub pass_env: Vec<String>,
    pub enabled: bool,
}

/// What is wrong with the file. It never holds a text from the file but the name of a server: people put keys
/// where they do not belong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wrong {
    /// It cannot be read: the system's reason.
    File(String),
    /// Something in this line is no list of servers, or a field that is not known.
    Line(usize),
    /// A server's name has other signs than a-z, 0-9 and '-', or is too long. The number of the server.
    Name(usize),
    Twice(String),
    /// Values of variables are in the file.
    Values(String),
    /// `pass_env` has something else than names.
    Pass(String),
    /// The command is neither a name nor a whole path, or is a script of the Windows command line.
    Command(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    server: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    name: Spanned<String>,
    command: Spanned<String>,
    args: Option<Spanned<Vec<String>>>,
    pass_env: Option<Spanned<Vec<String>>>,
    enabled: Option<Spanned<bool>>,
    /// Only to say clearly why it is refused.
    env: Option<toml::Value>,
}

/// The servers in the file of this data folder. One mistake and there are none: what the person meant is not
/// guessed. No file is no mistake.
pub fn load(data: &Path) -> Result<Vec<Server>, Wrong> {
    read(&text_of(data)?)
}

/// Those that are turned on, for one turn. None when the file has a mistake, which Settings shows.
pub fn enabled(data: &Path) -> Vec<Server> {
    load(data).unwrap_or_default().into_iter().filter(|s| s.enabled).collect()
}

/// The whole text of the file.
pub fn text_of(data: &Path) -> Result<String, Wrong> {
    let file = match std::fs::File::open(data.join(FILE)) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
        Err(e) => return Err(Wrong::File(e.to_string())),
    };
    let mut text = String::new();
    file.take(LONGEST + 1).read_to_string(&mut text).map_err(|e| Wrong::File(e.to_string()))?;
    if text.len() as u64 > LONGEST { Err(Wrong::File("it is too long".into())) } else { Ok(text) }
}

fn entries(text: &str) -> Result<Vec<Entry>, Wrong> {
    // The parser's own words may repeat what stands there.
    let line = |e: toml::de::Error| Wrong::Line(e.span().map_or(1, |s| text.as_bytes()[..s.start.min(text.len())].iter().filter(|b| **b == b'\n').count() + 1));
    Ok(toml::from_str::<File>(text).map_err(line)?.server)
}

pub fn read(text: &str) -> Result<Vec<Server>, Wrong> {
    let (mut seen, mut out) = (HashSet::new(), Vec::new());
    for (at, e) in entries(text)?.into_iter().enumerate() {
        let name = e.name.into_inner();
        let command = e.command.into_inner();
        let [args, pass_env] = [e.args, e.pass_env].map(|list| list.map(Spanned::into_inner).unwrap_or_default());
        if !is_name(&name) {
            return Err(Wrong::Name(at + 1));
        }
        if !seen.insert(name.clone()) {
            return Err(Wrong::Twice(name));
        }
        if e.env.is_some() {
            return Err(Wrong::Values(name));
        }
        if !pass_env.iter().all(|v| is_variable(v)) {
            return Err(Wrong::Pass(name));
        }
        // One of the programs would fill in a variable here, and everybody could then read it in the arguments.
        if !is_command(&command) || args.iter().any(|a| a.contains("${") || a.contains('\0')) {
            return Err(Wrong::Command(name));
        }
        out.push(Server { name, command, args, pass_env, enabled: e.enabled.is_some_and(Spanned::into_inner) });
    }
    Ok(out)
}

fn is_name(name: &str) -> bool {
    (1..=32).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') && !name.starts_with('-') && !name.ends_with('-')
}

fn is_variable(name: &str) -> bool {
    (1..=100).contains(&name.len()) && !name.as_bytes()[0].is_ascii_digit() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn is_command(command: &str) -> bool {
    // Windows runs these through its command line, where arguments can become commands.
    let script = [".cmd", ".bat"].iter().any(|end| command.to_ascii_lowercase().trim_end_matches([' ', '.']).ends_with(end));
    let name = !command.contains(['/', '\\', ':']) && !matches!(command, "." | "..");
    !command.trim().is_empty() && !command.contains(['\0', '\n']) && !command.contains("${") && !script && (name || Path::new(command).is_absolute())
}

/// The text of the file with this server turned on or off, and everything else as the person wrote it.
/// None when there is no such server, or the file has a mistake.
pub fn switched(text: &str, name: &str) -> Option<String> {
    let mut wanted = read(text).ok()?;
    let server = wanted.iter_mut().find(|s| s.name == name)?;
    server.enabled ^= true;
    let word = if server.enabled { "true" } else { "false" };
    let entry = entries(text).ok()?.into_iter().find(|e| e.name.get_ref() == name)?;
    let tries = match &entry.enabled {
        Some(there) => vec![(there.span(), word.to_owned())],
        None => {
            // After the name: on a line of its own, or in the same one for a server that is written in one.
            let end = entry.name.span().end;
            let next = end + text[end..].find('\n').unwrap_or(text.len() - end);
            vec![(next..next, format!("\nenabled = {word}")), (end..end, format!(", enabled = {word}"))]
        }
    };
    // Whatever way it was written: only what reads back as just this change is taken.
    tries.into_iter().map(|(at, new)| format!("{}{new}{}", &text[..at.start], &text[at.end..])).find(|t| read(t).as_ref() == Ok(&wanted))
}

fn quoted(text: &str) -> String {
    toml::Value::String(text.into()).to_string()
}

fn listed(args: &[String]) -> String {
    format!("[{}]", args.iter().map(|a| quoted(a)).collect::<Vec<_>>().join(", "))
}

/// The text of the file with this server after all others. None when the file has a mistake or that name, or when
/// it would not read back as exactly this.
pub fn added(text: &str, server: &Server) -> Option<String> {
    let mut wanted = read(text).ok()?;
    wanted.push(server.clone());
    let apart = match text {
        "" => "",
        t if t.ends_with('\n') => "\n",
        _ => "\n\n",
    };
    let names = if server.pass_env.is_empty() { String::new() } else { format!("pass_env = {}\n", listed(&server.pass_env)) };
    let new = format!("{text}{apart}[[server]]\nname = {}\ncommand = {}\nargs = {}\n{names}enabled = {}\n", quoted(&server.name), quoted(&server.command), listed(&server.args), server.enabled);
    (read(&new).as_ref() == Ok(&wanted)).then_some(new)
}

/// The text of the file with other arguments for this server, and everything else as it was written.
pub fn with_args(text: &str, name: &str, args: &[String]) -> Option<String> {
    let mut wanted = read(text).ok()?;
    wanted.iter_mut().find(|s| s.name == name)?.args = args.into();
    let there = entries(text).ok()?.into_iter().find(|e| e.name.get_ref() == name)?.args?.span();
    let new = format!("{}{}{}", &text[..there.start], listed(args), &text[there.end..]);
    (read(&new).as_ref() == Ok(&wanted)).then_some(new)
}

/// The text of the file without this server, and everything else as it was written. None when there is no such
/// server, or when it is written in a way in which it is not clear what belongs to it.
pub fn removed(text: &str, name: &str) -> Option<String> {
    let mut wanted = read(text).ok()?;
    let before = wanted.len();
    wanted.retain(|s| s.name != name);
    if wanted.len() == before {
        return None;
    }
    let entry = entries(text).ok()?.into_iter().find(|e| e.name.get_ref() == name)?;
    let spans = [Some(entry.name.span()), Some(entry.command.span()), entry.args.map(|a| a.span()), entry.pass_env.map(|p| p.span()), entry.enabled.map(|e| e.span())];
    let (first, last) = spans.iter().flatten().fold((usize::MAX, 0), |(first, last), s| (first.min(s.start), last.max(s.end)));
    // From its own header to the end of the last line that says something of it.
    let mut at = 0;
    let from = text[..first].split_inclusive('\n').filter_map(|line| {
        at += line.len();
        line.trim_start().starts_with("[[server]]").then_some(at - line.len())
    });
    let from = from.last()?;
    let to = last + text[last..].find('\n').map_or(text.len() - last, |n| n + 1);
    // The empty line that stood before it goes too.
    let blank = [&text[..from].strip_suffix("\r\n"), &text[..from].strip_suffix('\n')].into_iter().flatten().find(|t| t.is_empty() || t.ends_with('\n')).map_or(from, |t| t.len());
    [blank, from].into_iter().map(|from| format!("{}{}", &text[..from], &text[to..])).find(|t| read(t).as_ref() == Ok(&wanted))
}

impl Server {
    /// The program's whole path. Never one of the folder that somebody happens to stand in: a project could
    /// bring a program of that name.
    pub fn program(&self) -> Option<PathBuf> {
        let path = Path::new(&self.command);
        if path.is_absolute() {
            return path.is_file().then(|| path.to_owned());
        }
        find(self.command.strip_suffix(std::env::consts::EXE_SUFFIX).unwrap_or(&self.command), &[".local/bin", ".cargo/bin"])
    }

    /// The app's own program for the browser, which does only what the app's window approved (`specs/karya-browser.md`).
    pub(crate) fn is_browser_helper(&self) -> bool {
        self.args == ["--mcp"] && program_name(&self.command) == BROWSER
    }

    /// Its name in the programs of the providers.
    pub fn shared_name(&self) -> String {
        format!("{PREFIX}{}", self.name)
    }

    /// The variables to pass on that there are. Names only.
    pub(crate) fn passed(&self) -> impl Iterator<Item = &String> {
        self.pass_env.iter().filter(|v| std::env::var_os(v).is_some())
    }
}

/// `PATH` for a server: the folder of its own program first, since `npx` looks for `node` there, and an app that
/// was not started from a terminal has a short one. Only whole paths.
pub(crate) fn path_for(program: &Path) -> OsString {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let own = program.parent().map(Path::to_owned).into_iter();
    let all: Vec<PathBuf> = own.chain(std::env::split_paths(&path)).filter(|p| p.is_absolute()).collect();
    std::env::join_paths(all).unwrap_or(path)
}

/// Where a server stands: not in the project, or `npx` and `python -m` would run what the project brings.
pub(crate) fn place() -> PathBuf {
    std::env::home_dir().filter(|h| h.is_dir()).unwrap_or_else(std::env::temp_dir)
}

/// What every server may know of the app's variables. The others may hold keys, and need `pass_env`.
pub(crate) const USUAL: &[&str] = if cfg!(windows) {
    &["APPDATA", "COMSPEC", "HOMEDRIVE", "HOMEPATH", "LOCALAPPDATA", "PATH", "PATHEXT", "PROGRAMDATA", "PROGRAMFILES", "PROGRAMFILES(X86)", "SYSTEMDRIVE", "SYSTEMROOT", "TEMP", "TMP", "USERNAME", "USERPROFILE", "WINDIR"]
} else {
    &["HOME", "LANG", "LC_ALL", "LC_CTYPE", "LOGNAME", "PATH", "SHELL", "TMPDIR", "TZ", "USER", "__CF_USER_TEXT_ENCODING"]
};

/// A provider's program would start a server where it stands itself, the project, and with all of its variables.
/// This goes to another folder (`$0`), forgets every variable that is not named (`$1`), and becomes the server.
/// What follows is never read as a command. The shell does not let go of the five at the end of the list.
const APART: &str = r#"cd "$0" || exit 1; keep=" $1 SHELLOPTS BASHOPTS PPID UID EUID "; shift
for v in $(/usr/bin/env | /usr/bin/sed -n 's/^\([A-Za-z_][A-Za-z_0-9]*\)=.*/\1/p'); do case "$keep" in *" $v "*) ;; *) unset "$v" ;; esac; done
exec "$@""#;

/// The small `karya` beside the app, which starts a server on Windows as the shell above does on macOS (`karya
/// --start-server`, `specs/cli.md`). None when it is not there: a server is not started without it.
fn karya_beside() -> Option<PathBuf> {
    // Not made canonical: Windows would write `\\?\` before it, which not every program can start.
    let beside = std::env::current_exe().ok()?;
    ["karya.exe", "karya-dev.exe"].into_iter().map(|name| beside.with_file_name(name)).find(|p| p.is_file())
}

/// The servers as a program of a provider takes them, by their shared names. One whose program is not there
/// is left out. `more` adds what only that program knows.
pub(crate) fn given(servers: &[Server], more: impl FnMut(&Server, &mut Value)) -> Map<String, Value> {
    given_with(servers, karya_beside().as_deref(), more)
}

/// `karya` is the program that starts a server on Windows.
fn given_with(servers: &[Server], karya: Option<&Path>, mut more: impl FnMut(&Server, &mut Value)) -> Map<String, Value> {
    let one = |s: &Server| {
        let program = s.program()?;
        let mut about = json!({ "command": program, "args": s.args, "env": { "PATH": path_for(&program).to_string_lossy() } });
        let keep = USUAL.iter().copied().chain(s.pass_env.iter().map(String::as_str)).collect::<Vec<_>>().join(" ");
        if cfg!(unix) {
            let begin = [json!("-c"), json!(APART), json!(place()), json!(keep), json!(program)];
            about["command"] = "/bin/sh".into();
            about["args"] = begin.into_iter().chain(s.args.iter().map(|a| json!(a))).collect();
        } else if cfg!(windows) {
            // Without that program the server would start in the project, with every variable.
            let karya = karya?;
            let begin = [json!("--start-server"), json!(keep), json!(program)];
            about["command"] = json!(karya);
            about["args"] = begin.into_iter().chain(s.args.iter().map(|a| json!(a))).collect();
        }
        more(s, &mut about);
        Some((s.shared_name(), about))
    };
    servers.iter().filter(|s| s.enabled).filter_map(one).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "# mine\n[[server]]\nname = \"tickets\" # the team's\ncommand = \"python3\"\nargs = [\"-m\", \"tickets\"]\npass_env = [\"TICKETS_TOKEN\"]\n\n[[server]]\nenabled = true # yes\nname = \"docs\"\ncommand = \"docs-server\"\n";

    #[test]
    fn servers_are_off_until_they_are_turned_on() {
        let all = read(GOOD).unwrap();
        assert_eq!(all[0], Server { name: "tickets".into(), command: "python3".into(), args: vec!["-m".into(), "tickets".into()], pass_env: vec!["TICKETS_TOKEN".into()], enabled: false });
        assert!(all[1].enabled && all.len() == 2);
        assert_eq!(read(""), Ok(Vec::new()));
        let folder = std::env::temp_dir().join(format!("ks-code-mcp-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        assert_eq!((load(&folder), enabled(&folder)), (Ok(Vec::new()), Vec::new()), "no file is no mistake");
        std::fs::write(folder.join(FILE), GOOD).unwrap();
        assert_eq!(enabled(&folder), all[1..]);
        std::fs::write(folder.join(FILE), format!("{GOOD}x = 1")).unwrap();
        assert_eq!((load(&folder), enabled(&folder)), (Err(Wrong::Line(12)), Vec::new()), "a mistake, and none is there");
        std::fs::write(folder.join(FILE), " ".repeat(LONGEST as usize + 1)).unwrap();
        assert!(matches!(load(&folder), Err(Wrong::File(_))));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_mistake_is_named_and_never_repeats_a_key() {
        let one = |more: &str| format!("[[server]]\nname = \"a\"\ncommand = \"x\"\n{more}\n");
        let a = || "a".to_owned();
        for (text, wrong) in [
            (one("env = { TOKEN = \"sk-secret\" }"), Wrong::Values(a())),
            (one("[server.env]\nTOKEN = \"sk-secret\""), Wrong::Values(a())),
            (one("pass_env = [\"TOKEN=sk-secret\"]"), Wrong::Pass(a())),
            (one("pass_env = [\"sk-secret\"]"), Wrong::Pass(a())),
            (one("pass_env = [\"\"]"), Wrong::Pass(a())),
            (one("args = \"sk-secret\""), Wrong::Line(4)),
            (one("token = \"sk-secret\""), Wrong::Line(4)),
            (one("args = [\"--key=${TOKEN}\"]"), Wrong::Command(a())),
            (one("url = \"https://sk-secret.example.org\""), Wrong::Line(4)),
            (one("") + &one(""), Wrong::Twice(a())),
            (one("").replace("\"a\"", "\"sk_secret\""), Wrong::Name(1)),
            (one("").replace("\"a\"", "\"\""), Wrong::Name(1)),
            (one("").replace("\"x\"", "\"./x\""), Wrong::Command(a())),
            (one("").replace("\"x\"", "\"../x\""), Wrong::Command(a())),
            (one("").replace("\"x\"", "\"..\""), Wrong::Command(a())),
            (one("").replace("\"x\"", "\"~/x\""), Wrong::Command(a())),
            (one("").replace("\"x\"", "'bin\\x'"), Wrong::Command(a())),
            (one("").replace("\"x\"", "\"npx.CMD\""), Wrong::Command(a())),
            (one("").replace("\"x\"", "\"x.bat. \""), Wrong::Command(a())),
            (one("").replace("\"x\"", "\" \""), Wrong::Command(a())),
            ("[[server]]\nname = \"a\n".into(), Wrong::Line(2)),
            ("servers = \"sk-secret\"".into(), Wrong::Line(1)),
        ] {
            let said = read(&text).unwrap_err();
            assert_eq!(said, wrong, "{text}");
            assert!(!format!("{said:?}").contains("secret"));
        }
    }

    #[test]
    fn a_switch_changes_one_word_and_nothing_else_of_the_file() {
        let on = switched(GOOD, "tickets").unwrap();
        assert_eq!(on, GOOD.replace("# the team's\n", "# the team's\nenabled = true\n"));
        assert!(read(&on).unwrap()[0].enabled);
        assert_eq!(switched(&on, "tickets").unwrap(), on.replace("# the team's\nenabled = true", "# the team's\nenabled = false"));
        assert_eq!(switched(GOOD, "docs").unwrap(), GOOD.replace("enabled = true # yes", "enabled = false # yes"));
        assert_eq!(switched("server = [{ name = \"a\", command = \"x\" }]", "a").unwrap(), "server = [{ name = \"a\", enabled = true, command = \"x\" }]");
        let windows = GOOD.replace('\n', "\r\n");
        assert!(read(&switched(&windows, "tickets").unwrap()).unwrap()[0].enabled);
        assert_eq!(switched("[[server]]\ncommand = \"x\"\nname = \"a\"", "a").unwrap(), "[[server]]\ncommand = \"x\"\nname = \"a\"\nenabled = true");
        assert!(switched(GOOD, "gone").is_none() && switched("broken", "a").is_none());
    }

    #[test]
    fn a_server_is_added_changed_and_removed_and_the_rest_stays_as_it_was_written() {
        let ours = Server { name: "browser".into(), command: if cfg!(windows) { r"C:\Apps\a 'b'\x.exe".into() } else { "/Apps/a \"b\" c/x".into() }, args: vec!["--log".into(), r"C:\Ünï\a.log".into()], pass_env: Vec::new(), enabled: false };
        for text in ["", GOOD, GOOD.trim_end(), &GOOD.replace('\n', "\r\n"), "# only a word\n"] {
            let with = added(text, &ours).unwrap();
            assert!(with.starts_with(text) && read(&with).unwrap().last() == Some(&ours));
            assert!(added(&with, &ours).is_none(), "the name is taken");
            let more = with_args(&with, "browser", &["it's".into(), "[x]".into()]).unwrap();
            assert_eq!(read(&more).unwrap().last().unwrap().args, ["it's", "[x]"]);
            let on = switched(&more, "browser").unwrap();
            let without = removed(&on, "browser").unwrap();
            assert_eq!(without.trim_end(), text.trim_end());
            assert_eq!(removed(&with, "browser").unwrap().trim_end(), text.trim_end());
        }
        // In the middle, with lines that look like a header, and with remarks of the person around it.
        let text = "[[server]]\nname = \"a\"\ncommand = \"x\"\n\n# about b\n[[server]]\nargs = [\n  \"one\",\n]\nname = \"b\" # here\ncommand = \"y\"\n# about c\n\n[[server]]\nname = \"c\"\ncommand = \"z\"\n";
        assert_eq!(removed(text, "b").unwrap(), "[[server]]\nname = \"a\"\ncommand = \"x\"\n\n# about b\n# about c\n\n[[server]]\nname = \"c\"\ncommand = \"z\"\n");
        assert_eq!(removed(&added("", &ours).unwrap(), "browser").unwrap(), "");
        // Nothing is guessed.
        let inline = "server = [{ name = \"a\", command = \"x\" }]";
        assert!(removed(inline, "a").is_none() && added(inline, &ours).is_none() && with_args(inline, "a", &[]).is_none());
        assert!(removed(text, "d").is_none() && removed("broken", "a").is_none() && added("broken", &ours).is_none());
        assert!(added("", &Server { name: "No Name".into(), ..ours.clone() }).is_none());
        assert!(added("", &Server { command: "a/b".into(), ..ours }).is_none());
    }

    /// The browser helper is known by its name on every system, written in any way that runs it.
    #[test]
    fn the_browser_helper_is_known_however_its_path_is_written() {
        let server = |command: &str, args: &[&str]| Server { name: "a".into(), command: command.into(), args: args.iter().map(|a| (*a).into()).collect(), pass_env: Vec::new(), enabled: true };
        for command in [
            "karya-browser", "karya-browser.exe", "/x/karya-browser", "/Users/A B/Library/Application Support/com.ks.code/extensions/karya-browser/karya-browser",
            r"C:\Users\A B\AppData\Roaming\com.ks.code\extensions\karya-browser\karya-browser.exe", r"C:\X\KARYA-BROWSER.EXE", "C:/x/karya-browser.exe",
            r"C:/x\Karya-Browser.Exe", "/x/KARYA-BROWSER", r"\\server\share\karya-browser.exe", "C:/x/karya-browser.exe.", "C:/x/karya-browser.exe ",
        ] {
            assert!(server(command, &["--mcp"]).is_browser_helper(), "{command}");
            assert!(!server(command, &["--mcp", "--x"]).is_browser_helper() && !server(command, &[]).is_browser_helper(), "{command}");
        }
        for command in ["/x/karya-browser-old", "/x/karya-browser/other", r"C:\karya-browser\other.exe", "karya-browsers.exe", "/x/karya-computer", "karya"] {
            assert!(!server(command, &["--mcp"]).is_browser_helper(), "{command}");
        }
    }

    #[test]
    fn a_program_is_given_by_its_whole_path_and_no_value_of_a_variable() {
        let here = std::env::current_exe().unwrap();
        let server = |command: &str| Server { name: "a".into(), command: command.into(), args: vec!["b c".into()], pass_env: vec!["PATH".into(), "KS_CODE_NOT_SET".into()], enabled: true };
        assert!(server("ks-code-no-such-program").program().is_none() && server("/nowhere/at/all").program().is_none());
        let all = [server("ks-code-no-such-program"), Server { name: "b".into(), ..server(here.to_str().unwrap()) }, Server { enabled: false, ..server(here.to_str().unwrap()) }];
        let mut passed = Vec::new();
        let given = given_with(&all, Some(&here), |s, _| passed.extend(s.passed().cloned()));
        assert_eq!(given.keys().collect::<Vec<_>>(), ["shared-b"]);
        let args = given["shared-b"]["args"].as_array().unwrap();
        assert!(args.ends_with(&[json!("b c")]) && given["shared-b"].to_string().contains(&json!(here).to_string()));
        assert_eq!(passed, ["PATH"], "one that is not set is not passed on");
        let path = path_for(&here);
        assert_eq!(std::env::split_paths(&path).next().as_deref(), here.parent());
        assert!(std::env::split_paths(&path).all(|p| p.is_absolute()));
    }

    /// On Windows a server is started by the small `karya`, with exactly the arguments it was written with.
    #[cfg(windows)]
    #[test]
    fn a_server_is_started_by_the_small_command_and_not_without_it() {
        let here = std::env::current_exe().unwrap();
        let server = Server { name: "a".into(), command: here.to_str().unwrap().into(), args: vec!["-m".into(), "b c".into(), "\"; y".into()], pass_env: vec!["KEY".into()], enabled: true };
        let karya = Path::new(r"C:\Apps\Karya Code\karya.exe");
        let given = given_with(std::slice::from_ref(&server), Some(karya), |_, _| {});
        let args: Vec<&str> = given["shared-a"]["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap()).collect();
        assert_eq!(given["shared-a"]["command"], json!(karya));
        assert_eq!(args[0], "--start-server");
        assert!(args[1].split(' ').all(|n| USUAL.contains(&n) || n == "KEY") && args[1].ends_with("KEY") && args[1].contains("PATH"), "{}", args[1]);
        assert_eq!((args[2], &args[3..]), (here.to_str().unwrap(), &["-m", "b c", "\"; y"][..]));
        assert!(given_with(&[server], None, |_, _| {}).is_empty(), "no server without the program that starts it");
    }

    /// As a provider's program starts it, from a project and with a key of something else among its variables.
    #[cfg(unix)]
    #[test]
    fn a_server_stands_apart_from_the_project_and_knows_no_other_variables() {
        let server = Server { name: "a".into(), command: "/bin/sh".into(), args: vec!["-c".into(), "pwd; echo \"$KEY|$OTHER|$HOME|$PATH|$1\"".into(), "x".into(), "$(touch /tmp/no) `x` \"; y".into()], pass_env: vec!["KEY".into()], enabled: true };
        let given = given(std::slice::from_ref(&server), |_, _| {});
        let args = given["shared-a"]["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap());
        let mut command = std::process::Command::new(given["shared-a"]["command"].as_str().unwrap());
        command.args(args).current_dir("/").env("KEY", "for it").env("OTHER", "secret").env("LINES_", "one\ntwo=2\nPATH=/x").env("PATH", given["shared-a"]["env"]["PATH"].as_str().unwrap());
        let said = command.output().unwrap();
        let out = String::from_utf8(said.stdout).unwrap();
        let (stood, rest) = out.split_once('\n').unwrap();
        assert_eq!(Path::new(stood).canonicalize().unwrap(), place().canonicalize().unwrap());
        assert!(rest.starts_with(&format!("for it||{}|/bin:", std::env::var("HOME").unwrap())) && rest.trim_end().ends_with("|$(touch /tmp/no) `x` \"; y"), "{out} {:?}", String::from_utf8_lossy(&said.stderr));
    }
}
