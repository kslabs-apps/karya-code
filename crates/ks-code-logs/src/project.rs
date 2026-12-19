//! The files of a project that the helper reads: what git knows and does not ignore.

use std::path::Path;
use std::process::{Command, Stdio};

use crate::language::Language;

fn git(project: &Path, arguments: &[&str]) -> Option<String> {
    let mut command = Command::new("git");
    command.args(["-c", "core.fsmonitor=false", "-c", "core.quotePath=false"]).args(arguments).current_dir(project).stdin(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000); // no window
    let out = command.output().ok().filter(|o| o.status.success())?;
    String::from_utf8(out.stdout).ok()
}

pub fn files(project: &Path) -> Vec<String> {
    let mut all: Vec<String> = match git(project, &["ls-files", "-z", "--cached", "--others", "--exclude-standard", "--deduplicate"]) {
        Some(all) => all.split('\0').map(str::to_owned).collect(),
        None => walk(project),
    };
    all.retain(|f| Language::of(Path::new(f)).is_some());
    all.sort();
    all
}

/// What is staged for the next commit, with its text.
pub fn staged(project: &Path) -> Option<Vec<(String, String)>> {
    let all = git(project, &["diff", "--cached", "--name-only", "--relative", "-z", "--diff-filter=ACMR"])?;
    let files = all.split('\0').filter(|f| Language::of(Path::new(f)).is_some());
    Some(files.filter_map(|f| Some((f.to_owned(), git(project, &["show", &format!(":./{f}")])?))).collect())
}

fn walk(project: &Path) -> Vec<String> {
    const MOST: usize = 50_000;
    let (mut out, mut next) = (Vec::new(), vec![(project.to_path_buf(), String::new())]);
    while let Some((folder, before)) = next.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(kind) = entry.file_type() else { continue };
            if name.starts_with('.') || matches!(name.as_str(), "node_modules" | "vendor") || out.len() >= MOST {
                continue;
            }
            if kind.is_dir() {
                next.push((entry.path(), format!("{before}{name}/")));
            } else if kind.is_file() {
                out.push(format!("{before}{name}"));
            }
        }
    }
    out
}
