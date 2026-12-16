{ pkgs
, config
, lib
, ...
}:
# **team, where the checkout gives its source**: the issue trees' tool, and
# the main checkout's merge queue, review and live view. The source is set
# by the untracked `devenv.local.nix` of the checkout that runs them, with
# `baud.team.src = builtins.fetchGit { … };`, so the tracked files name no
# path of one machine, `devenv.lock` takes nothing from it, and a shell
# without that file has none of what follows
# (`crates/xtask/tests/team_processes.rs`).
let
  cfg = config.baud.team;
  # A process of the main checkout alone: an issue tree's own `devenv up`
  # says so and exits 0, so the tree's up stays healthy and no tree starts a
  # second queue. A tree is told by its git directory, which differs from
  # the common one in a worktree.
  inMainCheckout = said: body: ''
    if [ "$(git rev-parse --absolute-git-dir)" != "$(git rev-parse --path-format=absolute --git-common-dir)" ]; then
      echo "${said}, not in $PWD"
      exit 0
    fi
    ${body}'';
  # One of team's runs, then how it ended: devenv runs each exec under
  # `set -e`, so the run's exit is taken with `||`, and `stopped` records it
  # and stops what the run left running.
  teamRun = what: ''
    team="/etc/profiles/per-user/$USER/bin/team"
    ran=0
    "$team" ${what} run || ran=$?
    "$team" ${what} stopped "$ran"
  '';
in
{
  options.baud.team.src = lib.mkOption {
    type = lib.types.nullOr lib.types.path;
    default = null;
    description = "team's source, from the untracked devenv.local.nix; none, and the shell has no team of its own.";
  };

  config = lib.mkIf (cfg.src != null) {
    # team, built from its package, and cue, which its message check reads
    # the protocol's schemas with.
    packages = [
      (pkgs.callPackage "${cfg.src}/package.nix" { })
      pkgs.cue
    ];

    # **team's three, in the main checkout alone**: the live view of this
    # repository, on the port `.ai/teams/issue.toml` names; the review of
    # every new head of an issue branch, against the files its
    # `review_rules` names; and the merge queue, which lands each branch
    # marked ready by a fast-forward of development once its head is
    # reviewed clean and the judge passes it. Not under `devenv test`.
    processes = lib.mkIf (!config.devenv.isTesting) {
      team-view.exec = inMainCheckout "team-view: a repository's part is served from its main checkout alone"
        ''exec "/etc/profiles/per-user/$USER/bin/team" view --repo'';
      review.exec = inMainCheckout "review: team's review runs in the main checkout alone" (teamRun "review");
      merge-queue.exec = inMainCheckout "merge-queue: team's merge queue runs in the main checkout alone" (teamRun "queue");
    };
  };
}
