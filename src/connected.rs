//! Runs `karya-connected` for the window (`specs/connected-computers.md`, CD-143): starts and ends the program,
//! says to it what the person asks for on the page ([`ConnectedPage::asks`]), fills the page from what it says,
//! carries the messages of [`Connected`] both ways, and keeps the paired computers encrypted with the ledger's
//! key.
//!
//! **Nothing runs by itself.** The program is started only while it is installed and turned on, and then only for
//! something the person asked for, or for computers that are paired already, after the first frame. Nothing here
//! has a timer: what the program says is read on a thread of its own and wakes the window, and what goes to it is
//! written on another. [`Runner`] is all of it without a window, for the tests with two real programs.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Instant;

use ks_code_cli::voice::{self, Voice};
use ks_code_connected_wire::receipts::{ReceiptState, Receipts};
use ks_code_connected_wire::{Bytes32, Computer, FromProgram, LARGEST_MESSAGE, MOST_WAITING, Outcome, PROTOCOL, Secret, ToProgram, Trouble as Why, Way, is_computer_name};
use ks_code_core::connected::{Connected, Notice, Trouble};
use ks_code_core::ledger::TurnId;
use ks_utility::atomic::write_atomic;
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

use super::connected_view::{ConnectedAsk, ConnectedPage, Paired, Pairing, ThreadThere};
use super::*;

/// Where the listening computer waits. Another one for a DEV build, so that both can run on one computer.
pub(super) const PORT: u16 = if cfg!(feature = "dev") { 47_532 } else { 47_531 };
const EXE: &str = std::env::consts::EXE_SUFFIX;
/// A message of the largest size, and the words around it.
const LONGEST_LINE: u64 = LARGEST_MESSAGE as u64 + 4096;
/// What may wait to be sent to one computer before the next [`Connected::poll`]: half of what the program
/// allows, so that one more message of the largest size still fits.
const ROOM: usize = MOST_WAITING / 2;
/// A program that does not end within this after its input ended is ended.
const ENDS: Duration = Duration::from_secs(2);

// ---- What is kept ----

/// What the app keeps of Connected Computers, in `<data>/connected/computers`, sealed with the ledger's key
/// (`Ledger::close_computers`): this computer's private key for them, the paired computers with their tokens
/// (the listening side keeps only a token's hash), and the projects that each may have.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Kept {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<Secret>,
    #[serde(default)]
    pub computers: Vec<Computer>,
    /// The ids of the projects that each computer may have. None at first.
    #[serde(default)]
    pub shared: Vec<(Bytes32, Vec<String>)>,
}

impl Kept {
    fn shared_with(&self, key: &Bytes32) -> BTreeSet<ProjectId> {
        self.shared.iter().filter(|(k, _)| k == key).flat_map(|(_, p)| p.iter().map(|p| ProjectId(p.clone()))).collect()
    }

    pub fn is_paired(&self) -> bool {
        !self.computers.is_empty()
    }
}

fn kept_file(data: &Path) -> PathBuf {
    data.join("connected").join("computers")
}

fn addresses_file(data: &Path) -> PathBuf {
    data.join("connected").join("addresses")
}

fn receipts_file(data: &Path) -> PathBuf {
    data.join("connected").join("receipts")
}

/// Saved per-peer addresses (last good first), sealed with the ledger's key (`connected/addresses`).
/// Never overwritten when unreadable.
pub(super) fn read_addresses(ledger: &Ledger, data: &Path) -> io::Result<HashMap<Bytes32, Vec<String>>> {
    let sealed = match std::fs::read(addresses_file(data)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(HashMap::new()),
        sealed => sealed?,
    };
    let text = ledger.open_connected_addresses(&sealed).ok_or_else(|| io::Error::other("the saved addresses cannot be opened"))?;
    let pairs: Vec<(Bytes32, Vec<String>)> = serde_json::from_slice(&text).map_err(io::Error::other)?;
    Ok(pairs.into_iter().collect())
}

pub(super) fn keep_addresses(ledger: &Ledger, data: &Path, addresses: &HashMap<Bytes32, Vec<String>>) -> io::Result<()> {
    let pairs: Vec<(Bytes32, Vec<String>)> = addresses.iter().map(|(k, v)| (*k, v.clone())).collect();
    let text = Zeroizing::new(serde_json::to_vec(&pairs).map_err(io::Error::other)?);
    let sealed = ledger.close_connected_addresses(&text).map_err(io::Error::other)?;
    let file = addresses_file(data);
    let mut folder = std::fs::DirBuilder::new();
    folder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
    folder.create(file.parent().expect("it is in a folder"))?;
    write_atomic(&file, &sealed)?;
    #[cfg(unix)]
    std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    Ok(())
}

/// Local `.local` host name(s) advertised on `karya-link-2` (C10, page 75).
fn own_local_names() -> Vec<String> {
    let raw = if cfg!(target_os = "macos") {
        quiet("/usr/sbin/scutil").args(["--get", "LocalHostName"]).stdin(Stdio::null()).stderr(Stdio::null()).output().ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
    } else {
        std::env::var("COMPUTERNAME").ok()
    };
    raw.into_iter()
        .map(|n| n.trim().to_owned())
        .filter(|n| !n.is_empty())
        .map(|n| if n.to_ascii_lowercase().ends_with(".local") { n } else { format!("{n}.local") })
        .collect()
}

/// What is kept; nothing when nothing was paired. An error when it does not open (another ledger's, or changed):
/// then it is never written over.
pub(super) fn read_kept(ledger: &Ledger, data: &Path) -> io::Result<Kept> {
    let sealed = match std::fs::read(kept_file(data)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Kept::default()),
        sealed => sealed?,
    };
    let text = ledger.open_computers(&sealed).ok_or_else(|| io::Error::other("the paired computers were changed, or belong to another ledger"))?;
    serde_json::from_slice(&text).map_err(io::Error::other)
}

pub(super) fn keep(ledger: &Ledger, data: &Path, kept: &Kept) -> io::Result<()> {
    let text = Zeroizing::new(serde_json::to_vec(kept).map_err(io::Error::other)?);
    let sealed = ledger.close_computers(&text).map_err(io::Error::other)?;
    let file = kept_file(data);
    let mut folder = std::fs::DirBuilder::new();
    folder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
    folder.create(file.parent().expect("it is in a folder"))?;
    write_atomic(&file, &sealed)?;
    #[cfg(unix)]
    std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    Ok(())
}

// ---- When it runs ----

/// Whether the program is to be started: never while it is off or not installed, and then only for computers that
/// are paired or for something the person asked for.
pub(super) fn may_run(on: bool, installed: bool, paired: bool, asked: bool) -> bool {
    on && installed && (paired || asked)
}

/// Whether a program that runs is still needed: a computer is paired, or pairing is on its way.
pub(super) fn still_needed(paired: bool, pairing: &Pairing) -> bool {
    paired || matches!(pairing, Pairing::Showing { .. } | Pairing::Joining | Pairing::Agree { .. })
}

/// Whether it listens. The Mac does (D71: it asks nothing there), another computer only for a computer that
/// comes to it, or to show a PIN.
pub(super) fn listens(kept: &Kept, asks: &[ConnectedAsk]) -> bool {
    cfg!(target_os = "macos") || kept.computers.iter().any(|c| matches!(c.way, Way::Waits { .. })) || asks.contains(&ConnectedAsk::OpenPairing)
}

/// The address with [`PORT`] when it has none: `name.local`, `192.168.1.5` or `fe80::1`.
pub(super) fn with_port(address: &str) -> String {
    let address = address.trim();
    if address.parse::<SocketAddr>().is_ok() {
        return address.to_owned();
    }
    if let Ok(IpAddr::V6(ip)) = address.parse::<IpAddr>() {
        return format!("[{ip}]:{PORT}");
    }
    match address.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') && port.parse::<u16>().is_ok() => address.to_owned(),
        _ => format!("{address}:{PORT}"),
    }
}

/// What the program is told for what the person asked. None for what only the app does.
pub(super) fn to_program(ask: &ConnectedAsk) -> Option<ToProgram> {
    Some(match ask {
        ConnectedAsk::OpenPairing => ToProgram::OpenPairing,
        ConnectedAsk::ClosePairing => ToProgram::ClosePairing,
        ConnectedAsk::Join { address, pin } => ToProgram::JoinPairing { address: with_port(address), pin: Secret::new(pin.clone()) },
        ConnectedAsk::Agreed { number, yes } => ToProgram::Agreed { number: *number, yes: *yes },
        ConnectedAsk::Revoke(key) => ToProgram::Revoke { key: *key },
        ConnectedAsk::Share { .. } | ConnectedAsk::TurnOn(_) | ConnectedAsk::Tailscale(_) => return None,
    })
}

/// The address that the other computer types: this computer's address in its network, and the port.
fn address_of(listens: Option<SocketAddr>) -> String {
    let Some(at) = listens else { return String::new() };
    if !at.ip().is_unspecified() {
        return at.to_string();
    }
    // Nothing is sent: a UDP socket that is "connected" only learns which address the system would use.
    let here = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).and_then(|s| s.connect((Ipv4Addr::new(10, 255, 255, 255), 9)).and_then(|()| s.local_addr()));
    match here {
        Ok(here) if !here.ip().is_unspecified() => SocketAddr::new(here.ip(), at.port()).to_string(),
        _ => at.to_string(),
    }
}

/// How this computer calls itself on the other one.
fn computer_name() -> String {
    let name = if cfg!(target_os = "macos") {
        quiet("/usr/sbin/scutil").args(["--get", "ComputerName"]).stdin(Stdio::null()).stderr(Stdio::null()).output().ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
    } else {
        std::env::var("COMPUTERNAME").ok()
    };
    let name: String = name.unwrap_or_default().chars().take(60).collect();
    if is_computer_name(&name) { name } else { "Karya Code".into() }
}

fn quiet(program: &str) -> Command {
    let mut command = Command::new(program);
    command.current_dir(std::env::temp_dir());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000); // no window
    command
}

// ---- The program on the disk ----

/// Where it is installed, beside the other extensions.
pub(super) fn program(data: &Path) -> PathBuf {
    data.join("extensions").join("karya-connected").join(format!("karya-connected{EXE}"))
}

/// Installed is that the program and its `about.json` are there, as for the other extensions.
pub(super) fn is_installed(data: &Path) -> bool {
    let about = std::fs::read(data.join("extensions").join("karya-connected").join("about.json")).ok();
    let named = about.and_then(|a| serde_json::from_slice::<serde_json::Value>(&a).ok()).is_some_and(|a| a["name"] == "karya-connected");
    named && program(data).is_file()
}

/// Whether the program is ours: on the Mac its signature has to be whole, with its own identifier, and of the
/// certificate that signed this app, as at the install of every extension. It is looked at before each start, as it
/// gets the private key.
fn is_ours(program: &Path) -> io::Result<()> {
    if cfg!(target_os = "macos") {
        let dev = cfg!(feature = "dev");
        let id = format!("com.ks.code.connected{}", if dev { ".dev" } else { "" });
        let wanted = crate::extensions::wanted(&id, crate::extensions::own_certificate().as_deref(), dev).ok_or_else(|| io::Error::new(io::ErrorKind::PermissionDenied, "this app does not know its own signature"))?;
        let good = quiet("/usr/bin/codesign").args(["--verify", "--strict", &wanted]).arg(program).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status()?;
        if !good.success() {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "karya-connected is not signed as this app's own"));
        }
    }
    Ok(())
}

// ---- The program while it runs ----

/// Gets what the program says, on a thread of its own, and at last None: it is gone.
pub(super) type Said = Box<dyn FnMut(Option<FromProgram>) + Send>;
/// Starts the program. The tests have their own.
pub(super) type Start = Arc<dyn Fn(&Path, Said) -> io::Result<Process> + Send + Sync>;

/// Lines for the program. Letting go of it ends the program's input, and so the program.
pub(super) struct Process {
    pub to: Sender<Vec<u8>>,
    /// Says when the program has ended.
    pub ended: Option<Receiver<()>>,
}

impl Process {
    /// Starts it with its input and output as pipes. One thread reads what it says, line by line; one writes what
    /// it is told, and at the end waits for it, [`ENDS`] at most.
    pub fn spawn(program: &Path, mut said: Said) -> io::Result<Process> {
        let mut command = Command::new(program);
        command.arg("--app=2").current_dir(std::env::temp_dir()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000); // no window
        let mut child = command.spawn()?;
        let (Some(mut input), Some(output)) = (child.stdin.take(), child.stdout.take()) else { return Err(io::ErrorKind::BrokenPipe.into()) };
        std::thread::spawn(move || {
            let mut from = BufReader::new(output);
            let mut line = Vec::new();
            loop {
                line.clear();
                let got = from.by_ref().take(LONGEST_LINE).read_until(b'\n', &mut line);
                if !matches!(got, Ok(1..)) || line.last() != Some(&b'\n') {
                    break;
                }
                // Ours, so a line that makes no sense is a fault there: it is left out, and the rest goes on.
                if let Ok(one) = serde_json::from_slice(&line) {
                    said(Some(one));
                }
                line.zeroize();
            }
            said(None);
        });
        let (to, lines) = channel::<Vec<u8>>();
        let (tell_ended, ended) = channel();
        std::thread::spawn(move || {
            for mut line in lines {
                let written = input.write_all(&line).and_then(|()| input.flush());
                line.zeroize();
                if written.is_err() {
                    break;
                }
            }
            drop(input);
            let until = Instant::now() + ENDS;
            loop {
                match child.try_wait() {
                    Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
                    Ok(None) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                    _ => break,
                }
            }
            let _ = tell_ended.send(());
        });
        Ok(Process { to, ended: Some(ended) })
    }

    fn tell(&self, line: &ToProgram) {
        let Ok(mut json) = serde_json::to_vec(line) else { return };
        json.push(b'\n');
        // When the program is gone, its last word says so.
        let _ = self.to.send(json);
    }
}

/// The check of the signature, then the program.
fn start(program: &Path, said: Said) -> io::Result<Process> {
    is_ours(program)?;
    Process::spawn(program, said)
}

/// What went wrong, for the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Problem {
    /// The program ended.
    Stopped(Why),
    /// It cannot be started, or is not ours.
    NotStarted(String),
    /// The paired computers cannot be read, and nothing is written over them.
    Locked,
    CannotKeep(String),
    /// That computer did what it must not; nothing more is taken from it while this program runs.
    Peer(Bytes32),
    /// A paired computer uses a Tailscale address while the Tailscale switch is off (or no local Tailscale).
    TailscaleOff(Bytes32),
    NotOn,
}

/// What came of a line of the program.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Heard {
    /// The dictionary of dictation changed here.
    pub words: bool,
    /// The program ends, or has to.
    pub end: bool,
}

/// Everything between the page, [`Connected`] and the program, without a window or a process: what is to be said
/// to the program collects in [`Runner::out`].
pub(super) struct Runner {
    data: PathBuf,
    pub kept: Kept,
    listen: Option<SocketAddr>,
    pub listens: Option<SocketAddr>,
    pub sync: Option<Connected>,
    /// The program said that it is there.
    ready: bool,
    /// Lines that wait until it is.
    held: Vec<ToProgram>,
    pub out: Vec<ToProgram>,
    online: HashSet<Bytes32>,
    /// Computers that did what they must not.
    cut: HashSet<Bytes32>,
    /// The number of each message on its way to a computer, and its size.
    waiting: HashMap<Bytes32, HashMap<u64, usize>>,
    number: u64,
    pub problem: Option<Problem>,
    /// Pairing was asked for, and the program has not answered yet.
    asked: bool,
    /// What [`Connected`] said for the window, with the computer it is about, until the window takes it.
    pub notices: Vec<(Bytes32, Notice)>,
    /// The threads of the other computers may have changed: the window reads them again.
    pub threads_stale: bool,
    /// True once the helper answered `FromProgram::Talks { version: 2 }`.
    pub helper_v2: bool,
    /// Whether the owner turned on Tailscale addresses (off by default).
    pub tailscale: bool,
    /// Saved addresses per paired computer, sealed in `connected/addresses`.
    pub addresses: HashMap<Bytes32, Vec<String>>,
    /// True if `connected/addresses` exists but could not be opened (never overwrite).
    addresses_locked: bool,
    /// Durable receipt book for numbered remote commands (`connected/receipts`, C9).
    pub receipts: Option<Receipts>,
}

impl Runner {
    pub fn new(data: &Path, kept: Kept, listen: Option<SocketAddr>) -> Runner {
        let receipts = Receipts::open(receipts_file(data)).ok();
        Runner {
            data: data.into(),
            kept,
            listen,
            listens: None,
            sync: None,
            ready: false,
            held: Vec::new(),
            out: Vec::new(),
            online: HashSet::new(),
            cut: HashSet::new(),
            waiting: HashMap::new(),
            number: 0,
            problem: None,
            asked: false,
            notices: Vec::new(),
            threads_stale: false,
            helper_v2: false,
            tailscale: false,
            addresses: HashMap::new(),
            addresses_locked: false,
            receipts,
        }
    }

    pub fn load_addresses(&mut self, ledger: &Ledger) {
        match read_addresses(ledger, &self.data) {
            Ok(addresses) => {
                self.addresses = addresses;
                self.addresses_locked = false;
            }
            Err(_) => {
                self.addresses_locked = true;
            }
        }
    }

    pub fn nudge(&mut self) {
        if self.helper_v2 {
            self.say(ToProgram::Nudge);
        }
    }

    /// The first line, always.
    pub fn start_line(&self, name: String) -> ToProgram {
        ToProgram::Start { protocol: PROTOCOL, name, key: self.kept.key.clone(), listen: self.listen, computers: self.kept.computers.clone() }
    }

    pub fn is_listening(&self) -> bool {
        self.listen.is_some()
    }

    fn say(&mut self, line: ToProgram) {
        if self.ready { self.out.push(line) } else { self.held.push(line) }
    }

    fn keep(&mut self, ledger: &Ledger) -> bool {
        match keep(ledger, &self.data, &self.kept) {
            Ok(()) => true,
            Err(e) => {
                self.problem = Some(Problem::CannotKeep(e.to_string()));
                false
            }
        }
    }

    /// What the person asked for. Revoking and sharing change what is kept at once, also before the program is
    /// there, or without one.
    pub fn ask(&mut self, ledger: &mut Ledger, ask: &ConnectedAsk) {
        match ask {
            ConnectedAsk::Revoke(key) => {
                self.kept.computers.retain(|c| c.key != *key);
                self.kept.shared.retain(|(k, _)| k != key);
                self.addresses.remove(key);
                if !self.addresses_locked {
                    let _ = keep_addresses(ledger, &self.data, &self.addresses);
                }
                self.keep(ledger);
                if let Some(sync) = &mut self.sync {
                    sync.close(*key); // what it sent stays on the disk until the person removes it
                }
                self.online.remove(key);
                self.waiting.remove(key);
                // Nothing of it reaches the window any more: its threads go at once.
                self.notices.retain(|(k, _)| k != key);
                self.threads_stale = true;
            }
            ConnectedAsk::Tailscale(on) => {
                self.tailscale = *on;
                if self.helper_v2 {
                    self.say(ToProgram::Here { names: own_local_names(), tailscale: *on });
                }
            }
            ConnectedAsk::Share { key, project, on } => {
                if !self.kept.computers.iter().any(|c| c.key == *key) {
                    return;
                }
                let at = match self.kept.shared.iter().position(|(k, _)| k == key) {
                    Some(at) => at,
                    None => {
                        self.kept.shared.push((*key, Vec::new()));
                        self.kept.shared.len() - 1
                    }
                };
                let projects = &mut self.kept.shared[at].1;
                projects.retain(|p| p != project);
                if *on {
                    projects.push(project.clone());
                }
                if self.keep(ledger)
                    && let Some(sync) = &mut self.sync
                {
                    let _ = sync.share(*key, self.kept.shared_with(key));
                    self.pump(ledger, *key);
                }
            }
            ConnectedAsk::OpenPairing | ConnectedAsk::Join { .. } => self.asked = true,
            _ => {}
        }
        if let Some(line) = to_program(ask) {
            self.say(line);
        }
    }

    /// The dictionary of dictation as it is now goes to the paired computers. Only where dictation is installed,
    /// and never one that does not open.
    pub fn tell_words(&mut self, ledger: &mut Ledger, voice: Voice) {
        let Some(sync) = &mut self.sync else { return };
        if !voice.installed {
            sync.forget_words();
            return;
        }
        let Ok(words) = voice::words(ledger, &self.data) else { return };
        let (entries, gone) = voice::words_to_send(&words);
        if sync.tell_words(entries, gone).is_ok() {
            self.pump_all(ledger);
        }
    }

    /// What is to be sent to a computer now, as far as there is room.
    pub fn pump(&mut self, ledger: &mut Ledger, peer: Bytes32) {
        let Some(sync) = &mut self.sync else { return };
        if !self.online.contains(&peer) || self.cut.contains(&peer) {
            return;
        }
        let room = ROOM.saturating_sub(self.waiting.get(&peer).map_or(0, |w| w.values().sum()));
        if room == 0 {
            return; // more when [`FromProgram::Sent`] comes
        }
        match sync.poll(ledger, peer, room, Instant::now()) {
            Ok((messages, notices)) => {
                self.notices.extend(notices.into_iter().map(|n| (peer, n)));
                for message in messages {
                    self.number += 1;
                    let size = message.write().map_or(0, |m| m.len());
                    self.waiting.entry(peer).or_default().insert(self.number, size);
                    self.out.push(ToProgram::Send { to: peer, number: self.number, message });
                }
            }
            Err(trouble) => self.trouble(peer, trouble),
        }
    }

    pub fn pump_all(&mut self, ledger: &mut Ledger) {
        let online: Vec<Bytes32> = self.online.iter().copied().collect();
        for peer in online {
            self.pump(ledger, peer);
        }
    }

    fn trouble(&mut self, peer: Bytes32, trouble: Trouble) {
        if let Trouble::Peer(_) = trouble {
            // There is no word to the program for ending one connection: nothing more of it counts.
            self.cut.insert(peer);
            if let Some(sync) = &mut self.sync {
                sync.disconnected(peer);
            }
            self.problem = Some(Problem::Peer(peer));
        }
    }

    /// A line of the program. `ledger` should be up to date.
    pub fn heard(&mut self, ledger: &mut Ledger, page: &mut ConnectedPage, voice: Voice, said: FromProgram) -> Heard {
        let mut heard = Heard::default();
        if matches!(said, FromProgram::PairingOpen { .. } | FromProgram::Agree { .. } | FromProgram::Paired { .. } | FromProgram::PairingFailed { .. }) {
            self.asked = false;
        }
        match said {
            FromProgram::Talks { version } => {
                self.helper_v2 = version >= 2;
                if self.helper_v2 {
                    self.out.push(ToProgram::Here { names: own_local_names(), tailscale: self.tailscale });
                    for (key, at) in self.addresses.clone() {
                        if !at.is_empty() && self.kept.computers.iter().any(|c| c.key == key) {
                            self.out.push(ToProgram::Addresses { key, at });
                        }
                    }
                }
            }
            FromProgram::Peer { key, commands } => {
                if let Some(sync) = &mut self.sync
                    && self.kept.computers.iter().any(|c| c.key == key)
                {
                    let _ = sync.set_peer_commands(key, commands);
                    self.pump(ledger, key);
                }
            }
            FromProgram::Addresses { key, at } => {
                if self.kept.computers.iter().any(|c| c.key == key) {
                    self.addresses.insert(key, at);
                    if !self.addresses_locked {
                        let _ = keep_addresses(ledger, &self.data, &self.addresses);
                    }
                }
            }
            FromProgram::Ready { key, new_key, listens } => {
                if let Some(new_key) = new_key {
                    // Kept before anything is paired, or nothing that is paired later could be used again.
                    self.kept.key = Some(new_key);
                    if !self.keep(ledger) {
                        heard.end = true;
                        return heard;
                    }
                }
                self.listens = listens;
                let mut sync = Connected::new(&self.data, key);
                for computer in &self.kept.computers {
                    if let Err(e) = sync.add(ledger, computer.key, self.kept.shared_with(&computer.key)) {
                        self.problem = Some(Problem::NotStarted(e.to_string()));
                    }
                }
                self.sync = Some(sync);
                self.ready = true;
                self.threads_stale = true;
                self.out.append(&mut self.held);
                self.tell_words(ledger, voice);
            }
            FromProgram::PairingOpen { pin, .. } => page.pairing = Pairing::Showing { pin: pin.reveal().to_owned().into(), address: address_of(self.listens).into() },
            FromProgram::Agree { number, name, signs } => page.pairing = Pairing::Agree { number, name: name.into(), signs: signs.into() },
            FromProgram::Paired { computer } => {
                let key = computer.key;
                self.kept.computers.retain(|c| c.key != key);
                self.kept.computers.push(computer);
                if self.keep(ledger) {
                    if let Some(sync) = &mut self.sync {
                        let _ = sync.add(ledger, key, self.kept.shared_with(&key));
                    }
                } else {
                    // What cannot be kept is not paired: on the next start it would be a stranger.
                    self.kept.computers.retain(|c| c.key != key);
                    self.say(ToProgram::Revoke { key });
                }
                page.pairing = Pairing::Closed;
                self.threads_stale = true;
            }
            FromProgram::PairingFailed { why, open, claimed } => {
                // The same PIN still counts: it stays, and the other computer says what went wrong.
                if !(open && matches!(page.pairing, Pairing::Showing { .. })) {
                    page.pairing = Pairing::Failed { why, claimed };
                }
            }
            FromProgram::Connected { key, .. } => {
                if let Some(sync) = self.sync.as_mut().filter(|_| self.kept.computers.iter().any(|c| c.key == key)) {
                    let _ = sync.connected(key);
                    self.cut.remove(&key);
                    self.waiting.remove(&key);
                    self.online.insert(key);
                    self.threads_stale = true;
                    self.pump(ledger, key);
                }
            }
            FromProgram::Disconnected { key, why } => {
                if let Some(sync) = &mut self.sync {
                    sync.disconnected(key);
                }
                self.online.remove(&key);
                self.waiting.remove(&key);
                self.threads_stale = true;
                if why == Why::TailscaleOff {
                    self.problem = Some(Problem::TailscaleOff(key));
                }
            }
            FromProgram::Got { from, message } => {
                if self.cut.contains(&from) {
                    return heard;
                }
                let Some(sync) = &mut self.sync else { return heard };
                match sync.got(ledger, from, message) {
                    Ok(notices) => {
                        for notice in notices {
                            match notice {
                                Notice::Words { entries, gone } => {
                                    if let Ok(Some(words)) = voice::take_words(ledger, &self.data, voice, entries, gone) {
                                        // Merged and sealed with this ledger's key; the others get the result.
                                        let (entries, gone) = voice::words_to_send(&words);
                                        let _ = sync.tell_words(entries, gone);
                                        heard.words = true;
                                    }
                                }
                                Notice::DoStop { number, thread, turn } => {
                                    let existing = self.receipts.as_mut().and_then(|r| r.begin(from, number).ok().flatten());
                                    if let Some(state) = existing {
                                        let _ = sync.answer_done(from, number, state.to_outcome());
                                    } else {
                                        self.notices.push((from, Notice::DoStop { number, thread, turn }));
                                    }
                                }
                                Notice::HowAsked { number } => {
                                    let outcome = self.receipts.as_ref().and_then(|r| r.get(from, number)).map_or(Outcome::NotFound, ReceiptState::to_outcome);
                                    let _ = sync.answer_done(from, number, outcome);
                                }
                                other => self.notices.push((from, other)),
                            }
                        }
                    }
                    Err(trouble) => self.trouble(from, trouble),
                }
                self.pump_all(ledger);
            }
            FromProgram::Sent { to, number } | FromProgram::NotSent { to, number } => {
                if let Some(waiting) = self.waiting.get_mut(&to) {
                    waiting.remove(&number);
                }
                self.pump(ledger, to);
            }
            FromProgram::Failed { why } => {
                self.problem = Some(Problem::Stopped(why));
                heard.end = true;
            }
        }
        self.fill(ledger, page);
        heard
    }

    /// The paired computers on the page, as they are kept.
    pub fn fill(&self, ledger: &Ledger, page: &mut ConnectedPage) {
        page.computers = self
            .kept
            .computers
            .iter()
            .map(|c| {
                let (written_here, written_there) = self.sync.as_ref().and_then(|s| s.writers(ledger, c.key).ok()).unwrap_or_default();
                let shared = self.kept.shared_with(&c.key).into_iter().map(|p| p.0).collect();
                Paired { key: c.key, name: c.name.clone().into(), connected: self.online.contains(&c.key), written_here, written_there, shared }
            })
            .collect();
    }

    pub fn take_out(&mut self) -> Vec<ToProgram> {
        std::mem::take(&mut self.out)
    }

    pub fn any_online(&self) -> bool {
        self.online.iter().any(|k| !self.cut.contains(k))
    }

    pub fn is_online(&self, key: &Bytes32) -> bool {
        self.online.contains(key) && !self.cut.contains(key)
    }

    /// The threads of the paired computers that are not in `ledger`, each with its computer's name. A private one
    /// is never sent; one that says it is, is left out all the same.
    pub fn threads(&self, ledger: &Ledger) -> Vec<ThreadThere> {
        let Some(sync) = &self.sync else { return Vec::new() };
        let mut all = Vec::new();
        for computer in &self.kept.computers {
            let Some(copy) = sync.copy_of(computer.key) else { continue };
            let Ok(projects) = copy.projects() else { continue };
            for project in projects {
                for thread in copy.threads(&project.id, false).unwrap_or_default() {
                    if thread.private || ledger.thread(&thread.id).is_ok_and(|t| t.is_some()) {
                        continue; // the one here stands for it
                    }
                    all.push(ThreadThere { peer: computer.key, computer: computer.name.clone().into(), project: project.name.clone(), thread });
                }
            }
        }
        all
    }

    /// The text of the answer that runs here in `thread`, or none when it ended, for every connected computer
    /// that has the thread.
    pub fn live(&mut self, ledger: &mut Ledger, thread: &ThreadId, now: Option<(&TurnId, &str)>) {
        let online: Vec<Bytes32> = self.online.iter().filter(|k| !self.cut.contains(*k)).copied().collect();
        for peer in online {
            if let Some(sync) = &mut self.sync {
                let _ = sync.live(ledger, peer, thread, now);
            }
            self.pump(ledger, peer);
        }
    }

    /// When [`Connected::poll`] has to be called although nothing happened: only while "Continue here" waits.
    pub fn next_look(&self) -> Option<Instant> {
        let sync = self.sync.as_ref()?;
        self.online.iter().filter_map(|k| sync.next_look(*k)).min()
    }
}

/// The program, and what the window knows of it.
#[derive(Default)]
pub(super) struct Running {
    /// Counts the programs, so that nothing of an ended one counts.
    pub number: u64,
    pub runner: Option<Runner>,
    pub process: Option<Process>,
    /// None before Settings were opened.
    pub installed: Option<bool>,
    pub start: Option<Start>,
    /// The one look that [`Runner::next_look`] asks for, while a handover waits. Letting go of it cancels it.
    pub look: Option<(Instant, Task<()>)>,
    /// When the text of each running answer here went out last: at most 10 times a second.
    pub live_at: HashMap<ThreadId, Instant>,
}

/// What the program said, until the window takes it.
#[derive(Default)]
struct Post {
    said: VecDeque<Option<FromProgram>>,
    waits: Option<Waker>,
}

impl Shell {
    fn connected_problem(&mut self, problem: Problem) {
        let l = self.language();
        let name = |key: Bytes32| self.connected.computers.iter().find(|p| p.key == key).map_or_else(|| key.to_string(), |p| p.name.to_string());
        self.connected.said = Some(match problem {
            Problem::Stopped(why) => l.with("connected.stopped", "reason", &l.t(match why {
                Why::CannotListen => "connected.stop.cannot_listen",
                Why::BadStart | Why::OtherVersion => "connected.stop.bad_start",
                _ => "connected.stop.ended",
            })),
            Problem::NotStarted(reason) => l.with("connected.stopped", "reason", &reason),
            Problem::Locked => l.t("connected.locked"),
            Problem::CannotKeep(reason) => l.with("connected.cannot_keep", "reason", &reason),
            Problem::Peer(key) => l.with("connected.peer", "name", &name(key)),
            Problem::TailscaleOff(key) => l.with("connected.tailscale.stopped", "name", &name(key)),
            Problem::NotOn => l.t("connected.turn_on"),
        });
    }

    /// After the first frame, when it is on: the program starts only when computers are paired.
    pub(super) fn connected_at_start(&mut self, cx: &mut Context<Self>) {
        let Some(data) = self.data_folder().filter(|_| self.settings.connected.on) else { return };
        if !kept_file(&data).is_file() {
            return;
        }
        match read_kept(&self.ledger, &data) {
            Ok(kept) if may_run(true, is_installed(&data), kept.is_paired(), false) => self.start_connected(kept, cx),
            Ok(_) => {}
            Err(_) => self.connected_problem(Problem::Locked),
        }
    }

    /// Settings were opened: whether it is installed, and the paired computers as they are kept. A program whose
    /// files are gone is ended.
    pub(super) fn look_at_connected(&mut self) {
        let Some(data) = self.data_folder() else { return };
        let installed = is_installed(&data);
        self.connected.running.installed = Some(installed);
        if !installed && self.connected.running.runner.is_some() {
            self.stop_connected();
        }
        if let Some(runner) = self.connected.running.runner.take() {
            runner.fill(&self.ledger, &mut self.connected);
            self.connected.running.runner = Some(runner);
        } else if kept_file(&data).is_file() {
            match read_kept(&self.ledger, &data) {
                Ok(kept) => Runner::new(&data, kept, None).fill(&self.ledger, &mut self.connected),
                Err(_) => self.connected_problem(Problem::Locked),
            }
        }
    }

    /// Takes what the person asked for on the page.
    pub(super) fn connected_asks(&mut self, cx: &mut Context<Self>) {
        // Without a folder there is nothing to run them with; they wait.
        let Some(data) = self.data_folder() else { return };
        let asks = std::mem::take(&mut self.connected.asks);
        let mut for_program = Vec::new();
        for ask in asks {
            match ask {
                ConnectedAsk::TurnOn(on) => self.turn_connected(on, cx),
                ConnectedAsk::Tailscale(on) => self.turn_tailscale(on, cx),
                ConnectedAsk::Revoke(_) | ConnectedAsk::Share { .. } => {
                    // Kept at once, with the program or without.
                    if let Some(runner) = &mut self.connected.running.runner {
                        runner.ask(&mut self.ledger, &ask);
                    } else {
                        match read_kept(&self.ledger, &data) {
                            Ok(kept) => {
                                let mut runner = Runner::new(&data, kept, None);
                                runner.ask(&mut self.ledger, &ask);
                                runner.fill(&self.ledger, &mut self.connected);
                                if let Some(problem) = runner.problem {
                                    self.connected_problem(problem);
                                }
                            }
                            Err(_) => self.connected_problem(Problem::Locked),
                        }
                    }
                }
                ask => for_program.push(ask),
            }
        }
        if !for_program.is_empty() && self.connected.running.runner.is_none() {
            let installed = is_installed(&data);
            self.connected.running.installed = Some(installed);
            if !may_run(self.settings.connected.on, installed, false, true) {
                self.connected.pairing = Pairing::Closed;
                self.connected_problem(Problem::NotOn);
                return cx.notify();
            }
            match read_kept(&self.ledger, &data) {
                Ok(kept) => {
                    self.connected.asks = for_program.clone(); // for where it listens
                    self.start_connected(kept, cx);
                    self.connected.asks.clear();
                }
                Err(_) => {
                    self.connected.pairing = Pairing::Closed;
                    self.connected_problem(Problem::Locked);
                    return cx.notify();
                }
            }
        }
        // A PIN is shown only where the program listens: one that does not is started anew.
        if for_program.contains(&ConnectedAsk::OpenPairing) && self.connected.running.runner.as_ref().is_some_and(|r| !r.is_listening()) {
            let kept = self.connected.running.runner.as_ref().map(|r| r.kept.clone()).unwrap_or_default();
            self.stop_connected();
            self.connected.asks = vec![ConnectedAsk::OpenPairing];
            self.start_connected(kept, cx);
            self.connected.asks.clear();
        }
        if let Some(runner) = &mut self.connected.running.runner {
            for ask in &for_program {
                runner.ask(&mut self.ledger, ask);
            }
        }
        self.connected_said(cx);
    }

    fn turn_connected(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.connected.on = on;
        self.save_settings();
        if on {
            self.connected_at_start(cx);
        } else {
            self.stop_connected();
        }
    }

    fn turn_tailscale(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.connected.tailscale = on;
        self.save_settings();
        if let Some(runner) = &mut self.connected.running.runner {
            runner.ask(&mut self.ledger, &ConnectedAsk::Tailscale(on));
        }
        self.connected_said(cx);
    }

    /// Tells `karya-connected` that the window came to the front or the network may have changed (C3).
    pub(super) fn connected_nudge(&mut self, cx: &mut Context<Self>) {
        if let Some(runner) = &mut self.connected.running.runner {
            runner.nudge();
            self.connected_said(cx);
        }
    }

    /// Starts the program, with what is kept and what the person asked for now.
    fn start_connected(&mut self, kept: Kept, cx: &mut Context<Self>) {
        let Some(data) = self.data_folder() else { return };
        let at = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), PORT);
        let listen = listens(&kept, &self.connected.asks).then_some(at);
        let mut runner = Runner::new(&data, kept, listen);
        runner.tailscale = self.settings.connected.tailscale;
        runner.load_addresses(&self.ledger);
        let running = &mut self.connected.running;
        running.number += 1;
        let number = running.number;
        running.runner = Some(runner);
        let post: Arc<Mutex<Post>> = Arc::default();
        let to = post.clone();
        let said: Said = Box::new(move |said| {
            let Ok(mut post) = to.lock() else { return };
            post.said.push_back(said);
            if let Some(waits) = post.waits.take() {
                waits.wake();
            }
        });
        let start = running.start.clone().unwrap_or_else(|| Arc::new(start));
        let path = program(&data);
        let started = cx.background_executor().spawn(async move { start(&path, said).map(|p| (p, computer_name())) });
        cx.spawn(async move |this, cx| {
            let started = started.await;
            let going_on = this.update(cx, |this, cx| {
                if this.connected.running.number != number {
                    return false; // ended meanwhile
                }
                match started {
                    Ok((process, name)) => {
                        if let Some(runner) = &this.connected.running.runner {
                            process.tell(&runner.start_line(name));
                        }
                        this.connected.running.process = Some(process);
                        true
                    }
                    Err(e) => {
                        this.stop_connected();
                        this.connected_problem(Problem::NotStarted(e.to_string()));
                        cx.notify();
                        false
                    }
                }
            });
            if !matches!(going_on, Ok(true)) {
                return;
            }
            loop {
                let said = std::future::poll_fn(|task| {
                    let Ok(mut post) = post.lock() else { return Poll::Ready(None) };
                    match post.said.pop_front() {
                        Some(said) => Poll::Ready(said),
                        None => {
                            post.waits = Some(task.waker().clone());
                            Poll::Pending
                        }
                    }
                })
                .await;
                let last = said.is_none();
                let ours = this.update(cx, |this, cx| {
                    let ours = this.connected.running.number == number;
                    if ours {
                        this.connected_heard(said, cx);
                    }
                    ours
                });
                if last || !matches!(ours, Ok(true)) {
                    return;
                }
            }
        })
        .detach();
    }

    fn connected_heard(&mut self, said: Option<FromProgram>, cx: &mut Context<Self>) {
        let Some(said) = said else {
            // It ended by itself: what it said last is on the page.
            self.stop_connected();
            return cx.notify();
        };
        // What another app of this computer wrote is shown, and goes along.
        let news = self.ledger.refresh();
        if self.ok(news) == Some(true) {
            self.read_along();
        }
        let voice = self.settings.voice;
        let Some(mut runner) = self.connected.running.runner.take() else { return };
        let heard = runner.heard(&mut self.ledger, &mut self.connected, voice, said);
        self.connected.running.runner = Some(runner);
        if heard.words {
            self.read_own_words();
        }
        if heard.end {
            let problem = self.connected.running.runner.as_mut().and_then(|r| r.problem.take());
            self.stop_connected();
            if let Some(problem) = problem {
                self.connected_problem(problem);
            }
            return cx.notify();
        }
        self.connected_said(cx);
    }

    /// Says to the program what collected, shows what went wrong, and ends a program that nothing needs any more.
    pub(super) fn connected_said(&mut self, cx: &mut Context<Self>) {
        // What came for the window first: it may ask for more to be said.
        for _ in 0..8 {
            let Some(runner) = &mut self.connected.running.runner else { break };
            let notices = std::mem::take(&mut runner.notices);
            let stale = std::mem::take(&mut runner.threads_stale);
            if notices.is_empty() && !stale {
                break;
            }
            self.connected_notices(notices, stale, cx);
        }
        self.connected_look_later(cx);
        let page = &mut self.connected;
        let Some(runner) = &mut page.running.runner else { return cx.notify() };
        let lines = runner.take_out();
        let problem = runner.problem.take();
        let needed = still_needed(runner.kept.is_paired(), &page.pairing) || runner.held_any();
        if let Some(process) = &page.running.process {
            for line in &lines {
                process.tell(line);
            }
        }
        let running = page.running.process.is_some();
        if let Some(problem) = problem {
            self.connected_problem(problem);
        }
        if !needed && running {
            self.stop_connected();
        }
        cx.notify();
    }

    /// The window looks at the ledger: what is new goes to the computers that are connected.
    pub(super) fn connected_look(&mut self, cx: &mut Context<Self>) {
        let Some(runner) = self.connected.running.runner.as_mut().filter(|r| !r.online.is_empty()) else { return };
        runner.pump_all(&mut self.ledger);
        if !runner.out.is_empty() || !runner.notices.is_empty() {
            self.connected_said(cx);
        }
    }

    /// The dictionary of dictation changed here.
    pub(super) fn connected_words(&mut self, cx: &mut Context<Self>) {
        let voice = self.settings.voice;
        let Some(runner) = &mut self.connected.running.runner else { return };
        runner.tell_words(&mut self.ledger, voice);
        self.connected_said(cx);
    }

    /// Ends the program: its input ends, and it ends with it. Pairing that ran ends; what is kept stays.
    pub(super) fn stop_connected(&mut self) -> Option<Receiver<()>> {
        let running = &mut self.connected.running;
        running.number += 1;
        running.runner = None;
        let ended = running.process.take().and_then(|mut p| p.ended.take());
        running.look = None;
        for computer in &mut self.connected.computers {
            computer.connected = false;
        }
        // The copies are read through the program's [`Connected`]: without it they are not shown.
        self.connected.threads.clear();
        self.connected.handover = None;
        self.connected.stop_first = false;
        if self.connected.viewing.as_ref().is_some_and(|v| v.copy.is_some()) {
            self.close_there();
        }
        if still_needed(false, &self.connected.pairing) {
            self.connected.pairing = Pairing::Closed;
        }
        ended
    }

    /// The app quits: the program is ended, and given a moment for it.
    pub(super) fn end_connected(&mut self) {
        wait_for_end(self.stop_connected());
    }

    /// Its files changed in Extensions (installed, another version, uninstalled): the page reads them again, and
    /// a program that was ended for it starts again if it is still wanted.
    pub(super) fn connected_after_change(&mut self, cx: &mut Context<Self>) {
        self.look_at_connected();
        if self.connected.running.runner.is_none() {
            self.connected_at_start(cx);
        }
    }
}

/// Waits a moment for a program that was told to end: Windows keeps the file of one that runs.
pub(super) fn wait_for_end(ended: Option<Receiver<()>>) {
    if let Some(ended) = ended {
        let _ = ended.recv_timeout(ENDS + Duration::from_millis(500));
    }
}

impl Runner {
    /// Something was asked that the program has not answered yet.
    fn held_any(&self) -> bool {
        !self.held.is_empty() || self.asked
    }
}

#[cfg(test)]
#[path = "connected_test.rs"]
mod tests;
