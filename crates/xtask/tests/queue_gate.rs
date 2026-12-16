//! **The merge queue's gate names each check that fails**: the judge runs
//! `enterTest`'s tasks in the merge tree and reads `FAILED: <name>` for a
//! check that fails, so each task's run ends in that line when it fails;
//! and `test:clean-tree`, run after every other task, fails when the run
//! changed the tree, so a gate that reformats what it checks cannot pass an
//! unformatted commit. The Ir gate is one of those tasks, and what else the
//! machine runs does not fail it.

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
/// not share the machine with that chain's builds. A Mac has no valgrind and
/// no baselines for its ISA, so there it says it is not run.
/// Perturbation: leave it out of `enterTest`, or drop its edge -- this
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
    assert!(gate.contains("if isDarwin then"), "{gate}");
}

/// **The Ir gate runs each bench in a pid namespace of its own**, the
/// off-path control's too. A bench that counts lists the machine's
/// processes before it measures, and refuses beside a warm build it finds
/// there. Every issue tree runs one, so a bench run outside the namespace
/// fails on what else the machine runs. Each `env -i` that
/// `tools/scripts/perf-gate.sh` starts a bench with comes after
/// `--mount-proc` on its line. Perturbation: run the off-path control
/// without `"$ns"` -- this names it.
#[test]
fn the_ir_gate_runs_each_bench_in_a_pid_namespace_of_its_own() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let gate = fs::read_to_string(root.join("tools/scripts/perf-gate.sh")).expect("perf-gate.sh");
    let runs: Vec<&str> = gate
        .lines()
        .filter(|line| !line.trim_start().starts_with('#') && line.contains("env -i "))
        .collect();
    assert!(runs.len() >= 2, "the gate's bench runs: {runs:?}");
    for line in runs {
        let namespace = line.find("\"$ns\" -r -p -f --mount-proc ");
        let cleared = line.find("env -i ");
        assert!(
            matches!((namespace, cleared), (Some(n), Some(e)) if n < e),
            "a bench runs outside its pid namespace: {line}"
        );
    }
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
