//! **The pre-push hook reads what a push carries, on every path**:
//! `tools/scripts/pre-push.sh` runs `cargo xtask signatures --pushed` with
//! prek's tip and remote before the scoped gates and before the full one,
//! and a refusal ends the push. prek gives a run the first pushing ref line's
//! tip and remote, and the remote's tip or the parent of the first commit
//! the remote cannot reach as its base, none where that commit is a root
//! ([[source: prek-0-5-5-hook-impl]] lines 301-382), each variable only
//! where it has a value ([[source: prek-0-5-5-run]] lines 377-399).
//!
//! **The hook's gate is one run, capped, at the lowest priority, and no gate
//! runs until the GPU check has passed**: the hook starts itself again once,
//! through `team run` where team is installed, at nice 19, in the idle IO
//! class, with cargo's jobs and nextest's threads at 16, and its first
//! devenv call is `test:gpu-pause` alone.
//!
//! A stand-in `devenv` records each call the hook makes, and the priority
//! and caps it ran under; a stand-in `team` records its words and runs the
//! command after `--`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use xtask::repo::Fixture;
use xtask::third_party::Outcome;

mod exec;

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// A stand-in for devenv: each call's words, one call a line, beside it,
/// and in `devenv.caps` the niceness, IO class, `CARGO_BUILD_JOBS` and
/// `NEXTEST_TEST_THREADS` it ran under; the GPU check fails where
/// `STAND_IN_GPU` is `fails`, the signatures read where
/// `STAND_IN_SIGNATURES` is, and a scoped run exits 3, a scope that names
/// every gate.
const DEVENV: &str = r#"#!/bin/sh
d=${0%/*}
printf '%s\n' "$*" >>"$d/devenv.calls"
printf '%s|%s|%s|%s\n' "$(nice)" "$(ionice 2>/dev/null)" "${CARGO_BUILD_JOBS-unset}" "${NEXTEST_TEST_THREADS-unset}" >>"$d/devenv.caps"
case "$*" in
*test:gpu-pause*) [ "$STAND_IN_GPU" = fails ] && exit 1 ;;
*'xtask signatures'*) [ "$STAND_IN_SIGNATURES" = fails ] && exit 1 ;;
*scoped-test*) exit 3 ;;
esac
exit 0
"#;

/// A stand-in for team: its pid and its words, one a line, beside it, and
/// then the command after `--`, run in its place.
const TEAM: &str = r#"#!/bin/sh
d=${0%/*}
echo $$ >"$d/team.pid"
printf '%s\n' "$@" >"$d/team.args"
while [ "$#" -gt 0 ] && [ "$1" != "--" ]; do shift; done
[ "$#" -gt 0 ] && shift
exec "$@"
"#;

/// The stand-in's line for the hook's GPU check.
const GPU_CHECK: &str = "tasks run --mode single test:gpu-pause";

/// The stand-in's line for the scratch repository's one fast gate.
const FAST_GATE: &str = "shell -- bash -c fast-gate";

/// What the stand-in's signatures read says.
#[derive(Clone, Copy)]
enum Read {
    Passes,
    Fails,
}

/// What the stand-in's GPU check says.
#[derive(Clone, Copy)]
enum GpuCheck {
    Passes,
    Fails,
}

/// The priority and caps one devenv call ran under, as the stand-in read
/// them: `nice`'s and `ionice`'s output, and the two variables, or `unset`.
#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq)]
struct Caps {
    niceness: String,
    io_class: String,
    cargo_jobs: String,
    test_threads: String,
}

#[cfg(target_os = "linux")]
impl Caps {
    fn parse(line: &str) -> Caps {
        let f: Vec<&str> = line.split('|').collect();
        let at = |n: usize| f.get(n).copied().unwrap_or_default().to_string();
        Caps {
            niceness: at(0),
            io_class: at(1),
            cargo_jobs: at(2),
            test_threads: at(3),
        }
    }
}

/// What the stand-in team recorded: the pid it ran as, the hook's, which
/// `exec`s it, and its words.
#[cfg(target_os = "linux")]
struct Team {
    pid: String,
    words: Vec<String>,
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
    gpu: GpuCheck,
}

/// A scratch repository holding the hook and one fast gate, `development`
/// and a branch two commits past it, and `bin/devenv` and `bin/team`, the
/// stand-ins; removed on drop.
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
        fs::write(
            s.repo().join("tools/scripts/fast-gates.txt"),
            "# one gate\nfast-gate\n",
        )
        .expect("fast gates");
        exec::script(&s.0.join("bin/devenv"), DEVENV);
        exec::script(&s.0.join("bin/team"), TEAM);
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
        match push.gpu {
            GpuCheck::Passes => c.env_remove("STAND_IN_GPU"),
            GpuCheck::Fails => c.env("STAND_IN_GPU", "fails"),
        };
        // What a push inside another run would carry in: the hook sets each
        // itself.
        c.env_remove("BAUD_PUSH_RUN")
            .env_remove("CARGO_BUILD_JOBS")
            .env_remove("NEXTEST_TEST_THREADS");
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

    /// The priority and caps of each devenv call, in order.
    #[cfg(target_os = "linux")]
    fn caps(&self) -> Vec<Caps> {
        fs::read_to_string(self.0.join("bin/devenv.caps"))
            .unwrap_or_default()
            .lines()
            .map(Caps::parse)
            .collect()
    }

    /// What the stand-in team recorded, or none when the hook never
    /// started it.
    #[cfg(target_os = "linux")]
    fn team(&self) -> Option<Team> {
        let read = |name: &str| fs::read_to_string(self.0.join("bin").join(name)).ok();
        Some(Team {
            pid: read("team.pid")?.trim().to_string(),
            words: read("team.args")?.lines().map(str::to_string).collect(),
        })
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
        gpu: GpuCheck::Passes,
    };
    let (o, calls) = s.push(&push);
    assert_eq!(
        (o, calls),
        (
            Outcome::Passed,
            vec![
                GPU_CHECK.to_string(),
                FAST_GATE.to_string(),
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
        gpu: GpuCheck::Passes,
    };
    assert_eq!(
        s.push(&push),
        (
            Outcome::Passed,
            vec![
                GPU_CHECK.to_string(),
                FAST_GATE.to_string(),
                read(&to, "origin"),
                "test".to_string()
            ]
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
        gpu: GpuCheck::Passes,
    };
    assert_eq!(
        s.push(&push),
        (
            Outcome::Passed,
            vec![
                GPU_CHECK.to_string(),
                FAST_GATE.to_string(),
                read(&to, "origin"),
                "test".to_string()
            ]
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
        gpu: GpuCheck::Passes,
    };
    assert_eq!(
        s.push(&push),
        (
            Outcome::Passed,
            vec![
                GPU_CHECK.to_string(),
                FAST_GATE.to_string(),
                read("", ""),
                "test".to_string()
            ]
        )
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
            gpu: GpuCheck::Passes,
        };
        assert_eq!(
            s.push(&push),
            (
                Outcome::Failed,
                vec![
                    GPU_CHECK.to_string(),
                    FAST_GATE.to_string(),
                    read(&to, "origin")
                ]
            )
        );
    }
}

/// The seconds since the epoch.
#[cfg(target_os = "linux")]
fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("after the epoch")
        .as_secs()
}

/// **A push's gate is one run, admitted by memory, capped and at the lowest
/// priority**: the hook starts `team run --name push-<pid>-<second> --needs
/// 32G --` with itself under `nice -n 19` and `ionice -c 3`, and every
/// devenv call it makes runs at niceness 19, in the idle IO class, with
/// `CARGO_BUILD_JOBS` and `NEXTEST_TEST_THREADS` at 16. 32G is the whole
/// gate's need (MEASUREMENTS.md, "The gate's memory"), the most a push runs.
/// The name is the hook's pid and the second it began, as `judge-run`'s:
/// the suite runs in a scope beside the one team admitted, so a need team
/// learned for a repeated name would leave the suite out. Perturbation:
/// start the gates bare, under a fixed name, at another need, or without
/// one of the caps -- this names it.
#[cfg(target_os = "linux")]
#[test]
fn a_push_runs_its_gate_as_one_run_capped_at_the_lowest_priority() {
    let s = Scratch::new();
    let push = Push {
        from: None,
        to: None,
        remote: None,
        full: Full::NotAsked,
        read: Read::Passes,
        gpu: GpuCheck::Passes,
    };
    let before = now();
    let (o, calls) = s.push(&push);
    let after = now();
    assert_eq!(o, Outcome::Passed, "{calls:?}");
    let team = s.team();
    assert!(
        team.is_some(),
        "the gate did not start through team run: {calls:?}"
    );
    let Team { pid, words } = team.unwrap_or(Team {
        pid: String::new(),
        words: Vec::new(),
    });
    let name = words.get(2).map(String::as_str).unwrap_or_default();
    let second = name
        .strip_prefix(&format!("push-{pid}-"))
        .and_then(|s| s.parse::<u64>().ok());
    assert!(
        second.is_some_and(|s| (before..=after).contains(&s)),
        "the run's name is not the hook's pid and the second it began ({pid}, {before}..={after}): {words:?}"
    );
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    assert_eq!(
        words.get(..12),
        Some(
            [
                "run", "--name", name, "--needs", "32G", "--", "nice", "-n", "19", "ionice", "-c",
                "3"
            ]
            .as_slice()
        ),
        "{words:?}"
    );
    let caps = s.caps();
    assert_eq!(caps.len(), calls.len(), "{caps:?}");
    let low = Caps {
        niceness: "19".to_string(),
        io_class: "idle".to_string(),
        cargo_jobs: "16".to_string(),
        test_threads: "16".to_string(),
    };
    for (call, c) in calls.iter().zip(&caps) {
        assert_eq!(c, &low, "{call} ran uncapped or above the lowest priority");
    }
}

/// **A red GPU check ends the push**, scoped or full: the hook fails, and
/// no gate runs after the check, which comes first.
#[test]
fn a_red_gpu_check_ends_the_push() {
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
            read: Read::Passes,
            gpu: GpuCheck::Fails,
        };
        assert_eq!(
            s.push(&push),
            (Outcome::Failed, vec![GPU_CHECK.to_string()])
        );
    }
}
