{ pkgs
, config
, lib
, ...
}:
let
  cargoToml = builtins.fromTOML (builtins.readFile ./Cargo.toml);
  # The root manifest is a virtual workspace, so there is no `package` table to
  # read: the name is the repo, the shared metadata lives in workspace.package.
  packageName = "baud";
  packageVersion = cargoToml.workspace.package.version;
  packageDescription = cargoToml.workspace.package.description or "";

  # Explicit rather than implied by default-members, so adding a crate that is
  # not a default member cannot quietly drop out of the check suite.
  scope = "--workspace";

  # `test:unit`'s test build and run, and with `--no-run` the warm process's
  # build: one string, so the two cannot build with different RUSTFLAGS or a
  # different profile, and the gate finds the watcher's artifacts current.
  # `crates/baud-bench/tests/warm.rs` holds both sites to it. Not `--no-fail-fast`,
  # which nextest refuses beside `--no-run`; `test:unit` adds it.
  unitBuild = "RUSTFLAGS='-D warnings' cargo nextest run --release --cargo-quiet ${scope}";

  # **The event rig, macOS's** (`crates/baud-app/tests/event_rig.rs`): every effect
  # baud asks of the OS runs in a turn of its own. It needs `baud` built
  # with the test-only `effect-probe` feature, so it is a build of its own,
  # under the gate's RUSTFLAGS, in `release-probe`'s directory (the
  # workspace Cargo.toml says why). `test:unit` runs it after the suite, and
  # the warm process builds it after the suite's build.
  rigBuild = "RUSTFLAGS='-D warnings' cargo nextest run --cargo-profile release-probe --cargo-quiet -p baud --features effect-probe --test event_rig";
  # **A band's reserve, held to its count** (`crates/baud-core/tests/band_reserve.rs`):
  # it needs `baud-core` built with the test-only `probe-band-pin` feature,
  # so it is a build of its own, as the rig is, on every host.
  pinBuild = "RUSTFLAGS='-D warnings' cargo nextest run --cargo-profile release-probe --cargo-quiet -p baud-core --features probe-band-pin,alloc --test band_reserve";
  isDarwin = pkgs.stdenv.hostPlatform.isDarwin;
  # The rig runs every row here: `BAUD_RIG_ROWS` set, it would run only the
  # rows it names and pass, so `test:unit` refuses rather than run it.
  rigRun = if isDarwin then " if [ -n \"\${BAUD_RIG_ROWS+set}\" ]; then echo 'test:unit: BAUD_RIG_ROWS is set, and the rig would run only the rows it names: the gate runs every row' >&2; c=1; else ${rigBuild}; c=$?; fi;" else " c=0;";
  warmBuild = if isDarwin then "${unitBuild} --no-run && ${rigBuild} --no-run && ${pinBuild} --no-run" else "${unitBuild} --no-run && ${pinBuild} --no-run";
  # lavapipe's manifest in the pinned Mesa, for the host's CPU: the one
  # driver the dev shell's loader sees while GPU load is paused.
  lavapipeIcd = "${pkgs.mesa}/share/vulkan/icd.d/lvp_icd.${pkgs.stdenv.hostPlatform.parsed.cpu.name}.json";
  # **A gate task that fails says which**: its run, then `FAILED: <name>`
  # when it failed, the line the merge queue's judge reads a failed check
  # by, as `dev-ci` prints it (`crates/xtask/tests/queue_gate.rs`).
  failed = name: exec: ''
    { ${exec}
    } || { echo "FAILED: ${name}"; exit 1; }'';
  # **Every task and script here that runs tests runs as one run**
  # (`tools/scripts/bounded --run`): on Linux where the user has a runs.slice,
  # one systemd scope, and each test binary in it a leaf cgroup at the bound;
  # nextest starts a binary for each test, so there the runner refuses it
  # outside a run. Elsewhere a run is its command as it is: on Linux with no
  # runs.slice each test has the script's per-process `ulimit -v`, and on macOS
  # each test binary's tree the watcher's bound (`tools/scripts/bounded.rs`).
  inRun = exec: "./tools/scripts/bounded --run -- bash -c ${lib.escapeShellArg exec}";
  # The watcher, for `devenv up` and `warm-run` alike. No no-LTO arm: a
  # re-run after a small fix builds `--cargo-profile fast` in its own slot's
  # target directory, which cargo keys on that path, so a build here would
  # warm nothing it reads.
  watch = "exec bash \"$DEVENV_ROOT/tools/scripts/warm.sh\" watch ${lib.escapeShellArg warmBuild}";
  baconConfig = ''
    default_job = "watch"
    [jobs.watch]
    command = ["bash", "-c", "exec bash \"$BAUD_WATCH_JOB\" clippy"]
    need_stdout = true
    allow_warnings = true
    on_change_strategy = "wait_then_restart"
  '';
  # cargo-watch watches the whole repository, and its walk never enters what
  # no edit is made in: this checkout's agents' sessions, devenv's state, git
  # and any build folder. The workspace's own builds go to a target outside
  # the tree (`CARGO_TARGET_DIR`, set in the untracked `devenv.local.nix`):
  # a `target/` of tens of gigabytes in the tree held watchexec's first walk
  # for over twenty minutes, before its first run.
  watchIgnores = lib.concatMapStringsSep " " (p: "-i ${lib.escapeShellArg p}") [
    ".claude/"
    ".devenv*"
    ".git/"
    "target*"
  ];
  noJob = name: ''
    if [ -z "''${BAUD_WATCH_JOB:-}" ] || [ -z "''${BAUD_WATCH:-}" ]; then
      echo "${name}: BAUD_WATCH_JOB or BAUD_WATCH is unset (devenv.local.nix names the job script and the folder the benches read); not watching"
      exec sleep 2147483647
    fi
  '';

  # The bare-metal gate. Building baud-core for a target with no OS and no
  # allocator is what actually proves #![no_std] and the default-off `alloc`
  # feature; a green build on the host proves neither.
  bareTarget = "x86_64-unknown-none";
  # The Linux gate. `baud-app`'s Wayland driver is `cfg(target_os = "linux")`,
  # so a host build on this Mac never compiles it; the Linux standard library
  # `nix/rust.nix` fetches lets clippy type-check it here. A module nothing
  # builds does not go red, it goes absent.
  linuxTarget = "aarch64-unknown-linux-gnu";
  # The macOS gate, the Linux gate's mirror. baud's macOS code is
  # `cfg(target_os = "macos")`, so a build on a Linux host never compiles
  # it; the macOS standard library `nix/rust.nix` fetches lets clippy
  # type-check it there. Nothing links for it.
  macTarget = "aarch64-apple-darwin";
  # The disassembler `test:x86-avx2` reads the AVX2 arm with. GNU objdump,
  # whose AT&T output is what `tools/scripts/x86-avx2.sh` matches; only Linux
  # builds it, since the script refuses every other host first.
  objdump =
    if pkgs.stdenv.hostPlatform.isLinux
    then "${pkgs.binutils-unwrapped}/bin/objdump"
    else "objdump";
  # **nextest 0.9.152, over the pinned nixpkgs' 0.9.146**, on Linux: it
  # starts a test waiting for slots in its test group, as `pty`'s two wide
  # tests do, when a test outside the group frees them. macOS keeps the
  # pinned 0.9.146, whose Darwin patch does not apply to 0.9.152's source.
  # Drop it once the pinned nixpkgs carries 0.9.151 or later.
  nextest = if !pkgs.stdenv.hostPlatform.isLinux then pkgs.cargo-nextest else
  pkgs.cargo-nextest.overrideAttrs (finalAttrs: _: {
    version = "0.9.152";
    src = pkgs.fetchzip {
      url = "https://github.com/nextest-rs/nextest/archive/refs/tags/cargo-nextest-${finalAttrs.version}.tar.gz";
      hash = "sha256-dhDHhvUkpuq9rPQNEAlNNLhECn74qAPytWpbduqrNDs=";
    };
    cargoDeps = pkgs.rustPlatform.fetchCargoVendor {
      inherit (finalAttrs) src;
      name = "cargo-nextest-${finalAttrs.version}";
      hash = "sha256-RNfnqA4x1/Tb7IAYJtP5NhMiW5SahQ7AKldIIkz8sYs=";
    };
  });
in
{
  # Set root explicitly for flake compatibility
  devenv.root = lib.mkDefault (builtins.toString ./.);

  dotenv.enable = true;
  imports = [
    ./nix/rust.nix
    # team's merge queue, review and live view, where the untracked
    # devenv.local.nix turns them on (`nix/team.nix`).
    ./nix/team.nix
    # The merge queue's judge, where devenv.local.nix pins its source
    # (`nix/judge.nix`).
    ./nix/judge.nix
  ];

  # **The SDK the shell links against, 26 or later**: the flake's package's
  # (`nix/darwin-sdk.nix`), in place of nixpkgs' default 14.4, so a build
  # here draws the title bar the installed app and a `cargo install` draw.
  # devenv sets SDKROOT and DEVELOPER_DIR from it.
  apple.sdk = if isDarwin then import ./nix/darwin-sdk.nix pkgs else null;

  # Additional packages for development
  packages = [
    pkgs.git
    pkgs.pkg-config
    # `test:unit` runs the tests through nextest (since 2026-10-07):
    # `cargo test` runs the ~120 test binaries one after another, so a binary
    # with one long test left the other cores idle until it finished. nextest
    # runs every test of every binary across all cores, each in its own
    # process. It does not run doctests, so `test:unit` runs those after it
    # with `cargo test --doc`.
    nextest
    # `test:changelog` reads the history through git-cliff
    # (`cargo xtask changelog`).
    pkgs.git-cliff
    # A history rewrite runs from the shell as well.
    pkgs.git-filter-repo
    # `test:signatures` reads each commit's signature with gpg itself
    # (`cargo xtask signatures`).
    pkgs.gnupg
    # The `warm` process watches the tree through watchexec
    # (`tools/scripts/warm.sh watch`).
    pkgs.watchexec
    # `kitten icat` for the live check that it draws under baud's default
    # config (`crates/baud-app/src/programs.rs`), which a machine without kitten
    # skips. kitty's package carries `kitten`.
    pkgs.kitty
    # The two watchers `devenv up` runs (`processes` below).
    pkgs.bacon
    pkgs.cargo-watch
  ]
  # dash, for the pty test that opens the controlling terminal through a
  # shell that opens none before its command
  # (`pty::tests::a_spawned_child_opens_its_controlling_terminal_by_dev_tty`).
  # macOS ships it at /bin/dash; a Linux host may have none.
  # valgrind, for the deterministic counter gate (`tools/scripts/perf-gate.sh`, run
  # by `test:perf-gate`), which counts instructions and simulated cache
  # misses in the function each gate names through callgrind; nixpkgs marks it
  # broken on aarch64-darwin, and the gate runs on x86-64 Linux.
  ++ lib.optionals pkgs.stdenv.hostPlatform.isLinux [ pkgs.dash pkgs.valgrind ];

  # **The release test build, kept warm while you work.** `warm-run` runs a
  # watcher in the foreground that runs
  # `test:unit`'s builds, `--no-run`, at nice 19: on Linux in the idle IO class
  # as one run (`tools/scripts/bounded --run`), started through `team run`
  # where team is installed, and on macOS under `tools/scripts/bounded`,
  # 2 s after the last save, so the gate finds nothing left to compile in this
  # checkout's `./target`. `warm-pause`
  # stops the build in flight and starts no other until `warm-resume`,
  # `warm-status` prints one line on the watcher, the pause and the build,
  # and every bench and timing example refuses to measure beside an unpaused
  # watcher (`crates/baud-bench/src/warm.rs`). `tools/scripts/warm.sh` has the rest.
  #
  # **Not under `devenv test`**, which starts every process before it runs
  # `enterTest` and stops them all after (devenv 2.4.0, `test` in
  # devenv/src/devenv/mod.rs): the gate would start a build beside its own,
  # and stop the `devenv up` already running.
  # **The two watchers, bacon (clippy) and cargo-watch (the workspace's
  # tests, never a Metal one), replace `warm` under `devenv up`.** `warm` kept this checkout's
  # release test build warm for a gate run here; the gate now builds in its
  # own clone and target, so a warm build here only took CPU from the work.
  # `warm-run`, `warm-pause` and `warm-status` stay for a foreground use and
  # for the benches' refusal beside a watcher. Each watcher runs ONE job
  # script, named by `BAUD_WATCH_JOB`, and its folder is `BAUD_WATCH`, both
  # set in the untracked `devenv.local.nix` (a bench refuses while that folder
  # holds no `.paused`, crates/baud-bench/src/warm.rs): it builds in its own target outside this tree,
  # runs under `tools/scripts/bounded`, honours a pause, never runs a Metal test,
  # and writes its result outside the tree. Unset, a watcher says so and
  # idles. bacon 3.26: headless, no `.bacon-locations` export, and a change
  # during a run waits for it to end (`wait_then_restart`), so a run is never
  # killed half way. cargo-watch 8.5: the whole repository but
  # `watchIgnores` (above), `--no-restart` so a change during a run queues one
  # run after it (never kills the one in flight, and never drops the change, as
  # `--watch-when-idle` did: an edit made during a five-minute run got no run of
  # its own), and a 5 s debounce, since its job is the whole workspace's tests.
  # A run writes nothing into the tree (its target is outside it, and the job
  # turns proptest's failure files off), so it cannot queue itself.
  processes = lib.mkIf (!config.devenv.isTesting) {
    bacon.exec = noJob "bacon" + ''
      exec bacon --headless --no-export-locations --config-toml ${lib.escapeShellArg baconConfig}
    '';
    cargo-watch.exec = noJob "cargo-watch" + ''
      exec cargo watch --no-restart -d 5 ${watchIgnores} -s 'exec bash "$BAUD_WATCH_JOB" test'
    '';
  };

  scripts.warm-run.exec = watch;

  scripts.warm-status.exec = ''
    bash "$DEVENV_ROOT/tools/scripts/warm.sh" status
  '';

  scripts.warm-pause.exec = ''
    bash "$DEVENV_ROOT/tools/scripts/warm.sh" pause
  '';

  scripts.warm-resume.exec = ''
    bash "$DEVENV_ROOT/tools/scripts/warm.sh" resume
  '';

  # **The merge queue's judge, under a name no other run has.**
  # `.ai/teams/issue.toml`'s `judge` is `judge-run --needs 32G -- queue-judge
  # ...`: this starts `team run` with those words, named `judge-`, its pid
  # and the second it began. team admits a run at the lesser of its
  # `--needs` and what it learned from earlier runs of the same name, and
  # what it learns is the peak of the judge's own scope, while the suite
  # runs in a scope beside it (`tools/scripts/bounded --run`). A name with no
  # earlier run is admitted at its `--needs`.
  scripts.judge-run.exec = ''
    exec team run --name "judge-$$-$EPOCHSECONDS" "$@"
  '';

  # Development scripts
  #
  # **No `--all-features`.** It turned on every ceiling and probe arm at once,
  # and the arms are wrong by construction and stub one another out: on
  # e2dc386 baud-core's lib did not compile that way under `-D warnings`
  # (an unreachable statement, an unused `mut`, an unused parameter, two
  # methods never called), so the script was red on a green tree.
  # `test:features` checks each arm alone, which is how an arm is used.
  scripts.dev-test.exec = ''
    echo "Running tests..."
    "$DEVENV_ROOT/tools/scripts/bounded" --run -- bash -c ${lib.escapeShellArg ''
      RUSTFLAGS="-D warnings" cargo nextest run --release --no-fail-fast ${scope}; a=$?
      RUSTFLAGS="-D warnings" cargo test --release --doc ${scope}; b=$?
      [ "$a" -eq 0 ] && [ "$b" -eq 0 ]
    ''}
  '';

  scripts.dev-fmt.exec = ''
    echo "Checking formatting..."
    treefmt --fail-on-change
  '';

  # **`--all-targets`, because without it clippy sees neither `tools/tests/` nor a
  # `#[cfg(test)] mod`.** The gate was green for as long as it has existed
  # while `cargo clippy --workspace --all-targets` carried 13 errors -- five
  # `format!`s with nothing to interpolate, two hand-rolled range tests, three
  # loops indexing what they could iterate, two tuple types past the
  # complexity bar, and a test module with six functions hidden behind it.
  # That is this repo's gate-scoped-to-less-than-it-appears failure, in the
  # one gate whose whole job is to read every line that compiles.
  scripts.dev-lint.exec = ''
    echo "Running clippy..."
    cargo clippy --quiet ${scope} --all-targets -- -D warnings
  '';

  # **`baud` runs the release build.** `cargo run` builds the dev profile, in
  # which the app is unoptimised; this builds and runs the release profile, the
  # one the package ships, from any directory, with any arguments passed
  # through.
  scripts.baud.exec = ''
    cargo run --release --quiet --manifest-path "$DEVENV_ROOT/Cargo.toml" -p baud -- "$@"
  '';

  scripts.dev-check.exec = ''
    echo "Checking compilation..."
    cargo check --quiet ${scope}
  '';

  scripts.dev-bare.exec = ''
    echo "Building baud-core for ${bareTarget} (no_std, no alloc)..."
    cargo build --release -p baud-core --target ${bareTarget}
  '';

  scripts.dev-audit.exec = ''
    echo "Running the type-system audit..."
    sh ./tools/audit_all.sh
  '';

  scripts.dev-ci.exec = ''
    echo "Running a subset of the checks (devenv test runs them all)..."
    echo "=== fmt ==="
    treefmt --fail-on-change || { echo "FAILED: fmt"; exit 1; }
    echo "=== clippy ==="
    cargo clippy --quiet ${scope} --all-targets -- -D warnings || { echo "FAILED: clippy"; exit 1; }
    echo "=== check ==="
    # --all-targets, because a plain check builds neither benches nor
    # examples and `cargo test` does not build a bench target either. Three
    # commits landed green over a `baud-bench` bench that did not compile
    # before this was noticed; the feature-arm gate had already been
    # caught by the same gap and fixed only for itself.
    cargo check --quiet --all-targets ${scope} || { echo "FAILED: check"; exit 1; }
    echo "=== test ==="
    "$DEVENV_ROOT/tools/scripts/bounded" --run -- bash -c ${lib.escapeShellArg ''
      RUSTFLAGS="-D warnings" cargo nextest run --release --cargo-quiet --no-fail-fast ${scope}; a=$?
      RUSTFLAGS="-D warnings" cargo test --release --quiet --doc ${scope}; b=$?
      [ "$a" -eq 0 ] && [ "$b" -eq 0 ]
    ''} || { echo "FAILED: test"; exit 1; }
    echo "=== bare metal ==="
    cargo build --release --quiet -p baud-core --target ${bareTarget} || { echo "FAILED: bare"; exit 1; }
    echo "=== linux ==="
    cargo clippy --quiet -p baud --target ${linuxTarget} --all-targets -- -D warnings || { echo "FAILED: linux"; exit 1; }
    echo "=== sources ==="
    bash ./tools/scripts/check-sources.sh || { echo "FAILED: sources"; exit 1; }
    echo "=== no-python ==="
    cargo xtask no-python || { echo "FAILED: no-python"; exit 1; }
    echo "=== audit ==="
    sh ./tools/audit_all.sh || { echo "FAILED: audit"; exit 1; }
    echo "=== ALL PASSED ==="
  '';

  # `cargo run -p baud-bench` named no target from the commit that deleted
  # `baud-core2` (its default bin was the span-model PTY harness), and the
  # measurement programs are `[[bench]]` targets now, so this names one.
  scripts.dev-bench.exec = ''
    echo "Ingest throughput, in memory, on the recording named or cat-cjk..."
    cargo bench -p baud-bench --bench ingest2 -- "$@"
  '';

  scripts.dev-build.exec = ''
    echo "Building ${packageName}..."
    cargo build --release ${scope}
  '';

  # Environment variables
  env = {
    CARGO_TARGET_DIR = "./target";
  }
  # **Vulkan for the GPU path's tests, on Linux**: the loader, which
  # `baud-present-vulkan` opens at run time, and the drivers of the pinned
  # Mesa alone, in place of the system's: lavapipe, its CPU Vulkan, so
  # `crates/baud-present-vulkan/tests/lavapipe.rs` runs on any Linux box, with a
  # GPU or none, and the GPU drivers, so `tools/scripts/linux-vulkan-radv.sh` finds
  # the GPU through the pinned RADV. The vendor matrix
  # (`crates/baud-present-vulkan/tests/vendors.rs`) holds each driver to a
  # committed row, which moves only when this pin is updated, never with a
  # host's own Mesa.
  #
  # **While GPU load is paused on the host, the loader sees lavapipe's
  # manifest alone**, with no implicit layer, so no test, bench or gate run
  # in this shell loads a GPU driver; `test:gpu-pause` holds it before the
  # gate's other tasks run. The GPU drivers come back by naming
  # `${pkgs.mesa}/share/vulkan/icd.d` here again.
  // lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
    LD_LIBRARY_PATH = "${pkgs.vulkan-loader}/lib";
    VK_DRIVER_FILES = lavapipeIcd;
    VK_LOADER_LAYERS_DISABLE = "~implicit~";
  };

  # Development shell setup.
  #
  # The whole banner goes to stderr. `devenv shell -- <cmd>` runs this first, so
  # anything on stdout is prepended to that command's output, and a caller
  # that parses it -- `devenv shell -- cargo metadata`, say -- finds a banner
  # in front of the JSON and cannot read it.
  enterShell = ''
    {
      clear
      ${pkgs.figlet}/bin/figlet "${packageName}"
      echo
      {
        ${pkgs.lib.optionalString (packageDescription != "") ''echo "• ${packageDescription}"''}
        echo -e "• \033[1mv${packageVersion}\033[0m"
        echo -e " \033[0;32m✓\033[0m Development environment ready"
      } | ${pkgs.boxes}/bin/boxes -d stone -a l -i none
      echo
      echo "Available scripts:"
      echo "  baud          - Build and run baud at the release profile (cargo run builds the dev one)"
      echo "  devenv test   - The check suite the pre-push hook runs"
      echo "  dev-ci        - A quicker subset (fmt, clippy, check, test, bare, linux, sources, no-python, audit)"
      echo "  dev-test      - Run tests"
      echo "  dev-fmt       - Check formatting"
      echo "  dev-lint      - Run clippy"
      echo "  dev-check     - Check compilation"
      echo "  dev-bare      - Build baud-core for ${bareTarget} (no_std gate)"
      echo "  dev-audit     - Run the type-system audit gate"
      echo "  dev-bench     - Ingest throughput in memory (cargo bench, ingest2)"
      echo "  dev-build     - Build the workspace"
      echo "  warm-pause    - Stop the warm build (devenv up) before a measurement"
      echo "  warm-resume   - Let the warm build start again at the next save"
      echo "  warm-run      - Run the warm build's watcher in the foreground"
      echo "  warm-status   - One line: the watcher, the pause, the build"
      echo ""
    } >&2
  '';

  # https://devenv.sh/integrations/treefmt/
  #
  # One formatter for the whole tree, not just Rust — a Nix or shell file
  # that the next run reformats is as much a diff-noise source as an
  # unformatted .rs. `treefmt` is the single entry point for `dev-fmt`,
  # `tasks."test:fmt"`, and the pre-commit hook, so all three can only ever
  # agree.
  treefmt = {
    enable = true;
    config = {
      # **The tree root is found from the working directory, not baked in.**
      # Left empty, devenv's module writes `--tree-root <the checkout that
      # evaluated the shell>` into the wrapper, after "$@" so no caller can
      # override it, so from an agent worktree the main checkout's shell
      # would format the main checkout's copies. Non-empty, the module passes
      # `--tree-root-file` instead and treefmt walks up from the working
      # directory to the first directory holding this file: the checkout you
      # are in, worktree or not. Not treefmt-nix's `.git/config`, which a
      # worktree does not have (its `.git` is a file), so the walk would pass
      # it and reach the main checkout. The generated treefmt.toml is unchanged.
      projectRootFile = "devenv.nix";

      settings.global.excludes = [
        ".devenv.flake.nix"
        # Globs, where `.devenv/` was seen to keep nothing out. In a tree with
        # no `.git`, with that entry, entering `devenv shell` changed the CLI's
        # own `.devenv/bootstrap/bootstrapLib.nix`: `deadnix --edit`, run alone
        # on a copy, deletes the unused `devenv_lock`, and the shell then failed
        # on "function 'mkDevenvForSystem' called with unexpected argument
        # 'devenv_lock'". A clone of the same commit changed nothing. With
        # `.devenv/*` alone, a build then had 17 generated `.rs` files under
        # `target/` changed. MEASUREMENTS, "`devenv shell` in a new tree".
        ".devenv/*"
        ".direnv/*"
        "target/*"
        # Pinned copies of other projects' sources, hash-locked by
        # `docs/research/sources/MANIFEST.toml`. rustfmt rewrote six of the
        # group J files on its first pass and every one stopped matching its
        # sha256 -- a formatted pin is no longer the document it claims to be.
        # A glob, not a directory: treefmt matches excludes against file
        # paths, and the directory form left all 544 files traversed.
        "docs/research/sources/*"
      ];

      programs = {
        # Nix
        nixpkgs-fmt.enable = true;
        deadnix = {
          enable = true;
          no-underscore = true;
        };
        statix.enable = true;

        # Rust — use the devenv toolchain so the formatter understands the
        # same edition the compiler does.
        rustfmt = {
          enable = true;
          package = config.languages.rust.toolchainPackage;
        };

        # Shell
        shellcheck.enable = true;
        shfmt.enable = true;
      };
    };
  };

  # https://devenv.sh/git-hooks/
  git-hooks.settings.rust.cargoManifestPath = "./Cargo.toml";

  # Use the same Rust toolchain for git-hooks as for development
  git-hooks.tools = {
    cargo = lib.mkForce config.languages.rust.toolchainPackage;
    clippy = lib.mkForce config.languages.rust.toolchainPackage;
    rustfmt = lib.mkForce config.languages.rust.toolchainPackage;
  };

  # treefmt only. A clippy hook would run with its own default flags - no
  # --all-targets, no --all-features - which is a different cargo fingerprint
  # from the test:clippy task, so it compiles the crate under clippy a second
  # time and cannot fail anything that task does not. Formatting is the part
  # worth catching before the commit rather than after.
  git-hooks.hooks = {
    treefmt.enable = true;

    # The gates the pushed commits need, on pre-push rather than pre-commit.
    # Every check is local: no hosted service runs any of them.
    #
    # `tools/scripts/pre-push.sh` runs what `cargo xtask test-scope` names for the
    # pushed range (`cargo xtask scoped-test`): the gates that build nothing,
    # then clippy, tests, the rig and the other builds only for the crates
    # and test binaries the change reaches. A change it cannot scope, a new
    # branch, or `BAUD_PUSH_FULL=1` runs every gate, `devenv test`.
    #
    # `git push --no-verify` skips it, deliberately -- there are legitimate
    # reasons to push a branch that does not build yet, and a gate with no
    # escape hatch gets disabled wholesale instead.
    dev-ci = {
      enable = true;
      name = "dev-ci (the gates the pushed commits need)";
      entry = "bash ./tools/scripts/pre-push.sh";
      stages = [ "pre-push" ];
      pass_filenames = false;
      always_run = true;
    };
  };

  # https://devenv.sh/tasks/
  #
  # These tasks ARE the check suite, and every one runs on a developer's
  # machine: baud has no hosted CI, and publishing runs locally as well.
  # `enterTest` runs the push gates, so `devenv test`
  # and the pre-push hook execute the same thing by construction. Three are
  # run by hand and not in `enterTest`: `test:feature-suites`,
  # `test:advisories` and, on an x86-64 host with AVX2, `test:x86-avx2`.
  #
  # The `after` edges are load-bearing, and they set two things that are
  # separate. Order: devenv runs tasks with no edge between them
  # concurrently, so without these, fmt, clippy, check and test all invoke
  # cargo at once and block on the single lock over ./target. Serialised,
  # they run cheapest-first — a formatting failure skips clippy, check and
  # the test build — and each later task reuses what the previous one
  # compiled.
  # Failure: a plain `after` runs a task only if the one before it
  # succeeded, and `@completed` runs it once that one has finished or been
  # skipped, whatever its exit code. clippy, check and unit each have a
  # plain edge on fmt, so a formatting error, or a red `test:gpu-pause`
  # before it, skips all three, and no test loads a GPU driver. Past fmt,
  # every gate after clippy is chained by `@completed` (note V, V21 B), so
  # it runs after a red or a skipped one before it and one run names every
  # independent failure: a clippy red leaves check and unit to name a
  # compile or test red of their own, and the queue's judge, with clippy red
  # in its baseline, still finds a commit's test red. paths needs no build and runs right after fmt,
  # beside sources and changelog (note V, V21 add-on 1);
  # after a compile error, unit, bare and linux can fail again on it. The run still
  # exits non-zero: see the comment above `enterTest`.
  tasks = {
    # **No GPU driver loads in the gate**, the first task, before every
    # other: the loader sees lavapipe's manifest alone, and the devices it
    # gives are the CPU's alone. A plain edge from `test:fmt`, so a failure
    # here skips the whole gate. macOS has no Vulkan loader to check.
    "test:gpu-pause" = {
      exec = failed "gpu-pause" (if isDarwin then "true" else ''
        if [ "''${VK_DRIVER_FILES:-}" != "${lavapipeIcd}" ]; then
          echo "the loader sees ''${VK_DRIVER_FILES:-every driver}, not lavapipe's manifest alone"
          false
        else
          devices=$(cargo run --quiet -p baud-present-vulkan --example vk-probe | grep -v '^  modifier')
          echo "the loader's devices: $devices"
          [ -n "$devices" ] && ! printf '%s\n' "$devices" | grep -qv '^Cpu '
        fi
      '');
    };

    "test:fmt" = {
      exec = failed "fmt" "treefmt --fail-on-change";
      after = [ "test:gpu-pause" ];
    };

    "test:clippy" = {
      exec = failed "clippy" "cargo clippy --quiet ${scope} --all-targets -- -D warnings";
      after = [ "test:fmt" ];
    };

    "test:check" = {
      exec = failed "check" "cargo check --quiet --all-targets ${scope}";
      after = [ "test:fmt" "test:clippy@completed" ];
    };

    # --release is for speed now, not correctness. The throughput floors this
    # comment once cited (crates/baud-core/tests/perf_floor.rs) left with baud-core2
    # (108f7ef), and the last wall-clock bound became a bench on 2026-09-22, so
    # nothing in the suite fails on the profile. A debug run takes minutes where
    # release takes seconds.
    "test:unit" = {
      # `--no-fail-fast`, since 2026-09-22: cargo stops at the first failing
      # test binary, and a wall-clock flake once stopped this run at 81 of
      # 119 -- which read as one red test rather than a partial run. One red
      # binary must not hide the rest. nextest takes the same flag, and the
      # doctests run whether or not it passed. The task exits non-zero if
      # either half failed; `test:bare` and the gates after it run anyway,
      # through their `@completed` edges.
      #
      # nextest rather than `cargo test`, since 2026-10-07; why is at
      # `nextest` above. It builds the same test binaries, with
      # the same profile and flags, through `cargo test --no-run`.
      exec = failed "unit" (inRun "${unitBuild} --no-fail-fast; a=$?; RUSTFLAGS='-D warnings' cargo test --release --quiet --doc ${scope}; b=$?;${rigRun} ${pinBuild}; d=$?; [ \"$a\" -eq 0 ] && [ \"$b\" -eq 0 ] && [ \"$c\" -eq 0 ] && [ \"$d\" -eq 0 ]");
      after = [ "test:fmt" "test:check@completed" ];
    };

    # The no_std proof. A host build links std through the harness crates and
    # so cannot fail on an accidental std dependency in baud-core; a target
    # with no OS and no allocator can and does.
    # `baud-font` makes the same `no_std` claim and gets the same gate; a claim
    # in a crate header that nothing builds for a bare target is prose.
    "test:bare" = {
      exec = failed "bare" "cargo build --release --quiet -p baud-core --target ${bareTarget} && cargo build --release --quiet -p baud-font --target ${bareTarget}";
      after = [ "test:unit@completed" ];
    };

    # The Linux wiring, type-checked under clippy for a target this Mac
    # cannot run, so the driver cannot rot unbuilt between Linux sessions.
    "test:linux" = {
      exec = failed "linux" "cargo clippy --quiet -p baud --target ${linuxTarget} --all-targets -- -D warnings";
      after = [ "test:bare@completed" ];
    };

    # The macOS code, type-checked under clippy on a Linux host, every crate
    # and target, so a change made and gated on Linux cannot leave it unused
    # or unbuilt. On a Mac it is the host's, and `test:clippy` checks it.
    "test:macos" = {
      exec = failed "macos" (if isDarwin then "true" else "cargo clippy --quiet ${scope} --all-targets --target ${macTarget} -- -D warnings");
      after = [ "test:linux@completed" ];
    };

    # The source-provenance gate. A design claim that cites a paper nobody
    # fetched is worse than one with no citation, because it looks checked.
    "test:sources" = {
      exec = failed "sources" "bash ./tools/scripts/check-sources.sh";
      after = [ "test:fmt" ];
    };

    # No tracked file is Python or runs it: nothing here declares an
    # interpreter any more, so a script that calls one again would work on
    # the machine it was written on and nowhere else. `crates/xtask/src/no_python.rs`
    # says what it reads. A plain edge, as sources has: it needs no other gate.
    "test:no-python" = {
      exec = failed "no-python" "cargo xtask no-python";
      after = [ "test:fmt" ];
    };

    # The type-system gate: raw integers outside the newtype internals are a
    # bug waiting for two quantities to be confused. Per-file limits and the
    # reason for each live in `crates/xtask/src/audit.rs`.
    "test:audit" = {
      exec = failed "audit" "sh ./tools/audit_all.sh";
      after = [ "test:macos@completed" ];
    };
    # Every feature arm must build on its own. `--all-features` builds them all
    # at once, which masks per-arm rot and, on e2dc386, did not compile under
    # `-D warnings` (dev-test ran it until 2026-10-11); this checks each
    # individually, the way the arms are actually used for measurement. It
    # checks; `test:feature-suites` runs the tests.
    "test:features" = {
      exec = failed "features" "cargo xtask feature-arms";
      after = [ "test:audit@completed" ];
    };

    # baud-core's suite under its arms, in five builds: the arms that replace
    # a default path, in three builds that cannot hide one another
    # (`probe-double-final-scan` rides with the `two-pass-csi` it implies);
    # `diag`, which adds counters and the tests that read them, alone; and
    # the additive probes in one build. Off aarch64, `route-stride` is a
    # sixth. A compiled arm can still be wrong: 08bc0f9 fixed `two-pass-csi`,
    # under which a test already in the suite was red on c6a5494 while no
    # gate ran the suite under it. Every baud-core feature is in one of the
    # command's classes -- run, run by host, or excluded with the test it
    # turns red -- so a new arm cannot go unclassified. `cell-table` is
    # excluded as wrong, not by construction: its read writes a cell for a
    # character the computing path attaches, such as a mark or ZWJ, and
    # `the_table_read_writes_what_the_computing_path_writes` is red under it.
    # Run by hand (`devenv tasks run test:feature-suites`) and not in
    # `enterTest`: in `devenv test` it would add those five builds to every
    # push.
    "test:feature-suites" = {
      exec = inRun "cargo xtask feature-suites";
      after = [ "test:features" ];
    };

    # **The deterministic counter gate**: callgrind's instruction and
    # simulated cache-miss counts in the function each gate names (ingest's
    # is `ingest2::one_read`, a read at a time), one rep of each recording
    # `tools/perf-budgets.toml` names, against the baselines there,
    # with an A/A per input and a wrong-name control (`tools/scripts/perf-gate.sh`
    # says what fails and what warns). The baselines are x86_64 Linux's, so
    # on any other host, a Mac with no valgrind among them, the task says it
    # is not run, where the script itself refuses. In `enterTest`, so the
    # merge queue's judge runs it on
    # every commit it lands. It runs once the cargo chain has ended
    # (`test:publish@completed`), so its own builds and callgrind runs do
    # not share the machine with that chain's; whatever else runs, its
    # counts are the same. By hand, alone: `devenv tasks run --mode single
    # test:perf-gate`.
    "test:perf-gate" = {
      exec = failed "perf-gate" (if pkgs.stdenv.hostPlatform.isLinux && pkgs.stdenv.hostPlatform.isx86_64 then "bash ./tools/scripts/perf-gate.sh" else "echo 'perf-gate: not run here: its baselines are x86_64 Linux only'");
      after = [ "test:publish@completed" ];
    };

    # CHANGELOG.md is written through git-cliff's commit parsers, which leave
    # out, with no error, a commit none of them matches.
    # This fails on any such commit in the history, and on a non-conventional
    # subject, before it reaches master.
    "test:changelog" = {
      exec = failed "changelog" "cargo xtask changelog";
      after = [ "test:fmt" ];
    };

    # **Every commit the tree adds to development carries a good signature**
    # (`crates/xtask/src/signatures.rs`): in the merge queue's tree, the
    # candidate's commits and the queue's merge; in an issue's tree, its
    # branch's. It reads `development..HEAD` with the shell's gpg and the
    # keyring of the user it runs as. It builds only xtask, so a plain edge
    # from fmt, as changelog has.
    "test:signatures" = {
      exec = failed "signatures" "cargo xtask signatures";
      after = [ "test:fmt" ];
    };

    # A `path` dependency that leaves the repository builds on the machine it
    # was written on and nowhere else. Two have already shipped here and both
    # were green -- one by never being built, one by not being a workspace
    # member -- so this is the gate that says which machine a tree can be
    # built on rather than leaving it to a failure somewhere else.
    # It builds only xtask, so it runs right after formatting, as sources and
    # changelog do, and a path that leaves the repository is reported in the
    # first minutes of a run rather than at the end of the chain (note V,
    # V21 add-on 1). A plain edge: a formatting failure skips it.
    "test:paths" = {
      exec = failed "paths" "cargo xtask paths";
      after = [ "test:fmt" ];
    };

    # What crates.io would receive: `baud` and the crates it is built from,
    # each with the fields crates.io shows, a version beside every path
    # dependency, its licence and notices, a .crate under the upload limit,
    # and each built from its own .crate as `cargo publish` builds it, so a
    # tarball that does not build fails at the push, not partway through a
    # release.
    "test:publish" = {
      exec = failed "publish" "cargo xtask publish --verify";
      # After the features gate, not after paths: the verify builds the
      # twelve crates and their dependencies from nothing, in a folder of its
      # own under ./target (crates/xtask/src/publish.rs, package()), so it waits for the
      # cargo chain to finish rather than share the machine with it.
      after = [ "test:features@completed" ];
    };

    # **The tree is as the commit left it**, after every other task has
    # ended: a change `git status --porcelain` shows means the gate changed
    # what it checks, as a formatter would, and what passed is not the
    # commit. The merge queue's judge reads its `FAILED: clean-tree`.
    "test:clean-tree" = {
      exec = failed "clean-tree" ''
        changed=$(git status --porcelain)
        [ -z "$changed" ] || { echo "$changed"; false; }
      '';
      after = [
        "test:gpu-pause@completed"
        "test:fmt@completed"
        "test:sources@completed"
        "test:no-python@completed"
        "test:changelog@completed"
        "test:signatures@completed"
        "test:clippy@completed"
        "test:check@completed"
        "test:unit@completed"
        "test:bare@completed"
        "test:linux@completed"
        "test:macos@completed"
        "test:audit@completed"
        "test:features@completed"
        "test:paths@completed"
        "test:publish@completed"
        "test:perf-gate@completed"
      ];
    };

    # **The AVX2 arm's checks, the ones no other host can make**
    # (`tools/scripts/x86-avx2.sh` says what each proves): `Avx2` against
    # `Portable` (`crates/baud-isa-x86-64/tests/agrees.rs`) and the crate's other
    # tests, the workspace suite under `baud-core/avx2-scan`, and the
    # disassembly showing the arm is live -- a `vpmovmskb` on a `%ymm` in the
    # avx2 build of the `ingest2` bench, and that build differing from the
    # portable one by `cmp -s`. Each is built with `-C target-feature=+avx2`,
    # which `avx2-scan` and the isa crate's tests are cfg'd on.
    #
    # **It needs any x86_64 Linux whose /proc/cpuinfo lists avx2.** On any
    # other host it refuses and exits non-zero,
    # rather than pass having built the portable path in the arm's place.
    # Run by hand there (`devenv tasks run test:x86-avx2`) and not in
    # `enterTest`, where it would refuse every push from an aarch64 Mac. No
    # `after` edge: run alone, it schedules no other gate and its failure is
    # hard (see the comment above `enterTest`).
    "test:x86-avx2" = {
      exec = inRun "OBJDUMP=${objdump} bash ./tools/scripts/x86-avx2.sh";
    };

    # RustSec advisories, which SECURITY.md asks reporters for. Run by hand
    # (`devenv tasks run test:advisories`) and not in `enterTest`: it fetches
    # the advisory database over the network, and an unchanged tree can pass
    # today and fail once an advisory is published, where every check in the
    # push hook is offline and gives the same answer every run. Four
    # lockfiles: the workspace's, and the three harnesses under bench-others,
    # each its own workspace. A vulnerability fails it; an unmaintained or
    # unsound crate is printed as a warning.
    "test:advisories" = {
      exec = ''
        status=0
        for lock in Cargo.lock tools/bench-others/*/Cargo.lock; do
          echo "=== $lock ==="
          ${pkgs.cargo-audit}/bin/cargo-audit audit --file "$lock" || status=1
        done
        exit $status
      '';
    };
  };

  # https://devenv.sh/tests/
  #
  # **Every gate must stay named here.** devenv (2.4.0, is_soft_failure()
  # in devenv-tasks/src/tasks.rs) counts a failed task as soft, and leaves
  # it out of the exit code, when it was not named on the command line, some
  # task scheduled in the run comes after it, and every such edge is
  # `@completed`. Named, each gate is a root and its failure is hard, so a
  # red unit run fails `devenv test` after the later gates have run. Drop
  # clippy, check, unit, bare, linux, macos, audit or features from this list, or run one later
  # gate alone (`devenv tasks run test:features`, or the by-hand
  # `test:feature-suites`, schedules the chain before it), and that gate's
  # failure exits 0.
  enterTest = lib.mkForce "devenv tasks run test:gpu-pause test:fmt test:sources test:no-python test:changelog test:signatures test:clippy test:check test:unit test:bare test:linux test:macos test:audit test:features test:paths test:publish test:perf-gate test:clean-tree";
}
