//! `karya`: the same threads, models and rules in a terminal (`specs/cli.md`). It has no process of its own in
//! the background: it opens the ledger, talks, and ends.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const CLI_LOCK: &str = "karya-cli.lock";
const WAIT_PROGRESS_STEP: Duration = Duration::from_secs(3);

fn format_waiting(l: Language, model: &str, secs: u64) -> String {
    l.text("cli.waiting")
        .replace("{model}", model)
        .replace("{seconds}", &secs.to_string())
}

/// Acquires an OS-released lock marking that a `karya` terminal command is answering right now.
fn acquire_cli_lock(data: &Path) -> Option<File> {
    std::fs::create_dir_all(data).ok()?;
    let file = OpenOptions::new().create(true).read(true).write(true).truncate(false).open(data.join(CLI_LOCK)).ok()?;
    match file.try_lock() {
        Ok(()) => Some(file),
        Err(_) => None,
    }
}

/// True when another `karya` terminal command currently holds `karya-cli.lock`.
fn other_cli_running(data: &Path) -> bool {
    let Ok(file) = OpenOptions::new().read(true).write(true).open(data.join(CLI_LOCK)) else {
        return false;
    };
    match file.try_lock() {
        Ok(()) => {
            let _ = file.unlock();
            false
        }
        Err(TryLockError::WouldBlock) => true,
        Err(_) => false,
    }
}

/// Prints periodic localized `waiting for <model>, <N> s` notices on a TTY stderr until output
/// arrives or dropped. Prints nothing when stderr is not a terminal.
struct WaitingNotice {
    state: Arc<(Mutex<bool>, Condvar)>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl WaitingNotice {
    fn start(l: Language, model: String, interval: Duration, is_tty: bool, mut sink: impl Write + Send + 'static) -> Self {
        let state = Arc::new((Mutex::new(false), Condvar::new()));
        if !is_tty {
            return Self { state, handle: None };
        }
        let shared = Arc::clone(&state);
        let started = Instant::now();
        let handle = std::thread::spawn(move || {
            let (lock, cv) = &*shared;
            let mut next_tick = interval;
            let mut shown_len = 0usize;
            loop {
                let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
                if *done {
                    break;
                }
                let elapsed = started.elapsed();
                if elapsed < next_tick {
                    let wait = next_tick.saturating_sub(elapsed);
                    let (guard, _) = cv.wait_timeout(done, wait).unwrap_or_else(|e| e.into_inner());
                    done = guard;
                    if *done {
                        break;
                    }
                }
                drop(done);
                let elapsed = started.elapsed();
                if elapsed >= next_tick {
                    let line = format_waiting(l, &model, elapsed.as_secs().max(1));
                    let _ = write!(sink, "\r{line}");
                    let _ = sink.flush();
                    shown_len = line.len();
                    next_tick += interval;
                }
            }
            if shown_len > 0 {
                let spaces = " ".repeat(shown_len);
                let _ = write!(sink, "\r{spaces}\r");
                let _ = sink.flush();
            }
        });
        Self { state, handle: Some(handle) }
    }

    fn stop(&mut self) {
        let (lock, cv) = &*self.state;
        let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
        *done = true;
        cv.notify_all();
        drop(done);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for WaitingNotice {
    fn drop(&mut self) {
        self.stop();
    }
}

use ks_code_core::attention::{AnswerReply, AttentionHub, Waiting, now_ms};
use ks_code_core::door::{
    CommandStatus, DoorAnswerTracker, DoorClient, DoorConversationSummary, DoorDeltaKind,
    DoorHandler, DoorOwnerKind, DoorServer, DoorServerMsg, DoorSnapshot, new_cmd_id,
};
use ks_code_core::files::{normalize_path, same_folder, strip_verbatim_prefix};
use ks_code_core::ledger::{Body, Key, Ledger, LedgerError, Locked, Mode, ModelRef, Project, ProjectId, Role, Standing, Thread, ThreadId, ToolStatus, TurnOutcome};
use ks_code_core::provider::{AskKind, Delta, Providers, Reply, Web, plainly, share_terminal};
use ks_code_core::turn::{Next, Turn};

use crate::handoff;
use crate::keys::{NoKey, own_models};
use crate::settings::{APP_NAME, Settings, data_folder};
use crate::strings::Language;
use crate::view;

#[derive(Debug, Clone, PartialEq, Eq)]
enum WaitingCmd {
    List,
    Answer { target: String, reply: String },
}

/// What the command was started with.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Wish {
    resume: Option<ThreadId>,
    last: bool,
    plan: bool,
    list: bool,
    model: Option<ModelRef>,
    question: String,
    waiting: Option<WaitingCmd>,
    app_path: Option<Option<PathBuf>>,
}

enum Start {
    Go(Wish),
    Help,
    Version,
    Wrong(String),
}

fn is_waiting_id(word: &str) -> bool {
    let (hex_part, seq_ok) = match word.split_once('-') {
        Some((h, seq)) => (h, !seq.is_empty() && seq.bytes().all(|b| b.is_ascii_digit())),
        None => (word, true),
    };
    seq_ok && hex_part.len() >= 16 && hex_part.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_digits(word: &str) -> bool {
    !word.is_empty() && word.bytes().all(|b| b.is_ascii_digit())
}

fn read_arguments(all: impl Iterator<Item = String>) -> Start {
    let (mut wish, mut words, mut all, mut saw_flag) = (Wish::default(), Vec::new(), all, false);
    while let Some(word) = all.next() {
        match word.as_str() {
            "-h" | "--help" => return Start::Help,
            "-V" | "--version" => return Start::Version,
            "-c" | "--continue" => {
                saw_flag = true;
                wish.last = true;
            }
            "-p" | "--plan" => {
                saw_flag = true;
                wish.plan = true;
            }
            "-l" | "--list" => {
                saw_flag = true;
                wish.list = true;
            }
            "-r" | "--resume" => match all.next().as_deref().and_then(handoff::thread_of) {
                Some(thread) => {
                    saw_flag = true;
                    wish.resume = Some(thread);
                }
                None => return Start::Wrong(word),
            },
            "-m" | "--model" => match all.next().as_deref().and_then(model) {
                Some(model) => {
                    saw_flag = true;
                    wish.model = Some(model);
                }
                None => return Start::Wrong(word),
            },
            "--" => {
                saw_flag = true;
                words.extend(all.by_ref());
            }
            other if other.starts_with('-') => return Start::Wrong(word),
            _ => words.push(word),
        }
    }
    if !saw_flag && words.first().map(String::as_str) == Some("app") && words.len() <= 2 {
        wish.app_path = Some(words.get(1).map(PathBuf::from));
        return Start::Go(wish);
    }
    if !saw_flag && words.first().map(String::as_str) == Some("waiting") {
        if words.len() == 1 {
            wish.waiting = Some(WaitingCmd::List);
            return Start::Go(wish);
        }
        let target = &words[1];
        if is_digits(target) {
            if target.parse::<usize>().ok().is_none_or(|n| n == 0) || words.len() < 3 {
                return Start::Wrong(target.clone());
            }
            wish.waiting = Some(WaitingCmd::Answer {
                target: target.clone(),
                reply: words[2..].join(" "),
            });
            return Start::Go(wish);
        }
        if is_waiting_id(target) {
            if words.len() < 3 {
                return Start::Wrong(target.clone());
            }
            wish.waiting = Some(WaitingCmd::Answer {
                target: target.clone(),
                reply: words[2..].join(" "),
            });
            return Start::Go(wish);
        }
    }
    wish.question = words.join(" ");
    Start::Go(wish)
}

/// `provider/model`.
fn model(text: &str) -> Option<ModelRef> {
    text.split_once('/').map(|(provider, model)| ModelRef::new(provider, model))
}

/// Whether the program was started as the command and not as the app: on macOS both are one file.
pub fn is_command() -> bool {
    let name = std::env::args_os().next().map(PathBuf::from);
    name.as_deref().and_then(Path::file_stem).and_then(|n| n.to_str()).is_some_and(|n| n == handoff::COMMAND)
}

/// The language of the person, for what is said before the ledger is open.
pub fn language() -> Language {
    data_folder().map_or(Language::of_system(), |f| Settings::load(&f.join("settings.toml")).language.language(Language::of_system()))
}

/// What the command was asked, or the end of it when that was all it had to do: `karya logs ...`, the help, the
/// version, a wrong word, or a server to start.
pub fn start() -> Wish {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if arguments.first().is_some_and(|a| a == crate::server::OPTION) {
        std::process::exit(crate::server::start(&arguments[1..]));
    }
    if let Some((request, words)) = crate::logs::request(&arguments) {
        std::process::exit(crate::logs::run(request, &words));
    }
    match read_arguments(arguments.into_iter()) {
        Start::Go(wish) => wish,
        Start::Help => {
            println!("{}", language().text("cli.help"));
            std::process::exit(0);
        }
        Start::Version => {
            println!("{APP_NAME} {}", crate::updates::VERSION);
            std::process::exit(0);
        }
        Start::Wrong(word) => {
            let l = language();
            eprintln!("{}\n\n{}", l.text_with("cli.wrong", "word", &plainly(&word)), l.text("cli.help"));
            std::process::exit(2);
        }
    }
}

/// The command with a key store that answers at once, as the Credential Manager does.
pub fn run(keys: impl FnOnce(&Locked) -> Result<Key, NoKey>) -> ! {
    let wish = start();
    let l = language();
    match begin().and_then(|begun| {
        let key = keys(&begun.locked).map_err(NoKey::said)?;
        begun.open(&key)
    }) {
        Ok(opened) => std::process::exit(talk(opened, wish, l)),
        Err(wrong) => failed(l, wrong),
    }
}

/// Says what is wrong and ends.
pub fn failed(l: Language, (key, reason): (&'static str, String)) -> ! {
    eprintln!("{}\n{}", l.text(&format!("{key}.title")), l.text_with(&format!("{key}.text"), "reason", &reason));
    std::process::exit(1);
}

/// The ledger, closed, and where it is: what is known before the key is.
pub struct Begun {
    pub locked: Locked,
    folder: PathBuf,
}

pub fn begin() -> Result<Begun, (&'static str, String)> {
    let folder = data_folder().map_err(|e| ("error.open", e.to_string()))?;
    let locked = Locked::open(&folder).map_err(said)?;
    Ok(Begun { locked, folder })
}

impl Begun {
    pub fn open(self, key: &Key) -> Result<Opened, (&'static str, String)> {
        let Begun { locked, folder } = self;
        let ledger = locked.unlock(key).map_err(said)?;
        let settings = Settings::load(&folder.join("settings.toml"));
        let own = own_models(&ledger, &folder, &settings.own);
        Ok(Opened { ledger, folder, settings, own })
    }
}

/// The text that says what is wrong with the ledger, and the reason.
pub fn said(e: LedgerError) -> (&'static str, String) {
    let key = match e {
        LedgerError::InUse => "error.in_use",
        LedgerError::TooNew { .. } => "error.too_new",
        LedgerError::WrongKey => "error.wrong_key",
        _ => "error.open",
    };
    (key, e.to_string())
}

pub struct Opened {
    pub ledger: Ledger,
    folder: PathBuf,
    settings: Settings,
    own: Vec<Web>,
}

pub fn talk(opened: Opened, wish: Wish, l: Language) -> i32 {
    let Opened { ledger, folder, settings, own } = opened;
    let data = folder.as_path();
    let here = std::env::current_dir()
        .and_then(std::fs::canonicalize)
        .map(|p| normalize_path(&p))
        .unwrap_or_default();
    let person = io::stdin().is_terminal();
    let palette = view::Palette::detect(settings.theme, io::stdout().is_terminal());
    let width = view::terminal_width();
    // Ctrl+C ends the engine's program together with this one when running locally.
    share_terminal();
    let mut talk = Talk {
        ledger,
        providers: Providers::of_this_build(data)
            .with_own(own)
            .with_helpers(settings.helpers(data))
            .with_connectors(settings.connectors)
            .with_kept(data, settings.memory(data)),
        l,
        data: data.into(),
        here,
        model: settings.model,
        person,
        palette,
        width,
        local_notice_shown: false,
        input: SharedStdin::new(),
        out: io::stdout().lock(),
    };
    match talk.run(wish) {
        Ok(code) => code,
        // The other end of a pipe was closed: nobody reads any more.
        Err(Trouble::Io(e)) if e.kind() == io::ErrorKind::BrokenPipe => 1,
        Err(e) => {
            let reason = match e {
                Trouble::Io(e) => e.to_string(),
                Trouble::Ledger(e) => e.to_string(),
            };
            eprintln!("{}", l.text_with("error.save", "reason", &reason));
            1
        }
    }
}

#[derive(Debug)]
enum Trouble {
    Io(io::Error),
    Ledger(ks_code_core::ledger::LedgerError),
}

impl From<io::Error> for Trouble {
    fn from(e: io::Error) -> Trouble {
        Trouble::Io(e)
    }
}

impl From<ks_code_core::ledger::LedgerError> for Trouble {
    fn from(e: ks_code_core::ledger::LedgerError) -> Trouble {
        Trouble::Ledger(e)
    }
}

type Done<T = ()> = Result<T, Trouble>;

struct Talk<I, O> {
    ledger: Ledger,
    providers: Providers,
    l: Language,
    /// The app's own folder.
    data: PathBuf,
    /// The folder the person stands in: the project.
    here: PathBuf,
    /// The model of a new thread.
    model: Option<ModelRef>,
    /// Someone is there to ask.
    person: bool,
    /// Terminal color palette (Dark / Light / Plain).
    palette: view::Palette,
    /// Terminal column width for clean wrapping and status bar padding.
    width: usize,
    /// Whether the once-per-session local-run notice was already printed.
    local_notice_shown: bool,
    input: I,
    out: O,
}

/// Single owner of stdin across line-oriented prompts and raw live-join mode.
/// Releases `io::stdin().lock()` before spawning the raw byte reader thread so the two never
/// deadlock, while keeping any unread bytes already buffered by `io::stdin()`'s shared reader.
struct SharedStdin(Option<io::StdinLock<'static>>);

impl SharedStdin {
    fn new() -> Self {
        Self(Some(io::stdin().lock()))
    }

    fn lock_mut(&mut self) -> &mut io::StdinLock<'static> {
        self.0.get_or_insert_with(|| io::stdin().lock())
    }
}

impl io::Read for SharedStdin {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.lock_mut().read(buf)
    }
}

impl BufRead for SharedStdin {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        self.lock_mut().fill_buf()
    }

    fn consume(&mut self, amt: usize) {
        if let Some(lock) = self.0.as_mut() {
            lock.consume(amt);
        }
    }
}

trait TalkInput: BufRead {
    /// True when reading from the process's real interactive stdin (and thus safe to switch
    /// terminal mode with `stty`).
    #[cfg(unix)]
    fn is_live_stdin(&self) -> bool {
        false
    }

    /// Hands off ownership of the input stream to a byte channel for `join_door_session`.
    fn spawn_byte_reader(&mut self) -> io::Result<std::sync::mpsc::Receiver<Option<u8>>>;
}

impl TalkInput for SharedStdin {
    #[cfg(unix)]
    fn is_live_stdin(&self) -> bool {
        true
    }

    fn spawn_byte_reader(&mut self) -> io::Result<std::sync::mpsc::Receiver<Option<u8>>> {
        // Release the stdin lock BEFORE spawning the thread that reads `std::io::stdin()`.
        // Dropping `StdinLock` unlocks the mutex without discarding any unread bytes already
        // buffered inside `io::stdin()`'s shared `BufReader`.
        drop(self.0.take());
        let (tx, rx) = std::sync::mpsc::channel::<Option<u8>>();
        std::thread::spawn(move || {
            use std::io::Read;
            let mut stdin = std::io::stdin();
            let mut buf = [0u8; 1024];
            loop {
                match stdin.read(&mut buf) {
                    Ok(0) | Err(_) => {
                        let _ = tx.send(None);
                        break;
                    }
                    Ok(n) => {
                        for &b in &buf[..n] {
                            if tx.send(Some(b)).is_err() {
                                return;
                            }
                        }
                    }
                }
            }
        });
        Ok(rx)
    }
}

#[cfg(test)]
impl<T: AsRef<[u8]>> TalkInput for io::Cursor<T> {
    fn spawn_byte_reader(&mut self) -> io::Result<std::sync::mpsc::Receiver<Option<u8>>> {
        use std::io::Read;
        let mut typed = Vec::new();
        self.read_to_end(&mut typed)?;
        let (tx, rx) = std::sync::mpsc::channel::<Option<u8>>();
        for key in typed.into_iter().map(Some).chain([None]) {
            let _ = tx.send(key);
        }
        Ok(rx)
    }
}

impl<I: TalkInput, O: Write> Talk<I, O> {
    /// A line of the app's own words, or of a model's, which is never trusted with the terminal.
    fn say(&mut self, text: &str) -> Done {
        Ok(writeln!(self.out, "{}", plainly(text))?)
    }

    fn line(&mut self) -> Done<Option<String>> {
        let mut line = String::new();
        Ok((self.input.read_line(&mut line)? > 0).then(|| line.trim().to_owned()))
    }

    fn project(&self) -> Done<Option<Project>> {
        Ok(self.ledger.projects()?.into_iter().find(|p| {
            p.folder
                .as_deref()
                .zip(self.here.to_str())
                .is_some_and(|(a, b)| same_folder(a, b))
        }))
    }

    /// Whether the command may write now; distinguishes another terminal `karya` command from the window.
    fn may_write(&mut self) -> Done<bool> {
        let may = self.ledger.take_over_if_idle()?;
        if !may {
            let key = if other_cli_running(&self.data) { "cli.busy_terminal" } else { "cli.busy" };
            self.say(&self.l.text(key))?;
        }
        Ok(may)
    }

    fn run(&mut self, wish: Wish) -> Done<i32> {
        if let Some(target) = wish.app_path {
            return self.open_app_folder(target);
        }
        if let Some(cmd) = wish.waiting {
            return self.waiting(cmd);
        }
        if wish.list {
            return self.list().map(|()| 0);
        }
        let last = if wish.last { self.threads()?.into_iter().next() } else { None };
        let asked_for = wish.resume.is_some() || wish.last;
        let mut thread = match wish.resume.as_ref() {
            Some(id) => self.ledger.thread(id)?,
            None => last,
        };
        if asked_for && thread.is_none() {
            self.say(&self.l.text("cli.no_thread"))?;
            return Ok(1);
        }
        if let Some(model) = &wish.model {
            if self.providers.find(model).is_none() {
                self.say(&self.l.text_with("cli.no_model", "model", &format!("{}/{}", model.provider, model.model)))?;
                self.models()?;
                return Ok(1);
            }
            self.model = Some(model.clone());
            if let Some(t) = &mut thread {
                t.model = Some(model.clone());
            }
        }
        let mut mode = wish.plan.then_some(Mode::Plan);
        let mut question = wish.question;
        if question.is_empty() && !self.person {
            self.input.read_to_string(&mut question)?;
        }
        if !question.trim().is_empty() {
            let good = self.ask(&mut thread, question.trim(), mode)?;
            return Ok(i32::from(!good));
        }
        if !self.person {
            return Ok(2);
        }
        // Spec 28 §4: if a live door owns a running/waiting conversation, join it instead of colliding.
        if asked_for
            && let Some(ref t) = thread
            && let Ok(mut client) = DoorClient::connect(&self.data, crate::updates::VERSION)
        {
            if client.welcome().list_only {
                if let Some(notice) = client.welcome().notice.clone() {
                    self.say(&notice)?;
                }
                self.print_door_list(&mut client)?;
                return Ok(0);
            }
            if let Ok((convs, _)) = client.list()
                && let Some(summary) = convs.into_iter().find(|c| c.thread_id == t.id && (c.running || c.waiting_count > 0))
            {
                return self.join_door_session(client, summary);
            }
        }
        if !asked_for
            && let Ok(mut client) = DoorClient::connect(&self.data, crate::updates::VERSION)
        {
            if client.welcome().list_only {
                if let Some(notice) = client.welcome().notice.clone() {
                    self.say(&notice)?;
                }
                self.print_door_list(&mut client)?;
                return Ok(0);
            }
            if let Ok((convs, _)) = client.list() {
                let mut matching: Vec<DoorConversationSummary> = convs
                    .into_iter()
                    .filter(|c| {
                        (c.running || c.waiting_count > 0)
                            && c.project_folder
                                .as_deref()
                                .zip(self.here.to_str())
                                .is_some_and(|(a, b)| same_folder(a, b))
                    })
                    .collect();
                matching.sort_by_key(|a| std::cmp::Reverse(a.updated_ms));
                if !matching.is_empty() {
                    self.say("")?;
                    for (i, conv) in matching.iter().enumerate() {
                        writeln!(self.out, "{}", view::format_picker_row(i + 1, conv, self.width, self.palette))?;
                    }
                    write!(self.out, "\nEnter joins [1], n starts a new one: ")?;
                    self.out.flush()?;
                    let choice = self.line()?.unwrap_or_default();
                    let trimmed = choice.trim();
                    if !trimmed.eq_ignore_ascii_case("n") {
                        let idx = if trimmed.is_empty() {
                            0
                        } else {
                            trimmed.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).unwrap_or(0)
                        };
                        if let Some(chosen) = matching.get(idx).cloned() {
                            return self.join_door_session(client, chosen);
                        }
                    }
                }
            }
        }
        if !self.local_notice_shown {
            writeln!(self.out, "{}", view::format_notice("Closing this terminal ends the answer.", self.palette))?;
            self.local_notice_shown = true;
        }
        self.say(&self.l.text("cli.hello"))?;
        if let Some(thread) = &thread {
            self.show(&thread.id.clone())?;
        }
        loop {
            let at = match (mode, &thread) {
                (Some(mode), _) => mode,
                (None, Some(t)) => self.ledger.standing(&t.id)?.mode,
                _ => Mode::Quick,
            };
            write!(self.out, "\n{} > ", self.l.text(&format!("mode.{}", at.word())))?;
            self.out.flush()?;
            let Some(line) = self.line()? else { return Ok(0) };
            let (word, rest) = line.split_once(' ').unwrap_or((&line, ""));
            match word {
                "" => {}
                "/exit" | "/quit" => return Ok(0),
                "/help" => self.say(&self.l.text("cli.commands"))?,
                "/quick" => mode = Some(Mode::Quick),
                "/plan" => mode = Some(Mode::Plan),
                "/spec" => self.spec(&mut thread, &mut mode)?,
                "/build" => mode = Some(Mode::Build),
                "/new" => (thread, mode) = (None, None),
                "/threads" => self.list()?,
                "/open" => self.open_window(thread.as_ref())?,
                "/model" => match model(rest).filter(|m| self.providers.find(m).is_some()) {
                    Some(model) => {
                        if let Some(t) = &mut thread {
                            t.model = Some(model.clone());
                        }
                        self.model = Some(model);
                    }
                    None => self.models()?,
                },
                "/private" => self.private(&mut thread)?,
                "/notes" => self.notes()?,
                "/approve" => self.approve(&mut thread, &mut mode)?,
                "/update-spec" => self.update_spec(thread.as_ref(), &mut mode)?,
                "/lock" if rest.trim() == "--update" => self.update_spec(thread.as_ref(), &mut mode)?,
                "/lock" => drop(self.lock(thread.as_ref(), &mut mode)?),
                "/review" => self.review(&mut thread)?,
                _ if word.starts_with('/') && !word[1..].contains('/') => self.say(&self.l.text("cli.commands"))?,
                _ => {
                    self.ask(&mut thread, &line, mode)?;
                }
            }
        }
    }

    fn threads(&self) -> Done<Vec<Thread>> {
        let Some(project) = self.project()? else { return Ok(Vec::new()) };
        Ok(self.ledger.threads(&project.id, false)?.into_iter().filter(|t| !t.title.is_empty()).collect())
    }

    fn list(&mut self) -> Done {
        let all = self.threads()?;
        if all.is_empty() {
            return self.say(&self.l.text("sidebar.no_threads"));
        }
        for thread in all {
            self.say(&format!("{}  {}", thread.id, thread.title.replace('\n', " ")))?;
        }
        Ok(())
    }

    fn open_app_folder(&mut self, target: Option<PathBuf>) -> Done<i32> {
        let path = target
            .map(|p| if p.is_absolute() { p } else { self.here.join(p) })
            .unwrap_or_else(|| self.here.clone());
        let path = normalize_path(&std::fs::canonicalize(&path).unwrap_or(path));
        let Ok(mut client) = DoorClient::connect(&self.data, crate::updates::VERSION) else {
            self.say("Karya Code is not open right now.")?;
            return Ok(1);
        };
        if client.welcome().list_only {
            if let Some(notice) = client.welcome().notice.clone() {
                self.say(&notice)?;
            }
            return Ok(1);
        }
        match client.open_folder(&new_cmd_id(), &path) {
            Ok(CommandStatus::Ok | CommandStatus::Duplicate) => {
                self.say(&format!("Opened {} in Karya Code.", path.display()))?;
                Ok(0)
            }
            Ok(CommandStatus::Refused { reason }) => {
                self.say(&reason)?;
                Ok(1)
            }
            Ok(other) => {
                self.say(&format!("Could not open folder: {other:?}"))?;
                Ok(1)
            }
            Err(e) => {
                self.say(&format!("Could not reach Karya Code: {e}"))?;
                Ok(1)
            }
        }
    }

    fn print_door_list(&mut self, client: &mut DoorClient) -> Done {
        let (convs, waiting) = client.list().unwrap_or_default();
        if convs.is_empty() && waiting.is_empty() {
            return self.say(&self.l.text("sidebar.no_threads"));
        }
        for (i, conv) in convs.iter().enumerate() {
            writeln!(self.out, "{}", view::format_picker_row(i + 1, conv, self.width, self.palette))?;
        }
        if !waiting.is_empty() {
            let now = now_ms();
            writeln!(self.out)?;
            for (i, row) in waiting.iter().enumerate() {
                let wait = format_wait_duration(now.saturating_sub(row.since_ms) / 1000);
                writeln!(self.out, "{}", view::format_waiting_row(i + 1, row, row.project.as_str(), &wait, self.palette))?;
            }
        }
        Ok(())
    }

    fn join_door_session(&mut self, client: DoorClient, summary: DoorConversationSummary) -> Done<i32> {
        if self.person {
            // Live terminal: switch TTY to non-canonical, no-echo, no-isig mode (restored on Drop)
            // so bare Esc stops immediately, Ctrl+C restores terminal mode cleanly, Backspace deletes
            // full grapheme clusters (Hindi/emoji), and streamed output redraws above our live input.
            #[cfg(unix)]
            struct SttyRawGuard {
                saved: Option<String>,
                active: bool,
            }
            #[cfg(unix)]
            impl SttyRawGuard {
                fn enter(live_stdin: bool) -> Self {
                    use std::io::IsTerminal;
                    if !live_stdin || !std::io::stdin().is_terminal() {
                        return Self { saved: None, active: false };
                    }
                    let saved = std::process::Command::new("stty")
                        .arg("-g")
                        .stdin(std::process::Stdio::inherit())
                        .output()
                        .ok()
                        .filter(|o| o.status.success())
                        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
                        .filter(|s| !s.is_empty());
                    let active = saved.is_some()
                        && std::process::Command::new("stty")
                            .args(["-icanon", "-echo", "-isig", "min", "1"])
                            .stdin(std::process::Stdio::inherit())
                            .status()
                            .is_ok_and(|s| s.success());
                    Self { saved, active }
                }
            }
            #[cfg(unix)]
            impl Drop for SttyRawGuard {
                fn drop(&mut self) {
                    if let Some(saved) = self.saved.take() {
                        let _ = std::process::Command::new("stty")
                            .arg(saved)
                            .stdin(std::process::Stdio::inherit())
                            .status();
                    }
                }
            }
            #[cfg(unix)]
            let raw_guard = SttyRawGuard::enter(self.input.is_live_stdin());
            #[cfg(unix)]
            let is_raw = raw_guard.active;
            #[cfg(not(unix))]
            let is_raw = false;

            let rx = self.input.spawn_byte_reader()?;
            self.join_door_session_with_bytes(client, summary, &rx, is_raw)
        } else {
            let (tx, rx) = std::sync::mpsc::channel::<Option<String>>();
            while let Some(line) = self.line()? {
                let _ = tx.send(Some(line));
            }
            drop(tx);
            self.join_door_session_with_rx(client, summary, &rx)
        }
    }

    fn join_door_session_with_bytes(
        &mut self,
        mut client: DoorClient,
        summary: DoorConversationSummary,
        byte_rx: &std::sync::mpsc::Receiver<Option<u8>>,
        is_raw: bool,
    ) -> Done<i32> {
        let thread_id = summary.thread_id.clone();
        let project = summary.project_name.clone();
        let mut model = summary.model.clone().unwrap_or_else(|| "default".into());
        let mut trust = summary.trust_label.clone();
        let mut active_waiting: Option<Waiting> = None;

        client.subscribe(&thread_id, 0)?;
        let header = format!(
            "{}{}{} · {}",
            self.palette.bold(),
            plainly(if summary.title.is_empty() { "Conversation" } else { &summary.title }),
            self.palette.reset(),
            view::format_notice("Esc stops · Ctrl+C leaves", self.palette)
        );
        writeln!(self.out, "{header}")?;
        view::print_status_line(&mut self.out, self.palette, &project, &model, &trust, "joined", self.width)?;

        let mut answer_running = false;
        if let Ok(Some(DoorServerMsg::Snapshot { snapshot })) = client.next_event(Duration::from_secs(2)) {
            for line in &snapshot.recent_lines {
                for w in view::wrap_lines(&plainly(line), self.width) {
                    writeln!(self.out, "{w}")?;
                }
            }
            if !snapshot.active_text.is_empty() {
                answer_running = true;
                for w in view::wrap_lines(&plainly(&snapshot.active_text), self.width) {
                    writeln!(self.out, "{w}")?;
                }
            }
            for w in snapshot.waiting.iter().filter(|w| w.thread == thread_id) {
                for line in view::format_ask_card(w, self.width, self.palette) {
                    writeln!(self.out, "{line}")?;
                }
                if active_waiting.is_none() {
                    active_waiting = Some(w.clone());
                }
            }
            view::print_status_line(&mut self.out, self.palette, &project, &model, &trust, "joined", self.width)?;
        }

        let mut input_line = String::new();
        let mut utf8_pending: Vec<u8> = Vec::new();
        let mut paste_skip_lf = false;
        let mut prompt_shown = false;
        let mut redraw_needed = is_raw && !answer_running;

        let prompt_str = "> ";
        if is_raw && !answer_running {
            write!(self.out, "{prompt_str}")?;
            let _ = self.out.flush();
            prompt_shown = true;
            redraw_needed = false;
        }

        loop {
            loop {
                match client.next_event(Duration::from_millis(25)) {
                    Ok(Some(msg)) => {
                        let (starts_or_streams, ends_or_waits) = match &msg {
                            DoorServerMsg::Delta { delta } => (
                                matches!(
                                    delta.kind,
                                    DoorDeltaKind::TurnStarted { .. } | DoorDeltaKind::Text { .. }
                                ),
                                matches!(
                                    delta.kind,
                                    DoorDeltaKind::TurnEnded { .. } | DoorDeltaKind::WaitingAdded { .. }
                                ),
                            ),
                            _ => (false, false),
                        };
                        if starts_or_streams {
                            if is_raw && prompt_shown {
                                write!(self.out, "\r\x1b[2K")?;
                                prompt_shown = false;
                            }
                            answer_running = true;
                        } else if ends_or_waits {
                            answer_running = false;
                        } else if is_raw && !answer_running && prompt_shown {
                            write!(self.out, "\r\x1b[2K")?;
                            prompt_shown = false;
                        }
                        self.render_door_msg(msg, &project, &mut model, &mut trust, &mut active_waiting)?;
                        let _ = self.out.flush();
                        if is_raw && !answer_running {
                            redraw_needed = true;
                        }
                    }
                    Ok(None) => break,
                    Err(_) => {
                        if is_raw {
                            let _ = writeln!(self.out);
                        }
                        writeln!(self.out, "{}", view::format_notice("Connection lost.", self.palette))?;
                        let _ = self.out.flush();
                        return Ok(1);
                    }
                }
            }
            if is_raw && !answer_running && redraw_needed {
                write!(self.out, "\r\x1b[2K{prompt_str}{input_line}")?;
                let _ = self.out.flush();
                prompt_shown = true;
                redraw_needed = false;
            }

            // Drain all queued bytes so pasted multi-line text never loses characters.
            let mut pending_commands: Vec<String> = Vec::new();
            loop {
                let b = match byte_rx.try_recv() {
                    Ok(Some(b)) => b,
                    Ok(None) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        if is_raw {
                            let _ = writeln!(self.out);
                        }
                        writeln!(self.out, "{}", view::format_notice("Left the conversation. It continues in the app.", self.palette))?;
                        return Ok(0);
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                };

                if paste_skip_lf && b == b'\n' {
                    paste_skip_lf = false;
                    continue;
                }
                paste_skip_lf = false;

                match b {
                    0x03 => {
                        // Ctrl+C: exit cleanly so SttyRawGuard::drop restores terminal mode.
                        if is_raw {
                            let _ = writeln!(self.out);
                        }
                        writeln!(self.out, "{}", view::format_notice("Left the conversation. It continues in the app.", self.palette))?;
                        return Ok(0);
                    }
                    0x04 => {
                        // Ctrl+D on empty line leaves.
                        if input_line.is_empty() && utf8_pending.is_empty() {
                            if is_raw {
                                let _ = writeln!(self.out);
                            }
                            writeln!(self.out, "{}", view::format_notice("Left the conversation. It continues in the app.", self.palette))?;
                            return Ok(0);
                        }
                    }
                    0x7f | 0x08 => {
                        // Grapheme-safe Backspace (handles Hindi Devanagari marks and emoji).
                        utf8_pending.clear();
                        let bounds = ks_code_core::text::grapheme_boundary_offsets(&input_line);
                        if bounds.len() >= 2 {
                            let prev = bounds[bounds.len() - 2];
                            input_line.truncate(prev);
                        } else {
                            input_line.clear();
                        }
                        if is_raw && !answer_running {
                            write!(self.out, "\r\x1b[2K{prompt_str}{input_line}")?;
                            let _ = self.out.flush();
                            prompt_shown = true;
                        }
                    }
                    0x1b => {
                        // Distinguish bare Esc from ANSI CSI (`ESC [ ...`) / SS3 (`ESC O ...`) sequences.
                        match byte_rx.recv_timeout(Duration::from_millis(50)) {
                            Ok(Some(next)) if next == b'[' || next == b'O' => {
                                // Consume sequence bytes until final byte in 0x40..=0x7e.
                                while let Ok(Some(seq_b)) = byte_rx.recv_timeout(Duration::from_millis(50)) {
                                    if (0x40..=0x7e).contains(&seq_b) {
                                        break;
                                    }
                                }
                            }
                            Ok(Some(other)) => {
                                // Non-CSI byte arrived right after Esc; keep typing intact.
                                if other == b'\n' || other == b'\r' {
                                    let text = std::mem::take(&mut input_line);
                                    if is_raw && !answer_running {
                                        writeln!(self.out)?;
                                        prompt_shown = false;
                                        redraw_needed = true;
                                    }
                                    pending_commands.push(text.trim_end().to_owned());
                                }
                            }
                            Ok(None) | Err(_) => {
                                if input_line.is_empty() {
                                    pending_commands.push("\x1b".into());
                                }
                            }
                        }
                    }
                    b'\r' | b'\n' => {
                        if b == b'\r' {
                            paste_skip_lf = true;
                        }
                        utf8_pending.clear();
                        let text = std::mem::take(&mut input_line);
                        if is_raw && !answer_running {
                            writeln!(self.out)?;
                            prompt_shown = false;
                            redraw_needed = true;
                        }
                        pending_commands.push(text.trim_end().to_owned());
                    }
                    b if b < 0x20 => {}
                    other => {
                        utf8_pending.push(other);
                        if let Ok(s) = std::str::from_utf8(&utf8_pending) {
                            input_line.push_str(s);
                            if is_raw && !answer_running {
                                write!(self.out, "{s}")?;
                                let _ = self.out.flush();
                            }
                            utf8_pending.clear();
                        } else if utf8_pending.len() >= 4 {
                            utf8_pending.clear();
                        }
                    }
                }
            }

            for line in pending_commands {
                if let Some(code) = self.handle_door_input_line(
                    &mut client,
                    &thread_id,
                    &project,
                    &model,
                    &mut trust,
                    &mut active_waiting,
                    &line,
                )? {
                    return Ok(code);
                }
            }
        }
    }

    pub(crate) fn join_door_session_with_rx(
        &mut self,
        mut client: DoorClient,
        summary: DoorConversationSummary,
        input_rx: &std::sync::mpsc::Receiver<Option<String>>,
    ) -> Done<i32> {
        let thread_id = summary.thread_id.clone();
        let project = summary.project_name.clone();
        let mut model = summary.model.clone().unwrap_or_else(|| "default".into());
        let mut trust = summary.trust_label.clone();
        let mut active_waiting: Option<Waiting> = None;

        client.subscribe(&thread_id, 0)?;
        let header = format!(
            "{}{}{} · {}",
            self.palette.bold(),
            plainly(if summary.title.is_empty() { "Conversation" } else { &summary.title }),
            self.palette.reset(),
            view::format_notice("Esc stops · Ctrl+C leaves", self.palette)
        );
        writeln!(self.out, "{header}")?;
        view::print_status_line(&mut self.out, self.palette, &project, &model, &trust, "joined", self.width)?;

        if let Ok(Some(DoorServerMsg::Snapshot { snapshot })) = client.next_event(Duration::from_secs(2)) {
            for line in &snapshot.recent_lines {
                for w in view::wrap_lines(&plainly(line), self.width) {
                    writeln!(self.out, "{w}")?;
                }
            }
            if !snapshot.active_text.is_empty() {
                for w in view::wrap_lines(&plainly(&snapshot.active_text), self.width) {
                    writeln!(self.out, "{w}")?;
                }
            }
            for w in snapshot.waiting.iter().filter(|w| w.thread == thread_id) {
                for line in view::format_ask_card(w, self.width, self.palette) {
                    writeln!(self.out, "{line}")?;
                }
                if active_waiting.is_none() {
                    active_waiting = Some(w.clone());
                }
            }
            view::print_status_line(&mut self.out, self.palette, &project, &model, &trust, "joined", self.width)?;
        }

        loop {
            loop {
                match client.next_event(Duration::from_millis(25)) {
                    Ok(Some(msg)) => {
                        self.render_door_msg(msg, &project, &mut model, &mut trust, &mut active_waiting)?;
                        let _ = self.out.flush();
                    }
                    Ok(None) => break,
                    Err(_) => {
                        writeln!(self.out, "{}", view::format_notice("Connection lost.", self.palette))?;
                        return Ok(1);
                    }
                }
            }
            let line = match input_rx.try_recv() {
                Ok(Some(l)) => l,
                Ok(None) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    writeln!(self.out, "{}", view::format_notice("Left the conversation. It continues in the app.", self.palette))?;
                    return Ok(0);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => continue,
            };
            if let Some(code) = self.handle_door_input_line(
                &mut client,
                &thread_id,
                &project,
                &model,
                &mut trust,
                &mut active_waiting,
                &line,
            )? {
                return Ok(code);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_door_input_line(
        &mut self,
        client: &mut DoorClient,
        thread_id: &ThreadId,
        project: &str,
        model: &str,
        trust: &mut String,
        active_waiting: &mut Option<Waiting>,
        line: &str,
    ) -> Done<Option<i32>> {
        if line == "\x1b" || line == "/stop" {
            match client.stop(&new_cmd_id(), thread_id) {
                Ok(CommandStatus::Ok | CommandStatus::Duplicate) => {
                    writeln!(self.out, "{}", view::format_notice("Stop requested.", self.palette))?;
                }
                Ok(CommandStatus::Refused { reason }) => {
                    writeln!(self.out, "{}", view::format_notice(&reason, self.palette))?;
                }
                Err(e) => {
                    writeln!(self.out, "{}", view::format_notice(&format!("Connection lost: {e}"), self.palette))?;
                    return Ok(Some(1));
                }
                _ => {}
            }
            return Ok(None);
        }
        if line == "/leave" || line == "/detach" || line == "/exit" || line == "/quit" {
            writeln!(self.out, "{}", view::format_notice("Left the conversation. It continues in the app.", self.palette))?;
            return Ok(Some(0));
        }
        if line == "/bypass off" {
            if let Ok(CommandStatus::Ok) = client.bypass_off(&new_cmd_id(), thread_id) {
                *trust = "Ask".into();
                view::print_status_line(&mut self.out, self.palette, project, model, trust, "joined", self.width)?;
            }
            return Ok(None);
        }
        if line.is_empty() {
            return Ok(None);
        }
        if let Some(ref w) = active_waiting.clone()
            && let Some(reply) = ks_code_core::attention::parse_waiting_reply(line, Some(w))
        {
            let ask_id = w.ask_id.as_deref().unwrap_or(w.id.as_str());
            match client.answer(&new_cmd_id(), thread_id, ask_id, reply) {
                Ok(CommandStatus::Ok | CommandStatus::Duplicate) => {
                    writeln!(self.out, "{}", view::format_notice("Answered.", self.palette))?;
                    *active_waiting = None;
                }
                Ok(CommandStatus::AlreadyAnswered { message, .. }) => {
                    writeln!(self.out, "{}", view::format_notice(&message, self.palette))?;
                    *active_waiting = None;
                }
                Ok(CommandStatus::Refused { reason }) => {
                    writeln!(self.out, "{}", view::format_notice(&reason, self.palette))?;
                }
                Ok(CommandStatus::NotFound) => {
                    writeln!(self.out, "{}", view::format_notice("Question is no longer waiting.", self.palette))?;
                    *active_waiting = None;
                }
                Err(e) => {
                    writeln!(self.out, "{}", view::format_notice(&format!("Connection lost: {e}"), self.palette))?;
                    return Ok(Some(1));
                }
            }
            return Ok(None);
        }
        match client.send_text(&new_cmd_id(), thread_id, line) {
            Ok(CommandStatus::Ok | CommandStatus::Duplicate) => {}
            Ok(CommandStatus::Refused { reason }) => {
                writeln!(self.out, "{}", view::format_notice(&reason, self.palette))?;
            }
            Ok(other) => {
                writeln!(self.out, "{}", view::format_notice(&format!("{other:?}"), self.palette))?;
            }
            Err(e) => {
                writeln!(self.out, "{}", view::format_notice(&format!("Connection lost: {e}"), self.palette))?;
                return Ok(Some(1));
            }
        }
        Ok(None)
    }

    fn render_door_msg(
        &mut self,
        msg: DoorServerMsg,
        project: &str,
        model: &mut String,
        trust: &mut String,
        active_waiting: &mut Option<Waiting>,
    ) -> Done {
        match msg {
            DoorServerMsg::Delta { delta } => match delta.kind {
                DoorDeltaKind::Text { text } => {
                    write!(self.out, "{}", plainly(&text))?;
                    self.out.flush()?;
                }
                DoorDeltaKind::ToolStarted { name, input, .. } => {
                    writeln!(self.out, "\n{}", view::format_tool_line(&name, &input, self.width, self.palette))?;
                }
                DoorDeltaKind::ToolEnded { good: false, .. } => {
                    writeln!(self.out, "  {}", self.l.text(&format!("tool.{}", ToolStatus::Failed.word())))?;
                }
                DoorDeltaKind::WaitingAdded { waiting } => {
                    writeln!(self.out)?;
                    for line in view::format_ask_card(&waiting, self.width, self.palette) {
                        writeln!(self.out, "{line}")?;
                    }
                    *active_waiting = Some(*waiting);
                }
                DoorDeltaKind::WaitingAnswered { id, by, .. } => {
                    if active_waiting.as_ref().is_some_and(|w| w.id == id || w.ask_id.as_deref() == Some(id.as_str())) {
                        *active_waiting = None;
                    }
                    writeln!(self.out, "{}", view::format_notice(&format!("Answered on {}.", by.place()), self.palette))?;
                }
                DoorDeltaKind::TurnStarted { model: m, trust_label, .. } => {
                    if let Some(m) = m {
                        *model = m;
                    }
                    *trust = trust_label;
                    view::print_status_line(&mut self.out, self.palette, project, model, trust, "joined", self.width)?;
                }
                DoorDeltaKind::TrustChanged { trust_label, .. } => {
                    *trust = trust_label;
                    view::print_status_line(&mut self.out, self.palette, project, model, trust, "joined", self.width)?;
                }
                DoorDeltaKind::TurnEnded { .. } => {
                    writeln!(self.out)?;
                    view::print_status_line(&mut self.out, self.palette, project, model, trust, "joined", self.width)?;
                }
                _ => {}
            },
            DoorServerMsg::Lagged { message, .. } => {
                writeln!(self.out, "{}", view::format_notice(&message, self.palette))?;
            }
            DoorServerMsg::Snapshot { snapshot } => {
                for line in &snapshot.recent_lines {
                    for w in view::wrap_lines(&plainly(line), self.width) {
                        writeln!(self.out, "{w}")?;
                    }
                }
                if !snapshot.active_text.is_empty() {
                    for w in view::wrap_lines(&plainly(&snapshot.active_text), self.width) {
                        writeln!(self.out, "{w}")?;
                    }
                }
                view::print_status_line(&mut self.out, self.palette, project, model, trust, "joined", self.width)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn waiting(&mut self, cmd: WaitingCmd) -> Done<i32> {
        let names: std::collections::HashMap<_, _> = self
            .ledger
            .projects()?
            .into_iter()
            .map(|p| (p.id, p.name))
            .collect();
        match cmd {
            WaitingCmd::List => {
                let pending = match DoorClient::connect(&self.data, crate::updates::VERSION) {
                    Ok(mut client) => match client.list() {
                        Ok((_, rows)) => rows,
                        Err(_) => {
                            let hub = AttentionHub::open_readonly(self.data.clone(), self.ledger.attention_seal());
                            hub.pending()
                        }
                    },
                    Err(_) => {
                        let hub = AttentionHub::open_readonly(self.data.clone(), self.ledger.attention_seal());
                        if hub.is_corrupt() {
                            self.say("The waiting queue could not be opened.")?;
                            return Ok(1);
                        }
                        hub.pending()
                    }
                };
                if pending.is_empty() {
                    self.say("Nothing is waiting for you.")?;
                    return Ok(0);
                }
                let now = now_ms();
                for (i, row) in pending.iter().enumerate() {
                    let project = names.get(&row.project).map_or(row.project.as_str(), String::as_str);
                    let wait = format_wait_duration(now.saturating_sub(row.since_ms) / 1000);
                    writeln!(self.out, "{}", view::format_waiting_row(i + 1, row, project, &wait, self.palette))?;
                }
                Ok(0)
            }
            WaitingCmd::Answer { target, reply } => {
                let Ok(mut client) = DoorClient::connect(&self.data, crate::updates::VERSION) else {
                    self.say("No running app or terminal owns that question. Open Karya Code to answer.")?;
                    return Ok(1);
                };
                if client.welcome().list_only {
                    if let Some(notice) = client.welcome().notice.clone() {
                        self.say(&notice)?;
                    }
                    return Ok(1);
                }
                let (_, pending) = client.list()?;
                let row = if is_digits(&target) {
                    target.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).and_then(|i| pending.get(i))
                } else {
                    pending.iter().find(|r| r.id == target || r.ask_id.as_deref() == Some(target.as_str()))
                };
                let Some(row) = row else {
                    self.say("No running app or terminal owns that question. Open Karya Code to answer.")?;
                    return Ok(1);
                };
                let Some(parsed_reply) = ks_code_core::attention::parse_waiting_reply(&reply, Some(row)) else {
                    self.say("Unrecognized reply. Use allow, files, deny, approve, not_now, take, settle, or a choice number/text.")?;
                    return Ok(2);
                };
                let ask_id = row.ask_id.as_deref().unwrap_or(row.id.as_str());
                match client.answer(&new_cmd_id(), &row.thread, ask_id, parsed_reply)? {
                    CommandStatus::Ok => {
                        self.say("Answered.")?;
                        Ok(0)
                    }
                    CommandStatus::Duplicate => {
                        self.say("Already sent.")?;
                        Ok(0)
                    }
                    CommandStatus::AlreadyAnswered { message, .. } => {
                        self.say(&message)?;
                        Ok(1)
                    }
                    CommandStatus::NotFound => {
                        self.say("No running app or terminal owns that question. Open Karya Code to answer.")?;
                        Ok(1)
                    }
                    CommandStatus::Refused { reason } => {
                        self.say(&reason)?;
                        Ok(1)
                    }
                }
            }
        }
    }

    fn models(&mut self) -> Done {
        let all: Vec<String> = self.providers.models().map(|(m, d)| format!("{}/{}  {}", m.provider, m.model, d.name)).collect();
        all.iter().try_for_each(|line| self.say(line))
    }

    /// The last question and answer, to know where one is.
    fn show(&mut self, thread: &ThreadId) -> Done {
        let entries = self.ledger.entries(thread)?;
        let from = entries.iter().rposition(|e| matches!(e.body, Body::Message { role: Role::User, .. })).unwrap_or(0);
        for entry in &entries[from..] {
            if let Body::Message { role, text, .. } = &entry.body {
                self.say(&if *role == Role::User { format!("> {text}\n") } else { text.clone() })?;
            }
        }
        Ok(())
    }

    /// Opens the thread in the window, which shows what is written here as it goes.
    fn open_window(&mut self, thread: Option<&Thread>) -> Done {
        handoff::ask_to_show(&self.data, thread.map(|t| &t.id))?;
        if let Err(e) = start_app() {
            self.say(&self.l.text_with("cli.no_window", "reason", &e.to_string()))?;
        }
        Ok(())
    }

    fn approve(&mut self, thread: &mut Option<Thread>, mode: &mut Option<Mode>) -> Done {
        let now = self.standing(thread.as_ref())?;
        if now.draft.is_some() {
            if self.lock(thread.as_ref(), mode)? {
                self.ask(thread, &self.l.text("spec.build_question"), None)?;
            }
            return Ok(());
        }
        let (Some(t), Some(_)) = (&thread, now.plan) else { return self.say(&self.l.text("cli.no_plan")) };
        if self.may_write()? {
            self.ledger.approve_plan(&t.id)?;
            *mode = None;
            self.ask(thread, &self.l.text("plan.build_question"), None)?;
        }
        Ok(())
    }

    fn standing(&self, thread: Option<&Thread>) -> Done<Standing> {
        Ok(thread.map_or(Ok(Standing::default()), |t| self.ledger.standing(&t.id))?)
    }

    /// Turns a plan that waits into a spec, else the next question is for one.
    fn spec(&mut self, thread: &mut Option<Thread>, mode: &mut Option<Mode>) -> Done {
        *mode = Some(Mode::Spec);
        if self.standing(thread.as_ref())?.plan.is_some() && self.ask(thread, &self.l.text("spec.question"), *mode)? {
            *mode = None;
        }
        Ok(())
    }

    /// Whether the spec that waits is locked now.
    fn lock(&mut self, thread: Option<&Thread>, mode: &mut Option<Mode>) -> Done<bool> {
        let (Some(t), Some(_)) = (thread, self.standing(thread)?.draft) else {
            self.say(&self.l.text("cli.no_spec"))?;
            return Ok(false);
        };
        if !self.may_write()? {
            return Ok(false);
        }
        match self.ledger.lock_spec(&t.id) {
            Ok(Some(file)) => self.say(&self.l.text_with("spec.locked", "file", &file))?,
            Ok(None) => self.say(&self.l.text("plan.approved"))?,
            // The talk goes on: the spec still waits.
            Err(e @ LedgerError::File(_)) => {
                self.say(&self.l.text_with("error.save", "reason", &e.to_string()))?;
                return Ok(false);
            }
            Err(e) => return Err(e.into()),
        }
        *mode = None;
        Ok(true)
    }

    /// Shows what the spec that waits changes in the locked one's file, and writes it after a yes.
    fn update_spec(&mut self, thread: Option<&Thread>, mode: &mut Option<Mode>) -> Done {
        let Some(t) = thread else { return self.say(&self.l.text("cli.no_spec_file")) };
        let change = match self.ledger.spec_change(&t.id) {
            Ok(Some(change)) => change,
            Ok(None) | Err(LedgerError::File(_)) => return self.say(&self.l.text("cli.no_spec_file")),
            Err(e) => return Err(e.into()),
        };
        self.say(&format!("\n{}\n\n{}", self.l.text_with("spec.changes", "file", &change.file), change.shown()))?;
        self.say(&self.l.text_with("cli.spec_update", "file", &change.file))?;
        if self.yes_or_no(false)? == Reply::Deny || !self.may_write()? {
            return Ok(());
        }
        match self.ledger.update_spec(&t.id, &change) {
            Ok(()) => {
                *mode = None;
                self.say(&self.l.text_with("spec.updated", "file", &change.file))
            }
            // The talk goes on: the spec still waits.
            Err(e @ LedgerError::File(_)) => self.say(&self.l.text_with("error.save", "reason", &e.to_string())),
            Err(e) => Err(e.into()),
        }
    }

    fn private(&mut self, thread: &mut Option<Thread>) -> Done {
        let Some(t) = thread else { return self.say(&self.l.text("cli.no_thread")) };
        if self.may_write()? {
            self.ledger.set_private(&t.id, !t.private)?;
            t.private = !t.private;
            self.say(&self.l.text(if t.private { "cli.private" } else { "cli.not_private" }))?;
        }
        Ok(())
    }

    fn notes(&mut self) -> Done {
        let notes = match self.project()? {
            Some(project) => self.ledger.notes(&project.id)?,
            None => Vec::new(),
        };
        if notes.is_empty() {
            return self.say(&self.l.text("cli.no_notes"));
        }
        notes.iter().try_for_each(|n| self.say(&format!("- {}", n.text)))
    }

    fn review(&mut self, thread: &mut Option<Thread>) -> Done {
        let reviewer = match &thread {
            Some(t) => self.providers.reviewer(&self.ledger.entries(&t.id)?),
            None => None,
        };
        match (thread, reviewer) {
            (Some(t), Some(model)) => self.turn(&t.id.clone(), &self.l.text("review.question"), &model, Mode::Review).map(drop),
            _ => self.say(&self.l.text("cli.no_review")),
        }
    }

    /// Asks in the thread, or in a new one of this folder.
    fn ask(&mut self, thread: &mut Option<Thread>, question: &str, mode: Option<Mode>) -> Done<bool> {
        let model = thread.as_ref().and_then(|t| t.model.clone()).or(self.model.clone()).filter(|m| self.providers.find(m).is_some());
        let Some(model) = model.or_else(|| self.providers.models().next().map(|(m, _)| m)) else {
            self.say(&self.l.text("provider.none.title"))?;
            return Ok(false);
        };
        if !self.may_write()? {
            return Ok(false);
        }
        let id = match thread {
            Some(t) => t.id.clone(),
            None => {
                let project = match self.project()? {
                    Some(project) => project.id,
                    None => {
                        let name = self.here.file_name().unwrap_or(self.here.as_os_str()).to_string_lossy().into_owned();
                        let folder = self.here.to_str().map(strip_verbatim_prefix);
                        self.ledger.add_project(&name, folder.as_deref())?
                    }
                };
                self.ledger.start_thread(&project, Some(model.clone()))?
            }
        };
        let mode = match mode {
            Some(mode) => mode,
            None => self.ledger.standing(&id)?.mode,
        };
        let good = self.turn(&id, question, &model, mode)?;
        *thread = self.ledger.thread(&id)?;
        Ok(good)
    }

    /// One turn, from the question to its end. True when the answer is whole.
    fn turn(&mut self, thread: &ThreadId, question: &str, model: &ModelRef, mode: Mode) -> Done<bool> {
        if !self.may_write()? {
            return Ok(false);
        }
        let untold = Turn::untold(&self.ledger, &self.providers, thread, model)?.map(|(project, p)| (project, p.known_as(), p.name.clone()));
        if let Some((project, id, name)) = untold {
            self.say(&format!("\n{}", self.l.text_with("leaves.text", "provider", &name)))?;
            if !self.person {
                self.say(&self.l.text("cli.leaves_nobody"))?;
                return Ok(false);
            }
            if self.yes_or_no(false)? == Reply::Deny {
                return Ok(false);
            }
            self.ledger.agree(&project, &id)?;
        }
        let _cli_lock = acquire_cli_lock(&self.data);
        let project_name = self.project()?.map(|p| p.name).unwrap_or_else(|| "project".into());
        let project_id = self.project()?.map(|p| p.id).unwrap_or_else(|| ProjectId("local".into()));
        let model_label = format!("{}/{}", model.provider, model.model);
        let hub = Arc::new(AttentionHub::in_memory());
        let door_state = Arc::new(LocalDoorState {
            hub: Arc::clone(&hub),
            tracker: DoorAnswerTracker::new(),
            thread_id: thread.clone(),
            project_id,
            project_name,
            project_folder: self.here.to_str().map(strip_verbatim_prefix),
            model: model_label.clone(),
            active_text: Mutex::new(String::new()),
            recent_lines: Mutex::new(Vec::new()),
            running: Mutex::new(true),
            stop_requested: Mutex::new(false),
        });
        // Host a viewer door when running locally so the desktop app can join this turn live.
        let door = DoorServer::start(&self.data, DoorOwnerKind::Terminal, crate::updates::VERSION, Arc::clone(&door_state) as Arc<dyn DoorHandler>).ok();
        if let Some(ref d) = door {
            d.broadcast_delta(
                DoorDeltaKind::TurnStarted { thread_id: thread.clone(), model: Some(model_label.clone()), trust_label: "Ask".into() },
                Some(thread.clone()),
            );
        }
        let Some((mut turn, mut next)) = Turn::start(&mut self.ledger, &self.providers, thread, question, model, mode)? else { return Ok(false) };
        while let Next::Ask(adapter, request) = next {
            let mut waiting = Some(WaitingNotice::start(self.l, model_label.clone(), WAIT_PROGRESS_STEP, io::stderr().is_terminal(), io::stderr()));
            let mut answer = match adapter.ask(&request) {
                Ok(answer) => answer,
                Err(e) => {
                    drop(waiting.take());
                    turn.fail(&mut self.ledger, &e)?;
                    break;
                }
            };
            turn.listen(answer.replier());
            let mut denied = false;
            next = loop {
                if *door_state.stop_requested.lock().unwrap_or_else(|e| e.into_inner()) {
                    if let Some(stopper) = answer.stopper() {
                        stopper.stop();
                    }
                    drop(waiting.take());
                    break Next::Ended;
                }
                match answer.next() {
                    Ok(Some(piece)) => {
                        if matches!(piece, Delta::Text(_) | Delta::ToolStarted { .. } | Delta::Asks(_)) {
                            drop(waiting.take());
                        }
                        if let Some(ref d) = door {
                            match &piece {
                                Delta::Text(t) => {
                                    door_state.active_text.lock().unwrap_or_else(|e| e.into_inner()).push_str(t);
                                    d.broadcast_delta(DoorDeltaKind::Text { text: t.clone() }, Some(thread.clone()));
                                }
                                Delta::ToolStarted { id, name, input } => {
                                    d.broadcast_delta(
                                        DoorDeltaKind::ToolStarted { id: id.clone(), name: name.clone(), input: input.clone() },
                                        Some(thread.clone()),
                                    );
                                }
                                Delta::ToolEnded { id, good, .. } => {
                                    d.broadcast_delta(DoorDeltaKind::ToolEnded { id: id.clone(), good: *good }, Some(thread.clone()));
                                }
                                _ => {}
                            }
                        }
                        // Who said no knows it.
                        if !(std::mem::take(&mut denied) && matches!(piece, Delta::ToolEnded { .. })) {
                            self.show_piece(&piece)?;
                        }
                        turn.add(&mut self.ledger, piece)?;
                        while let Some(ask) = turn.asked().cloned() {
                            drop(waiting.take());
                            // The helper would refuse it: it believes only the window.
                            let reply = if turn.is_for_window(&ask) {
                                self.say(&format!("\n{}\n\n    {}", self.l.text("cli.window"), ask.what))?;
                                Reply::Deny
                            } else {
                                self.decide(ask.kind, &ask.what, &ask.detail, ask.files)?
                            };
                            denied = reply == Reply::Deny;
                            turn.decide(&ask.id, reply);
                        }
                    }
                    Ok(None) => {
                        drop(waiting.take());
                        break turn.finish(&mut self.ledger)?;
                    }
                    Err(e) => {
                        drop(waiting.take());
                        turn.fail(&mut self.ledger, &e)?;
                        break Next::Ended;
                    }
                }
            };
        }
        *door_state.running.lock().unwrap_or_else(|e| e.into_inner()) = false;
        if let Some(ref d) = door {
            d.broadcast_delta(DoorDeltaKind::TurnEnded { thread_id: thread.clone(), outcome: "ended".into() }, Some(thread.clone()));
        }
        drop(door);
        self.say("")?;
        let last = self.ledger.entries(thread)?.pop().map(|e| e.body);
        if let Some(Body::TurnEnded { outcome: TurnOutcome::Failed, detail }) = &last {
            self.say(&self.l.failure_text(detail))?;
            return Ok(false);
        }
        if self.person {
            let now = self.ledger.standing(thread)?;
            if now.plan.is_some() {
                self.say(&self.l.text("cli.plan_ready"))?;
            } else if now.draft.is_some() {
                let said = match self.ledger.spec_place(thread) {
                    Ok(Some(file)) => self.l.text_with("spec.ready_file", "file", &file),
                    _ => self.l.text("spec.ready"),
                };
                let next = match self.ledger.spec_change(thread) {
                    Ok(Some(change)) => self.l.text_with("cli.spec_ready_again", "file", &change.file),
                    _ => self.l.text("cli.spec_ready"),
                };
                self.say(&format!("{said}\n{next}"))?;
            }
        }
        Ok(true)
    }

    fn show_piece(&mut self, piece: &Delta) -> Done {
        match piece {
            Delta::Text(text) => {
                write!(self.out, "{}", plainly(text))?;
                self.out.flush()?;
            }
            Delta::ToolStarted { name, input, .. } => {
                let short: String = input.chars().take(160).collect();
                self.say(&format!("\n* {name} {}", short.replace('\n', " ")))?;
            }
            Delta::ToolEnded { good: false, .. } => self.say(&format!("  {}", self.l.text(&format!("tool.{}", ToolStatus::Failed.word()))))?,
            _ => {}
        }
        Ok(())
    }

    /// Only a clear yes is one. With nobody there the answer is no.
    fn decide(&mut self, kind: AskKind, what: &str, detail: &str, files: bool) -> Done<Reply> {
        self.say(&format!("\n{}\n\n    {}", self.l.question_text(kind), what.replace('\n', "\n    ")))?;
        if !detail.is_empty() {
            self.say(&format!("\n    {}", detail.trim_end().replace('\n', "\n    ")))?;
        }
        if !self.person {
            self.say(&self.l.text("cli.nobody"))?;
            return Ok(Reply::Deny);
        }
        self.yes_or_no(files)
    }

    fn yes_or_no(&mut self, files: bool) -> Done<Reply> {
        loop {
            write!(self.out, "\n{} ", self.l.text(if files { "cli.ask_files" } else { "cli.ask" }))?;
            self.out.flush()?;
            match self.line()?.as_deref() {
                Some("y" | "Y" | "yes") => return Ok(Reply::Allow),
                Some("a" | "A") if files => return Ok(Reply::AllowFiles),
                Some("n" | "N" | "no") | None => return Ok(Reply::Deny),
                Some(_) => {}
            }
        }
    }
}

struct LocalDoorState {
    hub: Arc<AttentionHub>,
    tracker: DoorAnswerTracker,
    thread_id: ThreadId,
    project_id: ProjectId,
    project_name: String,
    project_folder: Option<String>,
    model: String,
    active_text: Mutex<String>,
    recent_lines: Mutex<Vec<String>>,
    running: Mutex<bool>,
    stop_requested: Mutex<bool>,
}

impl DoorHandler for LocalDoorState {
    fn snapshot(&self, _thread_id: Option<&ThreadId>) -> DoorSnapshot {
        DoorSnapshot {
            owner: DoorOwnerKind::Terminal,
            seq: 0,
            conversations: vec![DoorConversationSummary {
                thread_id: self.thread_id.clone(),
                project_id: self.project_id.clone(),
                project_name: self.project_name.clone(),
                project_folder: self.project_folder.clone(),
                title: String::new(),
                model: Some(self.model.clone()),
                trust_label: "Ask".into(),
                running: *self.running.lock().unwrap_or_else(|e| e.into_inner()),
                waiting_count: self.hub.total_count(),
                updated_ms: now_ms(),
            }],
            waiting: self.hub.pending(),
            active_thread: Some(self.thread_id.clone()),
            active_text: self.active_text.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            active_running: *self.running.lock().unwrap_or_else(|e| e.into_inner()),
            recent_lines: self.recent_lines.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        }
    }

    fn send(&self, _thread_id: &ThreadId, _text: &str) -> CommandStatus {
        CommandStatus::Refused { reason: "Wait for the current answer to finish before sending.".into() }
    }

    fn answer(&self, thread_id: &ThreadId, ask_id: &str, reply: AnswerReply, from: ks_code_core::attention::AnswerFrom) -> CommandStatus {
        self.tracker.answer_through_hub(&self.hub, thread_id, ask_id, reply, from)
    }

    fn stop(&self, thread_id: &ThreadId) -> CommandStatus {
        if thread_id == &self.thread_id {
            *self.stop_requested.lock().unwrap_or_else(|e| e.into_inner()) = true;
            CommandStatus::Ok
        } else {
            CommandStatus::NotFound
        }
    }

    fn bypass_off(&self, _thread_id: &ThreadId) -> CommandStatus {
        CommandStatus::Ok
    }
}

fn format_wait_duration(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else if secs < 86_400 {
        let h = secs / 3600;
        let m = (secs % 3600) / 60;
        if m == 0 { format!("{h}h") } else { format!("{h}h {m}m") }
    } else {
        let d = secs / 86_400;
        let h = (secs % 86_400) / 3600;
        if h == 0 { format!("{d}d") } else { format!("{d}d {h}h") }
    }
}

/// Starts the app, or brings it to the front, where it looks for what it was asked to show.
fn start_app() -> io::Result<()> {
    let program = std::env::current_exe()?.canonicalize()?;
    if cfg!(target_os = "macos") {
        // .../Karya Code.app/Contents/MacOS/<this program>
        let app = program.ancestors().find(|p| p.extension().is_some_and(|e| e == "app")).ok_or_else(|| io::Error::other("no app around this command"))?;
        let done = std::process::Command::new("/usr/bin/open").arg("-a").arg(app).status()?;
        return if done.success() { Ok(()) } else { Err(io::Error::other(done.to_string())) };
    }
    let app = program.with_file_name(format!("ks-code{}", std::env::consts::EXE_SUFFIX));
    std::process::Command::new(app).spawn().map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ks_code_core::provider::Fake;
    use std::io::Cursor;
    use std::sync::Arc;

    fn talk(ledger: Ledger, person: bool, typed: &str, wish: Wish) -> (i32, String, Ledger) {
        talk_with(Fake::instant(), ledger, person, typed, wish)
    }

    fn talk_with(fake: Fake, ledger: Ledger, person: bool, typed: &str, wish: Wish) -> (i32, String, Ledger) {
        talk_in("/work/demo".as_ref(), fake, ledger, person, typed, wish)
    }

    fn talk_in(here: &Path, fake: Fake, ledger: Ledger, person: bool, typed: &str, wish: Wish) -> (i32, String, Ledger) {
        static NEXT_DATA: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
        let data = std::env::temp_dir().join(format!(
            "ks-code-cli-data-{}-{}",
            std::process::id(),
            NEXT_DATA.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let mut talk = Talk {
            ledger, providers: Providers::new(vec![Arc::new(fake)]), l: Language::English, data: data.clone(), here: here.into(),
            model: None, person, palette: view::Palette::Plain, width: 80, local_notice_shown: false, input: Cursor::new(typed.to_owned()), out: Vec::new(),
        };
        let ran = talk.run(wish);
        let _ = std::fs::remove_dir_all(&data);
        let Ok(code) = ran else { panic!() };
        (code, String::from_utf8(talk.out).unwrap(), talk.ledger)
    }

    #[test]
    fn nothing_leaves_the_computer_before_the_person_agreed() {
        let sent = |l: &Ledger| l.projects().unwrap().iter().flat_map(|p| l.threads(&p.id, false).unwrap()).map(|t| l.entries(&t.id).unwrap().len()).sum::<usize>();
        let (code, said, l) = talk_with(Fake::elsewhere(), Ledger::in_memory().unwrap(), false, "", wish("hello"));
        assert!(code == 1 && said.contains("maker's servers") && said.contains("Not sent") && sent(&l) == 0, "{said}");
        let (code, _, l) = talk_with(Fake::elsewhere(), l, true, "n\n", wish("hello"));
        assert!(code == 1 && sent(&l) == 0);
        let (code, _, l) = talk_with(Fake::elsewhere(), l, true, "y\n", wish("hello"));
        assert!(code == 0 && sent(&l) == 2);
        let (code, said, _) = talk_with(Fake::elsewhere(), l, false, "", wish("again"));
        assert!(code == 0 && !said.contains("maker's servers"), "{said}");
    }

    #[test]
    fn a_thread_is_made_private_and_notes_are_listed() {
        let (_, _, l) = talk(Ledger::in_memory().unwrap(), true, "", wish("/lookup"));
        let (_, said, l) = talk(l, true, "/private\n/notes\n", wish("-c"));
        assert!(said.contains("is private now") && said.contains("- The test port is 4711."), "{said}");
        let project = l.projects().unwrap().remove(0);
        assert!(l.threads(&project.id, false).unwrap()[0].private);
    }

    fn wish(words: &str) -> Wish {
        let Start::Go(wish) = read_arguments(words.split_whitespace().map(str::to_owned)) else { panic!("{words}") };
        wish
    }

    #[test]
    fn arguments_are_read_and_wrong_ones_are_refused() {
        let id = "0123456789abcdef0123456789abcdef";
        assert_eq!(wish("-p fix the build"), Wish { plan: true, question: "fix the build".into(), ..Default::default() });
        assert_eq!(wish(&format!("--resume {}{id}", handoff::LINK)).resume, Some(ThreadId(id.into())));
        assert_eq!(wish("-m claude/opus -- -x").question, "-x");
        for bad in ["--resume", "--resume x", "--model opus", "--yes"] {
            assert!(matches!(read_arguments(bad.split(' ').map(str::to_owned)), Start::Wrong(_)), "{bad}");
        }
    }

    #[test]
    fn one_question_is_answered_and_the_thread_goes_on_later() {
        let (code, said, l) = talk(Ledger::in_memory().unwrap(), false, "", wish("hello there"));
        assert!(code == 0 && said.contains("You asked:\nhello there"), "{said}");
        let project = l.projects().unwrap().remove(0);
        assert_eq!((project.name.as_str(), project.folder.as_deref()), ("demo", Some("/work/demo")));
        let (code, said, l) = talk(l, false, "from a pipe\n", wish("--continue"));
        assert!(code == 0 && said.contains("I was given 3 messages"), "{said}");
        let (_, said, l) = talk(l, false, "", wish("--list"));
        assert!(said.ends_with("  hello there\n") && said.lines().count() == 1, "{said}");
        let (code, said, _) = talk(l, false, "", wish("/fail"));
        assert!(code == 1 && said.contains("The provider could not be reached."), "{said}");
    }

    #[test]
    fn a_command_needs_a_clear_yes_of_a_person() {
        for (person, typed, ran) in [(true, "ok\ny\n", true), (true, "n\n", false), (true, "", false), (false, "y\n", false)] {
            let (code, said, _) = talk(Ledger::in_memory().unwrap(), person, typed, wish("/ask"));
            assert!(code == 0 && said.contains("The model wants to run this command:\n\n    cargo test"), "{said}");
            assert_eq!(said.contains("The test command ran."), ran, "{typed}: {said}");
            assert!(!said.contains("Failed"), "{said}");
        }
    }

    /// The browser helper takes a yes from the window alone, so nobody is asked for one here. Any other server asks.
    #[test]
    fn the_browser_helper_is_refused_here_also_after_a_yes() {
        let data = std::env::temp_dir().join(format!("ks-code-cli-window-{}", std::process::id()));
        std::fs::create_dir_all(&data).unwrap();
        // A whole path on this system, with a space, as each system writes it. The name goes by no case and no `.exe`.
        let at = |name: &str| data.join("no where").join(name).to_string_lossy().into_owned();
        for (command, refused) in [
            (at("karya-browser"), true), (at("KARYA-BROWSER.EXE"), true), (at("Karya-Browser.exe").replace('\\', "/"), true), (at("other"), false), (at("karya-browser-other.exe"), false),
        ] {
            std::fs::write(data.join("mcp.toml"), format!("[[server]]\nname = \"x\"\ncommand = '{command}'\nargs = [\"--mcp\"]\nenabled = true\n")).unwrap();
            assert_eq!(ks_code_core::mcp::enabled(&data).len(), 1, "{command}");
            let mut talk = Talk {
                ledger: Ledger::in_memory().unwrap(), providers: Providers::new(vec![Arc::new(Fake::instant())]).with_kept(&data, Default::default()), l: Language::English, data: data.clone(), here: "/work/demo".into(),
                model: None, person: true, palette: view::Palette::Plain, width: 80, local_notice_shown: false, input: Cursor::new("y\n".to_owned()), out: Vec::new(),
            };
            let Ok(code) = talk.run(wish("/server")) else { panic!() };
            let said = String::from_utf8(talk.out).unwrap();
            assert_eq!((code, said.contains("only from the window of Karya Code"), talk.input.position() == 0), (0, refused, refused), "{command}: {said}");
        }
        std::fs::remove_dir_all(&data).unwrap();
    }

    #[test]
    fn plan_approve_build_and_review_in_one_talk() {
        let (code, said, l) = talk(Ledger::in_memory().unwrap(), true, "/approve\n/review\n/plan\nmake it\n/approve\n/review\n/nonsense\n/exit\n", Wish::default());
        assert!(code == 0 && said.contains("There is no plan to approve.") && said.contains("Nothing to review yet"), "{said}");
        assert!(said.contains("Build the approved plan.") && said.contains("Review the work of this conversation critically."), "{said}");
        assert!(said.contains("\nBuild > "), "{said}");
        let project = l.projects().unwrap().remove(0).id;
        let threads = l.threads(&project, false).unwrap();
        assert_eq!(threads.len(), 1);
        let who: Vec<String> = l.entries(&threads[0].id).unwrap().into_iter().filter_map(|e| if let Body::Message { model: Some(m), .. } = e.body { Some(m.model) } else { None }).collect();
        assert_eq!(who, ["wide", "wide", "narrow"]);
    }

    #[test]
    fn a_spec_is_made_locked_and_built_in_one_talk() {
        let here = std::env::temp_dir().join(format!("ks-code-cli-spec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&here);
        std::fs::create_dir_all(&here).unwrap();
        let typed = "/lock\n/build\n/plan\nmake it\n/spec\n/lock\n/spec\nmore of it\n/approve\n/exit\n";
        let (code, said, l) = talk_in(&here, Fake::instant(), Ledger::in_memory().unwrap(), true, typed, Wish::default());
        assert!(code == 0 && said.contains("There is no spec to lock.") && said.contains("\nBuild > \nPlan > "), "{said}");
        assert!(said.contains("Turn this plan into a spec.") && said.contains("Locking it writes specs/make-it.md"), "{said}");
        assert!(said.contains("You locked this spec: specs/make-it.md") && said.contains("You locked this spec: specs/make-it-2.md"), "{said}");
        assert!(said.contains("Build the locked spec."), "{said}");
        let project = l.projects().unwrap().remove(0).id;
        let thread = l.threads(&project, false).unwrap().remove(0);
        assert!(l.standing(&thread.id).unwrap().spec.unwrap().ends_with("more of it"));
        // A file in the way is said, and the talk goes on.
        std::fs::remove_dir_all(here.join("specs")).unwrap();
        std::fs::write(here.join("specs"), "").unwrap();
        let (code, said, _) = talk_in(&here, Fake::instant(), l, true, "/spec\nagain\n/lock\n/exit\n", wish("-c"));
        assert!(code == 0 && said.contains("could not be saved") | said.contains("is a link or no folder"), "{said}");
        let _ = std::fs::remove_dir_all(here);
    }

    #[test]
    fn a_locked_spec_is_updated_in_its_file_after_a_look_at_the_changes() {
        let here = std::env::temp_dir().join(format!("ks-code-cli-update-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&here);
        std::fs::create_dir_all(&here).unwrap();
        let typed = "/update-spec\n/spec\n# Dark mode\n/update-spec\n/lock\n/spec\n# Dark mode, for all\n/update-spec\nn\n/lock --update\ny\n/exit\n";
        let (code, said, l) = talk_in(&here, Fake::instant(), Ledger::in_memory().unwrap(), true, typed, Wish::default());
        assert!(code == 0 && said.matches("no locked spec file that it could update").count() == 2, "{said}");
        assert!(said.contains("/update-spec shows what changes in specs/dark-mode.md") && said.matches("This is what changes in specs/dark-mode.md:").count() == 2, "{said}");
        assert!(said.contains("\n- # Dark mode\n") && said.contains("\n+ # Dark mode, for all\n") && said.matches("You updated this spec: specs/dark-mode.md").count() == 1, "{said}");
        assert!(std::fs::read_to_string(here.join("specs/dark-mode.md")).unwrap().contains("# Dark mode, for all"));
        assert_eq!(std::fs::read_dir(here.join("specs")).unwrap().count(), 1);
        let project = l.projects().unwrap().remove(0).id;
        let thread = l.threads(&project, false).unwrap().remove(0);
        assert_eq!(l.standing(&thread.id).unwrap().mode, Mode::Build);
        let _ = std::fs::remove_dir_all(here);
    }

    // issue: CD-174
    #[test]
    fn parallel_cli_talks_never_collide_on_door() {
        let typed = "/update-spec\n/spec\n# Dark mode\n/update-spec\n/lock\n/spec\n# Dark mode, for all\n/update-spec\nn\n/lock --update\ny\n/exit\n";
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..6)
                .map(|i| {
                    scope.spawn(move || {
                        let here = std::env::temp_dir().join(format!("ks-code-cli-parallel-{}-{i}", std::process::id()));
                        let _ = std::fs::remove_dir_all(&here);
                        std::fs::create_dir_all(&here).unwrap();
                        let (code, said, _) = talk_in(&here, Fake::instant(), Ledger::in_memory().unwrap(), true, typed, Wish::default());
                        let saved = std::fs::read_to_string(here.join("specs/dark-mode.md")).unwrap();
                        let _ = std::fs::remove_dir_all(&here);
                        assert_eq!(code, 0, "{said}");
                        assert!(saved.contains("# Dark mode, for all"), "{saved}");
                    })
                })
                .collect();
            for handle in handles {
                handle.join().unwrap();
            }
        });
    }

    #[test]
    fn what_a_model_writes_cannot_steer_the_terminal() {
        let (_, said, _) = talk(Ledger::in_memory().unwrap(), false, "", wish("a\u{1b}]0;x\u{7}b"));
        assert!(!said.contains('\u{1b}') && said.contains("\\u{1b}"), "{said:?}");
    }

    #[test]
    fn waiting_notice_formats_and_stops_on_clear() {
        use std::sync::{Arc, Mutex};
        #[derive(Clone, Default)]
        struct Buf(Arc<Mutex<Vec<u8>>>);
        impl Write for Buf {
            fn write(&mut self, data: &[u8]) -> io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(data);
                Ok(data.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        assert_eq!(format_waiting(Language::English, "claude/sonnet", 12), "waiting for claude/sonnet, 12 s");
        assert!(format_waiting(Language::Hindi, "claude/sonnet", 12).contains("claude/sonnet"));

        let buf = Buf::default();
        let mut notice = WaitingNotice::start(Language::English, "fake/wide".into(), Duration::from_millis(60), true, buf.clone());
        std::thread::sleep(Duration::from_millis(160));
        notice.stop();
        let output = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
        assert!(output.contains("waiting for fake/wide,"), "expected progress text, got {output:?}");
        assert!(output.ends_with('\r'), "expected TTY clear carriage return, got {output:?}");
        let len_after_stop = buf.0.lock().unwrap().len();
        std::thread::sleep(Duration::from_millis(120));
        assert_eq!(buf.0.lock().unwrap().len(), len_after_stop, "notice must emit nothing after stop");

        // Non-TTY stderr must print NOTHING at all.
        let quiet = Buf::default();
        let mut non_tty = WaitingNotice::start(Language::English, "fake/wide".into(), Duration::from_millis(20), false, quiet.clone());
        std::thread::sleep(Duration::from_millis(80));
        non_tty.stop();
        assert!(quiet.0.lock().unwrap().is_empty(), "non-TTY notice must emit nothing");

        // Stop must wake via Condvar and return in <25 ms even with a long interval.
        let mut long = WaitingNotice::start(Language::English, "fake/wide".into(), Duration::from_secs(10), true, Buf::default());
        let before_stop = Instant::now();
        long.stop();
        assert!(before_stop.elapsed() < Duration::from_millis(25), "stop took {:?}", before_stop.elapsed());
    }

    #[test]
    fn busy_distinguishes_another_karya_command_from_window() {
        let dir = std::env::temp_dir().join(format!("ks-code-cli-busy-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let key = Key::generate().unwrap();
        let mut owner = Ledger::open(&dir, &key).unwrap();
        let proj = owner.add_project("demo", Some("/work/demo")).unwrap();
        let thread = owner.start_thread(&proj, None).unwrap();
        let _turn = owner.begin_turn(&thread, "running", &ModelRef::new("fake", "wide"), Mode::Quick).unwrap();

        // 1. Open turn with NO karya-cli.lock held -> reports the GUI window message.
        let other = Ledger::open(&dir, &key).unwrap();
        let mut t_win = Talk {
            ledger: other,
            providers: Providers::new(vec![Arc::new(Fake::instant())]),
            l: Language::English,
            data: dir.clone(),
            here: "/work/demo".into(),
            model: None,
            person: false,
            palette: view::Palette::Plain,
            width: 80,
            local_notice_shown: false,
            input: Cursor::new(String::new()),
            out: Vec::new(),
        };
        assert!(!t_win.may_write().unwrap());
        let win_msg = String::from_utf8(t_win.out).unwrap();
        assert!(win_msg.contains("in its window"), "expected window busy message, got {win_msg:?}");

        // 2. Same open turn WITH karya-cli.lock held by another karya command -> distinguishes terminal command!
        let _held = acquire_cli_lock(&dir).expect("acquire cli lock");
        let other2 = Ledger::open(&dir, &key).unwrap();
        let mut t_cli = Talk {
            ledger: other2,
            providers: Providers::new(vec![Arc::new(Fake::instant())]),
            l: Language::English,
            data: dir.clone(),
            here: "/work/demo".into(),
            model: None,
            person: false,
            palette: view::Palette::Plain,
            width: 80,
            local_notice_shown: false,
            input: Cursor::new(String::new()),
            out: Vec::new(),
        };
        assert!(!t_cli.may_write().unwrap());
        let cli_msg = String::from_utf8(t_cli.out).unwrap();
        assert!(cli_msg.contains("Another karya command"), "expected terminal busy message, got {cli_msg:?}");
        assert!(!cli_msg.contains("window"), "must not blame the GUI window when another karya holds lock: {cli_msg:?}");

        drop(_held);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn waiting_lists_pending_answers_and_refuses_double_answer() {
        use ks_code_core::attention::{parse_ask_person};
        use ks_code_core::provider::Ask;

        let dir = std::env::temp_dir().join(format!(
            "ks-code-cli-waiting-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let key = Key::generate().unwrap();
        let mut ledger = Ledger::open(&dir, &key).unwrap();
        let project = ledger.add_project("KS App", Some("/work/ks")).unwrap();
        let thread = ledger.start_thread(&project, None).unwrap();

        let run_waiting = |args: &str, l: Ledger| -> (i32, String, Ledger) {
            let mut t = Talk {
                ledger: l,
                providers: Providers::new(vec![Arc::new(Fake::instant())]),
                l: Language::English,
                data: dir.clone(),
                here: "/work/ks".into(),
                model: None,
                person: false,
                palette: view::Palette::Plain,
                width: 80,
                local_notice_shown: false,
                input: Cursor::new(String::new()),
                out: Vec::new(),
            };
            let code = t.run(wish(args)).unwrap();
            (code, String::from_utf8(t.out).unwrap(), t.ledger)
        };

        // Empty queue.
        let (code, said, ledger) = run_waiting("waiting", ledger);
        assert!(code == 0 && said.contains("Nothing is waiting"), "{said}");

        // Normal sentence starting with "waiting" stays a question, not a subcommand.
        let q = wish("waiting for the build to pass");
        assert!(q.waiting.is_none() && q.question == "waiting for the build to pass");
        assert!(matches!(read_arguments(["waiting", "0", "allow"].into_iter().map(str::to_owned)), Start::Wrong(_)));
        assert!(matches!(read_arguments(["waiting", "1"].into_iter().map(str::to_owned)), Start::Wrong(_)));

        // Populate Permission (will be marked stopped on reopen) + Question.
        let hub = AttentionHub::open(dir.clone(), ledger.attention_seal());
        let ask = Ask {
            id: "ask-1".into(),
            call: "c1".into(),
            kind: AskKind::Command,
            what: "cargo test".into(),
            also: Vec::new(),
            detail: String::new(),
            files: true,
            server: None,
        };
        let perm = hub.push_ask(project.clone(), thread.clone(), None, &ask, now_ms().saturating_sub(120_000)).unwrap();
        let q_call = parse_ask_person(&serde_json::json!({
            "kind": "choice",
            "sentence": "Which build flavor?",
            "choices": ["dev", "prod"]
        }))
        .unwrap();
        let question = hub.push_ask_person(project.clone(), thread.clone(), None, &q_call, now_ms().saturating_sub(10_000)).unwrap();
        drop(hub);

        // Listing reads attention.sealed strictly read-only without marking live Permission stopped
        // and without modifying the file bytes on disk (D103 / 08:06).
        let sealed_path = dir.join("attention.sealed");
        let before_bytes = std::fs::read(&sealed_path).unwrap();
        let (code, said, ledger) = run_waiting("waiting", ledger);
        assert_eq!(code, 0);
        assert!(said.contains("1. Permission | KS App | Run command: cargo test (2m)"), "{said}");
        assert!(!said.contains("[agent stopped waiting]"), "read-only CLI must never mark live Permission as stopped: {said}");
        assert!(said.contains("2. Question | KS App | Which build flavor? (10s)"), "{said}");
        assert_eq!(std::fs::read(&sealed_path).unwrap(), before_bytes, "read-only CLI must never modify attention.sealed");

        // When no door is running, answering prints the clean owner-absent message and leaves disk untouched.
        let (code, said, ledger) = run_waiting("waiting 1 allow", ledger);
        assert!(code == 1 && said.contains("No running app or terminal owns that question. Open Karya Code to answer."), "{said}");
        assert_eq!(std::fs::read(&sealed_path).unwrap(), before_bytes);

        let (code, said, _ledger) = run_waiting(&format!("waiting {} deny", perm.id), ledger);
        assert!(code == 1 && said.contains("No running app or terminal owns that question. Open Karya Code to answer."), "{said}");
        assert_eq!(std::fs::read(&sealed_path).unwrap(), before_bytes);

        let _ = question;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn waiting_answers_through_live_door_and_app_opens_folder() {
        use ks_code_core::attention::{AnswerFrom, parse_ask_person};
        use ks_code_core::provider::Ask;

        struct MockApp {
            hub: Arc<AttentionHub>,
            tracker: DoorAnswerTracker,
            opened: Mutex<Vec<PathBuf>>,
        }
        impl DoorHandler for MockApp {
            fn snapshot(&self, _thread_id: Option<&ThreadId>) -> DoorSnapshot {
                DoorSnapshot {
                    owner: DoorOwnerKind::App,
                    seq: 0,
                    conversations: vec![DoorConversationSummary {
                        thread_id: ThreadId("t1".into()),
                        project_id: ProjectId("p1".into()),
                        project_name: "KS App".into(),
                        project_folder: Some("/work/ks".into()),
                        title: "Live task".into(),
                        model: Some("fake/wide".into()),
                        trust_label: "Ask".into(),
                        running: true,
                        waiting_count: self.hub.total_count(),
                        updated_ms: now_ms(),
                    }],
                    waiting: self.hub.pending(),
                    active_thread: Some(ThreadId("t1".into())),
                    active_text: "Running now".into(),
                    active_running: true,
                    recent_lines: vec!["Previous line".into()],
                }
            }
            fn send(&self, _thread_id: &ThreadId, _text: &str) -> CommandStatus {
                CommandStatus::Ok
            }
            fn answer(&self, thread_id: &ThreadId, ask_id: &str, reply: AnswerReply, from: AnswerFrom) -> CommandStatus {
                self.tracker.answer_through_hub(&self.hub, thread_id, ask_id, reply, from)
            }
            fn stop(&self, _thread_id: &ThreadId) -> CommandStatus {
                CommandStatus::Ok
            }
            fn bypass_off(&self, _thread_id: &ThreadId) -> CommandStatus {
                CommandStatus::Ok
            }
            fn open_folder(&self, path: &Path) -> CommandStatus {
                self.opened.lock().unwrap().push(path.to_path_buf());
                CommandStatus::Ok
            }
        }

        let dir = PathBuf::from("/tmp").join(format!("kc-cli-door-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        ks_code_core::link::make_private(&dir).unwrap();
        let hub = Arc::new(AttentionHub::in_memory());
        let ask = Ask {
            id: "ask-42".into(),
            call: "c1".into(),
            kind: AskKind::Command,
            what: "cargo test".into(),
            also: Vec::new(),
            detail: String::new(),
            files: false,
            server: None,
        };
        let _w = hub.push_ask(ProjectId("p1".into()), ThreadId("t1".into()), None, &ask, now_ms()).unwrap();
        let _q = parse_ask_person(&serde_json::json!({ "kind": "yes_no", "sentence": "Ship it?" })).unwrap();
        let app = Arc::new(MockApp { hub: Arc::clone(&hub), tracker: DoorAnswerTracker::new(), opened: Mutex::new(Vec::new()) });
        let mut server = DoorServer::start(&dir, DoorOwnerKind::App, crate::updates::VERSION, Arc::clone(&app) as Arc<dyn DoorHandler>).unwrap();

        let run_cmd = |args: &str, typed: &str| -> (i32, String) {
            let mut t = Talk {
                ledger: Ledger::in_memory().unwrap(),
                providers: Providers::new(vec![Arc::new(Fake::instant())]),
                l: Language::English,
                data: dir.clone(),
                here: "/work/ks".into(),
                model: None,
                person: true,
                palette: view::Palette::Plain,
                width: 80,
                local_notice_shown: false,
                input: Cursor::new(typed.to_owned()),
                out: Vec::new(),
            };
            let code = t.run(wish(args)).unwrap();
            (code, String::from_utf8(t.out).unwrap())
        };

        // 1. `karya app` sends OpenFolder over the door.
        let (code, said) = run_cmd("app", "");
        assert!(code == 0 && said.contains("Opened"), "{said}");
        assert_eq!(app.opened.lock().unwrap().len(), 1);

        // 2. `karya waiting` lists from live door and answers through it.
        let (code, said) = run_cmd("waiting", "");
        assert!(code == 0 && said.contains("Run command: cargo test"), "{said}");
        let (code, said) = run_cmd("waiting 1 allow", "");
        assert!(code == 0 && said.contains("Answered."), "{said}");
        assert_eq!(hub.total_count(), 0);

        // 3. `karya` with running conversation in project folder shows picker, Enter joins, /leave detaches without Stop.
        let (code, said) = run_cmd("", "\n/leave\n");
        assert!(code == 0 && said.contains("Live task") && said.contains("joined") && said.contains("Left the conversation"), "{said}");

        server.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn raw_door_stream_keeps_all_text_chunks_and_buffers_input_until_turn_end() {
        use ks_code_core::attention::AnswerFrom;

        let summary = DoorConversationSummary {
            thread_id: ThreadId("t-stream".into()),
            project_id: ProjectId("p1".into()),
            project_name: "KS".into(),
            project_folder: Some("/work/ks".into()),
            title: "Stream".into(),
            model: Some("fake/wide".into()),
            trust_label: "Ask".into(),
            running: false,
            waiting_count: 0,
            updated_ms: now_ms(),
        };
        struct EmptyApp {
            summary: DoorConversationSummary,
        }
        impl DoorHandler for EmptyApp {
            fn snapshot(&self, _thread_id: Option<&ThreadId>) -> DoorSnapshot {
                DoorSnapshot {
                    owner: DoorOwnerKind::App,
                    seq: 0,
                    conversations: vec![self.summary.clone()],
                    waiting: Vec::new(),
                    active_thread: Some(self.summary.thread_id.clone()),
                    active_text: String::new(),
                    active_running: false,
                    recent_lines: Vec::new(),
                }
            }
            fn send(&self, _thread_id: &ThreadId, _text: &str) -> CommandStatus { CommandStatus::Ok }
            fn answer(&self, _thread_id: &ThreadId, _ask_id: &str, _reply: AnswerReply, _from: AnswerFrom) -> CommandStatus { CommandStatus::NotFound }
            fn stop(&self, _thread_id: &ThreadId) -> CommandStatus { CommandStatus::Ok }
            fn bypass_off(&self, _thread_id: &ThreadId) -> CommandStatus { CommandStatus::Ok }
            fn open_folder(&self, _path: &Path) -> CommandStatus { CommandStatus::Ok }
        }

        let dir = PathBuf::from("/tmp").join(format!("kc-cli-door-pty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        ks_code_core::link::make_private(&dir).unwrap();
        let app = Arc::new(EmptyApp { summary: summary.clone() });
        let mut server = DoorServer::start(&dir, DoorOwnerKind::App, crate::updates::VERSION, Arc::clone(&app) as Arc<dyn DoorHandler>).unwrap();
        let client = DoorClient::connect(&dir, crate::updates::VERSION).unwrap();

        let (byte_tx, byte_rx) = std::sync::mpsc::channel::<Option<u8>>();
        let server_tid = ThreadId("t-stream".into());
        let mut t = Talk {
            ledger: Ledger::in_memory().unwrap(),
            providers: Providers::new(vec![Arc::new(Fake::instant())]),
            l: Language::English,
            data: dir.clone(),
            here: "/work/ks".into(),
            model: None,
            person: true,
            palette: view::Palette::Plain,
            width: 80,
            local_notice_shown: false,
            input: Cursor::new(String::new()),
            out: Vec::new(),
        };
        let code = std::thread::scope(|s| {
            let server_ref = &server;
            let tx_clone = byte_tx.clone();
            let tid_clone = server_tid.clone();
            let feeder = s.spawn(move || {
                std::thread::sleep(Duration::from_millis(80));
                server_ref.broadcast_delta(
                    DoorDeltaKind::TurnStarted { thread_id: tid_clone.clone(), model: Some("fake/wide".into()), trust_label: "Ask".into() },
                    Some(tid_clone.clone()),
                );
                for chunk in ["The answer ", "is ", "forty-two.\n", "Second line."] {
                    std::thread::sleep(Duration::from_millis(60));
                    server_ref.broadcast_delta(
                        DoorDeltaKind::Text { text: chunk.into() },
                        Some(tid_clone.clone()),
                    );
                }
                for &b in b"hi" {
                    let _ = tx_clone.send(Some(b));
                }
                std::thread::sleep(Duration::from_millis(60));
                server_ref.broadcast_delta(
                    DoorDeltaKind::TurnEnded { thread_id: tid_clone.clone(), outcome: "done".into() },
                    Some(tid_clone),
                );
                std::thread::sleep(Duration::from_millis(80));
                let _ = tx_clone.send(Some(0x03));
            });
            let res = t.join_door_session_with_bytes(client, summary, &byte_rx, true).unwrap();
            feeder.join().unwrap();
            res
        });
        assert_eq!(code, 0);

        let raw = String::from_utf8(t.out).unwrap();
        // Emulate `\r\x1b[2K` line-clear on a terminal screen.
        let mut screen = String::new();
        let mut rest = raw.as_str();
        while let Some(pos) = rest.find("\r\x1b[2K") {
            screen.push_str(&rest[..pos]);
            let line_start = screen.rfind('\n').map_or(0, |i| i + 1);
            screen.truncate(line_start);
            rest = &rest[pos + "\r\x1b[2K".len()..];
        }
        screen.push_str(rest);

        assert!(
            screen.contains("The answer is forty-two.\nSecond line."),
            "streamed text must stay intact in rendered terminal!\nSCREEN:\n{screen}\nRAW:\n{raw:?}"
        );
        assert!(
            screen.contains("> hi"),
            "typed bytes must be buffered and shown after TurnEnded!\nSCREEN:\n{screen}"
        );
        let start_idx = raw.find("The answer ").unwrap();
        let end_idx = raw.find("Second line.").unwrap();
        assert!(
            !raw[start_idx..end_idx].contains("\r\x1b[2K"),
            "no line-clear escape may appear between streamed Text chunks!\nRAW:\n{raw:?}"
        );

        server.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_lookup_matches_verbatim_and_plain_windows_paths() {
        let mut ledger = Ledger::in_memory().unwrap();
        ledger.add_project("proj", Some(r"C:\work\proj")).unwrap();
        ledger.add_project("share", Some(r"\\srv\share\proj")).unwrap();

        let make_talk = |here: &str| Talk {
            ledger: Ledger::in_memory().unwrap(),
            providers: Providers::new(vec![]),
            l: Language::English,
            data: "/nowhere".into(),
            here: PathBuf::from(here),
            model: None,
            person: false,
            palette: view::Palette::Plain,
            width: 80,
            local_notice_shown: false,
            input: io::Cursor::new(Vec::<u8>::new()),
            out: Vec::<u8>::new(),
        };

        let mut t1 = make_talk(r"\\?\C:\work\proj");
        t1.ledger = ledger;
        assert_eq!(t1.project().unwrap().map(|p| p.name), Some("proj".into()));

        t1.here = PathBuf::from(r"\\?\UNC\srv\share\proj");
        assert_eq!(t1.project().unwrap().map(|p| p.name), Some("share".into()));

        t1.here = PathBuf::from(r"C:\work\proj");
        assert_eq!(t1.project().unwrap().map(|p| p.name), Some("proj".into()));

        t1.here = PathBuf::from(r"\\srv\share\proj");
        assert_eq!(t1.project().unwrap().map(|p| p.name), Some("share".into()));

        let mut t2 = make_talk(r"C:\work\proj");
        t2.ledger.add_project("old-verbatim", Some(r"\\?\C:\work\proj")).unwrap();
        assert_eq!(t2.project().unwrap().map(|p| p.name), Some("old-verbatim".into()));
    }
}
