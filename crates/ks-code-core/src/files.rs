//! What the window's Files view shows (`specs/files.md`): one level of a project's folder, the beginning of a
//! file, and where its git stands. Everything reads from the disk, so never on the window's thread. Nothing
//! outside the project is shown, also not behind a link.

use std::collections::HashSet;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use crate::git::git;
use crate::lookup::inside;

/// Strips Windows extended-length (`\\?\`) and UNC verbatim (`\\?\UNC\`) path prefixes so
/// canonicalized paths match user-facing and previously saved folder paths.
///
/// - `\\?\UNC\server\share\rest` -> `\\server\share\rest`
/// - `\\?\C:\rest` -> `C:\rest`
/// - `\\?\C:/rest` -> `C:/rest`
/// - Device paths and non-verbatim paths are returned unchanged.
pub fn strip_verbatim_prefix(path: &str) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = path.strip_prefix(r"\\?\unc\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        let bytes = rest.as_bytes();
        if bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/')
        {
            rest.to_owned()
        } else {
            path.to_owned()
        }
    } else {
        path.to_owned()
    }
}

/// Normalizes a [`Path`] by stripping any Windows verbatim prefix (`\\?\`, `\\?\UNC\`).
pub fn normalize_path(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    let stripped = strip_verbatim_prefix(&raw);
    if stripped.len() != raw.len() {
        PathBuf::from(stripped)
    } else {
        path.to_path_buf()
    }
}

/// Returns `true` when two folder strings refer to the same path after stripping Windows verbatim prefixes.
pub fn same_folder(a: &str, b: &str) -> bool {
    strip_verbatim_prefix(a) == strip_verbatim_prefix(b)
}

/// Enforces `"Only read"` project folders across file writes and shell commands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WritePolicy {
    pub writable_roots: Vec<PathBuf>,
    pub readonly_roots: Vec<PathBuf>,
    /// True when the project's sealed file could not be read; fails closed (blocks all writes).
    pub deny_all: bool,
}

const SYMLINK_HOPS: usize = 16;

impl WritePolicy {
    /// Fail-closed policy used when a project's sealed context file is corrupt or unreadable.
    pub fn deny_all() -> Self {
        Self {
            writable_roots: Vec::new(),
            readonly_roots: Vec::new(),
            deny_all: true,
        }
    }

    pub fn is_active(&self) -> bool {
        self.deny_all || !self.readonly_roots.is_empty()
    }

    /// Returns true if `deny_all` is set or any `"Only read"` root lies inside `working_root`
    /// (meaning `"Allow all file changes"` must NOT be offered).
    pub fn has_readonly_inside(&self, working_root: &Path) -> bool {
        if self.deny_all {
            return true;
        }
        let resolved_work = resolve_for_write(working_root);
        self.readonly_roots.iter().any(|ro| {
            let resolved_ro = resolve_for_write(ro);
            resolved_ro.starts_with(&resolved_work) || ro.starts_with(working_root)
        })
    }

    /// Checks whether a provider `Ask` (`Change` including `also`, or `Command`) violates this
    /// policy before any trust setting or `"allow beforehand"` check runs.
    pub fn check_ask(&self, working_root: Option<&Path>, ask: &crate::provider::Ask) -> Result<(), String> {
        if !self.is_active() {
            return Ok(());
        }
        match ask.kind {
            crate::provider::AskKind::Change => {
                if self.deny_all {
                    return Err("Project settings could not be read; writing is blocked.".into());
                }
                let check_one = |raw: &str| -> Result<(), String> {
                    let trimmed = raw.trim();
                    if trimmed.is_empty() {
                        return Ok(());
                    }
                    let p = Path::new(trimmed);
                    let candidate = if p.is_absolute() {
                        p.to_path_buf()
                    } else if let Some(root) = working_root {
                        root.join(p)
                    } else {
                        p.to_path_buf()
                    };
                    self.check_write_path(&candidate).map_err(|e| e.to_owned())
                };
                check_one(&ask.what)?;
                for extra in &ask.also {
                    check_one(extra)?;
                }
                Ok(())
            }
            crate::provider::AskKind::Command => {
                if self.deny_all {
                    return Err("Project settings could not be read; writing is blocked.".into());
                }
                if let Some(matched) = self.command_targets_readonly(&ask.what) {
                    return Err(format!("This folder is set to Only read: {matched}"));
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Checks whether writing to `target` would touch an `"Only read"` folder.
    ///
    /// Resolves symlinks (including dangling leaf symlinks) and canonicalizes the nearest
    /// existing ancestor for new files so a symlink inside a writable folder pointing into
    /// an `"Only read"` folder is also refused.
    pub fn check_write_path(&self, target: &Path) -> Result<(), &'static str> {
        if self.deny_all {
            return Err("Project settings could not be read; writing is blocked.");
        }
        if self.readonly_roots.is_empty() {
            return Ok(());
        }
        let resolved = resolve_for_write(target);
        for root in &self.readonly_roots {
            let resolved_root = resolve_for_write(root);
            if resolved.starts_with(&resolved_root) || target.starts_with(root) {
                return Err("This folder is set to Only read.");
            }
        }
        Ok(())
    }

    /// Detects shell commands referencing any `"Only read"` folder (literal, canonicalized,
    /// or `~/`-shortened form) and returns `Some(matched_path)` when matched.
    ///
    /// Uses shell/path boundary checks so sibling names (e.g. `/tmp/ro-other`) do not
    /// falsely match `/tmp/ro`.
    pub fn command_targets_readonly(&self, cmd: &str) -> Option<String> {
        if self.deny_all {
            return Some("<project settings unreadable>".into());
        }
        if self.readonly_roots.is_empty() || cmd.trim().is_empty() {
            return None;
        }
        let home = std::env::home_dir();
        let canonical_home = home.as_ref().and_then(|h| h.canonicalize().ok());
        let cmd_norm = cmd.replace('\\', "/");
        let cmd_cmp = if cfg!(windows) { cmd_norm.to_lowercase() } else { cmd_norm };

        for root in &self.readonly_roots {
            let mut candidates: Vec<PathBuf> = vec![root.clone()];
            if let Ok(canon) = root.canonicalize()
                && !candidates.contains(&canon)
            {
                candidates.push(canon);
            }
            let mut needles: Vec<String> = Vec::new();
            for cand in &candidates {
                push_needle(&mut needles, &cand.to_string_lossy());
                for h in [home.as_ref(), canonical_home.as_ref()].into_iter().flatten() {
                    if let Ok(rel) = cand.strip_prefix(h)
                        && !rel.as_os_str().is_empty()
                    {
                        push_needle(&mut needles, &format!("~/{}", rel.to_string_lossy()));
                    }
                }
            }
            for needle in needles {
                if contains_path_token(&cmd_cmp, &needle) {
                    return Some(root.to_string_lossy().into_owned());
                }
            }
        }
        None
    }
}

fn push_needle(needles: &mut Vec<String>, raw: &str) {
    let mut s = raw.replace('\\', "/");
    if s.len() > 1 && !(s.len() == 3 && s.as_bytes()[1] == b':' && s.ends_with('/')) {
        s = s.trim_end_matches('/').to_owned();
    }
    if cfg!(windows) {
        s = s.to_lowercase();
    }
    if !s.is_empty() && !needles.contains(&s) {
        needles.push(s);
    }
}

fn contains_path_token(haystack: &str, needle: &str) -> bool {
    let is_before = |c: char| c.is_whitespace() || matches!(c, '\'' | '"' | '=' | ':' | ';' | '&' | '|' | '(' | '>' | '<' | ',' | '`');
    let is_after = |c: char| c == '/' || c.is_whitespace() || matches!(c, '\'' | '"' | ';' | '&' | '|' | ')' | '>' | '<' | ',' | ':' | '=' | '`');
    let mut offset = 0;
    while let Some(pos) = haystack[offset..].find(needle) {
        let start = offset + pos;
        let end = start + needle.len();
        let before_ok = haystack[..start].chars().next_back().is_none_or(is_before);
        let after_ok = if needle == "/" {
            false
        } else {
            haystack[end..].chars().next().is_none_or(is_after)
        };
        if before_ok && after_ok {
            return true;
        }
        offset = start + needle.chars().next().map_or(1, char::len_utf8);
    }
    false
}

/// Resolves `path` for write-boundary checks:
/// - follows leaf symlinks even when dangling (up to `SYMLINK_HOPS`),
/// - canonicalizes the nearest existing ancestor when the full path does not exist,
/// - lexically normalizes remaining `.` and `..` segments.
fn resolve_for_write(path: &Path) -> PathBuf {
    let mut current = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map_or_else(|_| path.to_path_buf(), |cwd| cwd.join(path))
    };
    for _ in 0..SYMLINK_HOPS {
        if let Ok(canon) = current.canonicalize() {
            return canon;
        }
        match std::fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => match std::fs::read_link(&current) {
                Ok(target) if target.is_absolute() => current = target,
                Ok(target) => {
                    let parent = current.parent().unwrap_or(Path::new(""));
                    current = normalize_lexical(&parent.join(target));
                }
                Err(_) => break,
            },
            _ => break,
        }
    }
    let normalized = normalize_lexical(&current);
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut probe = normalized.as_path();
    loop {
        if let Ok(canon) = probe.canonicalize() {
            let mut out = canon;
            for part in tail.into_iter().rev() {
                out.push(part);
            }
            return out;
        }
        match (probe.parent(), probe.file_name()) {
            (Some(parent), Some(name)) => {
                tail.push(name.to_os_string());
                probe = parent;
            }
            _ => return normalized,
        }
    }
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// More of one folder is counted, not shown.
const MOST: usize = 1000;
/// Of a file only the beginning is read.
const LONGEST: usize = 256 << 10;
/// Never shown: what tools write there is not what a person looks for.
const NOISE: [&str; 10] = [".git", "target", "node_modules", "__pycache__", ".gradle", ".venv", ".idea", ".DS_Store", "Thumbs.db", "desktop.ini"];
/// Names for one run of git: Windows takes no longer command.
const AT_ONCE: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub name: String,
    pub folder: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Level {
    /// Folders first, each kind by name.
    pub items: Vec<Item>,
    /// How many are not among them.
    pub more: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Preview {
    /// `cut`: the file goes on.
    Text { text: String, cut: bool },
    Binary,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitState {
    /// Or the beginning of the commit, when no branch is checked out.
    pub branch: String,
    /// Files of the project that are not committed as they are.
    pub changed: usize,
}

/// One level: `within` is a folder of the project, written with `/`, and empty for the project itself.
pub fn level(project: &Path, within: &str) -> io::Result<Level> {
    let (root, here) = (project.canonicalize()?, inside(project, within)?);
    let mut items = Vec::new();
    for entry in std::fs::read_dir(&here)?.flatten() {
        // A name that is no text could not be asked for again.
        let Ok(name) = entry.file_name().into_string() else { continue };
        if NOISE.contains(&name.as_str()) {
            continue;
        }
        let Ok(kind) = entry.file_type() else { continue };
        let folder = if kind.is_symlink() {
            match entry.path().canonicalize() {
                Ok(to) if to.starts_with(&root) => to.is_dir(),
                _ => continue,
            }
        } else {
            kind.is_dir()
        };
        items.push(Item { name, folder });
    }
    let ignored = ignored(&here, &items);
    items.retain(|i| !ignored.contains(&i.name));
    items.sort_by_cached_key(|i| (!i.folder, i.name.to_lowercase(), i.name.clone()));
    let more = items.len().saturating_sub(MOST);
    items.truncate(MOST);
    Ok(Level { items, more })
}

/// What git ignores here. Nothing, when there is no git.
fn ignored(here: &Path, items: &[Item]) -> HashSet<String> {
    let mut out = HashSet::new();
    for some in items.chunks(AT_ONCE) {
        // `./` keeps a name from being read as an option or a pattern's magic.
        let names: Vec<String> = some.iter().map(|i| format!("./{}", i.name)).collect();
        let mut arguments = vec!["-c", "core.quotePath=false", "check-ignore", "--"];
        arguments.extend(names.iter().map(String::as_str));
        // It also fails when nothing is ignored.
        if let Ok(said) = git(here, &arguments) {
            out.extend(said.lines().filter_map(|n| n.strip_prefix("./")).map(str::to_owned));
        }
    }
    out
}

pub fn preview(project: &Path, path: &str) -> io::Result<Preview> {
    let file: PathBuf = inside(project, path)?;
    if !file.is_file() {
        return Err(io::Error::other("This is not a file."));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(file)?.take(LONGEST as u64 + 1).read_to_end(&mut bytes)?;
    let cut = bytes.len() > LONGEST;
    bytes.truncate(LONGEST);
    if bytes.contains(&0) {
        return Ok(Preview::Binary);
    }
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        // The cut may go through a character.
        Err(e) if cut && e.utf8_error().error_len().is_none() => {
            let good = e.utf8_error().valid_up_to();
            let mut bytes = e.into_bytes();
            bytes.truncate(good);
            String::from_utf8(bytes).map_err(io::Error::other)?
        }
        Err(_) => return Ok(Preview::Binary),
    };
    Ok(Preview::Text { text, cut })
}

/// Only git itself is asked, so it is the same wherever the repository comes from. None without git.
pub fn git_state(project: &Path) -> Option<GitState> {
    // Without the lock it never gets in the way of a commit that runs meanwhile.
    let said = git(project, &["--no-optional-locks", "status", "--porcelain=v2", "--branch", "--untracked-files=all", "--", "."]).ok()?;
    let about = |what: &str| said.lines().find_map(|l| l.strip_prefix("# branch.")?.strip_prefix(what)?.strip_prefix(' '));
    let branch = match about("head")? {
        "(detached)" => about("oid")?.chars().take(7).collect(),
        name => name.to_owned(),
    };
    Some(GitState { branch, changed: said.lines().filter(|l| !l.starts_with('#')).count() })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Place(PathBuf);

    impl Place {
        fn new(name: &str) -> Place {
            let place = std::env::temp_dir().join(format!("ks-code-files-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&place);
            std::fs::create_dir_all(place.join("project")).unwrap();
            Place(place)
        }

        fn project(&self) -> PathBuf {
            self.0.join("project")
        }

        fn put(&self, path: &str, text: impl AsRef<[u8]>) {
            let file = self.project().join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }

        fn names(&self, within: &str) -> Vec<String> {
            level(&self.project(), within).unwrap().items.into_iter().map(|i| if i.folder { i.name + "/" } else { i.name }).collect()
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn folders_come_first_and_noise_not_at_all() {
        let place = Place::new("order");
        for path in ["b.txt", "A.txt", "src/deep/x.rs", "Docs/y.md", "target/debug/z", "node_modules/z", ".env", "-n", "हिन्दी.md"] {
            place.put(path, "x");
        }
        assert_eq!(place.names(""), ["Docs/", "src/", "-n", ".env", "A.txt", "b.txt", "हिन्दी.md"]);
        assert_eq!(place.names("src"), ["deep/"], "one level at a time");
        assert!(level(&place.project(), "gone").is_err() && git_state(&place.project()).is_none());
    }

    #[test]
    fn a_large_folder_is_cut_and_counted() {
        let place = Place::new("large");
        for n in 0..MOST + 3 {
            place.put(&format!("{n:05}"), "");
        }
        let all = level(&place.project(), "").unwrap();
        assert_eq!((all.items.len(), all.more), (MOST, 3));
    }

    #[test]
    fn nothing_outside_the_project_is_shown() {
        let place = Place::new("outside");
        place.put("in/a.txt", "a");
        std::fs::write(place.0.join("secret.txt"), "secret").unwrap();
        for path in ["..", "../secret.txt", "in/../../secret.txt", "/etc/hosts"] {
            assert!(level(&place.project(), path).is_err() && preview(&place.project(), path).is_err(), "{path}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(&place.0, place.project().join("up")).unwrap();
            symlink(place.0.join("secret.txt"), place.project().join("out.txt")).unwrap();
            symlink(place.project().join("in"), place.project().join("same")).unwrap();
            assert_eq!(place.names(""), ["in/", "same/"], "links that lead out are not there");
            assert!(preview(&place.project(), "out.txt").is_err() && level(&place.project(), "up").is_err());
        }
    }

    #[test]
    fn the_beginning_of_a_text_is_read_and_no_binary() {
        let place = Place::new("preview");
        place.put("a.txt", "one\nदो\n");
        place.put("b.bin", [1, 0, 2]);
        place.put("c.txt", [0xff, 0xfe, b'a']);
        place.put("long.txt", format!("a{}", "द".repeat(LONGEST)));
        let read = |path: &str| preview(&place.project(), path).unwrap();
        assert_eq!(read("a.txt"), Preview::Text { text: "one\nदो\n".into(), cut: false });
        assert_eq!((read("b.bin"), read("c.txt")), (Preview::Binary, Preview::Binary));
        let Preview::Text { text, cut: true } = read("long.txt") else { panic!() };
        assert!(text.len() <= LONGEST && text.len() > LONGEST - 4 && text.ends_with('द'));
        assert!(preview(&place.project(), "").is_err());
    }

    #[test]
    fn git_says_the_branch_and_what_changed_whatever_the_host() {
        let place = Place::new("git");
        let run = |words: &[&str]| git(&place.project(), words).unwrap();
        run(&["init", "-q", "-b", "main"]);
        run(&["remote", "add", "origin", "https://bitbucket.example.com/scm/a/b.git"]);
        place.put(".gitignore", "*.log\nout/\n");
        place.put("a.txt", "a");
        assert_eq!(git_state(&place.project()), Some(GitState { branch: "main".into(), changed: 2 }), "before the first commit");
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "first"]);
        place.put("a.txt", "b");
        place.put("new folder/one.txt", "");
        place.put("new folder/two.txt", "");
        place.put("x.log", "");
        place.put("out/y", "");
        assert_eq!(git_state(&place.project()), Some(GitState { branch: "main".into(), changed: 3 }));
        assert_eq!(place.names(""), ["new folder/", ".gitignore", "a.txt"], "what git ignores is not shown");
        run(&["checkout", "-q", "--detach"]);
        assert_eq!(git_state(&place.project()).unwrap().branch, run(&["rev-parse", "HEAD"])[..7]);
        assert_eq!(git_state(&place.project().join("new folder")).unwrap().changed, 2, "only of the project's folder");
    }

    #[test]
    fn write_policy_blocks_readonly_paths_new_files_symlinks_and_commands() {
        let place = Place::new("write-policy");
        let ro = place.0.join("readonly");
        std::fs::create_dir_all(&ro).unwrap();
        std::fs::write(ro.join("keep.txt"), "original").unwrap();
        let policy = WritePolicy {
            writable_roots: vec![place.project()],
            readonly_roots: vec![ro.clone()],
            deny_all: false,
        };

        assert!(policy.check_write_path(&place.project().join("ok.txt")).is_ok());
        assert!(policy.check_write_path(&ro.join("keep.txt")).is_err());
        assert!(policy.check_write_path(&ro.join("deep/new.txt")).is_err());

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(&ro, place.project().join("link_dir")).unwrap();
            symlink(ro.join("keep.txt"), place.project().join("link_file")).unwrap();
            symlink(ro.join("future.txt"), place.project().join("dangling_link")).unwrap();
            assert!(policy.check_write_path(&place.project().join("link_dir/new.txt")).is_err());
            assert!(policy.check_write_path(&place.project().join("link_file")).is_err());
            assert!(policy.check_write_path(&place.project().join("dangling_link")).is_err());
        }

        let ro_str = ro.to_string_lossy();
        assert!(policy.command_targets_readonly(&format!("rm -rf \"{ro_str}/keep.txt\"")).is_some());
        assert!(policy.command_targets_readonly(&format!("echo hi > {ro_str}/new.txt")).is_some());
        assert!(policy.command_targets_readonly(&format!("ls {ro_str}-other")).is_none(), "sibling folder must not match");
        assert!(policy.command_targets_readonly("echo hello > ok.txt").is_none());
    }

    #[test]
    fn strip_verbatim_prefix_normalizes_drive_and_unc_paths() {
        assert_eq!(strip_verbatim_prefix(r"C:\work\proj"), r"C:\work\proj");
        assert_eq!(strip_verbatim_prefix(r"\\?\C:\work\proj"), r"C:\work\proj");
        assert_eq!(strip_verbatim_prefix(r"\\?\UNC\srv\share\proj"), r"\\srv\share\proj");
        assert_eq!(strip_verbatim_prefix(r"\\srv\share\proj"), r"\\srv\share\proj");
        assert_eq!(strip_verbatim_prefix("/work/proj"), "/work/proj");
        assert_eq!(strip_verbatim_prefix(r"\\?\GLOBALROOT\Device\Harddisk0"), r"\\?\GLOBALROOT\Device\Harddisk0");

        assert!(same_folder(r"C:\work\proj", r"\\?\C:\work\proj"));
        assert!(same_folder(r"\\?\C:\work\proj", r"C:\work\proj"));
        assert!(same_folder(r"\\?\UNC\srv\share\proj", r"\\srv\share\proj"));
        assert!(!same_folder(r"C:\work\proj", r"C:\work\other"));

        assert_eq!(normalize_path(Path::new(r"\\?\C:\work\proj")), PathBuf::from(r"C:\work\proj"));
        assert_eq!(normalize_path(Path::new(r"\\?\UNC\srv\share\proj")), PathBuf::from(r"\\srv\share\proj"));
        assert_eq!(normalize_path(Path::new("/work/proj")), PathBuf::from("/work/proj"));
    }
}
