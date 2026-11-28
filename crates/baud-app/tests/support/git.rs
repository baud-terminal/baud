//! The one way baud-app's tests and examples run git.
//!
//! [`Git::at`] names a repository by its own `.git` folder and sets
//! `GIT_DIR`, `GIT_WORK_TREE` and `GIT_INDEX_FILE` to it, so a value
//! inherited from the caller never reaches its git and any command runs.
//! [`Git::project`] reads the project's repository: only [`READS`] run,
//! the inherited variables are taken out, and `BAUD_GIT_DIR` (with
//! `BAUD_GIT_INDEX_FILE`) names the git folder of a tree that has none.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// The git commands the project's repository is run with: all read it.
pub const READS: [&str; 9] = [
    "archive",
    "ls-files",
    "diff",
    "log",
    "rev-parse",
    "show",
    "cat-file",
    "ls-tree",
    "symbolic-ref",
];

/// Whether a handle may change the repository it names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// The project's repository: [`READS`] only.
    Read,
    /// A repository of the caller's own: any command.
    Own,
}

/// One repository and how it may be run.
#[derive(Clone, Debug)]
pub struct Git {
    root: PathBuf,
    vars: Option<(PathBuf, PathBuf)>,
    access: Access,
}

impl Git {
    /// The repository whose `.git` folder is inside `root`, all three
    /// variables set to it.
    pub fn at(root: &Path) -> Git {
        let dir = root.join(".git");
        let index = dir.join("index");
        Git {
            root: root.to_path_buf(),
            vars: Some((dir, index)),
            access: Access::Own,
        }
    }

    /// The project's repository with its work tree at `root`, read only.
    pub fn project(root: &Path) -> Git {
        let vars = std::env::var_os("BAUD_GIT_DIR").map(|d| {
            let d = PathBuf::from(d);
            let index = std::env::var_os("BAUD_GIT_INDEX_FILE")
                .map_or_else(|| d.join("index"), PathBuf::from);
            (d, index)
        });
        Git {
            root: root.to_path_buf(),
            vars,
            access: Access::Read,
        }
    }

    /// `git args` for this repository, run in its work tree, or why it is
    /// refused: a read-only handle runs only what [`reads`] admits, after any
    /// `-c key=value` pairs.
    pub fn command(&self, args: &[&str]) -> Result<Command, String> {
        if self.access == Access::Read && !reads(args) {
            return Err(format!(
                "git {}: the project's repository is read only",
                args.join(" ")
            ));
        }
        let mut c = Command::new("git");
        c.current_dir(&self.root).args(args).stdin(Stdio::null());
        c.env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE");
        if let Some((dir, index)) = &self.vars {
            c.env("GIT_DIR", dir)
                .env("GIT_WORK_TREE", &self.root)
                .env("GIT_INDEX_FILE", index);
        }
        Ok(c)
    }

    /// What `git args` printed, run to its end.
    pub fn run(&self, args: &[&str]) -> Result<Output, String> {
        self.command(args)?
            .output()
            .map_err(|e| format!("git: {e}"))
    }
}

/// The command `args` runs: the first argument after any `-c key=value`
/// pairs, or `None` when another option comes first.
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

/// Whether `args` only reads: one of [`READS`], or `config` asked for a
/// value with `--get` or `--get-all`.
fn reads(args: &[&str]) -> bool {
    match subcommand(args) {
        Some("config") => args
            .iter()
            .skip_while(|a| **a != "config")
            .nth(1)
            .is_some_and(|a| *a == "--get" || *a == "--get-all"),
        Some(s) => READS.contains(&s),
        None => false,
    }
}
