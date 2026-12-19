//! What the window's Files view shows (`specs/files.md`): one level of a project's folder, the beginning of a
//! file, and where its git stands. Everything reads from the disk, so never on the window's thread. Nothing
//! outside the project is shown, also not behind a link.

use std::collections::HashSet;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use crate::git::git;
use crate::lookup::inside;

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
}
