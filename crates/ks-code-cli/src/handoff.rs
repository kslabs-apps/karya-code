//! How the window and the `karya` command find each other (`specs/cli.md`): links to a thread, and a small
//! file by which a second start asks the window that is open to show one.

use std::io;
use std::path::Path;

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

/// Opens the system's own terminal with the command in this thread.
pub fn open_terminal(data: &Path, project: Option<&str>, thread: &ThreadId) -> io::Result<()> {
    open_in_terminal(data, project, thread, None)
}

/// Opens a specific terminal (Agni Forge first when available) with `karya --resume <id>`.
pub fn open_in_terminal(data: &Path, project: Option<&str>, thread: &ThreadId, terminal_id: Option<&str>) -> io::Result<()> {
    let program = std::env::current_exe()?;
    let folder = project.map(Path::new).filter(|f| f.is_dir()).unwrap_or(data);
    let terminals: Vec<_> = ks_code_core::door::available_terminals()
        .into_iter()
        .filter(|t| {
            t.id != "agni-forge"
                || t.path
                    .as_deref()
                    .is_some_and(ks_code_core::door::agni_forge_supports_command)
        })
        .collect();
    let chosen = terminals
        .iter()
        .find(|t| terminal_id.is_some_and(|id| t.id == id))
        .or_else(|| terminals.first())
        .cloned();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_CONSOLE: u32 = 0x10;
        let command = program.with_file_name(format!("{COMMAND}.exe"));
        if let Some(term) = chosen
            && let Some(exe) = term.path
        {
            let spawned = match term.id {
                "windows-terminal" => std::process::Command::new(exe)
                    .args(["-d", &folder.to_string_lossy(), &command.to_string_lossy(), "--resume", thread.as_str()])
                    .spawn(),
                "agni-forge" => std::process::Command::new(exe)
                    .args(["--dir", &folder.to_string_lossy(), "--cmd", &command.to_string_lossy(), "--resume", thread.as_str()])
                    .spawn(),
                _ => std::process::Command::new(&command)
                    .args(["--resume", thread.as_str()])
                    .current_dir(folder)
                    .creation_flags(CREATE_NEW_CONSOLE)
                    .spawn(),
            };
            if spawned.is_ok() {
                return Ok(());
            }
        }
        std::process::Command::new(command)
            .args(["--resume", thread.as_str()])
            .current_dir(folder)
            .creation_flags(CREATE_NEW_CONSOLE)
            .spawn()?;
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        // Write a tiny launcher script so no Automation permission is needed to open Terminal.
        let file = data.join("open.command");
        ks_utility::atomic::write_atomic(&file, script(folder, &program, thread).as_bytes())?;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o700))?;
        let mut cmd = std::process::Command::new("/usr/bin/open");
        if let Some(term) = chosen
            && let Some(app_path) = term.path
        {
            cmd.arg("-a").arg(app_path);
        }
        let done = cmd.arg(&file).status()?;
        if !done.success() {
            return Err(io::Error::other(done.to_string()));
        }
    }
    Ok(())
}

/// Installs `~/.local/bin/karya` (or `karya-dev`) symlink on macOS without a password.
pub fn install_mac_cli() -> io::Result<ks_code_core::door::SymlinkInstallResult> {
    let home = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| io::Error::other("no home folder"))?;
    let target_dir = home.join(".local/bin");
    ks_code_core::door::install_mac_cli_symlink(&std::env::current_exe()?, &target_dir, COMMAND)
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
