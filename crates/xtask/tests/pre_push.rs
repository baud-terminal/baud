//! **The pre-push hook reads what a push carries, on every path**:
//! `tools/scripts/pre-push.sh` runs `cargo xtask signatures --pushed` with
//! prek's tip and remote before the scoped gates and before the full one,
//! and a refusal ends the push. prek gives a run the first pushing ref line's
//! tip and remote, and the remote's tip or the parent of the first commit
//! the remote cannot reach as its base, none where that commit is a root
//! ([[source: prek-0-5-5-hook-impl]] lines 301-382), each variable only
//! where it has a value ([[source: prek-0-5-5-run]] lines 377-399). A
//! stand-in `devenv` records each call the hook makes.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use xtask::repo::Fixture;
use xtask::third_party::Outcome;

mod exec;

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// A stand-in for devenv: each call's words, one call a line, beside it;
/// the signatures read fails where `STAND_IN_SIGNATURES` is `fails`, and a
/// scoped run exits 3, a scope that names every gate.
const DEVENV: &str = "#!/bin/sh\n\
    printf '%s\\n' \"$*\" >>\"${0%/*}/devenv.calls\"\n\
    case \"$*\" in\n\
    *'xtask signatures'*) [ \"$STAND_IN_SIGNATURES\" = fails ] && exit 1 ;;\n\
    *scoped-test*) exit 3 ;;\n\
    esac\n\
    exit 0\n";

/// What the stand-in's signatures read says.
#[derive(Clone, Copy)]
enum Read {
    Passes,
    Fails,
}

/// Whether the push asks for every gate, `BAUD_PUSH_FULL=1`.
#[derive(Clone, Copy)]
enum Full {
    Asked,
    NotAsked,
}

/// What prek gives the hook: each variable, where it gives one.
struct Push<'a> {
    from: Option<&'a str>,
    to: Option<&'a str>,
    remote: Option<&'a str>,
    full: Full,
    read: Read,
}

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

    /// The hook run as `push` gives it: how it ended, and the stand-in's
    /// calls.
    fn push(&self, push: &Push<'_>) -> (Outcome, Vec<String>) {
        let path = format!(
            "{}:{}",
            self.0.join("bin").display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let mut c = Command::new("bash");
        c.arg("tools/scripts/pre-push.sh")
            .current_dir(self.repo())
            .env("PATH", path);
        for (name, value) in [
            ("PRE_COMMIT_FROM_REF", push.from),
            ("PRE_COMMIT_TO_REF", push.to),
            ("PRE_COMMIT_REMOTE_NAME", push.remote),
        ] {
            match value {
                Some(v) => c.env(name, v),
                None => c.env_remove(name),
            };
        }
        match push.full {
            Full::Asked => c.env("BAUD_PUSH_FULL", "1"),
            Full::NotAsked => c.env_remove("BAUD_PUSH_FULL"),
        };
        match push.read {
            Read::Passes => c.env_remove("STAND_IN_SIGNATURES"),
            Read::Fails => c.env("STAND_IN_SIGNATURES", "fails"),
        };
        Fixture::at(&self.repo()).env(&mut c);
        let ran = c.output().expect("bash");
        let calls = fs::read_to_string(self.0.join("bin/devenv.calls")).unwrap_or_default();
        let o = if ran.status.success() {
            Outcome::Passed
        } else {
            Outcome::Failed
        };
        (o, calls.lines().map(str::to_string).collect())
    }
}

/// The stand-in's line for the hook's signatures read.
fn read(to: &str, remote: &str) -> String {
    format!("shell -- cargo xtask signatures --pushed {to} {remote}")
}

/// **A push of an existing branch reads what it carries**, then the scope,
/// and, as the scope names every gate, the full gate.
#[test]
fn a_push_reads_what_it_carries_before_its_scope() {
    let s = Scratch::new();
    let from = s.git(&["rev-parse", "development"]);
    let to = s.git(&["rev-parse", "side"]);
    let push = Push {
        from: Some(&from),
        to: Some(&to),
        remote: Some("origin"),
        full: Full::NotAsked,
        read: Read::Passes,
    };
    let (o, calls) = s.push(&push);
    assert_eq!(
        (o, calls),
        (
            Outcome::Passed,
            vec![
                read(&to, "origin"),
                format!(
                    "shell -- ./tools/scripts/bounded --run -- cargo xtask scoped-test {from} {to}"
                ),
                "test".to_string()
            ]
        )
    );
}

/// **`BAUD_PUSH_FULL=1` reads what the push carries** before every gate.
#[test]
fn a_full_push_reads_what_it_carries_first() {
    let s = Scratch::new();
    let from = s.git(&["rev-parse", "development"]);
    let to = s.git(&["rev-parse", "side"]);
    let push = Push {
        from: Some(&from),
        to: Some(&to),
        remote: Some("origin"),
        full: Full::Asked,
        read: Read::Passes,
    };
    assert_eq!(
        s.push(&push),
        (
            Outcome::Passed,
            vec![read(&to, "origin"), "test".to_string()]
        )
    );
}

/// **A push whose first commit is a root**, which prek gives no base for,
/// reads what it carries before every gate.
#[test]
fn a_push_from_a_root_reads_what_it_carries_first() {
    let s = Scratch::new();
    let to = s.git(&["rev-parse", "side"]);
    let push = Push {
        from: None,
        to: Some(&to),
        remote: Some("origin"),
        full: Full::NotAsked,
        read: Read::Passes,
    };
    assert_eq!(
        s.push(&push),
        (
            Outcome::Passed,
            vec![read(&to, "origin"), "test".to_string()]
        )
    );
}

/// **The hook run by hand**, with nothing from prek, reads what `HEAD`
/// holds that no remote does (`--pushed` with neither given).
#[test]
fn the_hook_by_hand_reads_what_no_remote_holds() {
    let s = Scratch::new();
    let push = Push {
        from: None,
        to: None,
        remote: None,
        full: Full::NotAsked,
        read: Read::Passes,
    };
    assert_eq!(
        s.push(&push),
        (Outcome::Passed, vec![read("", ""), "test".to_string()])
    );
}

/// **A refused read ends the push**, scoped or full: the hook fails, and
/// no gate runs after the read.
#[test]
fn a_refused_read_ends_the_push() {
    let s = Scratch::new();
    let from = s.git(&["rev-parse", "development"]);
    let to = s.git(&["rev-parse", "side"]);
    for full in [Full::NotAsked, Full::Asked] {
        let _ = fs::remove_file(s.0.join("bin/devenv.calls"));
        let push = Push {
            from: Some(&from),
            to: Some(&to),
            remote: Some("origin"),
            full,
            read: Read::Fails,
        };
        assert_eq!(s.push(&push), (Outcome::Failed, vec![read(&to, "origin")]));
    }
}
