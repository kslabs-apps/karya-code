//! The person's own git, for what helpers change: a copy of the project's last commit to work in, and the
//! way of the changes back. Nothing of the repository's own that runs programs (hooks) is used.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::provider::{find, no_window};

pub(crate) struct Repository {
    root: PathBuf,
    /// The project's folder inside it.
    inside: PathBuf,
}

/// A worktree on a branch of its own.
pub(crate) struct Copy {
    root: PathBuf,
    pub branch: String,
    /// The project's folder in the copy.
    pub folder: PathBuf,
    whole: PathBuf,
}

/// What a helper changed, kept on its branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Change {
    pub branch: String,
    /// `git diff --stat`.
    pub files: String,
    pub diff: String,
}

/// Git reads the list of all copies when it makes or removes one, or deletes a branch, and fails when another git
/// changes that list meanwhile. Helpers start and end together, so they take turns.
pub(crate) fn copies() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn git(folder: &Path, arguments: &[&str]) -> io::Result<String> {
    let program = find("git", &[]).ok_or_else(|| io::Error::other("git is not on this computer"))?;
    let mut command = Command::new(program);
    no_window(&mut command);
    for of_another in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR", "GIT_OBJECT_DIRECTORY", "GIT_PREFIX"] {
        command.env_remove(of_another);
    }
    let own = ["core.hooksPath=/nowhere/karya", "core.fsmonitor=false", "core.longpaths=true", "commit.gpgsign=false", "user.name=Karya Code", "user.email=karya@localhost"];
    command.args(own.iter().flat_map(|c| ["-c", c])).args(arguments);
    let done = command.current_dir(folder).env("GIT_TERMINAL_PROMPT", "0").stdin(Stdio::null()).output()?;
    if done.status.success() {
        return Ok(String::from_utf8_lossy(&done.stdout).into_owned());
    }
    Err(io::Error::other(String::from_utf8_lossy(&done.stderr).trim().to_owned()))
}

impl Repository {
    /// The repository a project's folder is in, when it has a commit.
    pub fn of(folder: &Path) -> io::Result<Repository> {
        let said = git(folder, &["rev-parse", "--show-toplevel", "--show-prefix", "--verify", "HEAD"])?;
        let mut lines = said.lines();
        let mut next = || PathBuf::from(lines.next().unwrap_or_default());
        Ok(Repository { root: next(), inside: next() })
    }

    /// Makes `to`, with the last commit in it. What the person has not committed is not there.
    pub fn copy(&self, to: &Path, branch: &str) -> io::Result<Copy> {
        let path = to.to_str().ok_or_else(|| io::Error::other("the folder's name is no Unicode text"))?;
        let turn = copies();
        // Copies of a run that crashed are gone from the disk; git forgets them here.
        git(&self.root, &["worktree", "prune"])?;
        git(&self.root, &["worktree", "add", "--quiet", "-b", branch, path, "HEAD"])?;
        drop(turn);
        let copy = Copy { root: self.root.clone(), branch: branch.into(), folder: to.join(&self.inside), whole: to.into() };
        // A folder that is not in the last commit has nothing to work on.
        if copy.folder.is_dir() { Ok(copy) } else { Err(io::Error::other("this folder is not in the last commit")) }
    }

    /// Puts a change into the person's files, whole or not at all. It is not committed: that is the person's.
    pub fn apply(&self, change: &Change, room: &Path) -> io::Result<()> {
        let file = room.join("change.diff");
        std::fs::write(&file, &change.diff)?;
        let done = git(&self.root, &["apply", "--whitespace=nowarn", &file.to_string_lossy()]);
        let _ = std::fs::remove_file(file);
        done?;
        // The change is in the files now. A branch that stays does no harm.
        let _turn = copies();
        let _ = git(&self.root, &["branch", "--quiet", "-D", &change.branch]);
        Ok(())
    }
}

impl Copy {
    /// Commits what was changed to the copy's branch; none when nothing was.
    pub fn keep(&mut self, title: &str) -> io::Result<Option<Change>> {
        git(&self.whole, &["add", "--all"])?;
        if git(&self.whole, &["status", "--porcelain"])?.is_empty() {
            return Ok(None);
        }
        git(&self.whole, &["commit", "--quiet", "--no-verify", "-m", title])?;
        let diff = |how: &str| git(&self.whole, &["diff", how, "--no-color", "--no-ext-diff", "--no-textconv", "HEAD~1", "HEAD"]);
        let change = Change { branch: std::mem::take(&mut self.branch), files: diff("--stat")?, diff: diff("--binary")? };
        Ok(Some(change))
    }
}

impl Drop for Copy {
    /// The copy goes. Its branch stays only when there is a change on it.
    fn drop(&mut self) {
        let _turn = copies();
        let _ = git(&self.root, &["worktree", "remove", "--force", &self.whole.to_string_lossy()]);
        if !self.branch.is_empty() {
            let _ = git(&self.root, &["branch", "--quiet", "-D", &self.branch]);
        }
    }
}
