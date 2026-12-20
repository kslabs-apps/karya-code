//! How the window and the `karya` command find each other (`specs/cli.md`): links to a thread, and a small
//! file by which a second start asks the window that is open to show one.

use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use ks_code_core::ledger::ThreadId;

/// `karya://thread/<id>`. The DEV app has its own scheme, so a link never opens the wrong one.
pub const LINK: &str = if cfg!(feature = "dev") { "karya-dev://thread/" } else { "karya://thread/" };

/// The name of the command.
pub const COMMAND: &str = if cfg!(feature = "dev") { "karya-dev" } else { "karya" };

const FILE: &str = "show.txt";

pub fn link(thread: &ThreadId) -> String {
    format!("{LINK}{thread}")
}

/// The thread of a link or a bare id. Anyone can make a link: only what can be an id is taken.
pub fn thread_of(text: &str) -> Option<ThreadId> {
    let id = text.strip_prefix(LINK).unwrap_or(text).trim_end_matches('/');
    (id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))).then(|| ThreadId(id.into()))
}

/// Asks the open window to come to the front, with a thread or as it is.
pub fn ask_to_show(folder: &Path, thread: Option<&ThreadId>) -> io::Result<()> {
    ks_utility::atomic::write_atomic(&folder.join(FILE), thread.map_or("", ThreadId::as_str).as_bytes())
}

/// What was asked since the last look: nothing, the window, or a thread in it.
pub fn asked_to_show(folder: &Path) -> Option<Option<ThreadId>> {
    let file = folder.join(FILE);
    let text = std::fs::read_to_string(&file).ok()?;
    std::fs::remove_file(&file).ok()?;
    Some(thread_of(text.trim()))
}

/// Time and length of what the window looks at before it reads anything: the ledger, its log of writes, and
/// the file of the hand-over. A file that is not there is `None`.
pub struct Watch {
    files: [PathBuf; 3],
    last: [Option<(SystemTime, u64)>; 3],
}

impl Watch {
    pub fn new(folder: &Path, ledger: &str) -> Watch {
        let files = [folder.join(ledger), folder.join(format!("{ledger}-wal")), folder.join(FILE)];
        Watch { files, last: [None; 3] }.started()
    }

    fn started(mut self) -> Watch {
        self.last = self.stamps();
        self
    }

    fn stamps(&self) -> [Option<(SystemTime, u64)>; 3] {
        self.files.each_ref().map(|f| std::fs::metadata(f).ok().map(|m| (m.modified().unwrap_or(SystemTime::UNIX_EPOCH), m.len())))
    }

    /// Whether any of them is not as at the last call.
    pub fn changed(&mut self) -> bool {
        let now = self.stamps();
        std::mem::replace(&mut self.last, now) != now
    }
}

/// Opens the system's own terminal with the command in this thread.
pub fn open_terminal(data: &Path, project: Option<&str>, thread: &ThreadId) -> io::Result<()> {
    let program = std::env::current_exe()?;
    let folder = project.map(Path::new).filter(|f| f.is_dir()).unwrap_or(data);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Windows opens the terminal the person has chosen for a program that needs one.
        const CREATE_NEW_CONSOLE: u32 = 0x10;
        let command = program.with_file_name(format!("{COMMAND}.exe"));
        std::process::Command::new(command).args(["--resume", thread.as_str()]).current_dir(folder).creation_flags(CREATE_NEW_CONSOLE).spawn()?;
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        // Terminal runs a file with this ending. No permission to control Terminal is needed for that.
        let file = data.join("open.command");
        ks_utility::atomic::write_atomic(&file, script(folder, &program, thread).as_bytes())?;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o700))?;
        let done = std::process::Command::new("/usr/bin/open").arg(&file).status()?;
        if !done.success() {
            return Err(io::Error::other(done.to_string()));
        }
    }
    Ok(())
}

#[cfg_attr(windows, allow(dead_code))]
fn script(folder: &Path, program: &Path, thread: &ThreadId) -> String {
    format!("#!/bin/zsh\ncd -- {} && exec -a {COMMAND} {} --resume {thread}\n", quoted(folder), quoted(program))
}

/// One word for a shell, whatever is in it.
fn quoted(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', r"'\''"))
}

/// What a person types once to have the command on macOS. The Windows installer does it by itself.
pub fn setup_line() -> io::Result<String> {
    Ok(format!("sudo mkdir -p /usr/local/bin && sudo ln -sf {} /usr/local/bin/{COMMAND}", quoted(&std::env::current_exe()?)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_id_is_taken_from_a_link() {
        let id = "0123456789abcdef0123456789abcdef";
        assert_eq!(thread_of(&format!("{LINK}{id}")), Some(ThreadId(id.into())));
        assert_eq!(thread_of(&format!("{LINK}{id}/")), thread_of(id));
        for bad in ["", LINK, "karya://run/0123456789abcdef0123456789abcdef", "../../0123456789abcdef0123456789", "0123456789ABCDEF0123456789ABCDEF", "--resume"] {
            assert_eq!(thread_of(bad), None, "{bad}");
        }
    }

    /// The folder's name is the person's, or of a project somebody else made.
    #[cfg(unix)]
    #[test]
    fn no_folder_name_becomes_a_command() {
        let folder = std::env::temp_dir().join(format!("ks-code-it's $(touch bad); {}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let text = script(&folder, Path::new("/bin/echo"), &ThreadId("0123456789abcdef0123456789abcdef".into()));
        let out = std::process::Command::new("/bin/zsh").args(["-c", &text]).output().unwrap();
        assert_eq!(String::from_utf8(out.stdout).unwrap(), "--resume 0123456789abcdef0123456789abcdef\n");
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_watch_sees_only_what_changed() {
        let folder = std::env::temp_dir().join(format!("ks-code-watch-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let mut watch = Watch::new(&folder, "db");
        assert!(!watch.changed() && !watch.changed());
        std::fs::write(folder.join("db-wal"), "a").unwrap();
        assert!(watch.changed() && !watch.changed());
        std::fs::write(folder.join("db-wal"), "ab").unwrap();
        assert!(watch.changed() && !watch.changed());
        ask_to_show(&folder, None).unwrap();
        assert!(watch.changed());
        assert_eq!(asked_to_show(&folder), Some(None));
        assert!(watch.changed() && !watch.changed());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_request_is_taken_once() {
        let folder = std::env::temp_dir().join(format!("ks-code-handoff-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let id = ThreadId("0123456789abcdef0123456789abcdef".into());
        assert_eq!(asked_to_show(&folder), None);
        ask_to_show(&folder, Some(&id)).unwrap();
        assert_eq!((asked_to_show(&folder), asked_to_show(&folder)), (Some(Some(id)), None));
        ask_to_show(&folder, None).unwrap();
        assert_eq!(asked_to_show(&folder), Some(None));
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
