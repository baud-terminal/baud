//! **The merge queue's gate names each check that fails**: the judge runs
//! `enterTest`'s tasks in the merge tree and reads `FAILED: <name>` for a
//! check that fails, so each task's run ends in that line when it fails;
//! and `test:clean-tree`, run after every other task, fails when the run
//! changed the tree, so a gate that reformats what it checks cannot pass an
//! unformatted commit. The Ir gate is one of those tasks, and what else the
//! machine runs does not fail it. The judge starts only once the machine's
//! runs have room for the gate's memory, under a name no other run has.

use std::fs;
use std::path::Path;

fn devenv() -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    fs::read_to_string(root.join("devenv.nix")).expect("devenv.nix")
}

/// The tasks `enterTest` runs, in its order.
fn enter_test(nix: &str) -> Vec<String> {
    let open = "enterTest = lib.mkForce \"devenv tasks run ";
    let at = nix.find(open).expect("devenv.nix sets enterTest") + open.len();
    let list = &nix[at..at + nix[at..].find('"').expect("the list closes")];
    list.split_whitespace().map(str::to_owned).collect()
}

/// The text of task `name`'s attribute set, to its closing `};`.
fn task<'a>(nix: &'a str, name: &str) -> &'a str {
    let open = format!("\"{name}\" = {{");
    let at = nix
        .find(&open)
        .unwrap_or_else(|| panic!("devenv.nix defines no {name}"));
    let rest = &nix[at..];
    &rest[..rest.find("\n    };").expect("the task closes")]
}

/// **Each task of the gate names itself when it fails**: its `exec` goes
/// through `failed "<name>"`, which ends a failing run in
/// `FAILED: <name>`, the name without `test:`. Perturbation: run one task's
/// command bare -- this names the task.
#[test]
fn every_task_of_the_gate_names_itself_when_it_fails() {
    let nix = devenv();
    let tasks = enter_test(&nix);
    assert!(tasks.len() >= 14, "the gate's tasks: {tasks:?}");
    let helper = "failed = name: exec:";
    let at = nix.find(helper).expect("devenv.nix binds `failed`");
    let body = &nix[at..at + nix[at..].find(";\n").expect("the binding ends")];
    assert!(
        body.contains("FAILED: ${name}") && body.contains("exit 1"),
        "`failed` ends a failing run in its line: {body}"
    );
    for t in &tasks {
        let short = t.strip_prefix("test:").expect("a test task");
        let text = task(&nix, t);
        assert!(
            text.contains(&format!("exec = failed \"{short}\"")),
            "{t} does not name itself when it fails: {text}"
        );
    }
}

/// **The tree is clean after the gate**: `test:clean-tree` is the gate's
/// last task, after every other one has finished, and fails on any change
/// `git status --porcelain` shows. Perturbation: leave it out of
/// `enterTest`, or run it before a task -- this names it.
#[test]
fn the_gate_ends_by_finding_the_tree_unchanged() {
    let nix = devenv();
    let tasks = enter_test(&nix);
    assert_eq!(
        tasks.last().map(String::as_str),
        Some("test:clean-tree"),
        "{tasks:?}"
    );
    let clean = task(&nix, "test:clean-tree");
    assert!(clean.contains("git status --porcelain"), "{clean}");
    for t in tasks.iter().filter(|t| *t != "test:clean-tree") {
        assert!(
            clean.contains(&format!("\"{t}@completed\"")),
            "test:clean-tree runs before {t} ends: {clean}"
        );
    }
}

/// **The gate runs on lavapipe alone while GPU load is paused**: the dev
/// shell's loader sees lavapipe's manifest alone, with the implicit layers
/// off, and `test:gpu-pause` comes first, so `test:fmt`, and every task
/// after it, runs only once it has found the loader seeing lavapipe and
/// the CPU device alone. Perturbation: point the loader at Mesa's folder,
/// or run `test:fmt` before the check -- this names it.
#[test]
fn the_gate_runs_on_lavapipe_alone_while_gpu_load_is_paused() {
    let nix = devenv();
    let tasks = enter_test(&nix);
    assert_eq!(
        tasks.first().map(String::as_str),
        Some("test:gpu-pause"),
        "{tasks:?}"
    );
    assert!(
        task(&nix, "test:fmt").contains("after = [ \"test:gpu-pause\" ];"),
        "test:fmt waits for the check, a plain edge"
    );
    let check = task(&nix, "test:gpu-pause");
    assert!(
        check.contains("${lavapipeIcd}") && check.contains("--example vk-probe"),
        "{check}"
    );
    assert!(
        nix.contains("VK_DRIVER_FILES = lavapipeIcd;"),
        "the loader sees lavapipe's manifest alone"
    );
    assert!(
        nix.contains("VK_LOADER_LAYERS_DISABLE = \"~implicit~\";"),
        "no implicit layer loads"
    );
    assert!(
        nix.contains("lvp_icd.${pkgs.stdenv.hostPlatform.parsed.cpu.name}.json"),
        "lavapipe's manifest for the host's CPU"
    );
}

/// The tasks task `name` comes after, each as its `after` list writes it.
fn after(nix: &str, name: &str) -> Vec<String> {
    let text = task(nix, name);
    let Some(at) = text.find("after = [") else {
        return Vec::new();
    };
    let list = &text[at + "after = [".len()..];
    let list = &list[..list.find(']').expect("the list closes")];
    list.split_whitespace()
        .map(|t| t.trim_matches('"').to_owned())
        .collect()
}

/// **A red cargo step keeps no later one from running**: `test:check` runs
/// once `test:clippy` has ended, and `test:unit` once `test:check` has,
/// whatever their exit codes (`@completed`), so with clippy red in the
/// queue's baseline the judge still names a commit's test red. The order
/// stays, so no two of them build at once. Each is named in `enterTest`,
/// where its failure is hard. Perturbation: make either edge plain, or
/// leave the step before it out of `enterTest` -- this names it.
#[test]
fn a_red_cargo_step_keeps_no_later_one_from_running() {
    let nix = devenv();
    let tasks = enter_test(&nix);
    for (step, before) in [("test:check", "test:clippy"), ("test:unit", "test:check")] {
        assert!(
            tasks.iter().any(|t| t == before),
            "{before} is not in enterTest, so its failure is soft: {tasks:?}"
        );
        let edges = after(&nix, step);
        assert!(
            edges.contains(&format!("{before}@completed")),
            "{step} runs only once {before} passes: {edges:?}"
        );
    }
}

/// **The tests run only once the GPU check has passed**: an `@completed`
/// edge is met by a task skipped for a failed one before it, so `test:unit`,
/// whose suite opens every device the loader sees, reaches `test:gpu-pause`
/// by plain edges alone, and a red GPU check, or a format red after it,
/// skips the suite. Perturbation: drop `test:unit`'s or `test:check`'s
/// plain edge on `test:fmt` -- this names it.
#[test]
fn the_tests_run_only_once_the_gpu_check_has_passed() {
    let nix = devenv();
    for step in ["test:check", "test:unit"] {
        assert!(
            after(&nix, step).iter().any(|t| t == "test:fmt"),
            "{step} has no plain edge on test:fmt: {:?}",
            after(&nix, step)
        );
    }
    let mut at = "test:unit".to_owned();
    let mut path = vec![at.clone()];
    while at != "test:gpu-pause" {
        let plain: Vec<String> = after(&nix, &at)
            .into_iter()
            .filter(|t| !t.contains('@'))
            .collect();
        assert_eq!(
            plain.len(),
            1,
            "{at}'s plain edges, on the way from test:unit: {path:?}"
        );
        at = plain[0].clone();
        assert!(!path.contains(&at), "a cycle: {path:?}");
        path.push(at.clone());
    }
}

/// **The gate clippy-checks the macOS build on a Linux host**: `nix/rust.nix`
/// fetches the `aarch64-apple-darwin` standard library, and `test:macos`
/// runs the workspace's clippy for it, every target, warnings as errors, so
/// a change that leaves macOS code unused or unbuilt is red in the merge
/// queue that judges it on Linux. On a Mac `test:clippy` is that check
/// already. It runs after a red or skipped task before it (`@completed`),
/// as the gates after `test:unit` do. Perturbation: drop the target from
/// `nix/rust.nix`, or the task from `enterTest` -- this names it.
#[test]
fn the_gate_clippy_checks_the_macos_build_on_a_linux_host() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let rust = fs::read_to_string(root.join("nix/rust.nix")).expect("nix/rust.nix");
    assert!(
        rust.contains("\"aarch64-apple-darwin\""),
        "the dev shell fetches no macOS standard library: {rust}"
    );
    let nix = devenv();
    assert!(
        nix.contains("macTarget = \"aarch64-apple-darwin\";"),
        "devenv.nix names the macOS target"
    );
    assert!(
        enter_test(&nix).iter().any(|t| t == "test:macos"),
        "the gate runs no macOS check"
    );
    let check = task(&nix, "test:macos");
    assert!(
        check.contains("if isDarwin then \"true\" else")
            && check.contains(
                "cargo clippy --quiet ${scope} --all-targets --target ${macTarget} -- -D warnings"
            ),
        "{check}"
    );
    assert!(check.contains("@completed\" ];"), "{check}");
}

/// **The gate runs the Ir gate**: `test:perf-gate` is one of the gate's
/// tasks, so every commit the queue lands passes `tools/scripts/perf-gate.sh`
/// in the merge tree. It runs once the cargo chain has ended
/// (`test:publish@completed`), so its benches' builds and callgrind runs do
/// not share the machine with that chain's builds. Its baselines are x86_64
/// Linux's, so on any other host it says it is not run. Perturbation: leave
/// it out of `enterTest`, drop its edge, or run it on every host -- this
/// names it.
#[test]
fn the_gate_runs_the_ir_gate_once_the_cargo_chain_has_ended() {
    let nix = devenv();
    assert!(
        enter_test(&nix).iter().any(|t| t == "test:perf-gate"),
        "the gate runs no Ir gate"
    );
    let gate = task(&nix, "test:perf-gate");
    assert!(gate.contains("bash ./tools/scripts/perf-gate.sh"), "{gate}");
    assert!(
        gate.contains("after = [ \"test:publish@completed\" ];"),
        "{gate}"
    );
    assert!(
        gate.contains(
            "if pkgs.stdenv.hostPlatform.isLinux && pkgs.stdenv.hostPlatform.isx86_64 then \"bash ./tools/scripts/perf-gate.sh\" else"
        ),
        "{gate}"
    );
}

/// **The Ir gate runs each bench in pid and cgroup namespaces of its own**,
/// the off-path control's too. A bench that counts lists the machine's
/// processes before it measures, and refuses beside a warm build it finds
/// there. Every issue tree runs one, so a bench run outside the pid
/// namespace fails on what else the machine runs. The frame bench reads its
/// cgroup's path and copies it to the heap, so outside a cgroup namespace
/// its cells counts follow the scope that started the gate.
/// `tools/scripts/perf-gate.sh` writes the start of a run once, `isolated`,
/// the namespaces before the cleared environment, and starts every bench
/// through it: the callgrind runs and the off-path control. Perturbation:
/// start a bench with an `env -i` of its own, drop `-C`, or run the
/// off-path control without `isolated` -- this names it.
#[test]
fn the_ir_gate_runs_each_bench_in_pid_and_cgroup_namespaces_of_its_own() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let gate = fs::read_to_string(root.join("tools/scripts/perf-gate.sh")).expect("perf-gate.sh");
    let code: Vec<&str> = gate
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .collect();
    let cleared: Vec<&&str> = code
        .iter()
        .filter(|line| line.contains("env -i "))
        .collect();
    assert_eq!(
        cleared.len(),
        1,
        "the environment is cleared once: {cleared:?}"
    );
    let start = cleared[0];
    let namespace = start.find("\"$ns\" -r -p -f -C --mount-proc env -i ");
    assert!(
        start.starts_with("isolated=(") && namespace.is_some(),
        "the start of a run is not in its pid and cgroup namespaces: {start}"
    );
    let runs: Vec<&&str> = code
        .iter()
        .filter(|line| line.contains("\"${isolated[@]}\""))
        .collect();
    assert!(
        runs.iter()
            .any(|line| line.contains("exec \"${isolated[@]}\"")),
        "the callgrind runs: {runs:?}"
    );
    assert!(
        runs.iter()
            .any(|line| line.contains("\"${isolated[@]}\" BAUD_BENCH_OFF_PATH=1 ")),
        "the off-path control: {runs:?}"
    );
}

/// **The judge is built from the pinned source alone**: `nix/judge.nix`
/// builds `queue-judge` from the protocol checks' package where the
/// untracked `devenv.local.nix` gives its source, and names no path of one
/// machine. Perturbation: build the package's other check, or name the
/// source's path in the tracked module -- this names it.
#[test]
fn the_judge_is_built_from_the_pinned_source_alone() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let judge = fs::read_to_string(root.join("nix/judge.nix")).expect("nix/judge.nix");
    assert!(
        judge.contains("config = lib.mkIf (cfg.src != null) {"),
        "{judge}"
    );
    assert!(
        judge.contains(
            "cargoBuildFlags = [ \"-p\" \"cops-protocol-checks\" \"--bin\" \"queue-judge\" ];"
        ),
        "{judge}"
    );
    assert!(!judge.contains("file:/"), "a local path: {judge}");
    assert!(
        devenv().contains("./nix/judge.nix"),
        "devenv.nix imports it"
    );
}

/// **The judge starts only once the host's runs have room for its memory**:
/// `.ai/teams/issue.toml`'s `judge` runs the whole gate through
/// `judge-run`, which starts `team run` under a name of its own, and names
/// the gate's need, 32G, whose basis is MEASUREMENTS.md's "The gate's
/// memory". `team run` holds the judge while runs.slice would pass its
/// memory line. Perturbation: run the judge bare, start `team run` under a
/// fixed name, or name another need -- this names it.
#[test]
fn the_judge_starts_once_the_runs_have_room_for_its_memory() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let toml = fs::read_to_string(root.join(".ai/teams/issue.toml")).expect(".ai/teams/issue.toml");
    let judge = toml
        .lines()
        .find_map(|line| line.strip_prefix("judge = \""))
        .expect("issue.toml names a judge");
    let words: Vec<&str> = judge.trim_end_matches('"').split_whitespace().collect();
    assert_eq!(
        words.get(..8),
        Some(
            [
                "devenv",
                "shell",
                "--",
                "judge-run",
                "--needs",
                "32G",
                "--",
                "queue-judge",
            ]
            .as_slice()
        ),
        "{judge}"
    );
}

/// The text of devenv.nix's script `name`, between its `exec = ''` and the
/// `'';` that closes it; none when devenv.nix defines no such script.
#[cfg(target_os = "linux")]
fn script<'a>(nix: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("\n  scripts.{name}.exec = ''\n");
    let at = nix.find(&open)? + open.len();
    let rest = &nix[at..];
    Some(&rest[..rest.find("\n  '';")?])
}

/// **Each judge runs under a name `team run` has never learned**: team
/// admits a run at the lesser of its `--needs` and what it learned from
/// earlier runs of the same name, which is the peak of the judge's own
/// scope. The suite runs in a scope beside that one, so a repeated name
/// would be admitted below the gate's 32G. `judge-run` starts `team run`
/// under `judge-`, its pid and the second it began, and passes its own
/// words on after the name. Perturbation: a fixed name, or one without the
/// pid or the second -- this names it.
#[cfg(target_os = "linux")]
#[test]
fn the_judge_runs_under_a_name_team_has_never_learned() {
    use std::process::Command;
    use std::time::{SystemTime, UNIX_EPOCH};

    let nix = devenv();
    let body = script(&nix, "judge-run");
    assert!(
        body.is_some(),
        "devenv.nix has no judge-run script, so the judge starts under issue.toml's fixed name"
    );
    let body = body.unwrap_or_default();
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("queue-gate-judge-run-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("a scratch directory");
    // A stand-in for team: its pid and its words, one a line.
    let team = dir.join("team");
    fs::write(
        &team,
        "#!/bin/sh\necho $$ >\"${0%/*}/team.pid\"\nprintf '%s\\n' \"$@\" >\"${0%/*}/team.args\"\n",
    )
    .expect("the stand-in");
    let made = Command::new("chmod")
        .arg("+x")
        .arg(&team)
        .status()
        .expect("chmod");
    assert!(made.success());
    let path = format!(
        "{}:{}",
        dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let now = || {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("after the epoch")
            .as_secs()
    };
    let before = now();
    let ran = Command::new("bash")
        .args([
            "-c",
            body,
            "judge-run",
            "--needs",
            "32G",
            "--",
            "queue-judge",
        ])
        .env("PATH", &path)
        .status()
        .expect("bash runs the script");
    let after = now();
    assert!(ran.success(), "judge-run: {ran}");
    let pid = fs::read_to_string(dir.join("team.pid")).expect("team ran");
    let args = fs::read_to_string(dir.join("team.args")).expect("team ran");
    let _ = fs::remove_dir_all(&dir);
    let words: Vec<&str> = args.lines().collect();
    let name = words.get(2).copied().unwrap_or_default();
    let second = name
        .strip_prefix(&format!("judge-{}-", pid.trim()))
        .and_then(|s| s.parse::<u64>().ok());
    assert!(
        second.is_some_and(|s| (before..=after).contains(&s)),
        "the judge's name is not its pid and the second it began ({}, {before}..={after}): {words:?}",
        pid.trim()
    );
    assert_eq!(
        words,
        ["run", "--name", name, "--needs", "32G", "--", "queue-judge"]
    );
}

/// **The gate reads the signatures of what the tree adds**: `enterTest`
/// runs `test:signatures`, which runs `cargo xtask signatures`, and the dev
/// shell carries the gpg it reads them with. Perturbation: leave the task
/// out of `enterTest`, or `pkgs.gnupg` out of the shell -- this names it.
#[test]
fn the_gate_reads_the_signatures_with_the_shell_s_gpg() {
    let nix = devenv();
    let tasks = enter_test(&nix);
    assert!(tasks.iter().any(|t| t == "test:signatures"), "{tasks:?}");
    let signatures = task(&nix, "test:signatures");
    assert!(
        signatures.contains("\"cargo xtask signatures\""),
        "{signatures}"
    );
    assert!(
        nix.contains("\n    pkgs.gnupg\n"),
        "the dev shell carries gpg"
    );
}
