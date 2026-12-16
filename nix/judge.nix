{ pkgs
, config
, lib
, ...
}:
# **The merge queue's judge, where the checkout gives its source**:
# `queue-judge`, which runs the gate in the merge tree and writes the
# verdict the queue reads, built from the protocol checks' crate at the
# revision the untracked `devenv.local.nix` pins, with
# `baud.copsProtocol.src = builtins.fetchGit { …; rev = …; };`. That
# package builds only its other check, so its build flags name the judge.
# A shell without that file has no judge.
let
  cfg = config.baud.copsProtocol;
in
{
  options.baud.copsProtocol.src = lib.mkOption {
    type = lib.types.nullOr lib.types.path;
    default = null;
    description = "The protocol checks' source at a pinned revision, from the untracked devenv.local.nix; none, and the shell has no judge.";
  };

  config = lib.mkIf (cfg.src != null) {
    packages = [
      ((pkgs.callPackage "${cfg.src}/package.nix" {
        inherit (cfg) src;
        rev = cfg.src.rev or null;
      }).overrideAttrs (old: {
        pname = "queue-judge";
        cargoBuildFlags = [ "-p" "cops-protocol-checks" "--bin" "queue-judge" ];
        meta = old.meta // { mainProgram = "queue-judge"; };
      }))
    ];
  };
}
