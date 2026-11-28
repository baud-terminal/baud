//! `Repo`: a fixture built as one reads its own repository whatever git
//! variables the test process inherited, and a tool given a tip reads that
//! commit rather than `HEAD`.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use xtask::code_map;
use xtask::no_python;
use xtask::repo::{Fixture as Scratch, Repo};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Set in the child run of [`a_fixture_reads_itself_under_a_planted_git_dir`].
const PLANTED: &str = "XTASK_REPO_PLANTED";

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Fixture {
    fn new(name: &str) -> Self {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("xtask-repo-{name}-{}-{n}", std::process::id()));
        fs::create_dir_all(&d).expect("scratch");
        let f = Self(d);
        f.git(&["init", "-q"]);
        f
    }

    fn repo(&self) -> Repo {
        Repo::at(&self.0)
    }

    fn git(&self, args: &[&str]) -> String {
        let out = Scratch::at(&self.0)
            .git()
            .args(["-c", "user.name=x", "-c", "user.email=x@example.org"])
            .args(["-c", "gc.auto=0", "-c", "maintenance.auto=false"])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .expect("git");
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// `path` written with `text` and committed; the commit's hash.
    fn commit(&self, path: &str, text: &str) -> String {
        fs::write(self.0.join(path), text).expect("the file");
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", path]);
        self.git(&["rev-parse", "HEAD"])
    }
}

#[test]
fn a_fixture_reads_itself_under_a_planted_git_dir() {
    if std::env::var_os(PLANTED).is_none() {
        let other = Fixture::new("other");
        other.commit("other.rs", "fn other() {}\n");
        let out = Command::new(std::env::current_exe().expect("the test binary"))
            .args(["--exact", "a_fixture_reads_itself_under_a_planted_git_dir"])
            .args(["--test-threads=1", "--nocapture"])
            .env(PLANTED, "1")
            .env("GIT_DIR", other.0.join(".git"))
            .env("GIT_WORK_TREE", &other.0)
            .env("GIT_INDEX_FILE", other.0.join(".git/index"))
            .output()
            .expect("the child run");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "the fixture under a planted GIT_DIR: {out:?}"
        );
        return;
    }
    let own = Fixture::new("own");
    let tip = own.commit("own.rs", "fn own() {}\n");
    let files = no_python::tracked(&own.repo()).expect("git ls-files");
    assert_eq!(files, ["own.rs"], "ls-files read the fixture");
    let out = own.0.join("map");
    let _report = code_map::generate(&own.repo(), &out);
    let map = fs::read_to_string(out.join("MAP")).expect("MAP");
    assert!(map.contains(&tip), "MAP names the fixture's commit:\n{map}");
}

#[test]
fn code_map_given_a_tip_reads_that_commit() {
    let f = Fixture::new("tip");
    let first = f.commit("a.rs", "fn a() {}\n");
    let second = f.commit("b.rs", "fn b() {}\n");
    let out = f.0.join("map");
    let _report = code_map::generate(&f.repo().with_tip(&first), &out);
    let map = fs::read_to_string(out.join("MAP")).expect("MAP");
    assert!(
        map.contains(&first) && !map.contains(&second),
        "MAP names the tip it was given, {first}, not HEAD, {second}:\n{map}"
    );
}
