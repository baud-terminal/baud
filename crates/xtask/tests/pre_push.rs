//! **The pre-push hook reads the signatures of what the push adds, on every
//! path**: `tools/scripts/pre-push.sh` runs `cargo xtask signatures` over
//! the pushed range before the scoped gates and before the full one, whose
//! own step reads `development..HEAD`. A stand-in `devenv` records each
//! call the hook makes.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use xtask::repo::Fixture;

mod exec;

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// A stand-in for devenv: each call's words, one call a line, beside it;
/// a scoped run exits 3, a scope that names every gate.
const DEVENV: &str = "#!/bin/sh\n\
    printf '%s\\n' \"$*\" >>\"${0%/*}/devenv.calls\"\n\
    case \"$*\" in *scoped-test*) exit 3 ;; esac\n\
    exit 0\n";

/// A scratch repository holding the hook and no fast gate, `development`
/// and a branch two commits past it, and `bin/devenv`, the stand-in;
/// removed on drop.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Scratch {
    fn new() -> Scratch {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("xtask-pre-push-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let s = Scratch(dir);
        fs::create_dir_all(s.repo().join("tools/scripts")).expect("the repository");
        fs::create_dir_all(s.0.join("bin")).expect("bin");
        let hook = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/scripts/pre-push.sh");
        exec::copy(&hook, &s.repo().join("tools/scripts/pre-push.sh"));
        fs::write(s.repo().join("tools/scripts/fast-gates.txt"), "# none\n").expect("fast gates");
        exec::script(&s.0.join("bin/devenv"), DEVENV);
        s.git(&["init", "-q", "-b", "development"]);
        s.git(&["commit", "-q", "--allow-empty", "-m", "feat: base"]);
        s.git(&["checkout", "-q", "-b", "side"]);
        s.git(&["commit", "-q", "--allow-empty", "-m", "feat: one"]);
        s.git(&["commit", "-q", "--allow-empty", "-m", "fix: two"]);
        s
    }

    fn repo(&self) -> PathBuf {
        self.0.join("repo")
    }

    fn git(&self, args: &[&str]) -> String {
        let mut c = Fixture::at(&self.repo()).git();
        c.args(["-c", "user.name=x", "-c", "user.email=x@example.org"])
            .args(["-c", "commit.gpgsign=false", "-c", "gc.auto=0"])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1");
        let out = c.output().expect("git");
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// The hook run with `from` and `to` as prek gives them and `full` as
    /// `BAUD_PUSH_FULL`: whether it passed, and the stand-in's calls.
    fn push(&self, from: &str, to: &str, full: &str) -> (bool, Vec<String>) {
        let path = format!(
            "{}:{}",
            self.0.join("bin").display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let mut c = Command::new("bash");
        c.arg("tools/scripts/pre-push.sh")
            .current_dir(self.repo())
            .env("PATH", path)
            .env("PRE_COMMIT_FROM_REF", from)
            .env("PRE_COMMIT_TO_REF", to)
            .env("BAUD_PUSH_FULL", full);
        Fixture::at(&self.repo()).env(&mut c);
        let ran = c.output().expect("bash");
        let calls = fs::read_to_string(self.0.join("bin/devenv.calls")).unwrap_or_default();
        (
            ran.status.success(),
            calls.lines().map(str::to_string).collect(),
        )
    }
}

/// **`BAUD_PUSH_FULL=1` reads the pushed range** before the full gate.
#[test]
fn a_full_push_reads_the_pushed_range_first() {
    let s = Scratch::new();
    let from = s.git(&["rev-parse", "development"]);
    let to = s.git(&["rev-parse", "side"]);
    let (ok, calls) = s.push(&from, &to, "1");
    assert!(ok, "{calls:?}");
    assert_eq!(
        calls,
        [
            format!("shell -- cargo xtask signatures {from} {to}"),
            "test".to_string()
        ]
    );
}

/// **A scope that names every gate reads the pushed range** before the
/// full gate, as a scoped push does before its gates.
#[test]
fn a_push_whose_scope_names_every_gate_reads_the_pushed_range_first() {
    let s = Scratch::new();
    let from = s.git(&["rev-parse", "development"]);
    let to = s.git(&["rev-parse", "side"]);
    let (ok, calls) = s.push(&from, &to, "");
    assert!(ok, "{calls:?}");
    assert_eq!(
        calls,
        [
            format!("shell -- cargo xtask signatures {from} {to}"),
            format!(
                "shell -- ./tools/scripts/bounded --run -- cargo xtask scoped-test {from} {to}"
            ),
            "test".to_string()
        ]
    );
}

/// **A new branch reads what it adds to development**: prek gives no
/// commit it is pushed over.
#[test]
fn a_new_branch_reads_what_it_adds_to_development() {
    let s = Scratch::new();
    let to = s.git(&["rev-parse", "side"]);
    let zero = "0000000000000000000000000000000000000000";
    let (ok, calls) = s.push(zero, &to, "");
    assert!(ok, "{calls:?}");
    assert_eq!(
        calls,
        [
            format!("shell -- cargo xtask signatures development {to}"),
            "test".to_string()
        ]
    );
}
