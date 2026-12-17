//! **team's three processes run in the main checkout alone, where the
//! checkout turns them on**: the merge queue, the review and the live view
//! are `devenv up` processes of the main checkout (`nix/team.nix`), defined
//! only where the untracked `devenv.local.nix` sets `baud.team.enable`, so a
//! clone without that line starts none. Each runs the team the user's login
//! profile installs, and the shell builds none of its own. An issue tree's
//! own `up` says so and exits 0, so the tree's up stays healthy and no tree
//! starts a second queue.

use std::fs;
use std::path::Path;

fn read(name: &str) -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    fs::read_to_string(root.join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// The body of the nix indented string that `open` starts, to its close.
fn binding<'a>(nix: &'a str, open: &str) -> &'a str {
    let at = nix
        .find(open)
        .unwrap_or_else(|| panic!("nix/team.nix binds no {open:?}"))
        + open.len();
    let rest = &nix[at..];
    &rest[..rest.find("'';").expect("the string closes")]
}

/// **Each of the three is wrapped in the main-checkout guard, only where
/// the checkout turns them on, and none starts under `devenv test`**: the
/// guard tells a tree by its git directory differing from the common one,
/// as a worktree's does, and exits 0 there. Perturbation: start the queue
/// without the guard, make the guard exit 1, define the processes whether
/// or not the checkout turns them on, or start them under `devenv test` --
/// this names it.
#[test]
fn the_queue_the_review_and_the_view_run_in_the_main_checkout_alone() {
    let nix = read("nix/team.nix");
    let guard = binding(&nix, "inMainCheckout = said: body: ''");
    for needle in [
        "git rev-parse --absolute-git-dir",
        "git rev-parse --path-format=absolute --git-common-dir",
        "exit 0",
        "${body}",
    ] {
        assert!(
            guard.contains(needle),
            "the guard lacks {needle:?}: {guard}"
        );
    }
    assert!(
        !guard.contains("exit 1"),
        "a tree's up stays healthy: {guard}"
    );
    assert!(
        nix.contains("options.baud.team.enable = lib.mkEnableOption "),
        "the checkout turns the processes on: {nix}"
    );
    let on = nix
        .find("config = lib.mkIf cfg.enable {")
        .expect("the processes are defined only where the checkout turns them on");
    assert!(
        !nix[..on].contains("processes ="),
        "processes defined whether or not the checkout turns them on: {nix}"
    );
    let started = on
        + nix[on..]
            .find("processes = lib.mkIf (!config.devenv.isTesting) {")
            .expect("the processes start outside `devenv test` alone");
    let processes = &nix[started..];
    for (process, run) in [
        ("merge-queue", "teamRun \"queue\""),
        ("review", "teamRun \"review\""),
        ("team-view", "view --repo"),
    ] {
        let open = format!("{process}.exec = inMainCheckout ");
        let at = processes
            .find(&open)
            .unwrap_or_else(|| panic!("nix/team.nix starts no {process} through the guard"));
        let line = &processes[at..at + processes[at..].find(';').expect("the binding ends")];
        assert!(line.contains(run), "{process} runs {run}: {line}");
    }
    assert!(
        nix.contains("/etc/profiles/per-user/$USER/bin/team"),
        "the processes run the installed team"
    );
    assert!(
        read("devenv.nix").contains("./nix/team.nix"),
        "devenv.nix imports team's module"
    );
}

/// **The shell carries no team of its own**: devenv.nix and every module it
/// names build no team. The judge's module (`nix/judge.nix`) alone builds a
/// package from a source or takes one from the untracked
/// `devenv.local.nix`, none names nixpkgs' or an input's team, and
/// devenv.yaml takes no team input, so `team` in the shell is the one the
/// user's login profile installs. A team the shell built would come first
/// on its PATH and stay at the revision devenv's evaluation cache holds.
/// Perturbation: build a package from a source in devenv.nix or any module
/// it names other than the judge's, give one of them an option for a
/// source, or take team as an input in devenv.yaml -- this names it.
#[test]
fn the_shell_carries_no_team_of_its_own() {
    let devenv = read("devenv.nix");
    let mut modules = vec!["devenv.nix".to_owned()];
    for (at, _) in devenv.match_indices("./nix/") {
        let named: String = devenv[at + 2..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || "/-_.".contains(*c))
            .collect();
        let Some(end) = named.find(".nix") else {
            continue;
        };
        let module = named[..end + 4].to_owned();
        if !modules.contains(&module) {
            modules.push(module);
        }
    }
    assert!(
        modules.iter().any(|m| m == "nix/team.nix"),
        "devenv.nix names team's module: {modules:?}"
    );
    for module in &modules {
        let text = read(module);
        for named in ["pkgs.team", "inputs.team"] {
            assert!(
                !text.contains(named),
                "{module} gives the shell a team of its own ({named:?})"
            );
        }
        if module == "nix/judge.nix" {
            continue;
        }
        for built in ["callPackage", "package.nix", "types.path"] {
            assert!(
                !text.contains(built),
                "{module} builds a package from a source ({built:?}); the judge's module alone does"
            );
        }
    }
    let inputs: Vec<_> = read("devenv.yaml")
        .lines()
        .filter(|l| l.trim_start().starts_with("team:") || l.contains("/team"))
        .map(str::to_owned)
        .collect();
    assert!(
        inputs.is_empty(),
        "devenv.yaml takes team as an input: {inputs:?}"
    );
}

/// **The tracked files name no path of one machine**: devenv fetches every
/// input a shell names and locks it in `devenv.lock`, so a local one would
/// stop a shell anywhere else and dirty the lock here. Perturbation: name a
/// local path in devenv.yaml, devenv.nix or nix/team.nix -- this names the
/// line.
#[test]
fn the_tracked_files_name_no_local_path() {
    for name in ["devenv.yaml", "devenv.nix", "nix/team.nix"] {
        let text = read(name);
        let local: Vec<_> = text.lines().filter(|l| l.contains("file:/")).collect();
        assert!(local.is_empty(), "{name} names a local path: {local:?}");
    }
}
