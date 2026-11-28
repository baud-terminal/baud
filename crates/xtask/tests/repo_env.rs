//! A tree with no `.git` of its own, reached only through `GIT_DIR`,
//! `GIT_WORK_TREE` and `GIT_INDEX_FILE`: the git-reading commands read the
//! repository those variables name.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use xtask::repo::Fixture;

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// A repository whose git directory lives beside its work tree, not in it.
struct Split(PathBuf);

impl Drop for Split {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Split {
    fn new() -> Self {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("xtask-repo-env-{}-{n}", std::process::id()));
        fs::create_dir_all(d.join("tree")).expect("scratch");
        let s = Self(d);
        s.git(&["init", "-q"]);
        s
    }

    fn git_dir(&self) -> PathBuf {
        self.0.join("git")
    }

    fn tree(&self) -> PathBuf {
        self.0.join("tree")
    }

    fn point(&self, c: &mut Command) {
        Fixture::new(self.git_dir(), self.tree(), self.git_dir().join("index")).env(c);
        c.env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1");
    }

    fn git(&self, args: &[&str]) -> String {
        let mut c = Fixture::new(self.git_dir(), self.tree(), self.git_dir().join("index")).git();
        c.args(["-c", "user.name=x", "-c", "user.email=x@example.org"])
            .args(["-c", "gc.auto=0", "-c", "maintenance.auto=false"])
            .args(args)
            .current_dir(self.tree());
        self.point(&mut c);
        let out = c.output().expect("git");
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn commit(&self, path: &str, text: &str) -> String {
        fs::write(self.tree().join(path), text).expect("the file");
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", "c"]);
        self.git(&["rev-parse", "HEAD"])
    }

    /// `cargo xtask args` run in the work tree, git reached only through
    /// the three variables, with `extra` set as well.
    fn xtask(&self, args: &[&str], extra: &[(&str, &Path)]) -> Output {
        let mut c = Command::new(env!("CARGO_BIN_EXE_xtask"));
        c.args(args).current_dir(self.tree()).stdin(Stdio::null());
        self.point(&mut c);
        for (k, v) in extra {
            c.env(k, v);
        }
        c.output().expect("xtask")
    }
}

#[test]
fn no_python_reads_a_tree_reached_through_git_variables() {
    let s = Split::new();
    s.commit("a.rs", "fn a() {}\n");
    assert!(!s.tree().join(".git").exists(), "the tree has no .git");
    let out = s.xtask(&["no-python"], &[]);
    assert!(
        out.status.success(),
        "no-python in a tree reached through git's variables: {out:?}"
    );
}

#[test]
fn comments_reads_a_tree_reached_through_git_variables() {
    let s = Split::new();
    let base = s.commit("a.rs", "fn a() {}\n");
    s.commit("a.rs", "fn a() {}\n// mossvt does this\n");
    let terms = s.0.join("terms");
    fs::write(&terms, "(?i)\\bmossvt\\b\tmossvt\n").expect("the term file");
    let out = s.xtask(
        &["comments", "--check", &base],
        &[("BAUD_COMMENT_TERMS", &terms)],
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("1 comment finding(s)"),
        "comments in a tree reached through git's variables: {out:?}"
    );
}
