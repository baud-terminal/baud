//! The repository a command reads: its git directory, work tree, index and
//! tip, named once.
//!
//! Every git command xtask runs on the project is made by [`Repo::read`],
//! which runs only git's read commands and sets
//! `GIT_DIR`, `GIT_WORK_TREE` and `GIT_INDEX_FILE` to this repository's,
//! so a variable a hook or a caller exported never reaches it. A tree with
//! no `.git` of its own is reached the same way, through git's variables.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The tip a command reads when it is given none.
pub const HEAD: &str = "HEAD";

/// A number of commits read from a repository.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Commits(pub usize);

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

    /// The repository `BAUD_GIT_DIR` names, checked out at `root` with the
    /// index `BAUD_GIT_INDEX_FILE` (its `index` when unset), as a tree with
    /// no `.git` of its own is read; else the one git's own variables name,
    /// or the one found at `root`: what `git rev-parse` reports there.
    pub fn from_env(root: &Path) -> io::Result<Repo> {
        if let Some(git_dir) = std::env::var_os("BAUD_GIT_DIR") {
            let git_dir = PathBuf::from(git_dir);
            let index = std::env::var_os("BAUD_GIT_INDEX_FILE")
                .map_or_else(|| git_dir.join("index"), PathBuf::from);
            return Ok(Repo::new(git_dir, std::path::absolute(root)?, index));
        }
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
    /// whatever was inherited. For a program that only reads the
    /// repository, as git's read commands do.
    pub fn env<'c>(&self, c: &'c mut Command) -> &'c mut Command {
        c.env("GIT_DIR", &self.git_dir)
            .env("GIT_WORK_TREE", &self.work_tree)
            .env("GIT_INDEX_FILE", &self.index)
    }

    /// `git args` for this repository, run in its work tree, when `args`
    /// names one of [`READS`]; any other command is refused with an error
    /// and nothing runs. `-c key=value` pairs before the command are
    /// passed through.
    pub fn read(&self, args: &[&str]) -> io::Result<Command> {
        let sub = subcommand(args);
        if !sub.is_some_and(|s| READS.contains(&s)) {
            return Err(io::Error::other(format!(
                "git {}: the project's repository is read only; it runs {}",
                args.join(" "),
                READS.join(", ")
            )));
        }
        let mut c = Command::new("git");
        c.current_dir(&self.work_tree).args(args);
        self.env(&mut c);
        Ok(c)
    }
}

/// The git commands the project's repository is run with: all read it.
pub const READS: [&str; 8] = [
    "ls-files",
    "diff",
    "log",
    "rev-parse",
    "show",
    "cat-file",
    "ls-tree",
    "symbolic-ref",
];

/// The command `args` runs: the first argument after any `-c key=value`
/// pairs, or `None` when an option other than `-c` comes first.
fn subcommand<'a>(args: &[&'a str]) -> Option<&'a str> {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match *a {
            "-c" => {
                it.next()?;
            }
            a if a.starts_with('-') => return None,
            a => return Some(a),
        }
    }
    None
}

/// A test's own scratch repository: every git command made here has
/// `GIT_DIR`, `GIT_WORK_TREE` and `GIT_INDEX_FILE` set to it, so a value
/// inherited from the caller never reaches its git, and any command runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fixture(Repo);

impl Fixture {
    /// The scratch repository whose `.git` folder is inside `work_tree`.
    pub fn at(work_tree: &Path) -> Fixture {
        Fixture(Repo::at(work_tree))
    }

    /// The scratch repository at `git_dir`, checked out at `work_tree`
    /// with the index `index`.
    pub fn new(
        git_dir: impl Into<PathBuf>,
        work_tree: impl Into<PathBuf>,
        index: impl Into<PathBuf>,
    ) -> Fixture {
        Fixture(Repo::new(git_dir, work_tree, index))
    }

    /// `c` pointed at this scratch repository, whatever was inherited: git's
    /// three variables name it, and `BAUD_GIT_DIR` and `BAUD_GIT_INDEX_FILE`,
    /// which [`Repo::from_env`] reads before git's own, are taken out, so an
    /// xtask spawned here reads the scratch repository and not the project's.
    pub fn env<'c>(&self, c: &'c mut Command) -> &'c mut Command {
        self.0
            .env(c)
            .env_remove("BAUD_GIT_DIR")
            .env_remove("BAUD_GIT_INDEX_FILE")
    }

    /// A `git` command for this scratch repository, run in its work tree.
    pub fn git(&self) -> Command {
        let mut c = Command::new("git");
        c.current_dir(self.0.work_tree());
        self.0.env(&mut c);
        c
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **An xtask a fixture spawns never sees `BAUD_GIT_DIR`**: a command
    /// given `BAUD_GIT_DIR` and `BAUD_GIT_INDEX_FILE`, as one inheriting a
    /// frozen tree's would be, then pointed at a fixture, runs without them,
    /// so [`Repo::from_env`] in the child reads the fixture and not the
    /// project. Named break: `Fixture::env` without its two removals.
    #[test]
    fn a_fixture_spawn_does_not_see_the_project_s_git_dir() {
        let f = Fixture::new("/nowhere/.git", "/", "/nowhere/index");
        let mut c = Command::new("sh");
        c.env("BAUD_GIT_DIR", "/the/project/.git")
            .env("BAUD_GIT_INDEX_FILE", "/the/project/index");
        f.env(&mut c);
        let out = c
            .args([
                "-c",
                "printf '%s %s' \"${BAUD_GIT_DIR-unset}\" \"${BAUD_GIT_INDEX_FILE-unset}\"",
            ])
            .output()
            .expect("sh");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "unset unset");
    }

    /// **The project's repository runs only git's read commands**: each of
    /// [`READS`] is admitted, behind `-c` pairs too; a write, an unknown
    /// command and a leading option are each refused before anything runs.
    #[test]
    fn the_project_handle_refuses_what_is_not_a_read() {
        let r = Repo::new("/nowhere/.git", "/nowhere", "/nowhere/index");
        for s in READS {
            assert!(r.read(&[s]).is_ok(), "{s}");
        }
        assert!(r.read(&["-c", "core.quotepath=off", "diff"]).is_ok());
        for w in [
            &["init"][..],
            &["config", "core.worktree", "/x"],
            &["add", "-A"],
            &["commit", "-m", "x"],
            &["worktree", "add", "x"],
            &["checkout", "x"],
            &["reset", "--hard"],
            &["stash"],
            &["-c", "x=y", "init"],
            &["--git-dir=/x", "log"],
            &["-c"],
            &[],
        ] {
            let e = r.read(w).expect_err("refused");
            assert!(e.to_string().contains("read only"), "{w:?}: {e}");
        }
    }
}
