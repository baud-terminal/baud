//! **team's three processes run in the main checkout alone, and only where
//! the checkout gives team's source**: the merge queue, the review and the
//! live view are `devenv up` processes of the main checkout
//! (`nix/team.nix`). team's source is set by the untracked
//! `devenv.local.nix`, so the tracked files name no path of one machine and
//! a shell without that file enters with none of them. An issue tree's own
//! `up` says so and exits 0, so the tree's up stays healthy and no tree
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

/// **Each of the three is wrapped in the main-checkout guard, and only
/// where team's source is given**: the guard tells a tree by its git
/// directory differing from the common one, as a worktree's does, and
/// exits 0 there. Perturbation: start the queue without the guard, make
/// the guard exit 1, or define the processes whether or not the source is
/// given -- this names it.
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
    let given = nix
        .find("config = lib.mkIf (cfg.src != null) {")
        .expect("the processes are team's only where its source is given");
    let processes = &nix[given..];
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

/// **The tracked files name no path of one machine**: devenv fetches every
/// input a shell names and locks it in `devenv.lock`, so a local one would
/// stop a shell anywhere else and dirty the lock here. team's source comes
/// from the untracked `devenv.local.nix` alone. Perturbation: name team in
/// devenv.yaml, or its path in nix/team.nix -- this names the line.
#[test]
fn the_tracked_files_name_no_local_path() {
    for name in ["devenv.yaml", "devenv.nix", "nix/team.nix"] {
        let text = read(name);
        let local: Vec<_> = text.lines().filter(|l| l.contains("file:/")).collect();
        assert!(local.is_empty(), "{name} names a local path: {local:?}");
    }
    assert!(
        read("nix/team.nix").contains("(pkgs.callPackage \"${cfg.src}/package.nix\" { })"),
        "the shell builds team from its package where its source is given"
    );
}
