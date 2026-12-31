//! The optional programs (`specs/extensions.md`): installing, turning on and off, and uninstalling them, without a
//! window. Nothing here happens by itself: the page in Settings asks, and the person presses. What an extension
//! needs is in `<data>/extensions/<its name>`; whether a model gets it stands in the person's `mcp.toml`.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ks_code_browser::{HOST_NAME, host_manifest};
use ks_code_cli::{space, voice};
use ks_code_core::mcp::{self, Server, Wrong};
use ks_code_voice_wire::model::{DETECTOR, Model};
use ks_utility::app_update::install::running_bundle;
use ks_utility::app_update::signature;
use ks_utility::atomic::{temp_path, write_atomic};

use crate::unpack::{MOST_BYTES, unpack};
use crate::updates::{self, Found, Net, Progress};

const DEV: bool = cfg!(feature = "dev");
/// What a release offers, for example `&[Kind::Browser]`. A DEV build has all of them. This is the one place to change:
/// `scripts/pack-archives.mjs` reads these two lines, and its test names the texts that have to follow. Who adds
/// `Kind::Voice` also gives production the feature `engine` in release.yml.
pub const ON_THE_MAC: &[Kind] = &[Kind::Browser, Kind::Voice, Kind::Computer, Kind::Connected, Kind::CodeSweep];
/// Chrome on Windows finds a program by a key in the person's registry, one for all its folders. Approved by the
/// owner for 1.3.1 (D75), along with Windows dictation (with `engine` in release.yml).
pub const ON_WINDOWS: &[Kind] = &[Kind::Browser, Kind::Voice, Kind::Computer, Kind::Connected, Kind::CodeSweep];
/// The archive and what is in it, at most: there must be room for both.
const ROOM: u64 = 2 * MOST_BYTES;
/// What stays free after a speech model has come.
const LEFT: u64 = 500 << 20;
const EXE: &str = std::env::consts::EXE_SUFFIX;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Computer,
    Browser,
    Voice,
    /// Connected Computers (`specs/connected-computers.md`): no entry for a model, as dictation.
    Connected,
    /// Karya CodeSweep (`specs/karya-codesweep.md`): checks and formats code after an answer; on at once after install.
    CodeSweep,
}

impl Kind {
    pub const ALL: [Kind; 5] = [Kind::Browser, Kind::Computer, Kind::Voice, Kind::Connected, Kind::CodeSweep];

    /// Also the name of its server in `mcp.toml`.
    pub fn word(self) -> &'static str {
        match self {
            Kind::Computer => "computer",
            Kind::Browser => "browser",
            Kind::Voice => "voice",
            Kind::Connected => "connected",
            Kind::CodeSweep => "codesweep",
        }
    }

    /// Whether a model gets it through `mcp.toml`. Dictation, Connected Computers and Karya CodeSweep are for the person.
    fn has_entry(self) -> bool {
        matches!(self, Kind::Computer | Kind::Browser)
    }

    /// What is fetched for it, about, in MB. Without the speech model. Nothing is asked before the person presses.
    pub fn about_mb(self) -> u32 {
        match self {
            // With the speech engine.
            Kind::Voice if cfg!(windows) => 3,
            Kind::Voice => 8,
            // With TLS: 1.9 MB on the Mac, 2.4 MB on Windows.
            Kind::Connected if cfg!(windows) => 3,
            Kind::Connected => 2,
            Kind::CodeSweep => 2,
            _ => 1,
        }
    }

    /// Whether this app's release has it.
    pub fn is_offered(self) -> bool {
        DEV || if cfg!(windows) { ON_WINDOWS } else { ON_THE_MAC }.contains(&self)
    }

    fn folder(self) -> String {
        format!("karya-{}", self.word())
    }

    /// The app bundle that it is on the Mac, as the system gives its permissions to apps.
    pub fn bundle(self) -> Option<&'static str> {
        match self {
            Kind::Computer => Some(if DEV { "Karya Computer (DEV)" } else { "Karya Computer" }),
            Kind::Voice => Some(if DEV { "Karya Voice DEV" } else { "Karya Voice" }),
            Kind::Browser | Kind::Connected | Kind::CodeSweep => None,
        }
    }

    /// The program in the extension's folder.
    fn program(self, folder: &Path) -> PathBuf {
        let name = format!("{}{EXE}", self.folder());
        match self.bundle() {
            Some(app) if cfg!(target_os = "macos") => folder.join(format!("{app}.app")).join("Contents").join("MacOS").join(name),
            _ => folder.join(name),
        }
    }
}

/// Why something was not done. But for `Files` in the middle of uninstalling, nothing was changed then.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    /// The release of this app has no archive of it, or there is no release.
    NotThere,
    Fetch(updates::Trouble),
    /// The archive is not what it should be.
    Archive(String),
    /// So many MB have to be free on the disk for it, and are not.
    NoRoom(u64),
    /// It was put in place, did not answer as it should, and was taken away.
    DoesNotRun,
    /// `mcp.toml` has a mistake.
    File(Wrong),
    /// A server of the person's own has the name.
    Taken,
    /// The file says something else by now than what the person saw, or it is not clear what belongs to the server.
    Changed,
    /// Something that should be a folder of ours leads elsewhere.
    Link(String),
    Files(String),
    /// No app was chosen yet.
    NoApp,
    /// What was chosen is no app, or one that is never operated.
    NotAnApp,
    Never,
}

impl From<io::Error> for Trouble {
    fn from(e: io::Error) -> Trouble {
        Trouble::Files(e.to_string())
    }
}

/// Where Chrome looks for the programs that its extensions may start.
#[derive(Debug, Clone)]
pub enum Chrome {
    /// Chrome's folder of the person, where it is there.
    Folder(PathBuf),
    /// On Windows a key of the person's registry, where Chrome's folder is there. `reg` is the program that writes it:
    /// the system's, none where this build may not, and the tests have their own.
    Registry { chrome: PathBuf, key: String, reg: Option<PathBuf> },
}

impl Chrome {
    /// A DEV build never touches the person's Chrome on the Mac: it has a folder for one that is started with it. On
    /// Windows Chrome has one key for every folder, so there only the name of the program is another.
    fn of_this_build(data: &Path) -> Chrome {
        let base = |var: &str| std::env::var_os(var).map(PathBuf::from).unwrap_or_default();
        if cfg!(windows) {
            let reg = ON_WINDOWS.contains(&Kind::Browser).then(|| base("SystemRoot").join("System32").join("reg.exe"));
            Chrome::Registry { chrome: base("LOCALAPPDATA").join("Google").join("Chrome"), key: format!(r"HKCU\Software\Google\Chrome\NativeMessagingHosts\{HOST_NAME}"), reg }
        } else if DEV {
            Chrome::Folder(data.join("chrome-for-tests"))
        } else {
            Chrome::Folder(base("HOME").join("Library/Application Support/Google/Chrome"))
        }
    }

    /// Whether this build may tell Chrome about the program.
    pub fn may_be_told(&self) -> bool {
        !matches!(self, Chrome::Registry { reg: None, .. })
    }

    pub fn is_there(&self) -> bool {
        let (Chrome::Folder(folder) | Chrome::Registry { chrome: folder, .. }) = self;
        folder.is_absolute() && folder.is_dir()
    }
}

/// Where everything is, and how a new program is looked at. The tests have their own.
#[derive(Clone)]
pub struct Place {
    pub data: PathBuf,
    pub chrome: Chrome,
    pub look: fn(Kind, &Path) -> Result<(), Trouble>,
    /// How many bytes are free where a folder is, when the system says it.
    pub free: fn(&Path) -> Option<u64>,
}

/// Where archives come from: the release that this very app is of.
#[derive(Clone)]
pub struct Origin {
    pub net: Arc<dyn Net>,
    pub version: &'static str,
    pub public_keys: Vec<String>,
    /// Only in a DEV build: a folder with archives of DEV builds and their checksums.
    pub folder: Option<PathBuf>,
}

/// What macOS says of karya-computer, and of each app that the person chose. None: a system that does not tell apps apart.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct Permission {
    pub permission: bool,
    pub apps: std::collections::BTreeMap<String, Option<bool>>,
}

impl Permission {
    /// The apps that it may not use yet, or that the system asks about first. None when it has no permission at all.
    pub fn missing(&self) -> Option<Vec<&str>> {
        self.permission.then(|| self.apps.iter().filter(|(_, may)| **may == Some(false)).map(|(app, _)| app_id(app)).collect())
    }
}

/// What the page shows of one extension.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    /// The version of what is installed.
    pub version: Option<String>,
    pub bytes: u64,
    /// Its entry in `mcp.toml`.
    pub server: Option<Server>,
    /// What is wrong with the file or the entry.
    pub trouble: Option<Trouble>,
    /// The speech models that are there.
    pub models: Vec<Model>,
    /// Chrome was found.
    pub chrome: bool,
    /// It is not installed, and still something of it is there: an uninstalling that did not come to its end.
    pub left: bool,
}

impl State {
    pub fn is_on(&self) -> bool {
        self.server.as_ref().is_some_and(|s| s.enabled)
    }
}

// ---- Files ----

/// Takes a folder or file away, never what a link leads to.
fn remove(path: &Path) -> Result<(), Trouble> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
        Ok(m) if m.is_symlink() => Err(Trouble::Link(path.display().to_string())),
        Ok(m) if m.is_dir() => Ok(std::fs::remove_dir_all(path)?),
        Ok(_) => Ok(std::fs::remove_file(path)?),
    }
}

/// On Windows a program that just ended, or a scanner, may hold a folder for a moment.
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    let mut tries = if cfg!(windows) { 20 } else { 1 };
    loop {
        tries -= 1;
        match std::fs::rename(from, to) {
            Err(_) if tries > 0 => std::thread::sleep(Duration::from_millis(100)),
            done => return done,
        }
    }
}

fn is_folder(path: &Path) -> Result<bool, Trouble> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
        Ok(m) if m.is_dir() => Ok(true),
        Ok(_) => Err(Trouble::Link(path.display().to_string())),
    }
}

fn size_of(folder: &Path) -> u64 {
    let Ok(all) = std::fs::read_dir(folder) else { return 0 };
    all.flatten().filter_map(|e| Some((e.path(), e.metadata().ok()?))).map(|(path, m)| if m.is_dir() { size_of(&path) } else { m.len() }).sum()
}

/// Whether anything has this name, also a link that leads nowhere.
fn is_there(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// An error when the person's `mcp.toml` is there and may not be written. A new file in its place would go around that.
fn may_write(data: &Path) -> io::Result<()> {
    let file = data.join(mcp::FILE);
    if !is_there(&file) {
        return Ok(());
    }
    std::fs::OpenOptions::new().write(true).open(file).map(drop).map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", mcp::FILE)))
}

/// Writes the person's `mcp.toml`. It may be a link to where they keep such files, and closed to others: both stay.
pub fn save_servers(data: &Path, text: &str) -> io::Result<()> {
    let mut file = data.join(mcp::FILE);
    if is_there(&file) {
        may_write(data)?;
        file = std::fs::canonicalize(&file)?;
        // The new one gets its mode before there is a word in it. What writes it keeps the file that it finds.
        let new = temp_path(&file);
        if is_there(&new) {
            std::fs::remove_file(&new)?;
        }
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(&new)?;
        #[cfg(unix)]
        std::fs::set_permissions(&new, std::fs::metadata(&file)?.permissions())?;
    }
    write_atomic(&file, text.as_bytes())
}

/// A small file whole.
fn small(path: &Path) -> Option<String> {
    let mut text = String::new();
    std::fs::File::open(path).ok()?.take(64 << 10).read_to_string(&mut text).ok()?;
    Some(text)
}

/// What an extension says of itself.
#[derive(serde::Deserialize)]
struct About {
    name: String,
    version: String,
}

fn about(kind: Kind, folder: &Path) -> Option<About> {
    let about: About = serde_json::from_str(&small(&folder.join("about.json"))?).ok()?;
    (about.name == kind.folder() && kind.program(folder).is_file()).then_some(about)
}

impl Place {
    pub fn of_this_build(data: &Path) -> Place {
        Place { data: data.into(), chrome: Chrome::of_this_build(data), look: look_at_new, free: space::free }
    }

    fn extensions(&self) -> PathBuf {
        self.data.join("extensions")
    }

    pub fn of(&self, kind: Kind) -> PathBuf {
        self.extensions().join(kind.folder())
    }

    fn beside(&self, kind: Kind, what: &str) -> PathBuf {
        self.extensions().join(format!(".{}.{what}", kind.folder()))
    }

    /// The folder that the person gives to Chrome.
    pub fn for_chrome(&self) -> PathBuf {
        self.of(Kind::Browser).join("browser-extension")
    }

    pub fn log(&self) -> PathBuf {
        self.data.join("karya-computer.log")
    }

    pub fn program(&self, kind: Kind) -> PathBuf {
        kind.program(&self.of(kind))
    }

    /// Whether a server in the file is one of these, which have their cards on the page.
    pub fn is_ours(&self, server: &Server) -> bool {
        Kind::ALL.iter().any(|k| k.has_entry() && server.name == k.word()) && Path::new(&server.command).starts_with(self.extensions())
    }

    /// The entry for a model, off. Dictation and Connected Computers are for the person, so they have none.
    fn entry(&self, kind: Kind) -> Option<Server> {
        let args = match kind {
            Kind::Computer => vec!["--log".into(), self.log().to_str()?.into()],
            Kind::Browser => vec!["--mcp".into()],
            Kind::Voice | Kind::Connected | Kind::CodeSweep => return None,
        };
        Some(Server { name: kind.word().into(), command: self.program(kind).to_str()?.into(), args, pass_env: Vec::new(), enabled: false })
    }

    /// The entry that is in the file.
    fn server(&self, kind: Kind) -> Result<Option<Server>, Trouble> {
        let found = mcp::load(&self.data).map_err(Trouble::File)?.into_iter().find(|s| s.name == kind.word());
        match found {
            Some(server) if !self.is_ours(&server) => Err(Trouble::Taken),
            found => Ok(found),
        }
    }

    /// Writes the file after a change that its text allows.
    fn change(&self, change: impl FnOnce(&str) -> Option<String>) -> Result<(), Trouble> {
        let text = mcp::text_of(&self.data).map_err(Trouble::File)?;
        Ok(save_servers(&self.data, &change(&text).ok_or(Trouble::Changed)?)?)
    }

    /// The file as it is, to put it back. None: there is none.
    fn text(&self) -> Result<Option<String>, Trouble> {
        if is_there(&self.data.join(mcp::FILE)) { mcp::text_of(&self.data).map(Some).map_err(Trouble::File) } else { Ok(None) }
    }

    fn put_back(&self, text: Option<String>) {
        let _ = match text {
            Some(text) => save_servers(&self.data, &text),
            None => std::fs::remove_file(self.data.join(mcp::FILE)),
        };
    }

    /// The same, when the file still says what the person saw.
    fn change_seen(&self, kind: Kind, seen: &Server, change: impl FnOnce(&str) -> Option<String>) -> Result<(), Trouble> {
        if self.server(kind)?.as_ref() != Some(seen) {
            return Err(Trouble::Changed);
        }
        self.change(change)
    }

    // ---- What there is ----

    /// Read when the page is opened and after each change, never at the app's start. Not while something is done.
    pub fn state(&self, kind: Kind) -> State {
        let (here, old) = (self.of(kind), self.beside(kind, "old"));
        // The app ended in the middle of an update: the old one counts. Not in the middle of an uninstalling.
        if !here.exists() && old.exists() && !is_there(&self.beside(kind, "gone")) {
            let _ = rename(&old, &here);
        }
        let mut state = State { chrome: self.chrome.is_there(), ..State::default() };
        if let Some(about) = about(kind, &here) {
            state.version = Some(about.version);
            state.bytes = size_of(&here);
        }
        match kind {
            Kind::Voice => {
                let there = |f: &ks_code_voice_wire::model::File| std::fs::metadata(self.models().join(f.name)).is_ok_and(|m| m.len() == f.bytes);
                if there(&DETECTOR) {
                    state.models = Model::ALL.into_iter().filter(|m| there(&m.file())).collect();
                }
                state.bytes += size_of(&self.models());
            }
            Kind::Connected | Kind::CodeSweep => {}
            _ => match self.server(kind) {
                Ok(server) => state.server = server,
                Err(trouble) => state.trouble = Some(trouble),
            },
        }
        let beside = ["gone", "old", "new", "tar"].map(|what| self.beside(kind, what));
        state.left = state.version.is_none() && (state.server.is_some() || is_there(&here) || beside.iter().chain(&self.made(kind)).any(|p| is_there(p)));
        state
    }

    /// What it has outside its own folder, but for its entry and the key for Chrome on Windows.
    fn made(&self, kind: Kind) -> Vec<PathBuf> {
        match kind {
            Kind::Browser => vec![self.host_file(), temp_path(&self.host_file()), self.data.join("browser")],
            Kind::Computer => vec![self.log(), self.log().with_extension("old")],
            Kind::Voice => vec![voice::folder(&self.data)],
            // The paired computers, sealed: this computer's key for them and their tokens.
            Kind::Connected => vec![self.data.join("connected")],
            Kind::CodeSweep => Vec::new(),
        }
    }

    fn room(&self, bytes: u64) -> Result<(), Trouble> {
        match (self.free)(&self.data) {
            Some(free) if free < bytes => Err(Trouble::NoRoom(bytes.div_ceil(1_000_000))),
            _ => Ok(()),
        }
    }

    // ---- Installing ----

    /// Fetches it, looks at it, puts it in place and writes its entry. Also for another version of one that is there:
    /// that one stays until the new one has shown that it runs, and its entry stays as it is. One that was not there
    /// is off, whatever an earlier one left in the file. Blocks.
    pub fn install(&self, kind: Kind, origin: &Origin, progress: &Progress) -> Result<(), Trouble> {
        // Before anything is fetched: a file with a mistake, or a name that is taken, would only show at the end.
        self.server_for(kind)?;
        if !self.keeps_entry(kind)? {
            may_write(&self.data)?;
        }
        self.room(ROOM)?;
        let extensions = self.extensions();
        if !is_folder(&extensions)? {
            std::fs::create_dir(&extensions)?;
        }
        let [here, new, old, archive] = [self.of(kind), self.beside(kind, "new"), self.beside(kind, "old"), self.beside(kind, "tar")];
        let gone = self.beside(kind, "gone");
        if !is_there(&gone) && !is_folder(&here)? && is_folder(&old)? {
            rename(&old, &here)?;
        }
        let clean = || [&new, &archive].into_iter().try_for_each(|p| remove(p));
        clean()?;
        // In this order: while `gone` is there, the old one never comes back.
        remove(&old)?;
        remove(&gone)?;
        let ready = origin.fetch(kind, &archive, progress).and_then(|()| {
            unpack(&archive, &new).map_err(|e| Trouble::Archive(e.to_string()))?;
            let about = about(kind, &new).ok_or_else(|| Trouble::Archive("it is not this extension".into()))?;
            if origin.folder.is_none() && about.version != origin.version {
                return Err(Trouble::Archive("it is of another version".into()));
            }
            (self.look)(kind, &new)?;
            // The entry comes before the program: so nothing is ever in its place that an old entry turns on.
            let text = self.text()?;
            Ok(self.enter_new(kind)?.then_some(text))
        });
        // The text of `mcp.toml` when it was changed.
        let text = ready.inspect_err(|_| drop(clean()))?;
        let before = is_folder(&here)?;
        let back = |why: Trouble| {
            let _ = remove(&here);
            if before {
                let _ = rename(&old, &here);
            } else if kind == Kind::Browser {
                let _ = self.forget_chrome();
            }
            if let Some(text) = &text {
                self.put_back(text.clone());
            }
            let _ = clean();
            why
        };
        if before && let Err(e) = rename(&here, &old) {
            // It is in its place still.
            if let Some(text) = &text {
                self.put_back(text.clone());
            }
            let _ = clean();
            return Err(e.into());
        }
        rename(&new, &here).map_err(|e| back(e.into()))?;
        if kind == Kind::Browser {
            self.tell_chrome().map_err(back)?;
        }
        let _ = remove(&archive);
        // It is in place and works; what cannot be deleted now is deleted the next time.
        let _ = remove(&old);
        Ok(())
    }

    fn server_for(&self, kind: Kind) -> Result<Option<Server>, Trouble> {
        if kind.has_entry() { self.server(kind) } else { Ok(None) }
    }

    /// Nothing is written for it into `mcp.toml`: it has no entry, or it is installed and has one.
    fn keeps_entry(&self, kind: Kind) -> Result<bool, Trouble> {
        Ok(!kind.has_entry() || (about(kind, &self.of(kind)).is_some() && self.server(kind)?.is_some()))
    }

    /// Writes its entry, off, before it is put in place. Not when it is there and has one. Whether the file was changed.
    fn enter_new(&self, kind: Kind) -> Result<bool, Trouble> {
        if self.keeps_entry(kind)? {
            return Ok(false);
        }
        let new = self.entry(kind).ok_or(Trouble::Changed)?;
        let listed = self.server(kind)?.is_some();
        self.change(|text| if listed { mcp::added(&mcp::removed(text, &new.name)?, &new) } else { mcp::added(text, &new) })?;
        Ok(true)
    }

    /// The entry of one that is installed. When the person took it out of the file, it is written again, off.
    pub fn enter(&self, kind: Kind) -> Result<Server, Trouble> {
        if let Some(server) = self.server(kind)? {
            return Ok(server);
        }
        let new = self.entry(kind).ok_or(Trouble::Changed)?;
        self.change(|text| mcp::added(text, &new))?;
        Ok(new)
    }

    // ---- On and off ----

    /// Turns it on or off in the file, where the file still says what the person saw. karya-computer asks the person
    /// itself on the Mac, so it is told the language (`en` or `hi`) when it is turned on.
    pub fn switch(&self, kind: Kind, seen: &Server, language: &str) -> Result<(), Trouble> {
        if !seen.enabled {
            if kind == Kind::Computer && granted(&seen.args).is_empty() {
                return Err(Trouble::NoApp);
            }
            if kind == Kind::Browser && matches!(self.chrome, Chrome::Folder(_)) {
                // The app may have been moved, or Chrome installed, since the extension was. The registry is written
                // only by the installing.
                self.tell_chrome()?;
            }
        }
        self.change_seen(kind, seen, |text| {
            if kind == Kind::Computer && !seen.enabled {
                return mcp::switched(&mcp::with_args(text, &seen.name, &with_language(&seen.args, language))?, &seen.name);
            }
            mcp::switched(text, &seen.name)
        })
    }

    // ---- The choices of karya-computer ----

    /// The id by which an app is granted, when it is one that may be. Asks the extension's own program, which knows.
    pub fn app_at(&self, path: &Path) -> Result<String, Trouble> {
        #[derive(serde::Deserialize)]
        struct Said {
            app: Option<String>,
            never: Option<String>,
        }
        let said = run(&self.program(Kind::Computer), &["--look-at".as_ref(), path.as_os_str()], "").ok_or(Trouble::DoesNotRun)?;
        match serde_json::from_str(&said).map_err(|_| Trouble::DoesNotRun)? {
            Said { never: Some(_), .. } => Err(Trouble::Never),
            Said { app: Some(app), .. } => Ok(app),
            _ => Err(Trouble::NotAnApp),
        }
    }

    /// Asks the extension, which on the Mac is started by the system for it. It looks only: macOS asks the person nothing.
    pub fn permission(&self, args: &[String]) -> Result<Permission, Trouble> {
        let apps = granted(args).into_iter().flat_map(|app| ["--target-app", app]);
        let all: Vec<&std::ffi::OsStr> = std::iter::once("--permission").chain(apps).map(AsRef::as_ref).collect();
        run(&self.program(Kind::Computer), &all, "").and_then(|said| serde_json::from_str(&said).ok()).ok_or(Trouble::DoesNotRun)
    }

    /// Other arguments for karya-computer. Only while it is off.
    pub fn choose(&self, seen: &Server, args: &[String]) -> Result<(), Trouble> {
        if seen.enabled {
            return Err(Trouble::Changed);
        }
        self.change_seen(Kind::Computer, seen, |text| mcp::with_args(text, &seen.name, args))
    }

    // ---- The speech models ----

    fn models(&self) -> PathBuf {
        voice::folder(&self.data).join("models")
    }

    /// Fetches the model and what finds speech, where they are not there. Another model goes when the new one is there.
    pub fn fetch_model(&self, net: &dyn Net, model: Model, progress: &Progress) -> Result<(), Trouble> {
        let folder = self.models();
        for f in [voice::folder(&self.data), folder.clone()] {
            if !is_folder(&f)? {
                std::fs::create_dir(&f)?;
            }
        }
        let size = |name: &str| std::fs::metadata(folder.join(name)).map_or(0, |m| m.len());
        let missing: u64 = [DETECTOR, model.file()].iter().filter(|f| size(f.name) != f.bytes).map(|f| f.bytes.saturating_sub(size(&format!("{}.part", f.name)))).sum();
        if missing > 0 {
            self.room(missing + LEFT)?;
        }
        for file in [DETECTOR, model.file()] {
            let (to, part) = (folder.join(file.name), folder.join(format!("{}.part", file.name)));
            if std::fs::metadata(&to).is_ok_and(|m| m.len() == file.bytes) {
                continue;
            }
            remove(&to)?;
            if std::fs::symlink_metadata(&part).is_ok_and(|m| !m.is_file() || m.len() >= file.bytes) {
                remove(&part)?;
            }
            updates::fetch(net, file.url, &part, file.bytes, file.sha256, progress).map_err(Trouble::Fetch)?;
            rename(&part, &to)?;
        }
        for other in Model::ALL.into_iter().filter(|m| *m != model) {
            remove(&folder.join(other.file().name))?;
            remove(&folder.join(format!("{}.part", other.file().name)))?;
        }
        Ok(())
    }

    // ---- Uninstalling ----

    /// Takes away everything that it made. What it is not sure of in `mcp.toml` stops it before anything is done.
    pub fn uninstall(&self, kind: Kind) -> Result<(), Trouble> {
        let server = match self.server_for(kind) {
            // That one is the person's.
            Err(Trouble::Taken) => None,
            found => found?,
        };
        let (here, gone) = (self.of(kind), self.beside(kind, "gone"));
        is_folder(&self.extensions())?;
        let there = is_folder(&here)?;
        // An older version never comes back in its place.
        remove(&self.beside(kind, "old"))?;
        let text = self.text()?;
        // Before the program goes: whatever stops this later, no entry is on for something that is half gone.
        if let Some(server) = &server {
            self.change_seen(kind, server, |text| mcp::removed(text, &server.name))?;
        }
        // On Windows this says whether the program still runs. Then nothing was done.
        if there && let Err(why) = remove(&gone).and_then(|()| Ok(rename(&here, &gone)?)) {
            if server.is_some() {
                self.put_back(text);
            }
            return Err(why);
        }
        if kind == Kind::Browser {
            self.forget_chrome()?;
        }
        if kind == Kind::CodeSweep {
            let _ = std::fs::remove_dir_all(codesweep_cargo_cache_root(&self.data));
        }
        self.made(kind).iter().try_for_each(|p| remove(p))?;
        // `gone` last: while it is there, this was not finished.
        ["new", "tar", "gone"].into_iter().try_for_each(|what| remove(&self.beside(kind, what)))
    }

    // ---- Chrome ----

    /// The file that tells Chrome which program it may start, and for which extension.
    fn host_file(&self) -> PathBuf {
        let folder = match &self.chrome {
            Chrome::Folder(chrome) => chrome.join("NativeMessagingHosts"),
            Chrome::Registry { .. } => self.data.join("browser-extension-host"),
        };
        folder.join(format!("{HOST_NAME}.json"))
    }

    /// Writes it when it is not there or is another one. Without Chrome nothing is written, and the page says so.
    fn tell_chrome(&self) -> Result<(), Trouble> {
        if DEV && let Chrome::Folder(own) = &self.chrome {
            std::fs::create_dir_all(own)?;
        }
        if !self.chrome.is_there() || !self.chrome.may_be_told() {
            return Ok(());
        }
        let file = self.host_file();
        let program = self.program(Kind::Browser);
        let text = serde_json::to_string_pretty(&host_manifest(&program.to_string_lossy())).map_err(io::Error::other)?;
        if small(&file).as_deref() != Some(&text) {
            std::fs::create_dir_all(file.parent().expect("it is in a folder"))?;
            write_atomic(&file, text.as_bytes())?;
        }
        if let Chrome::Registry { key, reg: Some(reg), .. } = &self.chrome {
            registry(reg, &["add", key, "/ve", "/t", "REG_SZ", "/d", &file.to_string_lossy(), "/f"])?;
        }
        Ok(())
    }

    fn forget_chrome(&self) -> Result<(), Trouble> {
        match &self.chrome {
            // A crash while it was written leaves a half one.
            Chrome::Folder(_) => [self.host_file(), temp_path(&self.host_file())].iter().try_for_each(|p| remove(p)),
            // Nothing was written.
            Chrome::Registry { reg: None, .. } => Ok(()),
            Chrome::Registry { key, reg: Some(reg), .. } => {
                // It fails when there is no such key.
                if registry(reg, &["query", key]).is_ok() {
                    registry(reg, &["delete", key, "/f"])?;
                }
                remove(&self.data.join("browser-extension-host"))
            }
        }
    }
}

fn registry(reg: &Path, args: &[&str]) -> Result<(), Trouble> {
    let done = quiet(reg.as_ref()).args(args).stdin(Stdio::null()).output()?;
    if done.status.success() { Ok(()) } else { Err(Trouble::Files(String::from_utf8_lossy(&done.stderr).trim().to_owned())) }
}

// ---- What the arguments of karya-computer say ----

/// The apps that the person granted.
pub fn granted(args: &[String]) -> Vec<&str> {
    args.windows(2).filter(|w| w[0] == "--target-app").map(|w| w[1].as_str()).collect()
}

/// The id or path of an app, without what `--look-at` adds on the Mac: `@` and 32 letters and digits for its signature.
pub fn app_id(app: &str) -> &str {
    match app.rsplit_once('@') {
        Some((id, signer)) if signer.len() == 32 && signer.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) => id,
        _ => app,
    }
}

/// In place of every entry that the app had: one without a signature would still let in whoever says it has this id.
pub fn with_app(args: &[String], app: &str) -> Vec<String> {
    let mut all = without(args, |a| app_id(a).eq_ignore_ascii_case(app_id(app)));
    all.extend(["--target-app".into(), app.into()]);
    all
}

/// Without exactly this entry.
pub fn without_app(args: &[String], app: &str) -> Vec<String> {
    without(args, |a| a == app)
}

fn without(args: &[String], gone: impl Fn(&str) -> bool) -> Vec<String> {
    let mut all = args.to_vec();
    while let Some(at) = all.windows(2).position(|w| w[0] == "--target-app" && gone(&w[1])) {
        all.drain(at..at + 2);
    }
    all
}

fn with_language(args: &[String], language: &str) -> Vec<String> {
    let mut all = args.to_vec();
    while let Some(at) = all.iter().position(|a| a == "--language") {
        all.drain(at..(at + 2).min(all.len()));
    }
    all.extend(["--language".into(), language.into()]);
    all
}

pub const ACTIONS: &str = "--allow-actions";

pub fn with_actions(args: &[String], on: bool) -> Vec<String> {
    args.iter().filter(|a| *a != ACTIONS).cloned().chain(on.then(|| ACTIONS.into())).collect()
}

// ---- Fetching ----

impl Origin {
    /// The archive, checked. `to` is not there yet.
    fn fetch(&self, kind: Kind, to: &Path, progress: &Progress) -> Result<(), Trouble> {
        let system = if cfg!(windows) { "windows-x64" } else { "macos-arm64" };
        let name = |dev: &str, version: &str| format!("karya-{}{}-v{version}-{system}.tar", kind.word(), dev);
        if let Some(folder) = &self.folder {
            // Whoever made a DEV build has its archives. There is no signature, and no release has the DEV code.
            let sums = small(&folder.join("SHA256SUMS")).ok_or(Trouble::NotThere)?;
            let (begin, end) = (format!("karya-{}-dev-v", kind.word()), format!("-{system}.tar"));
            let file = sums.lines().filter_map(|l| l.split_once("  ")).map(|(_, f)| f).rfind(|f| f.starts_with(&begin) && f.ends_with(&end)).ok_or(Trouble::NotThere)?;
            let version = file.strip_prefix(&begin).and_then(|f| f.strip_suffix(&end)).filter(|v| v.bytes().all(|b| b.is_ascii_digit() || b == b'.')).ok_or(Trouble::NotThere)?;
            let file = name("-dev", version);
            std::fs::copy(folder.join(&file), to).map_err(|_| Trouble::NotThere)?;
            let good = signature::checksum(sums.as_bytes(), &file).is_some_and(|sum| ks_utility::sha256::sha256_file(to).is_ok_and(|is| is == sum));
            return if good { Ok(()) } else { Err(Trouble::Fetch(updates::Trouble::Damaged)) };
        }
        if updates::is_dev_build(self.version) {
            return Err(Trouble::NotThere);
        }
        // A release of one system has that in its tag; which of the two this app came from it does not know.
        let one = if cfg!(windows) { "windows-v" } else { "mac-v" };
        let failed = |e: &updates::NetError| if progress.is_stopped() { updates::Trouble::Stopped } else { updates::Trouble::Download(e.to_string()) };
        for before in ["v", one] {
            let found = Found { version: self.version.into(), tag: format!("{before}{}", self.version), asset: name("", self.version), ..Found::default() };
            let offer = found.offer();
            let (sums, _) = match updates::signed_sums(&*self.net, &offer, &self.public_keys) {
                Ok(Some(signed)) => signed,
                Ok(None) => return Err(Trouble::Fetch(updates::Trouble::NotVerified)),
                Err(e) if is_missing(&e) => continue,
                Err(e) => return Err(Trouble::Fetch(failed(&e))),
            };
            if let Some(sum) = signature::checksum(&sums, &offer.asset) {
                return updates::fetch(&*self.net, &offer.asset_url(&updates::repo()), to, MOST_BYTES, &sum, progress).map_err(Trouble::Fetch);
            }
        }
        Err(Trouble::NotThere)
    }
}

/// What curl says of a page that is not there.
fn is_missing(e: &updates::NetError) -> bool {
    matches!(e, updates::NetError::Http { status: 404, .. }) || e.to_string().trim_end().ends_with("404")
}

// ---- Looking at a new program ----

fn quiet(program: &std::ffi::OsStr) -> Command {
    let mut command = Command::new(program);
    command.current_dir(std::env::temp_dir());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000); // no window
    command
}

/// What a program says to one input, when it then ends well. It gets half a minute: a system may look at a new program
/// before it lets it run.
fn run(program: &Path, args: &[&std::ffi::OsStr], said: &str) -> Option<String> {
    let mut child = quiet(program.as_os_str()).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    // Both are short enough that nobody waits for the other.
    let _ = child.stdin.take()?.write_all(said.as_bytes());
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut text = String::new();
                child.stdout.take()?.take(64 << 10).read_to_string(&mut text).ok()?;
                return status.success().then_some(text);
            }
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// Whether the new program is ours and runs. On the Mac its signature is looked at too: it has to be whole, with its own
/// name, and of the certificate that signed this app.
fn look_at_new(kind: Kind, folder: &Path) -> Result<(), Trouble> {
    let program = kind.program(folder);
    if cfg!(target_os = "macos") {
        let signed = kind.bundle().map_or_else(|| program.clone(), |app| folder.join(format!("{app}.app")));
        let id = match kind {
            Kind::Browser => HOST_NAME.to_owned(),
            _ => format!("com.ks.code.{}{}", kind.word(), if DEV { ".dev" } else { "" }),
        };
        let wanted = wanted(&id, own_certificate().as_deref(), DEV).ok_or(Trouble::Fetch(updates::Trouble::NotVerified))?;
        let good = quiet("/usr/bin/codesign".as_ref()).args(["--verify", "--strict", "--deep", &wanted]).arg(&signed).stdin(Stdio::null()).output()?;
        if !good.status.success() {
            return Err(Trouble::Fetch(updates::Trouble::NotVerified));
        }
    }
    let runs = match kind {
        // Inside its app bundle it takes no commands on its input (only over the app's checked socket), so it is asked
        // only whether it runs here.
        Kind::Voice => run(&program, &["--check".as_ref()], "").is_some_and(|s| s.starts_with("karya-voice ")),
        // Without it, it waits for the app's first line.
        Kind::Connected => run(&program, &["--check".as_ref()], "").is_some_and(|s| s.starts_with("karya-connected ")),
        Kind::CodeSweep => run(&program, &["--check".as_ref()], "").is_some_and(|s| s.starts_with("karya-codesweep ")),
        // Anything else would make the system start Karya Computer as an app on the Mac.
        Kind::Computer => run(&program, &["--look-at".as_ref(), folder.as_os_str()], "").is_some_and(|s| s.contains("\"never\"")),
        Kind::Browser => {
            let said = run(&program, &["--mcp".as_ref()], "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-06-18\"}}\n");
            said.is_some_and(|s| s.contains(&format!("\"name\":\"{}\"", kind.folder())))
        }
    };
    if runs { Ok(()) } else { Err(Trouble::DoesNotRun) }
}

/// What its signature has to say. A released app that does not know its own certificate takes nothing: a name alone
/// can be in anybody's signature. A DEV build may be signed with none.
pub(crate) fn wanted(id: &str, leaf: Option<&str>, dev: bool) -> Option<String> {
    match leaf {
        Some(leaf) => Some(format!("-R=identifier \"{id}\" and certificate leaf = H\"{leaf}\"")),
        None => dev.then(|| format!("-R=identifier \"{id}\"")),
    }
}

/// The certificate that signed the running app. None for one that was not signed with any.
pub(crate) fn own_certificate() -> Option<String> {
    let app = running_bundle(&std::env::current_exe().ok()?)?;
    let said = quiet("/usr/bin/codesign".as_ref()).args(["--display", "--requirements", "-"]).arg(app).stdin(Stdio::null()).output().ok()?;
    let text = String::from_utf8_lossy(&said.stdout).into_owned();
    let leaf = text.split_once("certificate leaf = H\"")?.1.split_once('"')?.0;
    (leaf.len() == 40 && leaf.bytes().all(|b| b.is_ascii_hexdigit())).then(|| leaf.to_owned())
}

#[cfg(test)]
#[path = "extensions_tests.rs"]
pub(crate) mod tests;


/// Returns the installed `karya-codesweep` executable path if present on disk.
pub fn codesweep_program_path(data: &Path) -> Option<PathBuf> {
    let dir = data.join("extensions").join(Kind::CodeSweep.folder());
    if !dir.join("about.json").is_file() {
        return None;
    }
    let bin_name = if cfg!(windows) {
        "karya-codesweep.exe"
    } else {
        "karya-codesweep"
    };
    let exe = dir.join(bin_name);
    exe.is_file().then_some(exe)
}

/// Root folder for isolated `karya-codesweep` Rust `cargo check` target caches (`Spec 30 §5`).
pub fn codesweep_cargo_cache_root(data: &Path) -> PathBuf {
    data.join("cache").join("codesweep-cargo")
}

/// Per-project isolated Rust `cargo check` target directory (never inside the project folder).
pub fn codesweep_cargo_cache_dir(data: &Path, project_folder: &Path) -> PathBuf {
    let mut hasher = ks_utility::sha256::Sha256::new();
    hasher.update(project_folder.to_string_lossy().as_bytes());
    let hash = hasher.finish();
    let short: String = hash.iter().take(8).map(|b| format!("{b:02x}")).collect();
    codesweep_cargo_cache_root(data).join(short)
}

/// Removes isolated `karya-codesweep` Rust target caches unused for at least `max_age_days` (14 days per Spec 30 §5).
pub fn prune_stale_codesweep_caches(data: &Path, max_age_days: u64) {
    let root = codesweep_cargo_cache_root(data);
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let max_age = std::time::Duration::from_secs(max_age_days.saturating_mul(86_400));
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let modified = entry.metadata().and_then(|m| m.modified()).ok();
        if let Some(m) = modified
            && now.duration_since(m).is_ok_and(|age| age >= max_age)
        {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}
