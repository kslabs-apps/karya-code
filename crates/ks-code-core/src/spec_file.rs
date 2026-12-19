//! The file of a locked spec: `<project>/specs/<name>.md`. The app writes it itself, whole or not at all, always
//! under a name that is free, and never outside the project's folder (`specs/modes.md`).

use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

const FOLDER: &str = "specs";
/// Signs of a name, with its number and without `.md`.
const LONGEST: usize = 60;
/// So many specs of one name are more than a person makes.
const MOST: usize = 999;

pub(crate) struct Written {
    /// As the person sees it and the ledger keeps it, with `/` on every system.
    pub relative: String,
    pub file: PathBuf,
}

/// The name that a spec gets if it is written now. Nothing is made.
pub(crate) fn next_name(project: &Path, text: &str, title: &str) -> io::Result<String> {
    let folder = specs(&project.canonicalize()?, false)?;
    let name = name_of(text, title);
    let free = (1..=MOST).map(|n| numbered(&name, n)).find(|n| folder.as_ref().is_none_or(|f| !is_there(&f.join(n))));
    free.map(|n| format!("{FOLDER}/{n}")).ok_or_else(too_many)
}

/// Writes a spec under the first free name. `date` is `YYYY-MM-DD`.
pub(crate) fn write(project: &Path, text: &str, title: &str, date: &str) -> io::Result<Written> {
    let folder = specs(&project.canonicalize()?, true)?.ok_or(ErrorKind::NotFound)?;
    let name = name_of(text, title);
    for n in 1..=MOST {
        let name = numbered(&name, n);
        let file = folder.join(&name);
        if is_there(&file) {
            continue;
        }
        // This takes the name: whoever comes second finds it taken. What is in the file comes next, at once.
        match OpenOptions::new().write(true).create_new(true).open(&file) {
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
        let beside = folder.join(format!(".{name}.{}.tmp", std::process::id()));
        let said = format!("---\ntype: Specification\nstatus: locked\ndate: {date}\n---\n\n{}\n", text.trim_end());
        if let Err(e) = fill(&beside, &said).and_then(|()| fs::rename(&beside, &file)) {
            let _ = fs::remove_file(&beside);
            let _ = fs::remove_file(&file);
            return Err(e);
        }
        return Ok(Written { relative: format!("{FOLDER}/{name}"), file });
    }
    Err(too_many())
}

fn fill(file: &Path, text: &str) -> io::Result<()> {
    let mut new = OpenOptions::new().write(true).create_new(true).open(file)?;
    new.write_all(text.as_bytes())?;
    new.sync_all()
}

fn too_many() -> io::Error {
    io::Error::other("too many specs have this name")
}

/// Also when it is a link to nothing.
fn is_there(file: &Path) -> bool {
    !matches!(fs::symlink_metadata(file), Err(e) if e.kind() == ErrorKind::NotFound)
}

/// The folder for specs directly in `project`, a real path. A link that leads elsewhere is refused.
fn specs(project: &Path, make: bool) -> io::Result<Option<PathBuf>> {
    let folder = project.join(FOLDER);
    if !is_there(&folder) {
        if !make {
            return Ok(None);
        }
        match fs::create_dir(&folder) {
            // Another app made it in this moment; it is judged below like any other.
            Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(e),
            _ => {}
        }
    }
    let is_folder = fs::symlink_metadata(&folder)?.is_dir();
    let real = folder.canonicalize()?;
    if is_folder && real.parent() == Some(project) { Ok(Some(real)) } else { Err(io::Error::other(format!("\"{FOLDER}\" in the project is a link or no folder"))) }
}

/// From the spec's first heading, else the thread's title: only a-z, 0-9 and single hyphens, so it can
/// name nothing but a file in the folder.
fn name_of(text: &str, title: &str) -> String {
    let heading = text.lines().find_map(|l| l.trim_start().strip_prefix('#')).unwrap_or("");
    let name = [heading, title].into_iter().map(plain).find(|n| !n.is_empty()).unwrap_or_else(|| "spec".into());
    // Windows keeps these for devices, with any ending.
    let device = ["con", "prn", "aux", "nul"].contains(&name.as_str()) || (name.len() == 4 && (name.starts_with("com") || name.starts_with("lpt")) && name.ends_with(|c: char| c.is_ascii_digit()));
    if device { format!("spec-{name}") } else { name }
}

fn plain(text: &str) -> String {
    let words: Vec<String> = text.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_ascii_lowercase).collect();
    shorter(&words.join("-"), LONGEST)
}

/// Cut after a whole word where there is one.
fn shorter(name: &str, most: usize) -> String {
    if name.len() <= most {
        return name.into();
    }
    let cut = if name.as_bytes()[most] == b'-' { most } else { name[..most].rfind('-').unwrap_or(most) };
    name[..cut].into()
}

fn numbered(name: &str, n: usize) -> String {
    if n == 1 {
        return format!("{name}.md");
    }
    let number = format!("-{n}");
    format!("{}{number}.md", shorter(name, LONGEST - number.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Project(PathBuf);

    impl Project {
        fn new(name: &str) -> Project {
            let folder = std::env::temp_dir().join(format!("ks-code-spec-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&folder);
            fs::create_dir_all(folder.join("app")).unwrap();
            Project(folder)
        }

        fn app(&self) -> PathBuf {
            self.0.join("app")
        }
    }

    impl Drop for Project {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn names(folder: &Path) -> Vec<String> {
        let mut all: Vec<String> = fs::read_dir(folder).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
        all.sort();
        all
    }

    #[test]
    fn names_hold_nothing_but_letters_numbers_and_hyphens() {
        for (text, title, name) in [
            ("# Dark mode: switch & save\n## More", "t", "dark-mode-switch-save"),
            ("Intro\n\n## ../../etc/passwd", "t", "etc-passwd"),
            ("# ..\\..\\C:\\Windows", "t", "c-windows"),
            ("# गहरा थीम", "Make it dark", "make-it-dark"),
            ("no heading", "थीम बदलें", "spec"),
            ("# ///", "", "spec"),
            ("# CON", "", "spec-con"),
            ("# com1", "", "spec-com1"),
            ("# company", "", "company"),
        ] {
            assert_eq!(name_of(text, title), name, "{text}");
        }
        for long in ["word ".repeat(40), "x".repeat(200), "ab cdefghij".repeat(12)] {
            let name = name_of(&format!("# {long}"), "");
            for n in [1, 2, MOST] {
                let file = numbered(&name, n);
                let stem = file.strip_suffix(".md").unwrap();
                assert!(stem.len() <= LONGEST && !stem.contains("--") && !stem.starts_with('-') && !stem.ends_with('-'), "{file}");
            }
        }
    }

    #[test]
    fn a_spec_is_written_whole_and_never_over_another_file() {
        let p = Project::new("write");
        let text = "# Dark mode\n\nगहरा थीम। ₹५००\n\n";
        assert_eq!(next_name(&p.app(), text, "").unwrap(), "specs/dark-mode.md");
        assert!(!p.app().join("specs").exists(), "looking makes nothing");
        let first = write(&p.app(), text, "", "2026-12-19").unwrap();
        assert_eq!(first.relative, "specs/dark-mode.md");
        assert_eq!(fs::read_to_string(&first.file).unwrap(), "---\ntype: Specification\nstatus: locked\ndate: 2026-12-19\n---\n\n# Dark mode\n\nगहरा थीम। ₹५००\n");
        fs::write(&first.file, "the person's own words").unwrap();
        assert_eq!(next_name(&p.app(), text, "").unwrap(), "specs/dark-mode-2.md");
        assert_eq!(write(&p.app(), text, "", "2026-12-19").unwrap().relative, "specs/dark-mode-2.md");
        assert_eq!(write(&p.app(), text, "", "2026-12-19").unwrap().relative, "specs/dark-mode-3.md");
        assert_eq!(fs::read_to_string(&first.file).unwrap(), "the person's own words");
        assert_eq!(names(&p.app().join("specs")), ["dark-mode-2.md", "dark-mode-3.md", "dark-mode.md"], "nothing is left beside them");
    }

    #[test]
    fn two_at_once_get_two_names() {
        let p = Project::new("both");
        let app = p.app();
        let mut got: Vec<String> = std::thread::scope(|s| {
            let all: Vec<_> = (0..8).map(|_| s.spawn(|| write(&app, "# A", "", "2026-12-19").unwrap().relative)).collect();
            all.into_iter().map(|t| t.join().unwrap()).collect()
        });
        got.sort();
        got.dedup();
        assert_eq!(got.len(), 8);
        assert!(names(&app.join("specs")).iter().all(|n| fs::read_to_string(app.join("specs").join(n)).unwrap().ends_with("# A\n")));
    }

    #[test]
    fn a_project_that_is_gone_or_has_a_file_there_is_an_error() {
        let p = Project::new("gone");
        assert!(write(&p.0.join("nothing"), "# A", "", "2026-12-19").is_err() && !p.0.join("nothing").exists());
        fs::write(p.app().join("specs"), "a file").unwrap();
        assert!(write(&p.app(), "# A", "", "2026-12-19").is_err() && next_name(&p.app(), "# A", "").is_err());
        assert_eq!(fs::read_to_string(p.app().join("specs")).unwrap(), "a file");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_never_leads_out_of_the_project() {
        use std::os::unix::fs::symlink;
        let p = Project::new("links");
        let outside = p.0.join("outside");
        fs::create_dir(&outside).unwrap();
        symlink(&outside, p.app().join("specs")).unwrap();
        assert!(write(&p.app(), "# A", "", "2026-12-19").is_err());
        assert_eq!(names(&outside), [""; 0]);
        fs::remove_file(p.app().join("specs")).unwrap();
        // A link in place of the file, also to nothing, is a name that is taken.
        fs::create_dir(p.app().join("specs")).unwrap();
        symlink(outside.join("a.md"), p.app().join("specs/a.md")).unwrap();
        assert_eq!(write(&p.app(), "# A", "", "2026-12-19").unwrap().relative, "specs/a-2.md");
        assert_eq!(names(&outside), [""; 0]);
    }
}
