#!/usr/bin/env bash
# The pre-push hook: the gates the pushed commits need.
#
# prek gives the pushed range as PRE_COMMIT_FROM_REF and PRE_COMMIT_TO_REF, and
# the remote as PRE_COMMIT_REMOTE_NAME, for the first ref line that pushes
# anything ([[source: prek-0-5-5-hook-impl]] lines 301-382;
# [[source: prek-0-5-5-run]] lines 377-399).
# With a range, `cargo xtask scoped-test` runs the gates `cargo xtask
# test-scope` names for it; when it names every gate (exit 3), or there is
# no range to scope (a push whose first commit is a root, or a run by hand),
# or BAUD_PUSH_FULL=1, every gate runs:
# `devenv test`, the suite `enterTest` lists. tools/scripts/fast-gates.txt runs
# before either, then `cargo xtask signatures --pushed` over what the push
# carries: the full gate's own step reads development..HEAD, which is not
# what a push from development or a new branch carries.
#
# **The whole gate is one run, at the lowest priority.** The hook starts
# itself again, once, as
#
#   team run --name push-<pid>-<second> --needs 32G -- nice -n 19 ionice -c 3 \
#     env CARGO_BUILD_JOBS=16 NEXTEST_TEST_THREADS=16 bash pre-push.sh
#
# with BAUD_PUSH_RUN set to the root, so the second start runs the gates.
# `team run` waits until runs.slice has room for the need: 32G, the whole
# gate's (MEASUREMENTS.md, "The gate's memory"), the most a push runs. The
# name is the pid and the second the hook began, as `judge-run`'s in
# devenv.nix: the suite runs in a scope beside the one team admits, so a
# need team learned for a repeated name would leave the suite out. Where team
# is not installed the gates start at once, and macOS has no IO class.
#
# **No gate runs until `test:gpu-pause` has passed**, on every path: the
# loader sees lavapipe's manifest alone and its devices are the CPU's alone.
set -u
cd "$(git rev-parse --show-toplevel)" || exit 1
root=$(pwd -P)
if [ "${BAUD_PUSH_RUN:-}" != "$root" ]; then
  low=(nice -n 19)
  admit=()
  if [[ ${OSTYPE-} == linux* ]]; then
    low+=(ionice -c 3)
    if type -P team >/dev/null; then
      admit=(team run --name "push-$$-$EPOCHSECONDS" --needs 32G --)
    fi
  fi
  BAUD_PUSH_RUN=$root exec ${admit[@]+"${admit[@]}"} "${low[@]}" \
    env CARGO_BUILD_JOBS=16 NEXTEST_TEST_THREADS=16 bash "$root/tools/scripts/pre-push.sh"
fi
from=${PRE_COMMIT_FROM_REF:-}
to=${PRE_COMMIT_TO_REF:-}
full() {
  echo "pre-push: every gate ($1)"
  exec devenv test
}
echo "pre-push: the GPU pause"
devenv tasks run --mode single test:gpu-pause || {
  echo "pre-push: the loader sees more than lavapipe and the CPU, so no gate runs"
  exit 1
}
# The fast gates first: each line of tools/scripts/fast-gates.txt, stopping at the
# first that fails.
while IFS= read -r g; do
  case "$g" in '' | '#'*) continue ;; esac
  echo "pre-push: fast gate: $g"
  devenv shell -- bash -c "$g" || {
    echo "pre-push: fast gate failed: $g"
    exit 1
  }
done <tools/scripts/fast-gates.txt
# What the push carries, signed: the pushed tip less what the remote holds,
# or HEAD less what any remote holds on a run by hand, read by
# `cargo xtask signatures --pushed`, before either path below.
devenv shell -- cargo xtask signatures --pushed "$to" "${PRE_COMMIT_REMOTE_NAME:-}" || {
  echo "pre-push: signatures failed"
  exit 1
}
[ "${BAUD_PUSH_FULL:-}" = 1 ] && full "BAUD_PUSH_FULL=1"
[ -n "$from" ] && [ -n "$to" ] || full "no pushed range"
git rev-parse -q --verify "$from^{commit}" >/dev/null || full "$from is not a commit here"
git rev-parse -q --verify "$to^{commit}" >/dev/null || full "$to is not a commit here"
devenv shell -- ./tools/scripts/bounded --run -- cargo xtask scoped-test "$from" "$to"
rc=$?
[ "$rc" -eq 3 ] && full "the scope names every gate"
exit "$rc"
