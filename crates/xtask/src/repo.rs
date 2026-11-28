//! The repository a command reads: its git directory, work tree, index and
//! tip, named once.
//!
//! Every git command xtask runs is made by [`Repo::git`], which sets
//! `GIT_DIR`, `GIT_WORK_TREE` and `GIT_INDEX_FILE` to this repository's,
//! so a variable a hook or a caller exported never reaches it. A tree with
//! no `.git` of its own is reached the same way, through git's variables.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The tip a command reads when it is given none.
pub const HEAD: &str = "HEAD";

/// One repository, and the commit read as its tip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    git_dir: PathBuf,
    work_tree: PathBuf,
    index: PathBuf,
    tip: String,
}

impl Repo {
    /// The repository at `git_dir`, checked out at `work_tree` with the
    /// index `index`; its tip is [`HEAD`].
    pub fn new(
        git_dir: impl Into<PathBuf>,
        work_tree: impl Into<PathBuf>,
        index: impl Into<PathBuf>,
    ) -> Repo {
        Repo {
            git_dir: git_dir.into(),
            work_tree: work_tree.into(),
            index: index.into(),
            tip: HEAD.to_string(),
        }
    }

    /// The repository whose `.git` folder is inside `work_tree`.
    pub fn at(work_tree: &Path) -> Repo {
        let git_dir = work_tree.join(".git");
        let index = git_dir.join("index");
        Repo::new(git_dir, work_tree, index)
    }

    /// The repository git's own variables name, or the one found at `root`
    /// when they name none: what `git rev-parse` reports there.
    pub fn from_env(root: &Path) -> io::Result<Repo> {
        let out = Command::new("git")
            .current_dir(root)
            .args(["rev-parse", "--absolute-git-dir", "--show-toplevel"])
            .args(["--git-path", "index"])
            .stdin(Stdio::null())
            .output()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let lines: Vec<&str> = text.lines().collect();
        match (out.status.success(), lines.as_slice()) {
            (true, [git_dir, work_tree, index]) => {
                let index = std::path::absolute(root.join(index))?;
                Ok(Repo::new(*git_dir, *work_tree, index))
            }
            _ => Err(io::Error::other(format!(
                "git rev-parse: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ))),
        }
    }

    /// This repository with `tip` read as its tip.
    #[must_use]
    pub fn with_tip(self, tip: &str) -> Repo {
        Repo {
            tip: tip.to_string(),
            ..self
        }
    }

    /// The commit read as the tip.
    pub fn tip(&self) -> &str {
        &self.tip
    }

    /// The work tree's folder.
    pub fn work_tree(&self) -> &Path {
        &self.work_tree
    }

    /// `c` pointed at this repository: all three of git's variables set,
    /// whatever was inherited.
    pub fn env<'c>(&self, c: &'c mut Command) -> &'c mut Command {
        c.env("GIT_DIR", &self.git_dir)
            .env("GIT_WORK_TREE", &self.work_tree)
            .env("GIT_INDEX_FILE", &self.index)
    }

    /// A `git` command for this repository, run in its work tree.
    pub fn git(&self) -> Command {
        let mut c = Command::new("git");
        c.current_dir(&self.work_tree);
        self.env(&mut c);
        c
    }
}
