//! **A push's gate runs as every heavy run here does**: `tools/scripts/pre-push.sh`
//! starts itself again once, as one run, through `team run` where team is
//! installed, under a name no other run has and the whole gate's need, at
//! nice 19, in the idle IO class, with cargo's jobs and nextest's threads at
//! 16; and before any gate it runs `test:gpu-pause`, so no gate of a push
//! runs while the loader sees more than lavapipe. Each test runs a copy of
//! the hook in a scratch repository, with stand-ins for team and devenv first
//! on its PATH: team's records its words and runs the command after `--`,
//! and devenv's records each call with the priority and the caps it ran
//! under.

#![cfg(target_os = "linux")]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::time::{SystemTime, UNIX_EPOCH};

mod exec;

/// The stand-in for team: its pid and its words, one a line, and then the
/// command after `--`, run in its place.
const TEAM: &str = r#"#!/bin/sh
d=${0%/*}
echo $$ >"$d/team.pid"
printf '%s\n' "$@" >"$d/team.args"
while [ "$#" -gt 0 ] && [ "$1" != "--" ]; do shift; done
[ "$#" -gt 0 ] && shift
exec "$@"
"#;

/// The stand-in for devenv: one line a call, its words, then the niceness,
/// the IO class and the two caps it ran under. It fails the GPU check while
/// `gpu.red` is beside it, and passes every other call.
const DEVENV: &str = r#"#!/bin/sh
d=${0%/*}
printf '%s|%s|%s|%s|%s\n' "$*" "$(nice)" "$(ionice)" "${CARGO_BUILD_JOBS-unset}" "${NEXTEST_TEST_THREADS-unset}" >>"$d/devenv.calls"
case "$*" in
*test:gpu-pause*) [ ! -e "$d/gpu.red" ] ;;
*) exit 0 ;;
esac
"#;

/// The GPU check's words, as the hook passes them to devenv.
const GPU_CHECK: &str = "tasks run --mode single test:gpu-pause";

/// One call the stand-in devenv recorded.
#[derive(Debug)]
struct Call {
    /// Its words, joined by spaces.
    words: String,
    /// `nice`'s output under it: the niceness.
    niceness: String,
    /// `ionice`'s output under it: the IO class.
    io_class: String,
    /// `CARGO_BUILD_JOBS`, or `unset`.
    cargo_jobs: String,
    /// `NEXTEST_TEST_THREADS`, or `unset`.
    test_threads: String,
}

impl Call {
    fn parse(line: &str) -> Call {
        let f: Vec<&str> = line.split('|').collect();
        let at = |n: usize| f.get(n).copied().unwrap_or_default().to_owned();
        Call {
            words: at(0),
            niceness: at(1),
            io_class: at(2),
            cargo_jobs: at(3),
            test_threads: at(4),
        }
    }
}

/// What one push recorded.
struct Push {
    status: ExitStatus,
    /// The pid team's stand-in ran as: the hook's, which `exec`s it.
    team_pid: Option<String>,
    /// team's words, or none when the hook never started it.
    team_args: Vec<String>,
    /// devenv's calls, in order.
    calls: Vec<Call>,
    /// The seconds since the epoch around the push.
    window: (u64, u64),
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("after the epoch")
        .as_secs()
}

/// A copy of the hook in a scratch repository whose fast gates are one line,
/// pushed with no range, so the hook takes its full path, with the GPU
/// check red when `gpu_red`.
fn push(case: &str, gpu_red: bool) -> Push {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir: PathBuf = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("push-gate-{case}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let bin = dir.join("bin");
    let repo = dir.join("repo");
    let scripts = repo.join("tools/scripts");
    fs::create_dir_all(&bin).expect("a scratch bin");
    fs::create_dir_all(&scripts).expect("a scratch repository");
    exec::script(&bin.join("team"), TEAM);
    exec::script(&bin.join("devenv"), DEVENV);
    if gpu_red {
        fs::write(bin.join("gpu.red"), "").expect("the red mark");
    }
    exec::copy(
        &root.join("tools/scripts/pre-push.sh"),
        &scripts.join("pre-push.sh"),
    );
    fs::write(scripts.join("fast-gates.txt"), "# one gate\nfast-gate\n").expect("the fast gates");
    let git = |args: &[&str]| {
        let status = Command::new("git")
            .args(args)
            .current_dir(&repo)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .status()
            .expect("git");
        assert!(status.success(), "git {args:?}: {status}");
    };
    git(&["init", "-q"]);
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let before = now();
    let status = Command::new("bash")
        .arg("./tools/scripts/pre-push.sh")
        .current_dir(&repo)
        .env("PATH", &path)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("PRE_COMMIT_FROM_REF")
        .env_remove("PRE_COMMIT_TO_REF")
        .env_remove("BAUD_PUSH_FULL")
        .env_remove("BAUD_PUSH_RUN")
        .env_remove("CARGO_BUILD_JOBS")
        .env_remove("NEXTEST_TEST_THREADS")
        .status()
        .expect("bash runs the hook");
    let after = now();
    let read = |name: &str| fs::read_to_string(bin.join(name)).unwrap_or_default();
    let team_pid = Some(read("team.pid").trim().to_owned()).filter(|p| !p.is_empty());
    let team_args = read("team.args").lines().map(str::to_owned).collect();
    let calls = read("devenv.calls").lines().map(Call::parse).collect();
    let _ = fs::remove_dir_all(&dir);
    Push {
        status,
        team_pid,
        team_args,
        calls,
        window: (before, after),
    }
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
#[test]
fn a_push_runs_its_gate_as_one_run_capped_at_the_lowest_priority() {
    let p = push("capped", false);
    assert!(p.status.success(), "the hook: {}", p.status);
    assert!(
        !p.team_args.is_empty(),
        "the gate did not start through team run; devenv's calls: {:?}",
        p.calls
    );
    let name = p.team_args.get(2).map(String::as_str).unwrap_or_default();
    let pid = p.team_pid.clone().unwrap_or_default();
    let (before, after) = p.window;
    let second = name
        .strip_prefix(&format!("push-{pid}-"))
        .and_then(|s| s.parse::<u64>().ok());
    assert!(
        second.is_some_and(|s| (before..=after).contains(&s)),
        "the run's name is not the hook's pid and the second it began ({pid}, {before}..={after}): {:?}",
        p.team_args
    );
    let words: Vec<&str> = p.team_args.iter().map(String::as_str).collect();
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
    assert!(!p.calls.is_empty(), "the hook ran no gate");
    for c in &p.calls {
        assert_eq!(
            (
                c.niceness.as_str(),
                c.io_class.as_str(),
                c.cargo_jobs.as_str(),
                c.test_threads.as_str()
            ),
            ("19", "idle", "16", "16"),
            "a gate ran uncapped or above the lowest priority: {c:?}"
        );
    }
}

/// **No gate of a push runs until the GPU check has passed**: the hook's
/// first devenv call is `test:gpu-pause` alone, before the fast gates and
/// either path, and when it fails the hook fails and calls devenv no more.
/// Perturbation: run a fast gate before it, leave it out, or go on past a
/// red one -- this names it.
#[test]
fn a_push_runs_no_gate_until_the_gpu_check_has_passed() {
    let green = push("gpu-green", false);
    assert!(green.status.success(), "the hook: {}", green.status);
    assert_eq!(
        green.calls.first().map(|c| c.words.as_str()),
        Some(GPU_CHECK),
        "the first gate is not the GPU check: {:?}",
        green.calls
    );
    assert!(
        green.calls.len() > 1,
        "the gates did not run after a green GPU check: {:?}",
        green.calls
    );
    let red = push("gpu-red", true);
    assert!(
        !red.status.success(),
        "the push passed with the GPU check red: {:?}",
        red.calls
    );
    let words: Vec<&str> = red.calls.iter().map(|c| c.words.as_str()).collect();
    assert_eq!(words, [GPU_CHECK], "a gate ran after a red GPU check");
}
