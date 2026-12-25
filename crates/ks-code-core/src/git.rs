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
    /// The commit the task began from (carried across hand-over).
    pub base: String,
    pub branch: String,
    /// The project's folder in the copy.
    pub folder: PathBuf,
    pub(crate) whole: PathBuf,
    /// Whether this branch has at least one commit beyond `base`.
    pub has_commits: bool,
    /// Keep the worktree folder on drop (e.g. when a final checkpoint commit failed).
    pub keep_folder: bool,
}

/// What a helper changed, kept on its branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Change {
    pub branch: String,
    pub base: String,
    /// Commit SHA of the branch head when this change was recorded.
    pub head_sha: String,
    /// `git diff --stat`.
    pub files: String,
    /// Full `--binary` diff, left empty on intermediate checkpoints and loaded when showing or applying.
    pub diff: String,
}

const RECOVERY_COMMIT: &str = "recovered after stop";

/// What `Repository::recover_worktree` found (and committed if dirty) in a leftover worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Recovered {
    pub base: Option<String>,
    pub branch: String,
    pub head_sha: String,
    #[allow(dead_code)]
    pub committed: bool,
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
    let own = [
        "core.hooksPath=/nowhere/karya",
        "core.fsmonitor=false",
        "core.longpaths=true",
        "commit.gpgsign=false",
        "maintenance.auto=false",
        "gc.auto=0",
        "user.name=Karya Code",
        "user.email=karya@localhost",
    ];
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
        let base = git(&self.root, &["rev-parse", "--verify", "HEAD"])?.trim().to_owned();
        let turn = copies();
        // Copies of a run that crashed are gone from the disk; git forgets them here.
        git(&self.root, &["worktree", "prune"])?;
        git(&self.root, &["worktree", "add", "--quiet", "-b", branch, path, &base])?;
        drop(turn);
        let copy = Copy {
            root: self.root.clone(),
            base,
            branch: branch.into(),
            folder: to.join(&self.inside),
            whole: to.into(),
            has_commits: false,
            keep_folder: false,
        };
        // A folder that is not in the last commit has nothing to work on.
        if copy.folder.is_dir() { Ok(copy) } else { Err(io::Error::other("this folder is not in the last commit")) }
    }

    /// Makes `to` on a new `branch` starting from `from_branch`, keeping the original `base` commit.
    pub fn copy_from_branch(&self, to: &Path, branch: &str, from_branch: &str, base: &str, expected_head: Option<&str>) -> io::Result<Copy> {
        let path = to.to_str().ok_or_else(|| io::Error::other("the folder's name is no Unicode text"))?;
        self.verify_branch_at(from_branch, expected_head)?;
        let range = format!("{base}..{from_branch}");
        let has_commits = git(&self.root, &["rev-list", "--count", &range])?.trim().parse::<u64>().unwrap_or(0) > 0;
        let turn = copies();
        git(&self.root, &["worktree", "prune"])?;
        git(&self.root, &["worktree", "add", "--quiet", "-b", branch, path, from_branch])?;
        drop(turn);
        let copy = Copy {
            root: self.root.clone(),
            base: base.into(),
            branch: branch.into(),
            folder: to.join(&self.inside),
            whole: to.into(),
            has_commits,
            keep_folder: false,
        };
        if copy.folder.is_dir() { Ok(copy) } else { Err(io::Error::other("this folder is not in the branch")) }
    }

    /// Reopens an already-kept worktree directory `to` on `branch`, keeping all ignored files
    /// (such as `node_modules`) intact for check retries.
    pub fn reopen_worktree(&self, to: &Path, branch: &str, base: &str, expected_head: Option<&str>) -> io::Result<Copy> {
        let head = self.verify_branch_at(branch, expected_head)?;
        let current = git(to, &["rev-parse", "--abbrev-ref", "HEAD"])?.trim().to_owned();
        if current != branch {
            return Err(io::Error::other(format!("kept folder is on branch {current}, expected {branch}")));
        }
        let range = format!("{base}..{head}");
        let has_commits = git(&self.root, &["rev-list", "--count", &range])?.trim().parse::<u64>().unwrap_or(0) > 0;
        let copy = Copy {
            root: self.root.clone(),
            base: base.into(),
            branch: branch.into(),
            folder: to.join(&self.inside),
            whole: to.into(),
            has_commits,
            keep_folder: true,
        };
        if copy.folder.is_dir() { Ok(copy) } else { Err(io::Error::other("this folder is not in the kept worktree")) }
    }

    /// Top-level git working tree root.
    pub(crate) fn top_level(&self) -> &Path {
        &self.root
    }

    /// Verifies `branch` still exists and, when `expected_head` is set, still points at that exact commit.
    pub fn verify_branch_at(&self, branch: &str, expected_head: Option<&str>) -> io::Result<String> {
        let ref_name = format!("refs/heads/{branch}");
        let head = git(&self.root, &["rev-parse", "--verify", "--quiet", &ref_name])
            .map_err(|_| io::Error::other(format!("the branch {branch} is gone")))?
            .trim()
            .to_owned();
        if let Some(expected) = expected_head
            && head != expected
            && !self.is_recovery_child(&head, expected)
        {
            return Err(io::Error::other(format!(
                "the branch {branch} was changed outside Karya Code (expected {}, found {})",
                short_sha(expected),
                short_sha(&head)
            )));
        }
        Ok(head)
    }

    /// True only when `head` has exactly one parent equal to `expected` and its commit subject is
    /// literally [`RECOVERY_COMMIT`] (i.e., created by another conversation's crash recovery).
    fn is_recovery_child(&self, head: &str, expected: &str) -> bool {
        let Ok(parents) = git(&self.root, &["rev-list", "--parents", "-n", "1", head]) else {
            return false;
        };
        let parts: Vec<&str> = parents.split_whitespace().collect();
        if parts.len() != 2 || parts[0] != head || parts[1] != expected {
            return false;
        }
        git(&self.root, &["show", "-s", "--format=%s", head])
            .is_ok_and(|s| s.trim() == RECOVERY_COMMIT)
    }

    /// `git diff --stat` between `base` and `branch`, verifying `branch` still exists and matches `expected_head`.
    pub fn branch_files(&self, base: &str, branch: &str, expected_head: Option<&str>) -> io::Result<String> {
        self.verify_branch_at(branch, expected_head)?;
        git(&self.root, &["diff", "--stat", "--no-color", "--no-ext-diff", "--no-textconv", base, branch, "--"])
    }

    /// Computes `--stat` and `--binary` diff for `base..branch`, verifying `branch` still exists and matches `expected_head`.
    pub fn diff_branch(&self, base: &str, branch: &str, expected_head: Option<&str>) -> io::Result<Change> {
        let head_sha = self.verify_branch_at(branch, expected_head)?;
        let diff = |how: &str| git(&self.root, &["diff", how, "--no-color", "--no-ext-diff", "--no-textconv", base, branch, "--"]);
        Ok(Change { branch: branch.into(), base: base.into(), head_sha, files: diff("--stat")?, diff: diff("--binary")? })
    }

    /// Commits uncommitted changes in a leftover worktree after a crash and reports its branch and
    /// resulting HEAD commit SHA. Returns `Ok(None)` if `folder` is not a git worktree, and `Err`
    /// if the commit failed (caller must leave the folder in place).
    pub fn recover_worktree(&self, folder: &Path) -> io::Result<Option<Recovered>> {
        if !folder.join(".git").exists() {
            return Ok(None);
        }
        let committed = if git(folder, &["status", "--porcelain"])?.is_empty() {
            false
        } else {
            git(folder, &["add", "--all"])?;
            git(folder, &["commit", "--quiet", "--no-verify", "-m", RECOVERY_COMMIT])?;
            true
        };
        let branch = git(folder, &["rev-parse", "--abbrev-ref", "HEAD"])?.trim().to_owned();
        let head_sha = git(folder, &["rev-parse", "--verify", "HEAD"])?.trim().to_owned();
        let base = if branch != "HEAD" {
            git(&self.root, &["merge-base", "HEAD", &branch]).ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
        } else {
            None
        }
        .or_else(|| {
            committed
                .then(|| git(folder, &["rev-parse", "--verify", "HEAD~1"]).ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()))
                .flatten()
        });
        Ok(Some(Recovered { base, branch, head_sha, committed }))
    }

    /// Forgets administrative entries of worktrees whose folders were removed.
    pub fn prune_worktrees(&self) {
        let _turn = copies();
        let _ = git(&self.root, &["worktree", "prune"]);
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
    /// Lock-free checkpoint commit on the copy's branch. Returns `Change` with `--stat` in `files`
    /// and an empty `diff` (full `--binary` diff is computed only when showing or applying).
    pub fn checkpoint(&mut self, title: &str) -> io::Result<Option<Change>> {
        git(&self.whole, &["add", "--all"])?;
        if git(&self.whole, &["status", "--porcelain"])?.is_empty() {
            return Ok(None);
        }
        git(&self.whole, &["commit", "--quiet", "--no-verify", "-m", title])?;
        self.has_commits = true;
        let head_sha = git(&self.whole, &["rev-parse", "--verify", "HEAD"])?.trim().to_owned();
        let files = git(&self.whole, &["diff", "--stat", "--no-color", "--no-ext-diff", "--no-textconv", &self.base, "HEAD", "--"])?;
        Ok(Some(Change { branch: self.branch.clone(), base: self.base.clone(), head_sha, files, diff: String::new() }))
    }

    /// Final checkpoint on exit. Returns the cumulative change summary whenever `has_commits` is
    /// true, even if nothing new remained uncommitted since the last checkpoint.
    pub fn finish(&mut self, title: &str) -> io::Result<Option<Change>> {
        if let Some(change) = self.checkpoint(title)? {
            return Ok(Some(change));
        }
        if !self.has_commits {
            return Ok(None);
        }
        let head_sha = git(&self.whole, &["rev-parse", "--verify", "HEAD"])?.trim().to_owned();
        let files = git(&self.whole, &["diff", "--stat", "--no-color", "--no-ext-diff", "--no-textconv", &self.base, "HEAD", "--"])?;
        Ok(Some(Change { branch: self.branch.clone(), base: self.base.clone(), head_sha, files, diff: String::new() }))
    }
}

fn short_sha(sha: &str) -> &str {
    &sha[..sha.len().min(7)]
}

/// Bounded retry loop for removing a git worktree so transient open-file locks (e.g. on Windows)
/// do not lose commits or abort cleanup prematurely.
/// Removes a kept git worktree folder (retrying briefly for transient open-file locks).
pub fn remove_worktree_path(root: &Path, whole: &Path) -> io::Result<()> {
    let _turn = copies();
    remove_worktree_with_retry(root, whole)
}

fn remove_worktree_with_retry(root: &Path, whole: &Path) -> io::Result<()> {
    let whole_str = whole.to_string_lossy();
    let mut last = Ok(());
    for wait_ms in [0u64, 50, 100, 200, 400] {
        if wait_ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(wait_ms));
        }
        match git(root, &["worktree", "remove", "--force", &whole_str]) {
            Ok(_) => return Ok(()),
            Err(e) => last = Err(e),
        }
    }
    last
}

impl Drop for Copy {
    /// The copy goes unless `keep_folder` is set. Its branch stays when it has commits or when
    /// removing the worktree failed (so nothing is ever lost on open-file errors).
    fn drop(&mut self) {
        if self.keep_folder {
            return;
        }
        let _turn = copies();
        let removed = remove_worktree_with_retry(&self.root, &self.whole);
        if !self.has_commits && removed.is_ok() {
            let _ = git(&self.root, &["branch", "--quiet", "-D", &self.branch]);
        }
    }
}
